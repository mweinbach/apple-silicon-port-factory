//! Shell selection menus. Adapted from Wine 12.0-rc2, dlls/shell32/
//! shlmenu.c, shlview_cmenu.c, shell32.rc and include/{shlobj.h,shobjidl.idl}.
//! Copyright 1998–2000 Juergen Schmied, 2011 Jay Yang and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A menu owns its selected IDataObject, folder and optional callback. The
//! default clipboard verbs use the OLE clipboard and never manipulate files.
//! The DFM messages follow Microsoft's shell callback and QCMINFO contracts.

use super::super::{
    ILFree, SHGetIDListFromObject, SFGAO_CANCOPY, SFGAO_CANMOVE, SFGAO_CANRENAME, SFGAO_FILESYSTEM,
};
use super::view::{Background, RenameTarget, LISTVIEW, REFRESH, REPORTVIEW};
use super::{
    read_pidl_bytes, return_interface, CIDLData_CreateFromIDArray, SHBindToObject, IID_DATA_OBJECT,
    IID_FOLDER, MAX_SELECTION_ITEMS,
};
use crate::com::{
    com_add_ref, com_call_qi, com_call_slot, com_call_slot_raw, com_release, guid, qi_from_table,
    read_guid, register_vtable_once, write_null_out, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::kernel32::{
    memory::{inaccessible, GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock},
    string::mb_to_wide,
};
use crate::misc::ole32::OleSetClipboard;
use crate::strings::{to_wide_z, write_ansi_z, write_wide_z};
use crate::types::*;
use crate::user32::misc::{GetMenuItemCount, InsertMenuW, RegisterClipboardFormatW, RemoveMenu};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};

type Interface = *mut c_void;
type Menu = ComObj<MenuState>;
const IID_MENU: Guid = guid("000214e4-0000-0000-c000-000000000046");
const IID_MENU2: Guid = guid("000214f4-0000-0000-c000-000000000046");
const IID_MENU3: Guid = guid("bcfce0a0-ec17-11d0-8d10-00a0c90f2719");
const IID_SITE: Guid = guid("fc4801a3-2ba9-11cf-a229-00aa003d7352");

const DFM_MERGECONTEXTMENU: u32 = 1;
const DFM_INVOKECOMMAND: u32 = 2;
const DFM_GETHELPTEXT: u32 = 5;
const DFM_WM_MEASUREITEM: u32 = 6;
const DFM_WM_DRAWITEM: u32 = 7;
const DFM_WM_INITMENUPOPUP: u32 = 8;
const DFM_VALIDATECMD: u32 = 9;
const DFM_GETHELPTEXTW: u32 = 11;
const DFM_INVOKECOMMANDEX: u32 = 12;
const DFM_MAPCOMMANDNAME: u32 = 13;
const DFM_GETDEFSTATICID: u32 = 14;
const DFM_GETVERBW: u32 = 15;
const DFM_GETVERBA: u32 = 16;
const DFM_CMD_MOVE: i32 = -2;
const DFM_CMD_COPY: i32 = -3;
const DFM_CMD_RENAME: i32 = -13;
const RENAMEABLE: u32 = SFGAO_CANRENAME | SFGAO_CANMOVE | SFGAO_FILESYSTEM;

const CMF_DEFAULTONLY: u32 = 1;
const CMF_VERBSONLY: u32 = 2;
const CMF_NOVERBS: u32 = 8;
const CMF_CANRENAME: u32 = 0x10;
const CMF_NODEFAULT: u32 = 0x20;
const CMF_DONOTPICKDEFAULT: u32 = 0x2000;
const CMIC_MASK_UNICODE: u32 = 0x4000;
const MF_BYPOSITION: u32 = 0x400;
const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;

pub(super) fn is_menu(iid: Guid) -> bool {
    matches!(iid, IID_MENU | IID_MENU2 | IID_MENU3)
}

enum Callback {
    Object(ComPtr),
    Legacy(usize),
    Background(Background),
}

struct ViewVerb {
    command: u32,
    name: &'static str,
    text: &'static str,
    help: &'static str,
}

// Wine MENU_002 and CMDSTR_VIEWLIST / CMDSTR_VIEWDETAILS. Only publish
// actions implemented by the live view. Absolute command codes are translated
// to IContextMenu offsets relative to idCmdFirst at QueryContextMenu time.
const VIEW_VERBS: [ViewVerb; 3] = [
    ViewVerb {
        command: LISTVIEW,
        name: "ViewList",
        text: "&List",
        help: "Show the items in a list.",
    },
    ViewVerb {
        command: REPORTVIEW,
        name: "ViewDetails",
        text: "&Details",
        help: "Show details for each item.",
    },
    ViewVerb {
        command: REFRESH,
        name: "Refresh",
        text: "Refresh",
        help: "Refresh the contents of this folder.",
    },
];

#[derive(Default, Clone, Copy)]
struct Commands {
    first: u32,
    custom: u32,
    cut: Option<u32>,
    copy: Option<u32>,
    rename: Option<u32>,
    view: [Option<u32>; VIEW_VERBS.len()],
}

impl Commands {
    fn numeric(self, offset: u32) -> Option<i32> {
        if offset < self.custom {
            Some(offset as i32)
        } else if self.cut == Some(offset) {
            Some(DFM_CMD_MOVE)
        } else if self.copy == Some(offset) {
            Some(DFM_CMD_COPY)
        } else if self.rename == Some(offset) {
            Some(DFM_CMD_RENAME)
        } else {
            self.view
                .iter()
                .position(|&id| id == Some(offset))
                .map(|i| i as i32)
        }
    }

    fn span(self) -> u32 {
        self.rename
            .or(self.copy)
            .or(self.cut)
            .or_else(|| self.view.into_iter().flatten().max())
            .map_or(self.custom, |offset| offset + 1)
    }
}

#[derive(Default)]
struct ActiveMenu {
    merging: bool,
    commands: Commands,
    site: Option<Arc<ComPtr>>,
}

#[repr(C)]
struct MenuState {
    site_vtable: usize,
    owner: usize,
    folder: ComPtr,
    data: Option<ComPtr>,
    attributes: u32,
    rename: Option<RenameTarget>,
    callback: Option<Callback>,
    active: Mutex<ActiveMenu>,
}

impl MenuState {
    fn lock(&self) -> std::sync::MutexGuard<'_, ActiveMenu> {
        self.active.lock().unwrap_or_else(|e| e.into_inner())
    }

    // Both forms are guest-callable. IContextMenuCB::CallBack has a
    // leading 'this', but LPFNDFMCALLBACK starts directly with psf.
    unsafe fn notify(&self, message: u32, wp: usize, lp: usize) -> HRESULT {
        let folder = self.folder.as_ptr() as u64;
        let data = self.data.as_ref().map_or(null_mut(), ComPtr::as_ptr) as u64;
        match &self.callback {
            Some(Callback::Object(callback)) => com_call_slot_raw(
                callback.as_ptr(),
                3,
                &[
                    folder,
                    self.owner as u64,
                    data,
                    message as u64,
                    wp as u64,
                    lp as u64,
                ],
            )
            .map_or(E_NOTIMPL, |hr| hr as HRESULT),
            Some(Callback::Legacy(callback)) => crate::call_guest8(
                *callback,
                folder,
                self.owner as u64,
                data,
                message as u64,
                wp as u64,
                lp as u64,
                0,
                0,
            ) as HRESULT,
            Some(Callback::Background(_)) | None => E_NOTIMPL,
        }
    }
}

unsafe extern "win64" fn menu_qi(
    this: *mut Menu,
    iid: *const Guid,
    out: *mut Interface,
) -> HRESULT {
    let site = std::ptr::addr_of_mut!((*this).inner.site_vtable).cast();
    qi_from_table(
        this,
        iid,
        out,
        &[
            (IID_MENU, this.cast()),
            (IID_MENU2, this.cast()),
            (IID_MENU3, this.cast()),
            (IID_SITE, site),
        ],
    )
}

unsafe fn primary(site: Interface) -> *mut Menu {
    site.cast::<u8>()
        .sub(std::mem::offset_of!(Menu, inner.site_vtable))
        .cast()
}

unsafe extern "win64" fn site_qi(
    this: Interface,
    iid: *const Guid,
    out: *mut Interface,
) -> HRESULT {
    menu_qi(primary(this), iid, out)
}

unsafe extern "win64" fn site_add_ref(this: Interface) -> u32 {
    ComObj::add_ref(primary(this))
}
unsafe extern "win64" fn site_release(this: Interface) -> u32 {
    ComObj::release(primary(this))
}

unsafe extern "win64" fn set_site(this: Interface, site: Interface) -> HRESULT {
    // Retain and drop outside the mutex; the site's methods may reenter.
    let next = ComPtr::retain(site).map(Arc::new);
    let old = std::mem::replace(&mut ComObj::inner(primary(this)).lock().site, next);
    drop(old);
    S_OK
}

unsafe extern "win64" fn get_site(
    this: Interface,
    iid: *const Guid,
    out: *mut Interface,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if iid.is_null() {
        return E_POINTER;
    }
    let site = ComObj::inner(primary(this)).lock().site.clone();
    match site {
        Some(site) => com_call_qi(site.as_ptr(), iid, out),
        None => E_FAIL,
    }
}

struct Request {
    owner: HWND,
    folder: Interface,
    parent: *const u8,
    count: u32,
    children: *const *const u8,
    callback: Option<Callback>,
}

// Use the folder's data object when available. A custom namespace may have
// formats or delayed rendering that a synthesized CIDA would lose.
unsafe fn selection(request: &Request, folder: Interface) -> Result<ComPtr, HRESULT> {
    let mut data: Interface = null_mut();
    let hr = com_call_slot_raw(
        folder,
        10,
        &[
            request.owner as u64,
            request.count as u64,
            request.children as u64,
            &IID_DATA_OBJECT as *const _ as u64,
            0,
            &mut data as *mut _ as u64,
        ],
    )
    .map_or(E_NOINTERFACE, |hr| hr as HRESULT);
    if !matches!(hr, E_NOINTERFACE | E_NOTIMPL) {
        return if hr < 0 {
            Err(hr)
        } else {
            ComPtr::from_raw(data).ok_or(E_FAIL)
        };
    }
    let mut parent = null_mut();
    let root = if request.parent.is_null() {
        let hr = SHGetIDListFromObject(folder, &mut parent);
        if hr < 0 {
            return Err(hr);
        }
        if parent.is_null() {
            return Err(E_FAIL);
        }
        parent.cast_const()
    } else {
        request.parent
    };
    let hr = CIDLData_CreateFromIDArray(root, request.count, request.children, &mut data);
    ILFree(parent);
    if hr < 0 {
        Err(hr)
    } else {
        ComPtr::from_raw(data).ok_or(E_FAIL)
    }
}

unsafe fn create(request: Request, iid: Guid, out: *mut Interface) -> HRESULT {
    if !is_menu(iid) && iid != IID_IUnknown && iid != IID_SITE {
        return E_NOINTERFACE;
    }
    if request.count as usize > MAX_SELECTION_ITEMS {
        return E_OUTOFMEMORY;
    }
    if request.count > 0
        && (request.children.is_null()
            || inaccessible(request.children as usize, request.count as usize * 8, false).is_some())
    {
        return E_INVALIDARG;
    }
    if !request.parent.is_null() && read_pidl_bytes(request.parent).is_none() {
        return E_INVALIDARG;
    }
    let mut rename = if request.count == 1 && !request.folder.is_null() {
        RenameTarget::from_selection(
            request.owner,
            request.folder,
            request.children.read_unaligned(),
        )
    } else {
        None
    };
    let folder = if let Some(folder) = ComPtr::retain(request.folder) {
        folder
    } else {
        if request.parent.is_null() {
            return E_INVALIDARG;
        }
        let mut object = null_mut();
        let hr = SHBindToObject(
            null_mut(),
            request.parent,
            null_mut(),
            IID_FOLDER.to_bytes().as_ptr(),
            &mut object,
        );
        if hr < 0 {
            return hr;
        }
        let Some(folder) = ComPtr::from_raw(object) else {
            return E_FAIL;
        };
        folder
    };
    let mut attributes = 0u32;
    let data = if request.count == 0 {
        if request.callback.is_none() {
            log::warn!("SHCreateDefaultContextMenu background menus require a folder callback");
            return E_NOINTERFACE;
        }
        None
    } else {
        let object = match selection(&request, folder.as_ptr()) {
            Ok(object) => object,
            Err(hr) => return hr,
        };
        attributes = SFGAO_CANMOVE | SFGAO_CANCOPY;
        if rename.is_some() {
            attributes |= RENAMEABLE;
        }
        let hr = com_call_slot(
            folder.as_ptr(),
            9,
            request.count as u64,
            request.children as u64,
            &mut attributes as *mut _ as u64,
        );
        if hr != S_OK {
            attributes = 0;
        }
        if attributes & RENAMEABLE != RENAMEABLE {
            rename = None;
        }
        attributes &= SFGAO_CANMOVE | SFGAO_CANCOPY;
        if attributes == 0 && request.callback.is_none() {
            return E_NOINTERFACE;
        }
        Some(object)
    };
    static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
    static SITE: OnceLock<[usize; 5]> = OnceLock::new();
    let vt = register_vtable_once(&VTABLE, || {
        [
            menu_qi as *const () as usize,
            com_add_ref::<MenuState> as *const () as usize,
            com_release::<MenuState> as *const () as usize,
            query_menu as *const () as usize,
            invoke as *const () as usize,
            command_string as *const () as usize,
            handle_message as *const () as usize,
            handle_message2 as *const () as usize,
        ]
    });
    let site = register_vtable_once(&SITE, || {
        [
            site_qi as *const () as usize,
            site_add_ref as *const () as usize,
            site_release as *const () as usize,
            set_site as *const () as usize,
            get_site as *const () as usize,
        ]
    });
    let object = ComObj::new(
        vt,
        MenuState {
            site_vtable: site as usize,
            owner: request.owner as usize,
            folder,
            data,
            attributes,
            rename,
            callback: request.callback,
            active: Mutex::default(),
        },
    );
    return_interface(object.cast(), iid.to_bytes().as_ptr(), out)
}

pub(super) unsafe fn for_background(
    folder: Interface,
    owner: HWND,
    view: Background,
    iid: Guid,
    out: *mut Interface,
) -> HRESULT {
    create(
        Request {
            owner,
            folder,
            parent: std::ptr::null(),
            count: 0,
            children: std::ptr::null(),
            callback: Some(Callback::Background(view)),
        },
        iid,
        out,
    )
}

pub(super) unsafe fn for_selection(
    folder: Interface,
    owner: HWND,
    parent: *const u8,
    count: u32,
    children: *const *const u8,
    iid: Guid,
    out: *mut Interface,
) -> HRESULT {
    create(
        Request {
            owner,
            folder,
            parent,
            count,
            children,
            callback: None,
        },
        iid,
        out,
    )
}

unsafe fn extensions(keys: *const usize, key_count: u32, associations: Interface) -> HRESULT {
    if key_count != 0 && keys.is_null() {
        return E_INVALIDARG;
    }
    if key_count != 0 || !associations.is_null() {
        log::warn!("SHCreateDefaultContextMenu cannot load external menu handlers from {key_count} keys or IQueryAssociations");
        return E_NOTIMPL;
    }
    S_OK
}

// The ninth argument follows four stack-passed arguments on Win64.
pub unsafe extern "win64" fn CDefFolderMenu_Create2(
    parent: *const u8,
    owner: HWND,
    count: u32,
    children: *const *const u8,
    folder: Interface,
    callback: usize,
    key_count: u32,
    keys: *const usize,
    out: *mut Interface,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let hr = extensions(keys, key_count, null_mut());
    if hr < 0 {
        return hr;
    }
    let callback = (callback != 0).then_some(Callback::Legacy(callback));
    create(
        Request {
            owner,
            folder,
            parent,
            count,
            children,
            callback,
        },
        IID_MENU,
        out,
    )
}

pub unsafe extern "win64" fn SHCreateDefaultContextMenu(
    desc: *const u8,
    iid: *const Guid,
    out: *mut Interface,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(iid) else {
        return E_INVALIDARG;
    };
    // DEFCONTEXTMENU on Win64. Avoid reading its two padding DWORDs.
    if desc.is_null() || inaccessible(desc as usize, 72, false).is_some() {
        return E_INVALIDARG;
    }
    let pointer = |offset| desc.add(offset).cast::<Interface>().read_unaligned();
    let count = desc.add(32).cast::<u32>().read_unaligned();
    let key_count = desc.add(56).cast::<u32>().read_unaligned();
    let hr = extensions(pointer(64).cast(), key_count, pointer(48));
    if hr < 0 {
        return hr;
    }
    let callback = ComPtr::retain(pointer(8)).map(Callback::Object);
    create(
        Request {
            owner: pointer(0).cast(),
            folder: pointer(24),
            parent: pointer(16).cast(),
            count,
            children: pointer(40).cast(),
            callback,
        },
        iid,
        out,
    )
}

#[repr(C)]
struct QueryInfo {
    menu: usize,
    index: u32,
    first: u32,
    last: u32,
    padding: u32,
    id_map: usize,
}

unsafe fn merge_background(
    view: &Background,
    menu: usize,
    index: u32,
    first: u32,
    limit: u32,
    flags: u32,
) -> Result<Commands, HRESULT> {
    use crate::user32::misc::{CreatePopupMenu, DestroyMenu};
    const FCIDM_BASE: u32 = 0x7000;
    const MF_POPUP: u32 = 0x10;
    const MF_CHECKED: u32 = 8;
    let checked = view.checked_command()?;
    let mut commands = Commands {
        first,
        ..Commands::default()
    };
    if flags & (CMF_DEFAULTONLY | CMF_NOVERBS) != 0 {
        return Ok(commands);
    }
    let submenu = CreatePopupMenu();
    if submenu == 0 {
        return Err(E_OUTOFMEMORY);
    }
    // Use Wine's sparse FCIDM offsets when the caller provided enough
    // IDs. A compact range still gets a usable menu without overflowing.
    let capacity = limit - first;
    for (i, verb) in VIEW_VERBS.iter().enumerate().take(capacity as usize) {
        let offset = if capacity > REFRESH - FCIDM_BASE {
            verb.command - FCIDM_BASE
        } else {
            i as u32
        };
        let (target, position) = if verb.command == REFRESH {
            (menu, index + 1)
        } else {
            (submenu, i as u32)
        };
        let style = if checked == verb.command {
            MF_CHECKED
        } else {
            0
        };
        if InsertMenuW(
            target,
            position,
            MF_BYPOSITION | style,
            (first + offset) as usize,
            to_wide_z(verb.text).as_ptr(),
        ) == FALSE
        {
            if verb.command == REFRESH {
                RemoveMenu(menu, index, MF_BYPOSITION);
            }
            DestroyMenu(submenu);
            return Err(E_FAIL);
        }
        commands.view[i] = Some(offset);
        if (verb.command == REPORTVIEW || capacity == 1)
            && InsertMenuW(
                menu,
                index,
                MF_BYPOSITION | MF_POPUP,
                submenu,
                to_wide_z("&View").as_ptr(),
            ) == FALSE
        {
            DestroyMenu(submenu);
            return Err(E_FAIL);
        }
    }
    Ok(commands)
}

unsafe fn merge(
    state: &MenuState,
    menu: usize,
    index: u32,
    first: u32,
    last: u32,
    flags: u32,
) -> Result<Commands, HRESULT> {
    let before = GetMenuItemCount(menu);
    if before < 0 || index > before as u32 || first > last {
        return Err(E_INVALIDARG);
    }
    // LOWORD(hr) represents the number of IDs consumed. QCMINFO also needs
    // room in its DWORD idCmdFirst for one past the last allocated command.
    let limit = first
        .saturating_add(u16::MAX as u32)
        .min(last.saturating_add(1));
    if limit == first {
        return Err(E_INVALIDARG);
    }
    if let Some(Callback::Background(view)) = &state.callback {
        return merge_background(view, menu, index, first, limit, flags);
    }
    let mut commands = Commands {
        first,
        ..Commands::default()
    };
    let mut insert = index;
    if state.callback.is_some() {
        let mut info = QueryInfo {
            menu,
            index,
            first,
            last: limit - 1,
            padding: 0,
            id_map: 0,
        };
        let hr = state.notify(
            DFM_MERGECONTEXTMENU,
            flags as usize,
            &mut info as *mut _ as usize,
        );
        if hr < 0 && hr != E_NOTIMPL {
            return Err(hr);
        }
        let after = GetMenuItemCount(menu);
        if after < before || !(first..=limit).contains(&info.first) {
            return Err(E_INVALIDARG);
        }
        if hr >= 0 {
            commands.custom = info.first - first;
            insert += (after - before) as u32;
        }
        // A callback may choose a default from its own commands. Never
        // infer a default from position zero: it could be a clipboard verb.
        if commands.custom > 0 && flags & (CMF_NODEFAULT | CMF_DONOTPICKDEFAULT) == 0 {
            let mut choice = -1i32;
            if state.notify(DFM_GETDEFSTATICID, 0, &mut choice as *mut _ as usize) == S_OK
                && choice >= 0
                && (choice as u32) < commands.custom
            {
                let id = first + choice as u32;
                let position = (index..insert).find(|&position| {
                    crate::user32::misc::GetMenuItemID(menu, position as i32) == id
                });
                if let Some(position) = position {
                    if crate::user32::misc::SetMenuDefaultItem(menu, position, 1) == FALSE {
                        return Err(E_FAIL);
                    }
                }
            }
        }
    }
    if flags & (CMF_DEFAULTONLY | CMF_VERBSONLY | CMF_NOVERBS) != 0 {
        return Ok(commands);
    }

    // Wine's MENU_SHV_FILE reserves 0x18 and 0x19 for Cut and Copy. Avoid
    // overlapping custom ranges and pack commands if an owner supplies a
    // smaller range. Only offer verbs reported by every selected item.
    let capacity = limit - first;
    let own_start = insert;
    let mut offset = commands.custom;
    if capacity >= 0x1a {
        offset = offset.max(0x18);
    }
    for (mask, text, slot) in [
        (SFGAO_CANMOVE, "Cu&t", &mut commands.cut),
        (SFGAO_CANCOPY, "&Copy", &mut commands.copy),
    ] {
        if offset >= capacity {
            break;
        }
        if state.attributes & mask != 0 {
            if InsertMenuW(
                menu,
                insert,
                MF_BYPOSITION,
                (first + offset) as usize,
                to_wide_z(text).as_ptr(),
            ) == FALSE
            {
                // Roll back our own insertions only. The callback owns the
                // items it created and may have installed independent submenus.
                if mask == SFGAO_CANCOPY && state.attributes & SFGAO_CANMOVE != 0 {
                    RemoveMenu(menu, insert - 1, MF_BYPOSITION);
                }
                return Err(E_FAIL);
            }
            *slot = Some(offset);
            insert += 1;
            offset += 1;
        } else if capacity >= 0x1a && offset == 0x18 {
            offset += 1;
        }
    }
    if flags & CMF_CANRENAME != 0
        && state
            .rename
            .as_ref()
            .is_some_and(|target| target.available())
    {
        // FCIDM_SHVIEW_RENAME is 0x7050 relative to FCIDM_BASE 0x7000.
        if capacity > 0x50 {
            offset = offset.max(0x50);
        }
        if offset < capacity {
            if InsertMenuW(
                menu,
                insert,
                MF_BYPOSITION,
                (first + offset) as usize,
                to_wide_z("Rena&me").as_ptr(),
            ) == FALSE
            {
                for _ in own_start..insert {
                    RemoveMenu(menu, own_start, MF_BYPOSITION);
                }
                return Err(E_FAIL);
            }
            commands.rename = Some(offset);
        }
    }
    Ok(commands)
}

unsafe extern "win64" fn query_menu(
    this: *mut Menu,
    menu: usize,
    index: u32,
    first: u32,
    last: u32,
    flags: u32,
) -> HRESULT {
    let state = ComObj::inner(this);
    {
        let mut active = state.lock();
        if active.merging {
            return E_UNEXPECTED;
        }
        active.merging = true;
        active.commands = Commands::default();
    }
    let result = merge(state, menu, index, first, last, flags);
    let mut active = state.lock();
    active.merging = false;
    match result {
        Ok(commands) => {
            active.commands = commands;
            commands.span() as HRESULT
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn command_string(
    this: *mut Menu,
    offset: usize,
    flags: u32,
    _reserved: *mut u32,
    out: *mut u8,
    length: u32,
) -> HRESULT {
    let state = ComObj::inner(this);
    let commands = state.lock().commands;
    let validate = matches!(flags, 2 | 6); // GCS_VALIDATEA/W
    let Some(command) = u32::try_from(offset)
        .ok()
        .and_then(|id| commands.numeric(id))
    else {
        return if validate { S_FALSE } else { E_INVALIDARG };
    };
    if !validate && (out.is_null() || length == 0) {
        return E_INVALIDARG;
    }
    if !validate {
        // DFM packs the caller's maximum character count into a WORD.
        let bytes = length.min(0xffff) as usize * if flags & 4 == 0 { 1 } else { 2 };
        if inaccessible(out as usize, bytes, true).is_some() {
            return E_INVALIDARG;
        }
    }
    let message = match flags {
        0 => DFM_GETVERBA,
        1 => DFM_GETHELPTEXT,
        2 | 6 => DFM_VALIDATECMD,
        4 => DFM_GETVERBW,
        5 => DFM_GETHELPTEXTW,
        _ => return E_INVALIDARG,
    };
    if matches!(&state.callback, Some(Callback::Background(_))) {
        if validate {
            return S_OK;
        }
        let Some(verb) = VIEW_VERBS.get(command as usize) else {
            return E_INVALIDARG;
        };
        let text = if flags & 1 == 0 { verb.name } else { verb.help };
        if flags & 4 != 0 {
            write_wide_z(out.cast(), length as usize, text);
        } else {
            write_ansi_z(out, length as usize, text);
        }
        return S_OK;
    }
    if command >= 0 {
        let wp = if validate {
            command as usize
        } else {
            ((length.min(0xffff) as usize) << 16) | command as usize
        };
        let hr = state.notify(message, wp, if validate { 0 } else { out as usize });
        if hr == E_NOTIMPL {
            log::warn!("IContextMenu::GetCommandString callback cannot provide DFM message {message} for command {command}");
        }
        return hr;
    }
    if validate {
        return S_OK;
    }
    let text = match (command, flags & 1 != 0) {
        (DFM_CMD_MOVE, false) => "cut",
        (DFM_CMD_COPY, false) => "copy",
        (DFM_CMD_RENAME, false) => "rename",
        (DFM_CMD_RENAME, true) => "Rename the selected item.",
        (DFM_CMD_MOVE, true) => "Cut the selection and put it on the Clipboard.",
        (DFM_CMD_COPY, true) => "Copy the selection to the Clipboard.",
        _ => return E_INVALIDARG,
    };
    if flags & 4 != 0 {
        write_wide_z(out.cast(), length as usize, text);
    } else {
        write_ansi_z(out, length as usize, text);
    }
    S_OK
}

// Shared with the clipboard-independent tests. Pass the HGLOBAL by copy,
// so the data object cannot outlive borrowed stack storage or free a handle
// twice. Only OleSetClipboard publishes the resulting selection.
unsafe fn set_drop_effect(data: Interface, effect: u32) -> HRESULT {
    let format = RegisterClipboardFormatW(to_wide_z("Preferred DropEffect").as_ptr());
    if format == 0 || format > u16::MAX as u32 {
        return E_FAIL;
    }
    let handle = GlobalAlloc(2, 4); // GMEM_MOVEABLE
    if handle.is_null() {
        return E_OUTOFMEMORY;
    }
    let memory = GlobalLock(handle);
    if memory.is_null() {
        GlobalFree(handle);
        return E_OUTOFMEMORY;
    }
    memory.cast::<u32>().write_unaligned(effect);
    GlobalUnlock(handle);
    // FORMATETC {cf, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL}.
    let desc = [format as u64, 0, 0xffff_ffff_0000_0001, 1];
    let mut medium = [1u64, handle as u64, 0];
    let hr = com_call_slot(
        data,
        7,
        desc.as_ptr() as u64,
        medium.as_mut_ptr() as u64,
        FALSE as u64,
    );
    GlobalFree(handle);
    hr
}

#[repr(C)]
struct InvokeInfo {
    size: u32,
    mask: u32,
    arguments: usize,
    first: u32,
    end: u32,
    info: *const u8,
    site: Interface,
}

unsafe fn text_arg(raw: usize, wide: bool) -> Result<Vec<u16>, HRESULT> {
    if raw == 0 {
        return Ok(Vec::new());
    }
    if raw < 0x1_0000 || raw.checked_add(32768).is_none() {
        return Err(E_INVALIDARG);
    }
    let mut text = if wide {
        super::input_units(raw, 32768)?
    } else {
        let bytes = crate::kernel32::memory::read_terminated_bytes::<1>(raw, 32768)
            .map_err(|_| E_INVALIDARG)?;
        mb_to_wide(0, 0, &bytes).map_err(|_| E_INVALIDARG)?
    };
    if text.len() >= 32768 {
        return Err(E_INVALIDARG);
    }
    text.push(0);
    Ok(text)
}

unsafe fn resolve(
    state: &MenuState,
    commands: Commands,
    verb: usize,
    wide: bool,
) -> Result<i32, HRESULT> {
    if verb <= u16::MAX as usize {
        return commands.numeric(verb as u32).ok_or(E_INVALIDARG);
    }
    let name = text_arg(verb, wide)?;
    let canonical = String::from_utf16_lossy(&name[..name.len() - 1]);
    if matches!(&state.callback, Some(Callback::Background(_))) {
        return VIEW_VERBS
            .iter()
            .position(|v| canonical.eq_ignore_ascii_case(v.name))
            .map(|i| i as i32)
            .ok_or_else(|| {
                log::warn!("IContextMenu::InvokeCommand unsupported folder background verb");
                E_INVALIDARG
            });
    }
    if canonical.eq_ignore_ascii_case("rename") && commands.rename.is_some() {
        return Ok(DFM_CMD_RENAME);
    }
    if canonical.eq_ignore_ascii_case("cut") && state.attributes & SFGAO_CANMOVE != 0 {
        return Ok(DFM_CMD_MOVE);
    }
    if canonical.eq_ignore_ascii_case("copy") && state.attributes & SFGAO_CANCOPY != 0 {
        return Ok(DFM_CMD_COPY);
    }
    if state.callback.is_some() {
        let mut id = -1i32;
        let hr = state.notify(
            DFM_MAPCOMMANDNAME,
            name.as_ptr() as usize,
            &mut id as *mut _ as usize,
        );
        if hr == S_OK && id >= 0 && (id as u32) < commands.custom {
            return Ok(id);
        }
        if hr < 0 && hr != E_NOTIMPL {
            return Err(hr);
        }
    }
    // Never fall back to executing a verb through a host shell, or to a
    // destructive operation when a caller explicitly requests one.
    log::warn!("IContextMenu::InvokeCommand has no handler for the requested canonical verb");
    Err(E_INVALIDARG)
}

unsafe extern "win64" fn invoke(this: *mut Menu, info: *const u8) -> HRESULT {
    if info.is_null() || inaccessible(info as usize, 4, false).is_some() {
        return E_INVALIDARG;
    }
    let size = info.cast::<u32>().read_unaligned();
    if size < 56 || inaccessible(info as usize, size.min(104) as usize, false).is_some() {
        return E_INVALIDARG;
    }
    let mask = info.add(4).cast::<u32>().read_unaligned();
    let wide = size >= 104 && mask & CMIC_MASK_UNICODE != 0;
    let base = if wide { 64 } else { 16 };
    let verb = info.add(base).cast::<usize>().read_unaligned();
    let parameters = info.add(base + 8).cast::<usize>().read_unaligned();
    let state = ComObj::inner(this);
    let (commands, site) = {
        let active = state.lock();
        if active.merging {
            return E_UNEXPECTED;
        }
        (active.commands, active.site.clone())
    };
    let command = match resolve(state, commands, verb, wide) {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    if let Some(Callback::Background(view)) = &state.callback {
        let Some(verb) = VIEW_VERBS.get(command as usize) else {
            return E_INVALIDARG;
        };
        return view.invoke(verb.command);
    }
    if state.callback.is_some() {
        let args = match text_arg(parameters, wide) {
            Ok(text) => text,
            Err(hr) => return hr,
        };
        let arguments = if args.is_empty() {
            0
        } else {
            args.as_ptr() as usize
        };
        let mut extra = InvokeInfo {
            size: std::mem::size_of::<InvokeInfo>() as u32,
            mask,
            arguments,
            first: commands.first,
            end: commands.first + commands.span(),
            info,
            site: site.as_ref().map_or(null_mut(), |p| p.as_ptr()),
        };
        let hr = state.notify(
            DFM_INVOKECOMMANDEX,
            command as usize,
            &mut extra as *mut _ as usize,
        );
        let hr = if hr == E_NOTIMPL {
            state.notify(DFM_INVOKECOMMAND, command as usize, arguments)
        } else {
            hr
        };
        if hr != S_FALSE && hr != E_NOTIMPL {
            return hr;
        }
    }
    if command == DFM_CMD_RENAME {
        return state
            .rename
            .as_ref()
            .map_or(E_UNEXPECTED, |target| target.invoke());
    }
    let effect = match command {
        DFM_CMD_COPY => 1, // DROPEFFECT_COPY
        DFM_CMD_MOVE => 2, // DROPEFFECT_MOVE
        _ => {
            log::warn!("IContextMenu::InvokeCommand callback declined command {command}");
            return E_NOTIMPL;
        }
    };
    let Some(data) = &state.data else {
        return E_UNEXPECTED;
    };
    let hr = set_drop_effect(data.as_ptr(), effect);
    if hr != S_OK {
        return hr;
    }
    OleSetClipboard(data.as_ptr())
}

unsafe extern "win64" fn handle_message(
    this: *mut Menu,
    message: u32,
    wp: usize,
    lp: usize,
) -> HRESULT {
    handle_message2(this, message, wp, lp, null_mut())
}

unsafe extern "win64" fn handle_message2(
    this: *mut Menu,
    message: u32,
    wp: usize,
    lp: usize,
    out: *mut isize,
) -> HRESULT {
    if !out.is_null() {
        out.write_unaligned(0);
    }
    let event = match message {
        0x2b if lp != 0 => DFM_WM_DRAWITEM,
        0x2c if lp != 0 => DFM_WM_MEASUREITEM,
        0x2b | 0x2c => return E_INVALIDARG,
        0x117 => DFM_WM_INITMENUPOPUP,
        _ => {
            log::warn!("IContextMenu3::HandleMenuMsg2 unsupported message {message:#x}");
            return E_NOTIMPL;
        }
    };
    let hr = ComObj::inner(this).notify(event, wp, lp);
    if hr == E_NOTIMPL {
        log::warn!("IContextMenu3::HandleMenuMsg2 no callback for message {message:#x}");
    }
    if hr >= 0 && !out.is_null() && event != DFM_WM_INITMENUPOPUP {
        out.write_unaligned(1);
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::super::SHBindToParent;
    use super::*;
    use crate::com::{com_call_release, IID_IClassFactory};
    use crate::misc::ole32::ReleaseStgMedium;
    use crate::misc::shell32::{build_pidl_bytes_for_path, ILIsEqual};
    use crate::strings::read_wide_units_z;
    use crate::user32::misc::{CreatePopupMenu, DestroyMenu, GetMenuItemID};
    use std::ptr::null;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Legacy = unsafe extern "win64" fn(
        *const u8,
        HWND,
        u32,
        *const *const u8,
        Interface,
        usize,
        u32,
        *const usize,
        *mut Interface,
    ) -> HRESULT;
    type Modern = unsafe extern "win64" fn(*const u8, *const Guid, *mut Interface) -> HRESULT;

    unsafe fn selected() -> (Vec<u8>, ComPtr, *const u8) {
        let list = build_pidl_bytes_for_path(r"C:\Selection\Item.txt", false, 14, 0x20).unwrap();
        let mut parent = null_mut();
        let mut child = null();
        assert_eq!(
            SHBindToParent(
                list.as_ptr(),
                IID_FOLDER.to_bytes().as_ptr(),
                &mut parent,
                &mut child
            ),
            S_OK
        );
        (list, ComPtr::from_raw(parent).unwrap(), child)
    }

    unsafe fn call(menu: Interface, slot: usize, args: &[u64]) -> HRESULT {
        com_call_slot_raw(menu, slot, args).unwrap() as HRESULT
    }

    #[test]
    fn constructors_reject_unsupported_handlers_before_touching_outputs_or_menus() {
        unsafe {
            let create: Legacy = CDefFolderMenu_Create2;
            let modern: Modern = SHCreateDefaultContextMenu;
            assert_eq!(
                crate::lookup("shell32.dll", "CDefFolderMenu_Create2"),
                Some(create as *const ())
            );
            assert_eq!(
                crate::lookup_ordinal("shell32.dll", 701),
                Some(create as *const ())
            );
            assert_eq!(
                crate::lookup("shell32.dll", "SHCreateDefaultContextMenu"),
                Some(modern as *const ())
            );
            let key = 0usize;
            let (_list, folder, child) = selected();
            let mut output = 1usize as Interface;
            assert_eq!(modern(null(), &IID_MENU, &mut output), E_INVALIDARG);
            assert!(output.is_null());
            for (count, children, nkeys, keys, expected) in [
                (0, null(), 0, null(), E_NOINTERFACE),
                (1, null(), 0, null(), E_INVALIDARG),
                (u32::MAX, &child as *const _, 0, null(), E_OUTOFMEMORY),
                (1, &child, 1, null(), E_INVALIDARG),
                (1, &child, 1, &key as *const _, E_NOTIMPL),
            ] {
                output = folder.as_ptr();
                assert_eq!(
                    create(
                        null(),
                        null_mut(),
                        count,
                        children,
                        folder.as_ptr(),
                        0,
                        nkeys,
                        keys,
                        &mut output
                    ),
                    expected
                );
                assert!(output.is_null());
            }
            let mut desc = [0usize; 9];
            desc[3] = folder.as_ptr() as usize;
            desc[4] = 1;
            desc[5] = &child as *const _ as usize;
            desc[6] = folder.as_ptr() as usize;
            assert_eq!(
                modern(desc.as_ptr().cast(), &IID_MENU, &mut output),
                E_NOTIMPL
            );
            assert!(output.is_null());
            desc[6] = 0;
            assert_eq!(
                modern(desc.as_ptr().cast(), &IID_IClassFactory, &mut output),
                E_NOINTERFACE
            );
            assert!(output.is_null());
        }
    }

    #[test]
    fn selected_items_have_stable_verbs_and_owned_drop_effect_without_clipboard_publication() {
        unsafe {
            let (list, folder, child) = selected();
            let mut object: Interface = null_mut();
            assert_eq!(
                call(
                    folder.as_ptr(),
                    10,
                    &[
                        0,
                        1,
                        &child as *const _ as u64,
                        &IID_MENU3 as *const _ as u64,
                        0,
                        &mut object as *mut _ as u64
                    ]
                ),
                S_OK
            );
            let popup = CreatePopupMenu();
            assert_ne!(popup, 0);
            assert_eq!(call(object, 3, &[popup as u64, 0, 10, 3, 0]), E_INVALIDARG);
            assert_eq!(call(object, 3, &[popup as u64, 0, 10, 39, 1]), S_OK);
            assert_eq!(GetMenuItemCount(popup), 0);
            assert_eq!(call(object, 3, &[popup as u64, 0, 10, 39, 0]), 26);
            assert_eq!(GetMenuItemCount(popup), 2);
            assert_eq!((GetMenuItemID(popup, 0), GetMenuItemID(popup, 1)), (34, 35));
            let mut buf = [0xddu8; 12];
            let dest = buf.as_mut_ptr().add(1);
            assert_eq!(call(object, 5, &[24, 0, 0, dest as u64, 4]), S_OK);
            assert_eq!(&buf[1..5], b"cut\0");
            assert_eq!(call(object, 5, &[25, 4, 0, dest as u64, 5]), S_OK);
            assert_eq!(
                read_wide_units_z(dest.cast(), 5),
                "copy".encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!((buf[0], buf[11]), (0xdd, 0xdd));
            assert_eq!(call(object, 5, &[24, 6, 0, 0, 0]), S_OK);
            assert_eq!(call(object, 5, &[26, 2, 0, 0, 0]), S_FALSE);
            assert_eq!(call(object, 5, &[25, 0, 0, 0, 1]), E_INVALIDARG);
            let mut result = -1isize;
            for message in [0x117, 0x120] {
                assert_eq!(
                    call(
                        object,
                        7,
                        &[message, popup as u64, 0, &mut result as *mut _ as u64]
                    ),
                    E_NOTIMPL
                );
                assert_eq!(result, 0);
            }
            let mut info = [0usize; 7];
            assert_eq!(call(object, 4, &[info.as_ptr() as u64]), E_INVALIDARG);
            info[0] = 56;
            info[2] = 1;
            assert_eq!(call(object, 4, &[info.as_ptr() as u64]), E_INVALIDARG);
            info[2] = usize::MAX;
            assert_eq!(call(object, 4, &[info.as_ptr() as u64]), E_INVALIDARG);
            info[2] = c"delete".as_ptr() as usize;
            assert_eq!(call(object, 4, &[info.as_ptr() as u64]), E_INVALIDARG);
            assert_eq!(DestroyMenu(popup), TRUE);
            let state = ComObj::inner(object.cast::<Menu>());
            let data = state.data.as_ref().unwrap().as_ptr();
            for effect in [1u32, 2] {
                assert_eq!(set_drop_effect(data, effect), S_OK);
                let cf = RegisterClipboardFormatW(to_wide_z("Preferred DropEffect").as_ptr());
                let format = [cf as u64, 0, 0xffff_ffff_0000_0001, 1];
                let mut medium = [0u64; 3];
                assert_eq!(
                    call(
                        data,
                        3,
                        &[format.as_ptr() as u64, medium.as_mut_ptr() as u64]
                    ),
                    S_OK
                );
                assert_eq!(medium[0], 1);
                let h = medium[1] as HANDLE;
                let bytes = GlobalLock(h);
                assert!(!bytes.is_null());
                assert_eq!(bytes.cast::<u32>().read_unaligned(), effect);
                GlobalUnlock(h);
                ReleaseStgMedium(medium.as_mut_ptr().cast());
            }
            let mut roundtrip = null_mut();
            assert_eq!(SHGetIDListFromObject(data, &mut roundtrip), S_OK);
            assert_eq!(ILIsEqual(roundtrip, list.as_ptr()), TRUE);
            ILFree(roundtrip);
            assert_eq!(com_call_release(object), 0);
        }
    }

    struct Hook {
        parent: usize,
        calls: AtomicUsize,
        site_seen: AtomicUsize,
    }
    type Handler = ComObj<Hook>;

    unsafe extern "win64" fn callback(
        this: *mut Handler,
        parent: Interface,
        _owner: HWND,
        data: Interface,
        message: u32,
        wp: usize,
        lp: usize,
    ) -> HRESULT {
        let hook = ComObj::inner(this);
        if parent as usize != hook.parent || data.is_null() {
            return E_INVALIDARG;
        }
        match message {
            DFM_MERGECONTEXTMENU => {
                let info = &mut *(lp as *mut QueryInfo);
                if info.id_map != 0 || info.first > info.last {
                    return E_INVALIDARG;
                }
                if wp == 0x8000 {
                    info.first = info.last + 2;
                    return S_OK;
                }
                if InsertMenuW(
                    info.menu,
                    info.index,
                    MF_BYPOSITION,
                    info.first as usize,
                    to_wide_z("Guest action").as_ptr(),
                ) == FALSE
                {
                    return E_FAIL;
                }
                info.first += 1;
                S_OK
            }
            DFM_GETVERBW if wp as u16 == 0 => {
                write_wide_z(lp as *mut u16, wp >> 16, "guest");
                S_OK
            }
            DFM_VALIDATECMD if wp == 0 => S_OK,
            DFM_GETDEFSTATICID if wp == 0 && lp != 0 => {
                (lp as *mut i32).write_unaligned(0);
                S_OK
            }
            DFM_MAPCOMMANDNAME
                if read_wide_units_z(wp as *const u16, 8)
                    == "guest".encode_utf16().collect::<Vec<_>>() =>
            {
                (lp as *mut i32).write_unaligned(0);
                S_OK
            }
            DFM_INVOKECOMMANDEX if wp == 0 => {
                let extra = (lp as *const InvokeInfo).read_unaligned();
                if extra.size != 40 || extra.first != 100 || extra.info.is_null() {
                    return E_INVALIDARG;
                }
                hook.site_seen.store(extra.site as usize, Ordering::Relaxed);
                E_NOTIMPL // request the legacy argument string
            }
            DFM_INVOKECOMMAND if wp == 0 && lp != 0 => {
                if read_wide_units_z(lp as *const u16, 8)
                    != "arg".encode_utf16().collect::<Vec<_>>()
                {
                    return E_INVALIDARG;
                }
                hook.calls.fetch_add(1, Ordering::Relaxed);
                S_OK
            }
            DFM_WM_INITMENUPOPUP => S_OK,
            _ => E_NOTIMPL,
        }
    }

    #[test]
    fn object_callback_receives_selection_commands_site_and_utf16_arguments() {
        unsafe {
            let (_list, folder, child) = selected();
            static VT: OnceLock<[usize; 4]> = OnceLock::new();
            let vt = register_vtable_once(&VT, || {
                [
                    0,
                    com_add_ref::<Hook> as *const () as usize,
                    com_release::<Hook> as *const () as usize,
                    callback as *const () as usize,
                ]
            });
            let handler = ComObj::new(
                vt,
                Hook {
                    parent: folder.as_ptr() as usize,
                    calls: 0.into(),
                    site_seen: 0.into(),
                },
            );
            let mut descriptor = [0u8; 74];
            let p = descriptor.as_mut_ptr().add(1).cast::<usize>();
            p.add(1).write_unaligned(handler as usize);
            p.add(3).write_unaligned(folder.as_ptr() as usize);
            p.add(4).write_unaligned(1);
            p.add(5).write_unaligned(&child as *const _ as usize);
            let mut menu = null_mut();
            assert_eq!(
                SHCreateDefaultContextMenu(p.cast(), &IID_MENU2, &mut menu),
                S_OK
            );
            assert_eq!(ComObj::ref_count(handler), 2);
            let mut site = null_mut();
            let mut identity: Interface = null_mut();
            assert_eq!(com_call_qi(menu, &IID_SITE, &mut site), S_OK);
            assert_eq!(com_call_qi(site, &IID_IUnknown, &mut identity), S_OK);
            assert_eq!(identity, menu);
            com_call_release(identity);
            assert_eq!(
                call(
                    site,
                    4,
                    &[
                        &IID_FOLDER as *const _ as u64,
                        &mut identity as *mut _ as u64
                    ]
                ),
                E_FAIL
            );
            assert!(identity.is_null());
            assert_eq!(call(site, 3, &[folder.as_ptr() as u64]), S_OK);
            assert_eq!(
                call(
                    site,
                    4,
                    &[
                        &IID_FOLDER as *const _ as u64,
                        &mut identity as *mut _ as u64
                    ]
                ),
                S_OK
            );
            assert_eq!(identity, folder.as_ptr());
            com_call_release(identity);

            let popup = CreatePopupMenu();
            assert_eq!(
                call(menu, 3, &[popup as u64, 0, 100, 102, 0x8000]),
                E_INVALIDARG
            );
            assert_eq!(GetMenuItemCount(popup), 0);
            assert_eq!(call(menu, 3, &[popup as u64, 0, 100, 102, 0]), 3);
            assert_eq!(GetMenuItemCount(popup), 3);
            assert_eq!(GetMenuItemID(popup, 0), 100);
            assert_eq!(crate::user32::misc::GetMenuDefaultItem(popup, 0, 0), 100);
            let without_default = CreatePopupMenu();
            assert_eq!(
                call(
                    menu,
                    3,
                    &[without_default as u64, 0, 100, 102, CMF_NODEFAULT as u64]
                ),
                3
            );
            assert_eq!(
                crate::user32::misc::GetMenuDefaultItem(without_default, 0, 0),
                u32::MAX
            );
            assert_eq!(DestroyMenu(without_default), TRUE);
            assert_eq!(call(menu, 6, &[0x117, popup as u64, 0]), S_OK);
            let mut buf = [0u16; 6];
            assert_eq!(call(menu, 5, &[0, 4, 0, buf.as_mut_ptr() as u64, 6]), S_OK);
            assert_eq!(buf.as_slice(), to_wide_z("guest"));
            assert_eq!(call(menu, 5, &[0, 6, 0, 0, 0]), S_OK);
            assert_eq!(
                call(menu, 5, &[0, 5, 0, buf.as_mut_ptr() as u64, 6]),
                E_NOTIMPL
            );

            let mut info = [0usize; 13];
            info[0] = 56;
            assert_eq!(call(menu, 4, &[info.as_ptr() as u64]), E_NOTIMPL);
            info[3] = c"arg".as_ptr() as usize;
            assert_eq!(call(menu, 4, &[info.as_ptr() as u64]), S_OK);
            info[0] = 104 | ((CMIC_MASK_UNICODE as usize) << 32);
            info[8] = buf.as_ptr() as usize;
            let args = to_wide_z("arg");
            info[9] = args.as_ptr() as usize;
            assert_eq!(call(menu, 4, &[info.as_ptr() as u64]), S_OK);
            let event = ComObj::inner(handler);
            assert_eq!(event.calls.load(Ordering::Relaxed), 2);
            assert_eq!(
                event.site_seen.load(Ordering::Relaxed),
                folder.as_ptr() as usize
            );
            assert_eq!(DestroyMenu(popup), TRUE);
            assert_eq!(call(site, 3, &[0]), S_OK);
            com_call_release(site);
            assert_eq!(com_call_release(menu), 0);
            assert_eq!(ComObj::release(handler), 0);
        }
    }
}
