//! Guest file search and the Classic Start Menu IContextMenu. The public
//! signatures are from Wine 12.0-rc2 dlls/shell32/{shellord,shlmenu}.c.
//! Keep searches scoped to existing, mounted guest folders. This view has
//! no indexer or saved-search file parser.
use super::wine_browse;
use super::wine_dialog::{
    self as ui, enable, get_text, read_text, set_text, Handler, Layout, IDCANCEL, IDOK,
};
use super::wine_inspect::FileInfo;
use super::wine_paths::{readable, writable};
use super::{
    decode_pidl_bytes_to_path, hresult_from_win32, read_pidl_bytes, SHObjectProperties,
    MAX_PATH_CHARS,
};
use crate::com::{com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj, Guid};
use crate::kernel32::file;
use crate::strings::{to_wide_z, write_ansi_z, write_wide_z};
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use crate::user32::{dialog, misc, wm, LPARAM, WPARAM};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::OnceLock;

const DIRECTORY: i32 = 100;
const MASK: i32 = 101;
const STATUS: i32 = 102;
const PREV: i32 = 103;
const NEXT: i32 = 104;
const ITEM: i32 = 110;
const PAGE: usize = 6;
const MAX_ENTRIES: usize = 4096;
const MAX_DIRS: usize = 256;
const MAX_RESULTS: usize = 512;

#[derive(Default)]
struct Results {
    paths: Vec<String>,
    limited: bool,
}

unsafe fn search(dir: &str, mask: &str) -> Result<Results, DWORD> {
    if mask.is_empty()
        || mask.contains(['\\', '/', ':', '"', '<', '>', '|'])
        || mask.chars().any(|c| c < ' ')
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    let folder = FileInfo::read(dir)?;
    if !folder.is_dir() {
        return Err(267); // ERROR_DIRECTORY
    }
    let mut out = Results::default();
    let mut queue = std::collections::VecDeque::from([folder.name]);
    let mut files = 0;
    let mut dirs = 0;
    while let Some(dir) = queue.pop_front() {
        if dirs >= MAX_DIRS || files >= MAX_ENTRIES {
            out.limited = true;
            break;
        }
        dirs += 1;
        // A directory could have changed since enqueuing. Recheck it
        // before passing the wildcard on to the virtual filesystem.
        if !FileInfo::read(&dir).is_ok_and(|d| d.is_dir()) {
            continue;
        }
        for (leaf, full) in wine_browse::list(Some(&dir), true) {
            if files >= MAX_ENTRIES || out.paths.len() >= MAX_RESULTS {
                out.limited = true;
                break;
            }
            files += 1;
            let Ok(entry) = FileInfo::read(&full) else {
                continue;
            };
            if file::wildcard_match(mask, &leaf) {
                out.paths.push(full);
            }
            if entry.is_dir() {
                queue.push_back(entry.name);
            }
        }
        if out.limited {
            break;
        }
    }
    out.limited |= files >= MAX_ENTRIES;
    Ok(out)
}

#[derive(Default)]
struct Search {
    results: RefCell<Results>,
    start: Cell<usize>,
    busy: Cell<bool>,
    shown: Cell<bool>,
}

impl Search {
    unsafe fn page(&self, hwnd: HWND, start: usize) {
        let n = self.results.borrow().paths.len();
        let start = start.min(n.saturating_sub(1) / PAGE * PAGE);
        self.start.set(start);
        enable(hwnd, PREV, start > 0);
        enable(hwnd, NEXT, start + PAGE < n);
        for i in 0..PAGE {
            let item = self.results.borrow().paths.get(start + i).cloned();
            enable(hwnd, ITEM + i as i32, item.is_some());
            set_text(
                hwnd,
                ITEM + i as i32,
                &item.unwrap_or_default().replace('&', "&&"),
            );
        }
    }

    unsafe fn run(&self, hwnd: HWND) {
        let folder = get_text(hwnd, DIRECTORY, MAX_PATH_CHARS).unwrap_or_default();
        let mask = get_text(hwnd, MASK, MAX_PATH_CHARS).unwrap_or_default();
        let (results, text) = match search(&folder, &mask) {
            Ok(result) => {
                let n = result.paths.len();
                let text = if result.limited {
                    format!("{n} results. Search limit reached. Try a narrower folder.")
                } else {
                    format!("{n} results. Choose a result to see its properties.")
                };
                (result, text)
            }
            Err(_) => (
                Results::default(),
                "Enter an existing local folder and a file name or wildcard.".to_owned(),
            ),
        };
        self.results.replace(results);
        self.page(hwnd, 0);
        set_text(hwnd, STATUS, &text);
    }
}

impl Handler for Search {
    unsafe fn message(&self, hwnd: HWND, msg: UINT, wp: WPARAM, _lp: LPARAM) -> bool {
        if msg == wm::INITDIALOG {
            self.shown.set(true);
            self.page(hwnd, 0);
            return true;
        }
        if msg == wm::CLOSE || (msg == wm::COMMAND && wp == IDCANCEL as usize) {
            dialog::EndDialog(hwnd, IDCANCEL as isize);
            return true;
        }
        if msg != wm::COMMAND || wp >> 16 != 0 || self.busy.replace(true) {
            return false;
        }
        match wp as i32 {
            IDOK => self.run(hwnd),
            PREV => self.page(hwnd, self.start.get().saturating_sub(PAGE)),
            NEXT => self.page(hwnd, self.start.get() + PAGE),
            id if (ITEM..ITEM + PAGE as i32).contains(&id) => {
                let index = self.start.get() + (id - ITEM) as usize;
                let name = self.results.borrow().paths.get(index).cloned();
                if let Some(name) = name {
                    SHObjectProperties(hwnd, 2, to_wide_z(&name).as_ptr(), null());
                }
            }
            _ => {
                self.busy.set(false);
                return false;
            }
        };
        self.busy.set(false);
        true
    }
}

unsafe fn open(owner: HWND, dir: &str) -> BOOL {
    let mut layout = Layout::new("Find Files", 328, 236);
    layout.label(90, [10, 11, 46, 15], "Folder");
    layout.edit(DIRECTORY, [58, 8, 260, 17], dir);
    layout.label(91, [10, 33, 46, 15], "Name");
    layout.edit(MASK, [58, 30, 188, 17], "*");
    layout.button(IDOK, [250, 30, 68, 17], "Find");
    layout.label(
        STATUS,
        [10, 50, 308, 20],
        "Search this folder and its subfolders.",
    );
    for i in 0..PAGE as i32 {
        layout.button(ITEM + i, [10, 73 + 21 * i as u16, 308, 18], "");
    }
    layout.button(PREV, [10, 208, 64, 18], "&Previous");
    layout.button(NEXT, [78, 208, 64, 18], "&Next");
    layout.button(IDCANCEL, [250, 208, 68, 18], "Close");
    let state = Rc::new(Search::default());
    let result = ui::run(owner, layout, state.clone(), false);
    (result >= 0 && state.shown.get()) as BOOL
}

pub unsafe extern "win64" fn SHFindFiles(folder: *const u8, saved: *const u8) -> BOOL {
    if !saved.is_null() {
        set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let dir = if folder.is_null() {
        crate::path::cwd()
    } else {
        let Some(pidl) = read_pidl_bytes(folder) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        if pidl == [0, 0] {
            super::wine_legacy::current_folder(0x10).unwrap_or_else(crate::path::cwd)
        } else {
            let Some(name) = decode_pidl_bytes_to_path(&pidl) else {
                set_last_error(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            };
            match FileInfo::read(&name) {
                Ok(info) if info.is_dir() => info.name,
                _ => {
                    set_last_error(err::ERROR_PATH_NOT_FOUND);
                    return FALSE;
                }
            }
        }
    };
    open(NULL, &dir)
}

const IID_MENU: Guid = guid("000214e4-0000-0000-c000-000000000046");

// shell32 #91, Windows.Storage!SHFindComputer RVA 567e30. The legacy
// PIDLs are ignored. The guest ShellSearchExt owns the command and UI.
pub unsafe extern "win64" fn SHFindComputer(_folder: *const u8, _saved: *const u8) -> BOOL {
    use crate::heap::ProcessView;
    use crate::misc::{combase::interface::method, ole32::CoCreateInstance};
    const SEARCH_EXT: Guid = guid("169a0691-8df9-11d1-a1c4-00c04fd75d13");
    const PARAMETERS: &[u8] = b"{996E1EB1-B524-11d1-9120-00A0C98BA67D}\0";
    const SIZE: usize = 56;
    thread_local! { static DEPTH: Cell<u8> = const { Cell::new(0) }; }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            DEPTH.set(DEPTH.get() - 1);
        }
    }
    if DEPTH.get() >= 8 {
        return FALSE;
    }
    DEPTH.set(DEPTH.get() + 1);
    let _reset = Reset;
    let Some(args) = ProcessView::new(40) else { return FALSE };
    let Some(command) = ProcessView::new(SIZE + PARAMETERS.len()) else { return FALSE };
    let clsid = args.as_ptr().cast::<u8>();
    let iid = clsid.add(16);
    let out = clsid.add(32).cast::<*mut c_void>();
    clsid.cast::<Guid>().write_unaligned(SEARCH_EXT);
    iid.cast::<Guid>().write_unaligned(IID_MENU);
    if CoCreateInstance(clsid, null_mut(), 1, iid, out) < 0 || !readable(out, 1) {
        return FALSE;
    }
    let menu = out.read_unaligned();
    if method(menu, 2).is_err() {
        return FALSE;
    }
    let result = if let Ok(invoke) = method(menu, 4) {
        let info = command.as_ptr().cast::<u8>();
        let params = info.add(SIZE);
        // Zero-filled CMINVOKECOMMANDINFOA with MAKEINTRESOURCEA(0).
        info.cast::<u32>().write_unaligned(SIZE as u32);
        std::ptr::copy_nonoverlapping(PARAMETERS.as_ptr(), params, PARAMETERS.len());
        info.add(24).cast::<*mut u8>().write_unaligned(params);
        info.add(40).cast::<i32>().write_unaligned(1);
        crate::call_guest8(invoke, menu as u64, info as u64, 0, 0, 0, 0, 0, 0) as HRESULT
    } else {
        E_NOINTERFACE
    };
    if let Ok(release) = method(menu, 2) {
        crate::call_guest8(release, menu as u64, 0, 0, 0, 0, 0, 0, 0);
    }
    (result >= 0) as BOOL
}
struct Owner(usize);
type Menu = ComObj<Owner>;

unsafe extern "win64" fn query(
    this: *mut Menu,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out, 1) || !readable(iid, 1) {
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID_MENU])
}

unsafe extern "win64" fn merge(
    _this: *mut Menu,
    menu: usize,
    index: u32,
    first: u32,
    last: u32,
    flags: u32,
) -> HRESULT {
    let count = misc::GetMenuItemCount(menu);
    if count < 0 || index > count as u32 || first > last || first > 0xffff {
        return E_INVALIDARG;
    }
    if flags & (1 | 8) != 0 {
        // CMF_DEFAULTONLY or CMF_NOVERBS
        return S_OK;
    }
    if (0..count).any(|i| misc::GetMenuItemID(menu, i) == first) {
        return E_INVALIDARG;
    }
    if misc::InsertMenuW(
        menu,
        index,
        0x400,
        first as usize,
        to_wide_z("&Files or Folders...").as_ptr(),
    ) == FALSE
    {
        return E_FAIL;
    }
    1 // successful HRESULT with one command ID consumed
}

unsafe extern "win64" fn verb(
    _this: *mut Menu,
    id: usize,
    flags: u32,
    _reserved: *mut u32,
    out: *mut u8,
    capacity: u32,
) -> HRESULT {
    if matches!(flags, 2 | 6) {
        return if id == 0 { S_OK } else { S_FALSE };
    }
    if id != 0 || !matches!(flags, 0 | 1 | 4 | 5) || capacity == 0 {
        return E_INVALIDARG;
    }
    let wide = flags & 4 != 0;
    let text = if flags & 1 != 0 {
        "Find files and folders."
    } else {
        "find"
    };
    let cap = capacity as usize;
    if !writable(out, cap.min(text.len() + 1) * if wide { 2 } else { 1 }) {
        return E_POINTER;
    }
    if wide {
        write_wide_z(out.cast(), cap, text);
    } else {
        write_ansi_z(out, cap, text);
    }
    S_OK
}

unsafe extern "win64" fn invoke(this: *mut Menu, info: *const u8) -> HRESULT {
    if !readable(info, 4) {
        return E_INVALIDARG;
    }
    let size = info.cast::<u32>().read_unaligned() as usize;
    if size < 56 || !readable(info, size.min(104)) {
        return E_INVALIDARG;
    }
    let mask = info.add(4).cast::<u32>().read_unaligned();
    let wide = size >= 104 && mask & 0x4000 != 0;
    let v = info
        .add(if wide { 64 } else { 16 })
        .cast::<usize>()
        .read_unaligned();
    if v != 0
        && (v <= 0xffff
            || !read_text(v as *const u8, wide, 32).is_ok_and(|s| s.eq_ignore_ascii_case("find")))
    {
        return E_INVALIDARG;
    }
    let mut owner = info.add(8).cast::<HWND>().read_unaligned();
    if owner.is_null() {
        owner = ComObj::inner(this).0 as HWND;
    }
    if open(owner, &crate::path::cwd()) != FALSE {
        S_OK
    } else {
        let e = last_error();
        if e == 0 {
            E_FAIL
        } else {
            hresult_from_win32(e)
        }
    }
}

pub unsafe extern "win64" fn SHFind_InitMenuPopup(
    menu: usize,
    owner: HWND,
    first: DWORD,
    last: DWORD,
) -> *mut c_void {
    if !ui::valid_owner(owner) {
        return null_mut();
    }
    let count = misc::GetMenuItemCount(menu);
    if count < 0 || merge(null_mut(), menu, count as u32, first, last, 0) != 1 {
        return null_mut();
    }
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    let table = register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Owner> as *const () as usize,
            com_release::<Owner> as *const () as usize,
            merge as *const () as usize,
            invoke as *const () as usize,
            verb as *const () as usize,
        ]
    });
    ComObj::new(table, Owner(owner as usize)).cast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw};
    #[test]
    fn computer_search_requires_a_guest_search_extension() {
        unsafe {
            assert_eq!(SHFindComputer(null(), null()), FALSE);
        }
    }
    #[test]
    fn search_menu_inserts_a_valid_context_command_and_preserves_collisions() {
        let _lock = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let menu = misc::CreatePopupMenu();
            assert!(SHFind_InitMenuPopup(menu, NULL, 0x226, 0x209).is_null());
            let object = SHFind_InitMenuPopup(menu, NULL, 0x209, 0x226);
            assert!(!object.is_null());
            assert_eq!(misc::GetMenuItemCount(menu), 1);
            assert_eq!(misc::GetMenuItemID(menu, 0), 0x209);
            assert!(SHFind_InitMenuPopup(menu, NULL, 0x209, 0x226).is_null());
            let mut name = [0xabu8; 12];
            let args = [0, 4, 0, name.as_mut_ptr().add(1) as u64, 5];
            assert_eq!(com_call_slot_raw(object, 5, &args), Some(0));
            assert_eq!(name[0], 0xab);
            assert_eq!(name[11], 0xab);
            assert_eq!(&name[1..11], b"f\0i\0n\0d\0\0\0");
            assert_eq!(com_call_slot_raw(object, 5, &[1, 6, 0, 0, 0]), Some(1));
            com_call_release(object);
            assert_eq!(misc::DestroyMenu(menu), TRUE);
        }
    }
    #[test]
    fn recursive_search_honors_mount_bounds_and_wildcards() {
        use std::fs;
        let mount = ui::testing::Mount::new();
        fs::create_dir(mount.root.join("sub")).unwrap();
        fs::write(mount.root.join("sub/Note.txt"), "file").unwrap();
        fs::write(mount.root.join("other.bin"), "file").unwrap();
        std::os::unix::fs::symlink(&mount.root, mount.root.join("loop")).unwrap();
        unsafe {
            let result = search(r"Q:\TestShell", "*.txt").unwrap();
            assert!(!result.limited);
            assert_eq!(result.paths, [r"Q:\TestShell\sub\Note.txt"]);
            assert!(search(r"Q:\TestShell", r"..\*.txt").is_err());
            assert_eq!(SHFindFiles(null(), [0u8; 2].as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }
}
