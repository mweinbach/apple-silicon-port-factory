//! SHLWAPI's filesystem AutoAppend mode. Wine 12.0-rc2 dlls/shlwapi/url.c
//! has only a stub. The ABI follows include/shlwapi.h and the option and
//! initialization contracts follow Microsoft Learn's SHAutoComplete and
//! IACList2::GetOptions. Matching, case preservation and EDIT selection are
//! adapted from Wine dlls/shell32/autocomplete.c, Copyright 2004 Maxime
//! Bellengé, 2018 Gabriel Ivăncescu.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::misc::combase::CoGetApartmentType;
use crate::path;
use crate::strings::{wlower, wupper};
use crate::types::*;
use crate::user32::{controls, window, wm, LPARAM};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FILESYSTEM: u32 = 1;
const URLALL: u32 = 6;
const USETAB: u32 = 8;
const FILESYS_ONLY: u32 = 0x10;
const FILESYS_DIRS: u32 = 0x20;
const VIRTUAL_NAMESPACE: u32 = 0x40;
const SUGGEST_ON: u32 = 0x1000_0000;
const SUGGEST_OFF: u32 = 0x2000_0000;
const APPEND_ON: u32 = 0x4000_0000;
const APPEND_OFF: u32 = 0x8000_0000;
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;

fn mode(flags: u32) -> Result<bool, HRESULT> {
    const SOURCE: u32 = FILESYSTEM | URLALL | FILESYS_ONLY | FILESYS_DIRS;
    const SUGGEST: u32 = SUGGEST_OFF | SUGGEST_ON;
    const APPEND: u32 = APPEND_OFF | APPEND_ON;
    const KNOWN: u32 = SOURCE | USETAB | VIRTUAL_NAMESPACE | SUGGEST | APPEND;
    if flags & !KNOWN != 0
        || flags & APPEND == APPEND
        || flags & SUGGEST == SUGGEST
        || (flags & SOURCE == 0 && flags & (APPEND | SUGGEST | USETAB) != 0)
    {
        return Err(E_INVALIDARG);
    }
    // SHACF_DEFAULT includes URL history. Never consult it or the IE
    // preferences when the caller has not explicitly selected our mode.
    if flags & (FILESYS_ONLY | FILESYS_DIRS) == 0
        || flags & (FILESYSTEM | URLALL | USETAB | VIRTUAL_NAMESPACE) != 0
        || flags & SUGGEST_OFF == 0
        || flags & APPEND == 0
    {
        log::warn!("SHAutoComplete: unsupported source or suggestion options {flags:#010x}");
        return Err(E_NOTIMPL);
    }
    Ok(flags & APPEND_ON != 0)
}

unsafe fn initialized() -> bool {
    let (mut apartment, mut qualifier) = (0, 0);
    // An implicit MTA does not mean this thread called CoInitialize.
    CoGetApartmentType(&mut apartment, &mut qualifier) == S_OK && qualifier != 1
}

pub(in crate::misc) fn local_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && !b[0].eq_ignore_ascii_case(&b'Z')
        && b[1] == b':'
        && b[2] == b'\\'
}

pub(in crate::misc) fn valid_component(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*', '%'])
        || name.chars().any(|c| c.is_control())
        || path::device_name(name).is_some()
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(stem.as_str(), "AUX" | "PRN")
        && !matches!(
            stem.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
}

// Expand relative names only in a guest drive directory. Do not expand
// variables, NT paths, device paths, UNC shares or the host-root Z: mapping.
fn split_input(input: &[u16]) -> Option<(String, Vec<u16>)> {
    if input.is_empty() || input.len() >= 32767 {
        return None;
    }
    let text = String::from_utf16(input).ok()?.replace('/', "\\");
    if text.starts_with('\\') || text.ends_with('\\') {
        return None;
    }
    let full = if local_drive(&text) {
        text
    } else {
        let cwd = path::cwd();
        if !local_drive(&cwd) || text.contains(':') {
            return None;
        }
        format!(r"{}\{}", cwd.trim_end_matches('\\'), text)
    };
    if !full[3..]
        .split('\\')
        .all(|s| s == "." || valid_component(s))
    {
        return None;
    }
    let (directory, partial) = full.rsplit_once('\\')?;
    if partial == "." {
        return None;
    }
    let directory = path::normalize(&format!(r"{directory}\"));
    Some((directory, partial.encode_utf16().map(wlower).collect()))
}

fn local_directory(dir: &Path) -> bool {
    // An explicitly typed parent must observe the same guest attributes as
    // a list entry, even through a second mount of the same folder. Guest
    // spellings have already been checked by valid_component. Never infer
    // a guest hidden flag from a host mount's own basename.
    if !dir.is_absolute()
        || dir.parent().is_none()
        || !std::fs::symlink_metadata(dir)
            .is_ok_and(|m| m.is_dir() && visible_attributes(&m, "").is_some())
    {
        return false;
    }
    #[cfg(target_vendor = "apple")]
    unsafe {
        let Ok(name) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) else {
            return false;
        };
        let mut fs: libc::statfs = std::mem::zeroed();
        if libc::statfs(name.as_ptr(), &mut fs) != 0 || fs.f_flags & libc::MNT_LOCAL as u32 == 0 {
            return false;
        }
    }
    !path::is_host_private_keystore_path(dir)
}

fn mapped_child(dir: &Path, word: &str) -> Option<PathBuf> {
    let direct = dir.join(word);
    match std::fs::symlink_metadata(&direct) {
        Ok(_) => return Some(direct),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    for next in std::fs::read_dir(dir).ok()? {
        let next = next.ok()?;
        if next
            .file_name()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(word))
        {
            return Some(next.path());
        }
    }
    Some(direct)
}

// The mount list is ordered by longest matching Windows prefix. Validate
// one directory at a time so a typed symlink cannot redirect enumeration.
fn mapped_directory(guest: &str, mounts: &[(String, PathBuf)]) -> Option<PathBuf> {
    let (prefix, root) = mounts.iter().find(|(p, _)| {
        guest
            .get(..p.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(p))
            && matches!(guest.as_bytes().get(p.len()), None | Some(b'\\'))
    })?;
    if !local_directory(root) || path::is_host_private_keystore_ancestor(root) {
        return None;
    }
    let mut dir = root.clone();
    for word in guest[prefix.len()..].split('\\').filter(|s| !s.is_empty()) {
        dir = mapped_child(&dir, word)?;
        if !local_directory(&dir) {
            return None;
        }
    }
    let resolved = path::to_host(guest)?;
    (resolved == dir || resolved.canonicalize().ok()? == dir.canonicalize().ok()?).then_some(dir)
}

// A mounted guest path may have separately mounted direct children.
// Keep the picker and AutoAppend on the same set of visible entries.
fn guest_directory(guest: &str) -> bool {
    local_drive(guest)
        && guest[3..]
            .split('\\')
            .all(|part| part.is_empty() || valid_component(part))
}

// A registered Windows prefix need not have physical ancestors on the
// drive. For example, C:\users\Public and C:\users\<profile> can be
// mounted separately, with no C:\users folder on the backing drive.
fn mount_child<'a>(directory: &str, mount: &'a str) -> Option<&'a str> {
    let parent = directory.trim_end_matches('\\');
    if !mount.get(..parent.len())?.eq_ignore_ascii_case(parent) {
        return None;
    }
    let child = mount[parent.len()..]
        .strip_prefix('\\')?
        .split('\\')
        .next()?;
    valid_component(child).then_some(child)
}

// None means an ordinary physical child. A hidden mount must shadow a
// physical entry even when the mounted directory cannot be enumerated.
fn mounted_folder(guest: &str, mounts: &[(String, PathBuf)]) -> Option<bool> {
    let mut result = None;
    for (prefix, host) in mounts {
        if prefix.eq_ignore_ascii_case(guest.trim_end_matches('\\'))
            || mount_child(guest, prefix).is_some()
        {
            if local_directory(host) && !path::is_host_private_keystore_ancestor(host) {
                return Some(true);
            }
            result = Some(false);
        }
    }
    result
}

pub(in crate::misc) fn guest_drives() -> Vec<String> {
    let mounts = path::list_mounts();
    let mut roots = mounts
        .iter()
        .filter_map(|(prefix, _)| {
            let root = format!(r"{}\", prefix.get(..2)?);
            local_drive(&root).then_some(root)
        })
        .collect::<Vec<_>>();
    roots.sort();
    roots.dedup();
    roots.retain(|root| mounted_folder(root, &mounts) == Some(true));
    roots
}

pub(in crate::misc) fn guest_children(directory: &str, mut visit: impl FnMut(&str, bool)) -> bool {
    if !guest_directory(directory) {
        return false;
    }
    let mounts = path::list_mounts();
    let mut virtual_children: Vec<&str> = Vec::new();
    let mut has_children = false;
    for (guest, _) in &mounts {
        if let Some(name) = mount_child(directory, guest) {
            if virtual_children
                .iter()
                .any(|s| s.eq_ignore_ascii_case(name))
            {
                continue;
            }
            virtual_children.push(name);
            let child = format!(r"{}\{name}", directory.trim_end_matches('\\'));
            if mounted_folder(&child, &mounts) == Some(true) {
                visit(name, true);
                has_children = true;
            }
        }
    }
    let Some(entries) =
        mapped_directory(directory, &mounts).and_then(|dir| std::fs::read_dir(dir).ok())
    else {
        return has_children;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !valid_component(name)
            || name.ends_with([' ', '.'])
            || virtual_children
                .iter()
                .any(|s| s.eq_ignore_ascii_case(name))
        {
            continue;
        }
        // DirEntry::metadata does not follow links. Account for attributes
        // set through the guest VFS as well as host dot files.
        let Ok(meta) = entry.metadata() else { continue };
        if (meta.is_dir() || meta.is_file()) && visible_attributes(&meta, name).is_some() {
            visit(name, meta.is_dir());
        }
    }
    true
}

fn visible_attributes(meta: &std::fs::Metadata, name: &str) -> Option<u32> {
    use crate::kernel32::file::{meta_attrs, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};
    let flags = meta_attrs(meta, name);
    (flags & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) == 0).then_some(flags)
}

pub(in crate::misc) enum GuestNode {
    Directory,
    File { readonly: bool },
    Missing,
}

// Recheck at the time the user presses OK. A hidden link, device or
// permission error is not a missing file eligible for Save As.
pub(in crate::misc) fn guest_node(directory: &str, name: &str) -> Option<GuestNode> {
    if !guest_directory(directory) || !valid_component(name) || name.ends_with([' ', '.']) {
        return None;
    }
    let guest = format!(r"{}\{name}", directory.trim_end_matches('\\'));
    let mounts = path::list_mounts();
    if let Some(visible) = mounted_folder(&guest, &mounts) {
        return visible.then_some(GuestNode::Directory);
    }
    let dir = mapped_directory(directory, &mounts)?;
    let file = mapped_child(&dir, name)?;
    match std::fs::symlink_metadata(&file) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(GuestNode::Missing),
        Ok(m) if m.is_dir() && local_directory(&file) => {
            visible_attributes(&m, name).map(|_| GuestNode::Directory)
        }
        Ok(m) if m.is_file() && !path::is_host_private_keystore_path(&file) => {
            Some(GuestNode::File {
                readonly: visible_attributes(&m, name)?
                    & crate::kernel32::file::FILE_ATTRIBUTE_READONLY
                    != 0,
            })
        }
        _ => None,
    }
}

fn suffix(input: &[u16], dirs_only: bool) -> Option<Vec<u16>> {
    let (directory, prefix) = split_input(input)?;
    let mut first: Option<(Vec<u16>, Vec<u16>)> = None;
    // Wine sorts the list case-insensitively and takes its first match.
    // Keep only that entry. An exact match wins over longer completions.
    guest_children(&directory, |name, is_dir| {
        if (dirs_only && !is_dir)
            || !name
                .encode_utf16()
                .map(wlower)
                .take(prefix.len())
                .eq(prefix.iter().copied())
        {
            return;
        }
        let key = name.encode_utf16().map(wlower).collect::<Vec<_>>();
        let units = name.encode_utf16().collect::<Vec<_>>();
        if first.as_ref().is_none_or(|(k, u)| (&key, &units) < (k, u)) {
            first = Some((key, units));
        }
    });
    let (_, units) = first?;
    (units.len() > prefix.len()).then(|| units[prefix.len()..].to_vec())
}

unsafe fn editable(edit: HWND) -> Option<Arc<window::Window>> {
    let control = window::get(edit as usize)?;
    if !control.class.name.eq_ignore_ascii_case("Edit") || control.tid != crate::teb::thread_id() {
        return None;
    }
    let unsupported = controls::ES_PASSWORD
        | controls::ES_READONLY
        | controls::ES_MULTILINE
        | controls::ES_NUMBER;
    let style = control.data().style;
    if style & unsupported != 0 || controls::edit_wndproc(edit, wm::EM_GETPASSWORDCHAR, 0, 0) != 0 {
        return None;
    }
    Some(control)
}

fn committed(hwnd: usize, flags: u32) {
    unsafe {
        let edit = hwnd as HWND;
        let Some(control) = editable(edit) else {
            return;
        };
        if !initialized() {
            return;
        }
        let Some(mut text) = window::internal_text(hwnd) else {
            return;
        };
        let start = text.len();
        if start == 0 || start >= 32767 {
            return;
        }
        let proc = controls::edit_wndproc;
        if proc(edit, wm::EM_GETSEL, 0, 0) as u32 != (start as u32) * 0x10001 {
            return;
        }
        let Some(mut extra) = suffix(&text, flags & FILESYS_DIRS != 0) else {
            return;
        };
        let end = start + extra.len();
        if end >= 32767 || proc(edit, wm::EM_GETLIMITTEXT, 0, 0) < end as isize {
            return;
        }
        let style = control.data().style;
        if style & controls::ES_UPPERCASE != 0 {
            extra.iter_mut().for_each(|u| *u = wupper(*u));
        } else if style & controls::ES_LOWERCASE != 0 {
            extra.iter_mut().for_each(|u| *u = wlower(*u));
        }
        if !controls::edit_accepts_insert(hwnd, &extra) {
            return;
        }
        text.extend(extra);
        text.push(0);
        // Use the original EDIT procedure as Wine does. WM_SETTEXT can
        // notify a parent which destroys the window or changes its text.
        if proc(edit, wm::SETTEXT, 0, text.as_ptr() as LPARAM) != 0
            && editable(edit).is_some_and(|w| Arc::ptr_eq(&w, &control))
            && window::internal_text(hwnd).as_deref() == Some(&text[..end])
        {
            proc(edit, wm::EM_SETSEL, start, end as LPARAM);
        }
    }
}

pub unsafe extern "win64" fn SHAutoComplete(edit: HWND, flags: DWORD) -> HRESULT {
    if editable(edit).is_none() {
        return E_INVALIDARG;
    }
    if !initialized() {
        return CO_E_NOTINITIALIZED;
    }
    let enable = match mode(flags) {
        Ok(enable) => enable,
        Err(hr) => return hr,
    };
    // USER32 releases the callback with the control. Re-registration
    // replaces its flags, and explicitly forcing both features off removes it.
    if !controls::set_edit_insert_observer(edit as usize, enable.then_some(committed), flags) {
        return E_INVALIDARG;
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::{CoInitialize, CoUninitialize};
    use crate::strings::{to_wide, to_wide_z};
    use crate::user32::{message::SendMessageW, WPARAM};
    use std::ptr::null_mut;

    const ENABLE: u32 = FILESYS_ONLY | SUGGEST_OFF | APPEND_ON;
    const DIRS: u32 = FILESYS_DIRS | SUGGEST_OFF | APPEND_ON;
    const DISABLE: u32 = FILESYS_ONLY | SUGGEST_OFF | APPEND_OFF;

    struct Window(HWND);
    impl Window {
        unsafe fn new(class: &str, style: u32) -> Self {
            let hwnd = window::CreateWindowExW(
                0,
                to_wide_z(class).as_ptr(),
                to_wide_z("").as_ptr(),
                style,
                0,
                0,
                240,
                24,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            Self(hwnd)
        }
    }
    impl Drop for Window {
        fn drop(&mut self) {
            unsafe {
                window::DestroyWindow(self.0);
            }
        }
    }

    #[test]
    fn rejects_unknown_options_ambient_sources_and_host_namespaces() {
        for invalid in [
            APPEND_ON,
            USETAB,
            ENABLE | 0x80,
            ENABLE | APPEND_OFF,
            ENABLE | SUGGEST_ON,
        ] {
            assert_eq!(mode(invalid), Err(E_INVALIDARG));
        }
        for unsupported in [
            0,
            FILESYS_ONLY,
            FILESYSTEM,
            ENABLE | URLALL,
            ENABLE | VIRTUAL_NAMESPACE,
            ENABLE | USETAB,
            FILESYS_ONLY | SUGGEST_ON | APPEND_OFF,
        ] {
            assert_eq!(mode(unsupported), Err(E_NOTIMPL));
        }
        assert_eq!(mode(ENABLE), Ok(true));
        assert_eq!(mode(DIRS), Ok(true));
        assert_eq!(mode(DISABLE), Ok(false));
        for input in [
            "",
            r"\\server\share\p",
            r"\\?\C:\x",
            r"\??\C:\x",
            r"\Device\x",
            r"C:\Temp\",
            r"C:relative",
            r"c:/tmp/../p",
            r"C:\temp\*.txt",
            r"C:\Temp\NUL.txt",
            r"C:\TEMP\COM1\test",
            "Z:/Test",
            "/tmp/example",
            "%TEMP%/abc",
            "https://example.invalid",
            "file:///tmp/f",
        ] {
            assert!(split_input(&to_wide(input)).is_none(), "{input}");
        }
        assert!(split_input(&[0xd811]).is_none());
        assert_eq!(
            split_input(&to_wide("c:/Temp/Foo")),
            Some((r"C:\Temp".into(), to_wide("foo")))
        );
    }

    #[test]
    fn requires_com_and_a_compatible_system_edit_on_this_thread() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let entry: unsafe extern "win64" fn(HWND, DWORD) -> HRESULT = SHAutoComplete;
            let address = crate::lookup("shlwapi.dll", "SHAutoComplete").unwrap();
            assert_eq!(address, entry as *const ());
            let invoke: unsafe extern "win64" fn(HWND, DWORD) -> HRESULT =
                std::mem::transmute(address);
            let edit = Window::new("Edit", 0);
            assert_eq!(invoke(edit.0, ENABLE), CO_E_NOTINITIALIZED);
            assert_eq!(CoInitialize(null_mut()), S_OK);
            assert_eq!(invoke(null_mut(), ENABLE), E_INVALIDARG);
            assert_eq!(invoke(Window::new("Static", 0).0, ENABLE), E_INVALIDARG);
            for style in [
                controls::ES_MULTILINE,
                controls::ES_PASSWORD,
                controls::ES_READONLY,
                controls::ES_NUMBER,
            ] {
                assert_eq!(invoke(Window::new("Edit", style).0, ENABLE), E_INVALIDARG);
            }
            let other = edit.0 as usize;
            std::thread::spawn(move || {
                assert_eq!(invoke(other as HWND, ENABLE), E_INVALIDARG);
            })
            .join()
            .unwrap();
            assert_eq!(invoke(edit.0, ENABLE), S_OK);
            let dead = edit.0;
            drop(edit);
            assert_eq!(invoke(dead, ENABLE), E_INVALIDARG);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn browse_virtual_parents_and_respect_hidden_and_readonly_guest_attributes() {
        use crate::kernel32::file::{
            SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
            FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
        };
        let root = std::env::temp_dir().join(format!(
            "pf-shac-vfs-{}-{}",
            std::process::id(),
            crate::teb::thread_id()
        ));
        std::fs::create_dir(&root).unwrap();
        let root = Folder(root);
        std::fs::write(root.0.join("Example.txt"), []).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\pf-parents\Profiles\Public", &root.0);
        assert!(guest_drives().iter().any(|s| s == r"Q:\"));
        assert!(!guest_drives().iter().any(|s| s == r"Z:\"));
        assert_eq!(
            suffix(&to_wide(r"Q:\pf-parents\Pro"), true),
            Some(to_wide("files"))
        );
        assert!(matches!(
            guest_node(r"Q:\pf-parents", "profiles"),
            Some(GuestNode::Directory)
        ));
        let mut subdirs = Vec::new();
        assert!(guest_children(
            r"Q:\pf-parents\Profiles",
            |name, directory| {
                if directory {
                    subdirs.push(name.to_owned());
                }
            }
        ));
        assert_eq!(subdirs, ["Public"]);
        let profile = r"Q:\pf-parents\Profiles\Public";
        std::fs::create_dir(root.0.join("Folder")).unwrap();
        std::fs::write(root.0.join("Folder").join("Entry.txt"), []).unwrap();
        let child = format!(r"{profile}\Folder");
        let directory = to_wide_z(&child);
        let nested = to_wide(&format!(r"{child}\En"));
        for flags in [
            FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_SYSTEM,
            FILE_ATTRIBUTE_NORMAL,
        ] {
            assert_ne!(
                unsafe { SetFileAttributesW(directory.as_ptr(), flags) },
                FALSE
            );
            if flags == FILE_ATTRIBUTE_NORMAL {
                assert_eq!(suffix(&nested, false), Some(to_wide("try.txt")));
            } else {
                assert_eq!(suffix(&nested, false), None);
                assert!(guest_node(&child, "Entry.txt").is_none());
                assert!(guest_node(&child, "New.txt").is_none());
            }
        }
        let file = to_wide_z(&format!(r"{profile}\Example.txt"));
        let typed = to_wide(&format!(r"{profile}\Ex"));
        for flags in [
            FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_SYSTEM,
            FILE_ATTRIBUTE_READONLY,
            FILE_ATTRIBUTE_NORMAL,
        ] {
            assert_ne!(unsafe { SetFileAttributesW(file.as_ptr(), flags) }, FALSE);
            let node = guest_node(profile, "Example.txt");
            if flags & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0 {
                assert!(node.is_none());
                assert_eq!(suffix(&typed, false), None);
            } else {
                assert!(matches!(
                    node,
                    Some(GuestNode::File { readonly }) if readonly == (flags == FILE_ATTRIBUTE_READONLY)
                ));
                assert_eq!(suffix(&typed, false), Some(to_wide("ample.txt")));
            }
        }
    }

    #[test]
    fn filesystem_autoappend_selects_only_the_new_suffix_and_respects_control_state() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let root = std::env::temp_dir().join(format!(
                "pf-shac-{}-{}",
                std::process::id(),
                crate::teb::thread_id()
            ));
            std::fs::create_dir(&root).unwrap();
            let root = Folder(root);
            std::fs::create_dir(root.0.join("Alpine")).unwrap();
            std::fs::write(root.0.join("Alpine").join("Chair"), []).unwrap();
            std::fs::write(root.0.join("Aardvark.txt"), []).unwrap();
            std::fs::write(root.0.join("Boot💾.txt"), []).unwrap();
            let _mount = path::tests::scoped_mount_for_test(r"Q:\pf-shac", &root.0);
            let _submount =
                path::tests::scoped_mount_for_test(r"Q:\pf-shac\Virtual", &root.0.join("Alpine"));
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(root.0.join("Alpine"), root.0.join("Link")).unwrap();
                assert_eq!(suffix(&to_wide(r"Q:\pf-shac\L"), true), None);
                assert_eq!(suffix(&to_wide(r"Q:\pf-shac\Link\C"), false), None);
            }
            assert_eq!(
                suffix(&to_wide(r"Q:\pf-shac\V"), true),
                Some(to_wide("irtual"))
            );
            assert_eq!(
                suffix(&to_wide(r"Q:\pf-shac\Virtual\Ch"), false),
                Some(to_wide("air"))
            );
            assert_eq!(suffix(&to_wide(r"Q:\pf-shac\Alpine"), false), None);
            assert_eq!(CoInitialize(null_mut()), S_OK);
            let edit = Window::new("Edit", 0);
            let hwnd = edit.0;
            let send = |m, w, l| SendMessageW(hwnd, m, w, l);
            let base = r"q:\pf-shac\";
            let pos = base.len() + 1;
            let begin = |ch: u8| {
                assert_ne!(
                    window::SetWindowTextW(hwnd, to_wide_z(base).as_ptr()),
                    FALSE
                );
                send(wm::EM_SETSEL, base.len(), -1);
                send(wm::CHAR, ch as WPARAM, 0);
            };
            let check = |value: &str, start: usize| {
                let expected = to_wide(&format!("{base}{value}"));
                assert_eq!(window::internal_text(hwnd as usize).unwrap(), expected);
                assert_eq!(
                    send(wm::EM_GETSEL, 0, 0) as usize,
                    start | (expected.len() << 16)
                );
            };
            assert_eq!(SHAutoComplete(hwnd, ENABLE), S_OK);
            assert_eq!(SHAutoComplete(hwnd, ENABLE | URLALL), E_NOTIMPL);
            begin(b'a');
            check("aardvark.txt", pos);
            send(wm::CHAR, b'L' as WPARAM, 0);
            check("aLpine", pos + 1);
            send(wm::CHAR, 8, 0);
            check("aL", pos + 1);
            begin(b'B');
            check("Boot💾.txt", pos);
            assert_eq!(SHAutoComplete(hwnd, DIRS), S_OK);
            begin(b'A');
            check("Alpine", pos);
            begin(b'B');
            check("B", pos);
            send(wm::EM_LIMITTEXT, pos + 2, 0);
            begin(b'a');
            check("a", pos);
            send(wm::EM_LIMITTEXT, 128, 0);
            assert!(controls::set_edit_input_filter(
                hwnd as usize,
                None,
                Some(to_wide("p"))
            ));
            begin(b'a');
            check("a", pos);
            assert!(controls::set_edit_input_filter(hwnd as usize, None, None));
            send(wm::EM_SETPASSWORDCHAR, b'*' as WPARAM, 0);
            begin(b'a');
            check("a", pos);
            send(wm::EM_SETPASSWORDCHAR, 0, 0);
            assert_eq!(SHAutoComplete(hwnd, DISABLE), S_OK);
            begin(b'a');
            check("a", pos);
            drop(edit);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
