//! Single-selection Open and Save As dialogs on the guest VFS. Adapted
//! from Wine 12.0-rc2 dlls/comdlg32/filedlg31.c (Copyright 1994 Martin
//! Ayotte, 1996 Albrecht Kleine), filedlg.c (Copyright 1999 Francois
//! Boisvert, 1999, 2000 Juergen Schmied), and comdlg32.rc (Copyright 1999
//! Bertho Stultiens, 1999 Klaas van Gend). The SHELL32 browse conversion
//! follows dlls/shell32/shellord.c (Copyright 1997 Marcus Meissner,
//! 1998 Jürgen Schmied) and include/shlobj.h.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Microsoft Learn: OPENFILENAME, OFNHookProcOldStyle and FILEOKSTRING.
//! The caller opens or saves the selected file after the dialog returns.
//! This code never opens an output stream or uses a host file picker.

use crate::misc::shell32::{accessible, checked_units};
use crate::misc::shlwapi::wine_complete::{
    guest_children, guest_drives, guest_node, local_drive, valid_component, GuestNode,
};
use crate::path;
use crate::strings::to_wide_z;
use crate::types::*;
use crate::user32::{
    self, dialog, message::SendMessageW, misc::RegisterWindowMessageW, window, wm, ws, LPARAM,
    LRESULT, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};
use std::rc::Rc;

const CDERR_DIALOGFAILURE: u32 = 0xffff;
const CDERR_STRUCTSIZE: u32 = 1;
const CDERR_INITIALIZATION: u32 = 2;
const CDERR_NOHOOK: u32 = 11;
const CDERR_REGISTERMSGFAIL: u32 = 12;
const FNERR_INVALIDFILENAME: u32 = 0x3002;
const FNERR_BUFFERTOOSMALL: u32 = 0x3003;

const OFN_READONLY: u32 = 1;
const OFN_OVERWRITEPROMPT: u32 = 2;
const OFN_HIDEREADONLY: u32 = 4;
const OFN_NOCHANGEDIR: u32 = 8;
const OFN_SHOWHELP: u32 = 0x10;
const OFN_ENABLEHOOK: u32 = 0x20;
const OFN_EXTENSIONDIFFERENT: u32 = 0x400;
const OFN_PATHMUSTEXIST: u32 = 0x800;
const OFN_FILEMUSTEXIST: u32 = 0x1000;
const OFN_CREATEPROMPT: u32 = 0x2000;
const OFN_NOREADONLYRETURN: u32 = 0x8000;
const OFN_NOTESTFILECREATE: u32 = 0x10000;
const OFN_NONETWORKBUTTON: u32 = 0x20000;
const OFN_EXPLORER: u32 = 0x80000;
const OFN_NODEREFERENCELINKS: u32 = 0x100000;
const OFN_LONGNAMES: u32 = 0x200000;
const OFN_DONTADDTORECENT: u32 = 0x02000000;
const SUPPORTED: u32 = OFN_READONLY
    | OFN_OVERWRITEPROMPT
    | OFN_HIDEREADONLY
    | OFN_NOCHANGEDIR
    | OFN_SHOWHELP
    | OFN_ENABLEHOOK
    | OFN_EXTENSIONDIFFERENT
    | OFN_PATHMUSTEXIST
    | OFN_FILEMUSTEXIST
    | OFN_CREATEPROMPT
    | OFN_NOREADONLYRETURN
    | OFN_NOTESTFILECREATE
    | OFN_NONETWORKBUTTON
    | OFN_EXPLORER
    | OFN_NODEREFERENCELINKS
    | OFN_LONGNAMES
    | OFN_DONTADDTORECENT;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const HELP: i32 = 0x040e;
const CHX1: i32 = 0x0410;
const STC1: i32 = 0x0440;
const STATUS: i32 = 0x0444;
const FILES: i32 = 0x0460;
const FOLDERS: i32 = 0x0461;
const FILTER: i32 = 0x0470;
const DRIVE: i32 = 0x0471;
const EDT1: i32 = 0x0480;
const LB_ADDSTRING: u32 = 0x180;
const LB_RESETCONTENT: u32 = 0x184;
const LB_GETCURSEL: u32 = 0x188;
const CB_ADDSTRING: u32 = 0x143;
const CB_GETCURSEL: u32 = 0x147;
const CB_SETCURSEL: u32 = 0x14e;
const PATH_LIMIT: usize = 32768;

// OPENFILENAME_SIZE_VERSION_400 stops immediately after lpTemplateName.
// The modern 152-byte layout adds a reserved pointer and two DWORDs.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FileName {
    size: u32,
    owner: HWND,
    instance: HINSTANCE,
    filter: *const u8,
    custom_filter: *mut u8,
    custom_capacity: u32,
    index: u32,
    file: *mut u8,
    capacity: u32,
    file_title: *mut u8,
    title_capacity: u32,
    initial: *const u8,
    caption: *const u8,
    flags: u32,
    offset: u16,
    extension: u16,
    default_extension: *const u8,
    custom: LPARAM,
    hook: usize,
    template: *const u8,
}

const _: () = assert!(size_of::<FileName>() == 136);

#[repr(C)]
#[derive(Default)]
struct ModernFileName {
    header: FileName,
    reserved: *mut u8,
    reserved_flags: u32,
    flags_ex: u32,
}

const _: () = assert!(size_of::<ModernFileName>() == 152);

type Outcome<T> = Result<T, u32>;

// Return the number of original TCHARs consumed, including the NUL.
// The process ACP in this runtime is UTF-8. A filter is a MULTI_SZ of
// description/pattern pairs, so byte offsets and WCHAR offsets differ.
unsafe fn read_text(ptr: *const u8, wide: bool, limit: usize) -> Outcome<(String, usize)> {
    let limit = limit.min(PATH_LIMIT);
    let (text, n) = if wide {
        let units = checked_units(ptr.cast::<u16>(), limit).map_err(|_| FNERR_INVALIDFILENAME)?;
        (
            String::from_utf16(&units).map_err(|_| FNERR_INVALIDFILENAME)?,
            units.len(),
        )
    } else {
        let bytes = checked_units(ptr, limit).map_err(|_| FNERR_INVALIDFILENAME)?;
        let n = bytes.len();
        (
            String::from_utf8(bytes).map_err(|_| FNERR_INVALIDFILENAME)?,
            n,
        )
    };
    if n >= limit {
        return Err(FNERR_INVALIDFILENAME);
    }
    Ok((text, n + 1))
}

unsafe fn optional_text(ptr: *const u8, wide: bool) -> Outcome<Option<String>> {
    if ptr.is_null() {
        Ok(None)
    } else {
        read_text(ptr, wide, PATH_LIMIT).map(|(text, _)| Some(text))
    }
}

struct Filter {
    label: String,
    patterns: String,
}

impl Filter {
    fn matches(&self, name: &str) -> bool {
        self.patterns.split(';').any(|part| {
            let pattern = part.trim();
            !pattern.is_empty() && crate::kernel32::file::wildcard_match(pattern, name)
        })
    }

    fn extension<'a>(&'a self, default: &'a str) -> &'a str {
        self.patterns
            .split(';')
            .next()
            .and_then(|pat| pat.trim().split_once('.'))
            .map(|(_, ext)| ext)
            .filter(|ext| !ext.is_empty() && valid_component(ext))
            .unwrap_or(default)
    }
}

unsafe fn read_filters(raw: *const u8, wide: bool) -> Outcome<Vec<Filter>> {
    let mut result = Vec::new();
    if !raw.is_null() {
        // Interior pointers to successive strings need the bound of the
        // original MULTI_SZ allocation. A mapped page can outlive a block.
        let width = if wide { 2 } else { 1 };
        if !accessible(raw, width, false) {
            return Err(FNERR_INVALIDFILENAME);
        }
        let limit = crate::heap::size(raw.cast_mut().cast())
            .map_or(PATH_LIMIT, |bytes| PATH_LIMIT.min(bytes / width));
        let mut used = 0usize;
        let mut next = || {
            let at = raw.wrapping_add(used * width);
            let (value, consumed) = read_text(at, wide, limit - used)?;
            used += consumed;
            Ok::<_, u32>(value)
        };
        loop {
            let label = next()?;
            if label.is_empty() {
                break;
            }
            let patterns = next()?;
            // A mask describes a single file name, never a path. The
            // shared DOS matcher handles repeated stars without recursion.
            if patterns.is_empty()
                || patterns
                    .split(';')
                    .any(|p| p.encode_utf16().count() > 256 || p.contains(['\\', '/', ':']))
            {
                return Err(FNERR_INVALIDFILENAME);
            }
            result.push(Filter { label, patterns });
        }
    }
    if result.is_empty() {
        result.push(Filter {
            label: "All files (*.*)".into(),
            patterns: "*.*".into(),
        });
    }
    Ok(result)
}

// Only resolve local guest names. Never treat a rooted native path,
// shell namespace, environment expansion or NT device as a relative leaf.
fn qualify(base: &str, name: &str) -> Option<String> {
    let name = name.replace('/', "\\");
    if name.starts_with('\\') || name.contains('%') {
        return None;
    }
    let absolute = if local_drive(&name) {
        name
    } else if local_drive(base) && !name.contains(':') {
        format!(r"{}\{}", base.trim_end_matches('\\'), name)
    } else {
        return None;
    };
    if absolute[3..].contains(':') || absolute.encode_utf16().count() >= PATH_LIMIT {
        return None;
    }
    Some(path::normalize(&absolute))
}

fn split_path(absolute: &str) -> Option<(String, &str)> {
    let (dir, leaf) = absolute.rsplit_once('\\')?;
    Some((
        if dir.len() == 2 {
            format!(r"{dir}\")
        } else {
            dir.to_owned()
        },
        leaf,
    ))
}

struct Folder {
    directory: String,
    files: Vec<String>,
    folders: Vec<String>,
}

impl Folder {
    fn scan(directory: String, filter: &Filter) -> Option<Self> {
        let mut files = Vec::new();
        let mut folders = Vec::new();
        if !guest_children(&directory, |name, dir| {
            if dir {
                folders.push(name.to_owned());
            } else if filter.matches(name) {
                files.push(name.to_owned());
            }
        }) {
            return None;
        }
        files.sort_by_cached_key(|s| s.to_lowercase());
        folders.sort_by_cached_key(|s| s.to_lowercase());
        if directory.len() > 3 {
            folders.insert(0, "..".into());
        }
        Some(Self {
            directory,
            files,
            folders,
        })
    }
}

struct Request {
    original: *mut FileName,
    args: FileName,
    wide: bool,
    save: bool,
    caption: String,
    initial_name: String,
    default: Option<String>,
    filters: Vec<Filter>,
    drives: Vec<String>,
    file_ok: u32,
    selection: u32,
    help: u32,
}

fn output_size(ptr: *const u8, count: u32, wide: bool) -> Outcome<usize> {
    let bytes = (count as usize)
        .checked_mul(if wide { 2 } else { 1 })
        .ok_or(CDERR_INITIALIZATION)?;
    if count > i32::MAX as u32 || !accessible(ptr, bytes, true) {
        return Err(CDERR_INITIALIZATION);
    }
    Ok(bytes)
}

fn overlap(a: *const u8, alen: usize, b: *const u8, blen: usize) -> bool {
    alen != 0
        && blen != 0
        && (a as usize) < (b as usize).saturating_add(blen)
        && (b as usize) < (a as usize).saturating_add(alen)
}

fn check_outputs(original: *mut FileName, args: &FileName, wide: bool) -> Outcome<()> {
    let size = args.size as usize;
    if !accessible(original.cast::<u8>(), size, true) || args.file.is_null() || args.capacity == 0 {
        return Err(CDERR_INITIALIZATION);
    }
    let bytes = output_size(args.file, args.capacity, wide)?;
    if overlap(original.cast(), size, args.file, bytes) {
        return Err(CDERR_INITIALIZATION);
    }
    if !args.file_title.is_null() && args.title_capacity != 0 {
        let title = output_size(args.file_title, args.title_capacity, wide)?;
        if overlap(original.cast(), size, args.file_title, title)
            || overlap(args.file, bytes, args.file_title, title)
        {
            return Err(CDERR_INITIALIZATION);
        }
    }
    Ok(())
}

impl Request {
    unsafe fn read(
        original: *mut FileName,
        wide: bool,
        save: bool,
        proc: usize,
    ) -> Outcome<(Self, Folder, usize)> {
        if original.is_null() {
            return Err(CDERR_DIALOGFAILURE);
        }
        if !accessible(original.cast::<u32>(), 1, false) {
            return Err(CDERR_INITIALIZATION);
        }
        let size = original.cast::<u32>().read_unaligned();
        if !matches!(size, 136 | 152) {
            return Err(CDERR_STRUCTSIZE);
        }
        if !accessible(original.cast::<u8>(), size as usize, false) {
            return Err(CDERR_INITIALIZATION);
        }
        let mut args = original.read_unaligned();
        let flags_ex = if size == 152 {
            original
                .cast::<u8>()
                .add(148)
                .cast::<u32>()
                .read_unaligned()
        } else {
            0
        };
        if !args.owner.is_null() && window::IsWindow(args.owner) == FALSE {
            return Err(CDERR_DIALOGFAILURE);
        }
        if args.flags & OFN_ENABLEHOOK != 0 {
            if args.hook == 0
                || args.hook == proc
                || !dialog::valid_dialog_proc(args.hook)
                || !user32::misc::can_invoke_guest_hooks_on_this_thread()
            {
                return Err(CDERR_NOHOOK);
            }
        } else {
            args.hook = 0;
        }
        if args.flags & !SUPPORTED != 0
            || flags_ex & !1 != 0
            || !args.custom_filter.is_null()
            || (args.flags & OFN_EXPLORER != 0 && args.hook != 0)
        {
            log::warn!(
                "{}: unsupported file dialog options {:#x}, FlagsEx {flags_ex:#x}",
                if save {
                    "GetSaveFileName"
                } else {
                    "GetOpenFileName"
                },
                args.flags
            );
            return Err(CDERR_DIALOGFAILURE);
        }
        check_outputs(original, &args, wide)?;
        let (input, _) = read_text(args.file, wide, args.capacity as usize)?;
        let caption = optional_text(args.caption, wide)?.unwrap_or_else(|| {
            if save {
                "Save As".into()
            } else {
                "Open".into()
            }
        });
        let default = optional_text(args.default_extension, wide)?;
        if default
            .as_ref()
            .is_some_and(|d| !d.is_empty() && !valid_component(d))
        {
            return Err(FNERR_INVALIDFILENAME);
        }
        let filters = read_filters(args.filter, wide)?;
        let mut index = args.index.saturating_sub(1) as usize;
        if index >= filters.len() {
            index = 0
        }
        let current = path::cwd();
        let mut directory = match optional_text(args.initial, wide)? {
            Some(dir) if !dir.is_empty() => qualify(&current, &dir).ok_or(FNERR_INVALIDFILENAME)?,
            _ => current,
        };
        let initial_name = if input.contains(['\\', '/', ':']) {
            let qualified = qualify(&directory, &input).ok_or(FNERR_INVALIDFILENAME)?;
            let (parent, leaf) = split_path(&qualified).ok_or(FNERR_INVALIDFILENAME)?;
            if input.ends_with(['\\', '/']) {
                directory = qualified;
                String::new()
            } else {
                directory = parent;
                leaf.to_owned()
            }
        } else {
            input
        };
        let folder = Folder::scan(directory, &filters[index]).ok_or(FNERR_INVALIDFILENAME)?;
        let drives = guest_drives();
        let register = |name: &str| {
            let msg = RegisterWindowMessageW(to_wide_z(name).as_ptr());
            if msg == 0 {
                Err(CDERR_REGISTERMSGFAIL)
            } else {
                Ok(msg)
            }
        };
        let file_ok = register("commdlg_FileNameOK")?;
        let selection = register("commdlg_LBSelChangedNotify")?;
        let help = register("commdlg_help")?;
        if !save && args.flags & OFN_FILEMUSTEXIST != 0 {
            args.flags |= OFN_PATHMUSTEXIST;
            addr_of_mut!((*original).flags).write_unaligned(args.flags);
        }
        Ok((
            Self {
                original,
                args,
                wide,
                save,
                caption,
                initial_name,
                default,
                filters,
                drives,
                file_ok,
                selection,
                help,
            },
            folder,
            index,
        ))
    }
}

const BUTTON: u16 = 0x80;
const EDIT: u16 = 0x81;
const STATIC: u16 = 0x82;
const LISTBOX: u16 = 0x83;
const COMBOBOX: u16 = 0x85;
const TAB: u32 = ws::TABSTOP | ws::GROUP;
const LIST: u32 = TAB | ws::BORDER | ws::VSCROLL | 1; // LBS_NOTIFY
const DROP_LIST: u32 = TAB | ws::BORDER | ws::VSCROLL | 3; // CBS_DROPDOWNLIST

fn template(request: &Request) -> Vec<u16> {
    super::wine_find::dialog_template(&request.caption, 320, 160, |add| {
        add(0x442, STATIC, 0, [6, 5, 100, 10], "File &name:");
        add(EDT1, EDIT, TAB | ws::BORDER | 0x80, [6, 16, 126, 14], "");
        add(-1, STATIC, 0, [141, 5, 103, 10], "&Directories:");
        add(STC1, STATIC, 0x80, [141, 17, 103, 12], "");
        add(FILES, LISTBOX, LIST, [6, 34, 126, 72], "");
        add(FOLDERS, LISTBOX, LIST, [141, 34, 103, 72], "");
        add(0x441, STATIC, 0, [6, 110, 126, 10], "Files of &type:");
        add(FILTER, COMBOBOX, DROP_LIST, [6, 121, 126, 65], "");
        add(0x443, STATIC, 0, [141, 110, 103, 10], "Dri&ves:");
        add(DRIVE, COMBOBOX, DROP_LIST, [141, 121, 103, 65], "");
        add(
            IDOK,
            BUTTON,
            TAB | 1,
            [252, 6, 62, 15],
            if request.save { "&Save" } else { "&Open" },
        );
        add(IDCANCEL, BUTTON, TAB, [252, 25, 62, 15], "Cancel");
        if request.args.flags & OFN_SHOWHELP != 0 {
            add(HELP, BUTTON, TAB, [252, 44, 62, 15], "&Help");
        }
        if request.args.flags & OFN_HIDEREADONLY == 0 {
            add(CHX1, BUTTON, TAB | 3, [252, 69, 65, 12], "&Read only");
        }
        add(STATUS, STATIC, 0x80, [6, 143, 307, 11], "");
    })
}

unsafe extern "win64" fn question_proc(hwnd: HWND, msg: u32, wp: WPARAM, _: LPARAM) -> LRESULT {
    if msg == wm::INITDIALOG {
        return 1;
    }
    if msg == wm::CLOSE || (msg == wm::COMMAND && matches!(wp as u16, 2 | 6 | 7)) {
        dialog::EndDialog(hwnd, (msg == wm::COMMAND && wp as u16 == 6) as isize);
        return 1;
    }
    0
}

// The user's choice must be explicit. Use a nested USER32 dialog so
// this never launches an NSAlert and cannot default to Yes in headless runs.
unsafe fn confirm(owner: HWND, caption: &str, save: bool) -> Outcome<bool> {
    if !crate::macos::active() {
        return Err(CDERR_DIALOGFAILURE);
    }
    let prompt = if save {
        "This file already exists. Replace it?"
    } else {
        "This file does not exist. Create it?"
    };
    let words = super::wine_find::dialog_template(caption, 226, 57, |add| {
        add(-1, STATIC, 0, [7, 8, 210, 12], prompt);
        add(7, BUTTON, TAB | 1, [162, 32, 55, 15], "&No");
        add(6, BUTTON, TAB, [100, 32, 55, 15], "&Yes");
    });
    let proc = user32::register_typed_host_wndproc(question_proc);
    match dialog::DialogBoxIndirectParamW(null_mut(), words.as_ptr().cast(), owner, proc, 0) {
        -1 => Err(CDERR_DIALOGFAILURE),
        n => Ok(n == 1),
    }
}

fn count(text: &str, wide: bool) -> usize {
    if wide {
        text.encode_utf16().count()
    } else {
        text.len()
    }
}

unsafe fn copy_name(out: *mut u8, cap: usize, value: &str, wide: bool) {
    if out.is_null() || cap == 0 {
        return;
    }
    if wide {
        let mut units = to_wide_z(value);
        units.truncate(cap);
        if units.len() > 1 && (0xd800..=0xdbff).contains(&units[units.len() - 2]) {
            units.pop();
        }
        *units.last_mut().unwrap() = 0;
        std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), out, units.len() * 2);
    } else {
        let mut len = value.len().min(cap - 1);
        while !value.is_char_boundary(len) {
            len -= 1
        }
        std::ptr::copy_nonoverlapping(value.as_ptr(), out, len);
        out.add(len).write(0);
    }
}

struct Selection {
    full: String,
    leaf: String,
    directory: String,
    ask: bool,
}

impl Request {
    fn choose(&self, directory: &str, mut name: String, filter: &Filter) -> Option<Selection> {
        let mut node = guest_node(directory, &name)?;
        if matches!(node, GuestNode::Directory) {
            return None;
        }
        if !name.contains('.') {
            if let Some(default) = &self.default {
                let ext = filter.extension(default);
                if !ext.is_empty() {
                    let with_ext = format!("{name}.{ext}");
                    let candidate = guest_node(directory, &with_ext)?;
                    if self.save || matches!(candidate, GuestNode::File { .. }) {
                        name = with_ext;
                        node = candidate;
                    }
                }
            }
        }
        let flags = self.args.flags;
        let ask = match node {
            GuestNode::Directory => return None,
            GuestNode::File { readonly } => {
                if readonly && flags & OFN_NOREADONLYRETURN != 0 {
                    return None;
                }
                self.save && flags & OFN_OVERWRITEPROMPT != 0
            }
            GuestNode::Missing => {
                if !self.save && flags & OFN_FILEMUSTEXIST != 0 {
                    return None;
                }
                !self.save && flags & OFN_CREATEPROMPT != 0
            }
        };
        let full = qualify(directory, &name)?;
        Some(Selection {
            full,
            leaf: name,
            directory: directory.into(),
            ask,
        })
    }

    unsafe fn publish(&self, selected: &Selection, index: usize, readonly: bool) -> Outcome<()> {
        let original = self.original;
        let req = self.args;
        check_outputs(original, &req, self.wide)?;
        let needed = count(&selected.full, self.wide) + 1;
        if needed > req.capacity as usize {
            if self.wide || req.capacity >= 2 {
                req.file
                    .cast::<u16>()
                    .write_unaligned(u16::try_from(needed).unwrap_or(u16::MAX));
            }
            return Err(FNERR_BUFFERTOOSMALL);
        }
        let prefix = needed - 1 - count(&selected.leaf, self.wide);
        let offset = u16::try_from(prefix).map_err(|_| FNERR_INVALIDFILENAME)?;
        let ext = selected.leaf.rsplit_once('.').map(|(_, ext)| ext);
        let extension = if let Some(s) = ext {
            u16::try_from(needed - 1 - count(s, self.wide)).map_err(|_| FNERR_INVALIDFILENAME)?
        } else {
            0
        };
        let mut flags = req.flags & !(OFN_READONLY | OFN_EXTENSIONDIFFERENT);
        if readonly {
            flags |= OFN_READONLY
        }
        if self
            .default
            .as_ref()
            .is_some_and(|d| !ext.unwrap_or_default().eq_ignore_ascii_case(d))
        {
            flags |= OFN_EXTENSIONDIFFERENT;
        }
        copy_name(req.file, req.capacity as usize, &selected.full, self.wide);
        copy_name(
            req.file_title,
            req.title_capacity as usize,
            &selected.leaf,
            self.wide,
        );
        addr_of_mut!((*original).offset).write_unaligned(offset);
        addr_of_mut!((*original).extension).write_unaligned(extension);
        addr_of_mut!((*original).flags).write_unaligned(flags);
        if !req.filter.is_null() {
            addr_of_mut!((*original).index).write_unaligned(index as u32 + 1);
        }
        Ok(())
    }
}

struct Picker {
    request: Request,
    folder: RefCell<Folder>,
    index: Cell<usize>,
    hwnd: Cell<HWND>,
    ready: Cell<bool>,
    processing: Cell<bool>,
    ended: Cell<bool>,
    success: Cell<bool>,
    error: Cell<u32>,
}

// DialogBox is synchronous. Reentrant guest hooks can open another picker.
// Never lend the TLS stack or a borrowed listing to a callback.
thread_local! {
    static ACTIVE:RefCell<Vec<Rc<Picker>>> = const {RefCell::new(Vec::new())};
}

impl Picker {
    unsafe fn end(&self, success: bool, error: u32) {
        if !self.ended.replace(true) {
            self.success.set(success);
            self.error.set(error);
            dialog::EndDialog(self.hwnd.get(), success as isize);
        }
    }

    unsafe fn hook(&self, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let proc = self.request.args.hook;
        if proc == 0 {
            return 0;
        }
        user32::dispatch_wndproc(proc, self.hwnd.get(), msg, wp, lp)
    }

    unsafe fn set(&self, id: i32, value: &str) {
        dialog::SetDlgItemTextW(self.hwnd.get(), id, to_wide_z(value).as_ptr());
    }

    unsafe fn control(&self, id: i32, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        dialog::SendDlgItemMessageW(self.hwnd.get(), id, m, wp, lp)
    }

    unsafe fn refresh(&self) -> Outcome<()> {
        let current = self.folder.borrow().directory.clone();
        self.set(STC1, &current);
        self.set(STATUS, "");
        for id in [FILES, FOLDERS] {
            self.control(id, LB_RESETCONTENT, 0, 0);
            let labels = {
                let listing = self.folder.borrow();
                if id == FILES {
                    listing.files.clone()
                } else {
                    listing.folders.clone()
                }
            };
            for item in labels {
                if self.control(id, LB_ADDSTRING, 0, to_wide_z(&item).as_ptr() as LPARAM) < 0 {
                    return Err(CDERR_INITIALIZATION);
                }
            }
        }
        if let Some(i) = self
            .request
            .drives
            .iter()
            .position(|s| current.starts_with(s))
        {
            self.control(DRIVE, CB_SETCURSEL, i, 0);
        }
        Ok(())
    }

    unsafe fn setup(&self) -> Outcome<()> {
        let req = &self.request;
        let hwnd = self.hwnd.get();
        for id in [FILES, FOLDERS, FILTER, DRIVE, EDT1, IDOK, IDCANCEL] {
            if dialog::GetDlgItem(hwnd, id).is_null() {
                return Err(CDERR_INITIALIZATION);
            }
        }
        for filter in &req.filters {
            if self.control(
                FILTER,
                CB_ADDSTRING,
                0,
                to_wide_z(&filter.label).as_ptr() as LPARAM,
            ) < 0
            {
                return Err(CDERR_INITIALIZATION);
            }
        }
        self.control(FILTER, CB_SETCURSEL, self.index.get(), 0);
        for drive in &req.drives {
            self.control(DRIVE, CB_ADDSTRING, 0, to_wide_z(drive).as_ptr() as LPARAM);
        }
        self.refresh()?;
        if req.args.flags & OFN_HIDEREADONLY == 0 {
            dialog::CheckDlgButton(hwnd, CHX1, req.args.flags & OFN_READONLY);
            if req.args.flags & OFN_NOREADONLYRETURN != 0 {
                window::EnableWindow(dialog::GetDlgItem(hwnd, CHX1), FALSE);
            }
        }
        self.control(EDT1, wm::EM_LIMITTEXT, PATH_LIMIT - 1, 0);
        self.set(EDT1, &req.initial_name);
        self.control(EDT1, wm::EM_SETSEL, 0, -1);
        Ok(())
    }

    unsafe fn navigate(&self, target: String, index: usize, filter: &Filter) -> Outcome<()> {
        let Some(folder) = Folder::scan(target, filter) else {
            self.set(STATUS, "That folder is unavailable.");
            return Ok(());
        };
        self.folder.replace(folder);
        self.index.set(index);
        self.refresh()
    }

    unsafe fn accept(&self) -> Outcome<()> {
        let hwnd = self.hwnd.get();
        let mut text = vec![0u16; PATH_LIMIT];
        let count =
            dialog::GetDlgItemTextW(hwnd, EDT1, text.as_mut_ptr(), PATH_LIMIT as i32) as usize;
        let string = text
            .get(..count)
            .and_then(|s| String::from_utf16(s).ok())
            .ok_or(FNERR_INVALIDFILENAME)?;
        let input = string.trim();
        let input = input
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(input);
        if input.is_empty() || self.ended.get() {
            return Ok(());
        }
        let req = &self.request;
        let index = self.index.get();
        let filter = &req.filters[index];
        let current = self.folder.borrow().directory.clone();
        let Some(full) = qualify(&current, input) else {
            self.set(STATUS, "Choose a local file on a guest drive.");
            return Ok(());
        };
        let Some((parent, name)) = split_path(&full) else {
            return Err(FNERR_INVALIDFILENAME);
        };
        if name.is_empty() || matches!(guest_node(&parent, name), Some(GuestNode::Directory)) {
            self.navigate(full, index, filter)?;
            self.set(EDT1, "");
            return Ok(());
        }
        if name.contains(['*', '?']) {
            if name.encode_utf16().count() > 256 {
                self.set(STATUS, "Choose a simpler file filter.");
                return Ok(());
            }
            let custom = Filter {
                label: String::new(),
                patterns: name.to_owned(),
            };
            return self.navigate(parent, index, &custom);
        }
        let Some(selected) = req.choose(&parent, name.to_owned(), filter) else {
            self.set(
                STATUS,
                "Check the file name, folder and access permissions.",
            );
            return Ok(());
        };
        if selected.ask && !confirm(hwnd, &req.caption, req.save)? {
            return Ok(());
        }
        let readonly = if req.args.flags & OFN_HIDEREADONLY != 0 {
            req.args.flags & OFN_READONLY != 0
        } else {
            dialog::IsDlgButtonChecked(hwnd, CHX1) == 1
        };
        if self.ended.get() {
            return Ok(());
        }
        req.publish(
            &selected,
            index,
            readonly && req.args.flags & OFN_NOREADONLYRETURN == 0,
        )?;
        let veto = self.hook(req.file_ok, 0, req.original as LPARAM) != 0;
        if self.ended.get() {
            return Ok(());
        }
        if veto {
            // Wine's old-style hook restores the OPENFILENAME metadata on
            // veto. Revalidate the guest structure after the callback.
            if !accessible(req.original, 1, true) {
                return Err(CDERR_INITIALIZATION);
            }
            addr_of_mut!((*req.original).flags).write_unaligned(req.args.flags);
            addr_of_mut!((*req.original).offset).write_unaligned(req.args.offset);
            addr_of_mut!((*req.original).extension).write_unaligned(req.args.extension);
            addr_of_mut!((*req.original).index).write_unaligned(req.args.index);
            return Ok(());
        }
        if req.args.flags & OFN_NOCHANGEDIR == 0 {
            path::set_cwd(&selected.directory);
        }
        self.end(true, 0);
        Ok(())
    }

    unsafe fn command(&self, id: i32, notice: u16) -> Outcome<()> {
        let req = &self.request;
        let index = self.index.get();
        let current = self.folder.borrow().directory.clone();
        let selection = match (id, notice) {
            (IDOK, 0) => return self.accept(),
            (HELP, 0) if req.args.flags & OFN_SHOWHELP != 0 => {
                if !req.args.owner.is_null() {
                    SendMessageW(
                        req.args.owner,
                        req.help,
                        self.hwnd.get() as WPARAM,
                        req.original as LPARAM,
                    );
                }
                return Ok(());
            }
            (FILES, 1 | 2) => {
                let item = self.control(FILES, LB_GETCURSEL, 0, 0) as usize;
                let name = self.folder.borrow().files.get(item).cloned();
                let Some(name) = name else { return Ok(()) };
                self.set(EDT1, &name);
                if notice == 2 {
                    return self.accept();
                }
                item
            }
            (FOLDERS, 2) => {
                let item = self.control(FOLDERS, LB_GETCURSEL, 0, 0) as usize;
                let dir = self.folder.borrow().folders.get(item).cloned();
                let Some(target) = dir.and_then(|name| qualify(&current, &name)) else {
                    return Ok(());
                };
                self.navigate(target, index, &req.filters[index])?;
                item
            }
            (FILTER, 1) => {
                let item = self.control(FILTER, CB_GETCURSEL, 0, 0) as usize;
                let Some(filter) = req.filters.get(item) else {
                    return Ok(());
                };
                self.navigate(current, item, filter)?;
                item
            }
            (DRIVE, 1) => {
                let item = self.control(DRIVE, CB_GETCURSEL, 0, 0) as usize;
                let Some(drive) = req.drives.get(item) else {
                    return Ok(());
                };
                self.navigate(drive.clone(), index, &req.filters[index])?;
                item
            }
            _ => return Ok(()),
        };
        if !self.ended.get() {
            self.hook(req.selection, id as WPARAM, selection as u16 as LPARAM);
        }
        Ok(())
    }
}

unsafe extern "win64" fn picker_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if hwnd.is_null() || !user32::misc::can_invoke_guest_hooks_on_this_thread() {
        return 0;
    }
    let state = ACTIVE.with(|stack| {
        stack
            .borrow()
            .iter()
            .rev()
            .find(|p| {
                if msg == wm::INITDIALOG {
                    p.hwnd.get().is_null() && p.request.original as LPARAM == lp
                } else {
                    p.hwnd.get() == hwnd
                }
            })
            .cloned()
    });
    let Some(picker) = state else { return 0 };
    if msg == wm::INITDIALOG {
        picker.hwnd.set(hwnd);
        if let Err(error) = picker.setup() {
            picker.end(false, error);
            return 0;
        }
        picker.ready.set(true);
        if picker.request.args.hook == 0 {
            return 1;
        }
        let result = picker.hook(msg, wp, lp);
        // A headless owner can finish synchronously from its hook. With no
        // interactive desktop, never strand the thread in a modal loop.
        if !crate::macos::active() && !picker.ended.get() {
            picker.end(false, CDERR_DIALOGFAILURE);
        }
        return result;
    }
    if matches!(msg, wm::DESTROY | wm::NCDESTROY) {
        picker.ended.set(true);
        if picker.ready.get() {
            return picker.hook(msg, wp, lp);
        }
        return 0;
    }
    if picker.ended.get() || !picker.ready.get() {
        return 0;
    }
    let handled = picker.hook(msg, wp, lp);
    if handled != 0 || picker.ended.get() {
        return handled;
    }
    if msg == wm::CLOSE || (msg == wm::COMMAND && wp as u16 as i32 == IDCANCEL) {
        picker.end(false, 0);
        return 1;
    }
    if msg != wm::COMMAND || picker.processing.replace(true) {
        return 0;
    }
    if let Err(code) = picker.command(wp as u16 as i32, (wp >> 16) as u16) {
        picker.end(false, code);
    }
    picker.processing.set(false);
    1
}

unsafe fn run(original: *mut FileName, wide: bool, save: bool) -> Outcome<bool> {
    let proc = user32::register_typed_host_wndproc(picker_proc);
    let (request, folder, index) = Request::read(original, wide, save, proc)?;
    if !user32::misc::can_invoke_guest_hooks_on_this_thread()
        || (!crate::macos::active() && request.args.hook == 0)
    {
        return Err(CDERR_DIALOGFAILURE);
    }
    let words = template(&request);
    let owner = request.args.owner;
    let state = Rc::new(Picker {
        request,
        folder: RefCell::new(folder),
        index: Cell::new(index),
        hwnd: Cell::new(null_mut()),
        ready: Cell::new(false),
        processing: Cell::new(false),
        ended: Cell::new(false),
        success: Cell::new(false),
        error: Cell::new(0),
    });
    ACTIVE.with(|stack| stack.borrow_mut().push(state.clone()));
    let result = dialog::DialogBoxIndirectParamW(
        null_mut(),
        words.as_ptr().cast(),
        owner,
        proc,
        original as LPARAM,
    );
    ACTIVE.with(|stack| stack.borrow_mut().pop());
    if state.error.get() != 0 {
        return Err(state.error.get());
    }
    if result < 0 || state.hwnd.get().is_null() {
        return Err(CDERR_DIALOGFAILURE);
    }
    Ok(result != 0 && state.success.get())
}

unsafe fn show(ofn: *mut u8, wide: bool, save: bool) -> BOOL {
    super::LAST_COMMDLG_ERR.set(0);
    match run(ofn.cast(), wide, save) {
        Ok(value) => {
            super::LAST_COMMDLG_ERR.set(0);
            value as BOOL
        }
        Err(error) => {
            super::LAST_COMMDLG_ERR.set(error);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn GetOpenFileNameA(ofn: *mut u8) -> BOOL {
    show(ofn, false, false)
}
pub unsafe extern "win64" fn GetOpenFileNameW(ofn: *mut u8) -> BOOL {
    show(ofn, true, false)
}
pub unsafe extern "win64" fn GetSaveFileNameA(ofn: *mut u8) -> BOOL {
    show(ofn, false, true)
}
pub unsafe extern "win64" fn GetSaveFileNameW(ofn: *mut u8) -> BOOL {
    show(ofn, true, true)
}

// SHELL32 #63 uses the Unicode branch on NT. The seven arguments map
// directly to OPENFILENAMEW. Zero nFilterIndex selects the first filter
// when no custom filter is supplied. The capacity is in WCHARs.
fn browse_request(
    owner: HWND,
    file: LPWSTR,
    capacity: UINT,
    initial: LPCWSTR,
    default_extension: LPCWSTR,
    filter: LPCWSTR,
    caption: LPCWSTR,
) -> ModernFileName {
    ModernFileName {
        header: FileName {
            size: size_of::<ModernFileName>() as u32,
            owner,
            file: file.cast(),
            capacity,
            initial: initial.cast(),
            default_extension: default_extension.cast(),
            filter: filter.cast(),
            caption: caption.cast(),
            flags: OFN_EXPLORER | OFN_HIDEREADONLY | OFN_FILEMUSTEXIST,
            ..FileName::default()
        },
        ..ModernFileName::default()
    }
}

pub unsafe extern "win64" fn GetFileNameFromBrowse(
    owner: HWND,
    file: LPWSTR,
    capacity: UINT,
    initial: LPCWSTR,
    default_extension: LPCWSTR,
    filter: LPCWSTR,
    caption: LPCWSTR,
) -> BOOL {
    let mut args = browse_request(
        owner,
        file,
        capacity,
        initial,
        default_extension,
        filter,
        caption,
    );
    GetOpenFileNameW((&mut args as *mut ModernFileName).cast())
}

#[cfg(test)]
mod tests {
    use super::super::CommDlgExtendedError;
    use super::*;
    use crate::strings::read_wide_z;
    use std::mem::offset_of;

    type Entry = unsafe extern "win64" fn(*mut u8) -> BOOL;

    thread_local! {
        static INIT:Cell<(LPARAM,BOOL,LRESULT)>=const{Cell::new((0,TRUE,-1))};
        static FILE_OK:Cell<(u32,LPARAM)>=const{Cell::new((0,0))};
        static VETO:Cell<bool>=const{Cell::new(false)};
        static SELECTION:Cell<usize>=const{Cell::new(0)};
    }

    unsafe extern "win64" fn hook(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == wm::INITDIALOG {
            let req = (lp as *const FileName).read_unaligned();
            let count = dialog::SendDlgItemMessageW(hwnd, FILES, 0x18b, 0, 0);
            INIT.set((lp, window::IsWindowVisible(hwnd), count));
            let command = |id: i32, notice: usize| {
                SendMessageW(hwnd, wm::COMMAND, id as usize | (notice << 16), 0)
            };
            match req.custom {
                1 => {
                    dialog::SendDlgItemMessageW(hwnd, FILES, 0x186, 0, 0);
                    command(FILES, 1);
                    dialog::CheckDlgButton(hwnd, CHX1, 1);
                    VETO.set(true);
                    command(IDOK, 0);
                    command(IDOK, 0);
                }
                2 => {
                    dialog::SendDlgItemMessageW(hwnd, FILTER, CB_SETCURSEL, 1, 0);
                    command(FILTER, 1);
                    dialog::SetDlgItemTextW(hwnd, EDT1, to_wide_z("résumé").as_ptr());
                    command(IDOK, 0);
                }
                3 => {
                    dialog::SetDlgItemTextW(hwnd, EDT1, to_wide_z("small.txt").as_ptr());
                    command(IDOK, 0);
                }
                4 => {
                    dialog::SendDlgItemMessageW(hwnd, FOLDERS, 0x186, 0, 0);
                    command(FOLDERS, 2);
                    dialog::SetDlgItemTextW(hwnd, EDT1, to_wide_z("Found").as_ptr());
                    command(IDOK, 0);
                }
                5 => {
                    dialog::SetDlgItemTextW(hwnd, EDT1, to_wide_z("missing.txt").as_ptr());
                    command(IDOK, 0);
                    command(IDCANCEL, 0);
                }
                _ => {
                    command(IDCANCEL, 0);
                }
            }
            return 0;
        }
        if msg >= 0xc000 {
            if msg == RegisterWindowMessageW(to_wide_z("commdlg_FileNameOK").as_ptr()) {
                FILE_OK.set((FILE_OK.get().0 + 1, lp));
                return VETO.replace(false) as LRESULT;
            }
            if msg == RegisterWindowMessageW(to_wide_z("commdlg_LBSelChangedNotify").as_ptr()) {
                SELECTION.set(wp);
            }
        }
        0
    }

    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn with_files(test: impl FnOnce(&std::path::Path) + Send + 'static) {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(move || {
            let root = std::env::temp_dir().join(format!(
                "pf-ofn-{}-{}",
                std::process::id(),
                crate::teb::thread_id()
            ));
            std::fs::create_dir(&root).unwrap();
            let root = Fixture(root);
            std::fs::create_dir(root.0.join("Nested")).unwrap();
            for entry in ["First.txt", "Second.dat", "Nested/Found.txt"] {
                std::fs::write(root.0.join(entry), []).unwrap();
            }
            let _mount = path::tests::scoped_mount_for_test(r"Q:\", &root.0);
            let cwd = path::cwd();
            test(&root.0);
            assert_eq!(path::cwd(), cwd);
            ACTIVE.with(|stack| assert!(stack.borrow().is_empty()));
        })
        .join()
        .unwrap();
    }

    fn request() -> FileName {
        let mut req: FileName = unsafe { std::mem::zeroed() };
        req.size = 136;
        req.flags = OFN_ENABLEHOOK | OFN_NOCHANGEDIR;
        req.hook = user32::register_typed_host_wndproc(hook);
        req.index = 1;
        req
    }

    #[test]
    fn file_picker_bindings_and_malformed_requests_fail_before_display() {
        assert_eq!(offset_of!(FileName, file), 48);
        assert_eq!(offset_of!(FileName, flags), 96);
        assert_eq!(offset_of!(FileName, custom), 112);
        assert_eq!(offset_of!(FileName, template), 128);
        unsafe {
            for (name, func, slot) in [
                ("GetOpenFileNameA", GetOpenFileNameA as Entry, 0),
                ("GetOpenFileNameW", GetOpenFileNameW, 403),
                ("GetSaveFileNameA", GetSaveFileNameA, 0),
                ("GetSaveFileNameW", GetSaveFileNameW, 389),
            ] {
                let addr = crate::lookup("comdlg32.dll", name).unwrap();
                assert_eq!(addr, func as *const ());
                if slot != 0 {
                    assert_eq!(crate::lookup_ordinal("shlwapi.dll", slot), Some(addr));
                    assert_eq!(
                        crate::lookup("shlwapi.dll", &name.replace("NameW", "NameWrapW")),
                        None
                    );
                }
                let call: Entry = std::mem::transmute(addr);
                assert_eq!(call(null_mut()), FALSE);
                assert_eq!(CommDlgExtendedError(), CDERR_DIALOGFAILURE);
                let fail = |mut req: FileName, code| {
                    assert_eq!(call((&mut req as *mut FileName).cast()), FALSE);
                    assert_eq!(CommDlgExtendedError(), code);
                };
                let mut req = request();
                fail(FileName { size: 137, ..req }, CDERR_STRUCTSIZE);
                fail(FileName { hook: 0, ..req }, CDERR_NOHOOK);
                fail(FileName { hook: 1, ..req }, CDERR_NOHOOK);
                fail(req, CDERR_INITIALIZATION);
                req.file = 1usize as *mut u8;
                req.capacity = 24;
                fail(req, CDERR_INITIALIZATION);
                fail(
                    FileName {
                        flags: req.flags | 0x200,
                        ..req
                    },
                    CDERR_DIALOGFAILURE,
                );
                fail(
                    FileName {
                        flags: req.flags | OFN_EXPLORER,
                        ..req
                    },
                    CDERR_DIALOGFAILURE,
                );
            }
        }
    }

    #[test]
    fn shell_browse_uses_the_modern_wide_open_request_and_original_output_buffer() {
        type Browse = unsafe extern "win64" fn(
            HWND,
            LPWSTR,
            UINT,
            LPCWSTR,
            LPCWSTR,
            LPCWSTR,
            LPCWSTR,
        ) -> BOOL;
        let addr = crate::lookup("shell32.dll", "GetFileNameFromBrowse").unwrap();
        assert_eq!(addr, GetFileNameFromBrowse as Browse as *const ());
        assert_eq!(crate::lookup_ordinal("shell32.dll", 63), Some(addr));
        assert_eq!(crate::lookup("comdlg32.dll", "GetFileNameFromBrowse"), None);
        let browse: Browse = unsafe { std::mem::transmute(addr) };
        with_files(move |_| unsafe {
            use std::ptr::null;
            let initial = to_wide_z(r"Q:\");
            let ext = to_wide_z("txt");
            let filter = to_wide_z("Documents\0*.txt\0Data\0*.dat\0");
            let title = to_wide_z("Open document");
            let mut raw = [0xabu8; 82];
            let file = raw.as_mut_ptr().add(1).cast::<u16>();
            copy_name(file.cast(), 40, "First", true);
            let mut args = browse_request(
                null_mut(),
                file,
                40,
                initial.as_ptr(),
                ext.as_ptr(),
                filter.as_ptr(),
                title.as_ptr(),
            );
            assert_eq!(args.header.size, 152);
            assert_eq!(
                args.header.flags,
                OFN_EXPLORER | OFN_HIDEREADONLY | OFN_FILEMUSTEXIST
            );
            assert!(args.header.owner.is_null() && args.reserved.is_null());
            assert_eq!(
                (
                    args.header.index,
                    args.header.hook,
                    args.flags_ex,
                    args.reserved_flags
                ),
                (0, 0, 0, 0)
            );
            assert_eq!((args.header.capacity, args.header.file), (40, file.cast()));
            // Run the same parser, file lookup and publication used by the
            // modal dialog, without showing an unattended window.
            let ptr = (&mut args as *mut ModernFileName).cast();
            let (req, folder, index) = Request::read(
                ptr,
                true,
                false,
                user32::register_typed_host_wndproc(picker_proc),
            )
            .unwrap();
            assert_eq!(index, 0);
            assert_eq!(req.caption, "Open document");
            assert_eq!(req.default.as_deref(), Some("txt"));
            assert_eq!(req.initial_name, "First");
            assert_eq!(folder.directory, r"Q:\");
            assert_eq!(folder.files, ["First.txt"]);
            assert_ne!(req.args.flags & OFN_PATHMUSTEXIST, 0);
            assert!(req
                .choose(&folder.directory, "Missing".into(), &req.filters[index])
                .is_none());
            let selected = req
                .choose(
                    &folder.directory,
                    req.initial_name.clone(),
                    &req.filters[index],
                )
                .unwrap();
            req.publish(&selected, index, false).unwrap();
            assert_eq!(read_wide_z(file, 40), r"Q:\First.txt");
            assert_eq!((raw[0], raw[81]), (0xab, 0xab));
            for (out, cap, error) in [
                (null_mut(), 40, CDERR_INITIALIZATION),
                (file, 0, CDERR_INITIALIZATION),
                (file, 1, FNERR_INVALIDFILENAME),
            ] {
                assert_eq!(
                    browse(null_mut(), out, cap, null(), null(), null(), null()),
                    FALSE
                );
                assert_eq!(CommDlgExtendedError(), error);
            }
            assert_eq!(read_wide_z(file, 40), r"Q:\First.txt");
        });
    }

    #[test]
    fn filter_multisz_keeps_the_original_heap_bound_and_matches_dos_masks() {
        unsafe {
            for wide in [false, true] {
                let raw = "Pictures\0*.jp*g;*p*n*g*\0";
                let data: Vec<u8> = if wide {
                    raw.encode_utf16().flat_map(u16::to_le_bytes).collect()
                } else {
                    raw.as_bytes().to_owned()
                };
                let buf = crate::heap::alloc(data.len(), false);
                assert!(!buf.is_null());
                std::ptr::copy_nonoverlapping(data.as_ptr(), buf.cast(), data.len());
                let malformed = read_filters(buf.cast(), wide);
                assert!(crate::heap::free(buf));
                assert!(matches!(malformed, Err(FNERR_INVALIDFILENAME)));

                let buf = crate::heap::alloc(data.len() + if wide { 2 } else { 1 }, true);
                assert!(!buf.is_null());
                std::ptr::copy_nonoverlapping(data.as_ptr(), buf.cast(), data.len());
                let filters = read_filters(buf.cast(), wide);
                assert!(crate::heap::free(buf));
                let filters = filters.unwrap();
                assert_eq!(filters.len(), 1);
                assert_eq!(filters[0].label, "Pictures");
                assert!(filters[0].matches("Demo.JPEG"));
                assert!(filters[0].matches("Print.PNG"));
                assert!(!filters[0].matches("file.txt"));
            }
        }
    }

    #[test]
    fn wide_open_preserves_odd_addresses_and_hook_veto_then_navigates_a_folder() {
        with_files(|_| unsafe {
            let mut output = [0xacu8; 162];
            let mut title = [0xcfu8; 66];
            let mut header = [0xa5u8; 154];
            let initial = to_wide_z(r"Q:\");
            let filters = to_wide_z("Text\0*.txt\0Data\0*.dat\0");
            let def = to_wide_z("txt");
            let mut req = request();
            req.size = 152;
            req.initial = initial.as_ptr().cast();
            req.filter = filters.as_ptr().cast();
            req.default_extension = def.as_ptr().cast();
            req.file = output.as_mut_ptr().add(1);
            req.capacity = 80;
            req.file_title = title.as_mut_ptr().add(1);
            req.title_capacity = 32;
            req.file.cast::<u16>().write_unaligned(0);
            req.flags |= OFN_FILEMUSTEXIST;
            req.custom = 1;
            let p = header.as_mut_ptr().add(1).cast::<FileName>();
            p.write_unaligned(req);
            header[137..153].fill(0);
            let open: Entry =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 403).unwrap());
            assert_eq!(open(p.cast()), TRUE, "error {:#x}", CommDlgExtendedError());
            assert_eq!(CommDlgExtendedError(), 0);
            assert_eq!(INIT.get(), (p as LPARAM, FALSE, 1));
            assert_eq!(FILE_OK.get(), (2, p as LPARAM));
            assert_eq!(SELECTION.get(), FILES as usize);
            let result = p.read_unaligned();
            assert_eq!(read_wide_z(result.file.cast(), 80), r"Q:\First.txt");
            assert_eq!(read_wide_z(result.file_title.cast(), 32), "First.txt");
            assert_eq!((result.offset, result.extension, result.index), (3, 9, 1));
            assert_eq!(result.flags, req.flags | OFN_PATHMUSTEXIST | OFN_READONLY);
            assert_eq!(
                (
                    header[0],
                    header[153],
                    output[0],
                    output[161],
                    title[0],
                    title[65]
                ),
                (0xa5, 0xa5, 0xac, 0xac, 0xcf, 0xcf)
            );

            req.file.cast::<u16>().write_unaligned(0);
            req.custom = 4;
            p.write_unaligned(req);
            assert_eq!(open(p.cast()), TRUE, "error {:#x}", CommDlgExtendedError());
            assert_eq!(SELECTION.get(), FOLDERS as usize);
            assert_eq!(read_wide_z(req.file.cast(), 80), r"Q:\Nested\Found.txt");
            assert_eq!(p.read_unaligned().offset, 10);
        });
    }

    #[test]
    fn ansi_save_applies_the_selected_filter_and_counts_utf8_bytes_without_creating_files() {
        with_files(|root| unsafe {
            let mut output = [0u8; 64];
            let mut title = [0xcau8; 4];
            let mut req = request();
            req.initial = b"Q:\\\0".as_ptr();
            req.filter = b"Text\0*.txt\0Data\0*.dat;*.log\0\0".as_ptr();
            req.default_extension = b"txt\0".as_ptr();
            req.file = output.as_mut_ptr();
            req.capacity = 64;
            req.file_title = title.as_mut_ptr();
            req.title_capacity = 3;
            req.custom = 2;
            assert_eq!(
                GetSaveFileNameA((&mut req as *mut FileName).cast()),
                TRUE,
                "error {:#x}",
                CommDlgExtendedError()
            );
            assert_eq!(SELECTION.get(), FILTER as usize);
            let expected = "Q:\\résumé.dat\0";
            assert_eq!(&output[..expected.len()], expected.as_bytes());
            assert_eq!(title, [b'r', 0, 0xca, 0xca]);
            assert_eq!(req.index, 2);
            assert_eq!(req.offset, 3);
            assert_eq!(req.extension as usize, "Q:\\résumé.".len());
            assert_ne!(req.flags & OFN_EXTENSIONDIFFERENT, 0);
            assert!(!root.join("résumé.dat").exists());
        });
    }

    #[test]
    fn short_output_reports_required_word_and_missing_files_can_be_cancelled() {
        with_files(|_| unsafe {
            for wide in [false, true] {
                let mut output = [0xabu8; 8];
                output[1..3].fill(0);
                let initial = to_wide_z(r"Q:\");
                let mut req = request();
                req.initial = if wide {
                    initial.as_ptr().cast()
                } else {
                    b"Q:\\\0".as_ptr()
                };
                req.file = output.as_mut_ptr().add(1);
                req.capacity = 2;
                req.custom = 3;
                let save: Entry = if wide {
                    std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 389).unwrap())
                } else {
                    GetSaveFileNameA
                };
                assert_eq!(save((&mut req as *mut FileName).cast()), FALSE);
                assert_eq!(CommDlgExtendedError(), FNERR_BUFFERTOOSMALL);
                assert_eq!(req.file.cast::<u16>().read_unaligned(), 13);
                assert_eq!((output[0], output[3]), (0xab, 0xab));
                output[1..3].fill(0);
                req.custom = 5;
                req.flags |= OFN_FILEMUSTEXIST;
                let open = if wide {
                    GetOpenFileNameW as Entry
                } else {
                    GetOpenFileNameA
                };
                assert_eq!(open((&mut req as *mut FileName).cast()), FALSE);
                assert_eq!(CommDlgExtendedError(), 0);
                assert_eq!(&output[1..3], &[0, 0]);
                assert_ne!(req.flags & OFN_PATHMUSTEXIST, 0);
            }
        });
    }
}
