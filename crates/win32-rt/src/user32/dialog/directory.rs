//! Directory dialogs. Adapted from Wine 12.0-rc2 dlls/user32/dialog.c,
//! Copyright 1993, 1994, 1996 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Directory changes and enumeration use the runtime's guest filesystem.
//! No pointer into a guest buffer or stack string survives an asynchronous call.

use super::*;
use crate::kernel32::file::SetCurrentDirectoryW;
use crate::strings;

const DDL_DIRECTORY: u32 = 0x10;
const DDL_POSTMSGS: u32 = 0x2000;
const DDL_DRIVES: u32 = 0x4000;
const DDL_EXCLUSIVE: u32 = 0x8000;
const ERROR_NO_WILDCARD_CHARACTERS: u32 = 1417;
const LB_RESETCONTENT: u32 = 0x184;
const LB_DIR: u32 = 0x18d;
const CB_RESETCONTENT: u32 = 0x14b;
const CB_DIR: u32 = 0x145;

unsafe fn mask(spec: &str) -> Option<String> {
    if spec.is_empty() {
        return Some("*".into());
    }
    if !spec.contains(['*', '?']) {
        if SetCurrentDirectoryW(strings::to_wide_z(spec).as_ptr()) == FALSE {
            set_error(ERROR_NO_WILDCARD_CHARACTERS);
            return None;
        }
        return Some("*".into());
    }
    let split = spec.rfind(['\\', '/', ':']).map_or(0, |n| n + 1);
    if split != 0 && SetCurrentDirectoryW(strings::to_wide_z(&spec[..split]).as_ptr()) == FALSE {
        return None;
    }
    Some(spec[split..].to_owned())
}

// A posted LB_DIR or CB_DIR must outlive its caller, PeekMessage, queue
// removal and a potentially reentrant subclass dispatch. Only our own
// allocations enter this registry. Guest-supplied LPWSTRs are never adopted.
type InputKey = (usize, u32, LPARAM);
struct PostedInput {
    _wide: Vec<u16>,
    pending: usize,
    removed: usize,
    active: usize,
}
static INPUTS: OnceLock<Mutex<HashMap<InputKey, PostedInput>>> = OnceLock::new();

pub(in crate::user32) fn retain_directory_input(hwnd: usize, msg: u32, lp: LPARAM) {
    if !matches!(msg, LB_DIR | CB_DIR) || lp == 0 {
        return;
    }
    let Some(inputs) = INPUTS.get() else { return };
    if let Some(entry) = inputs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(&(hwnd, msg, lp))
    {
        entry.pending = entry.pending.saturating_add(1);
    }
}

/// A PM_NOREMOVE peek can itself be dispatched. Only GetMessage and a
/// removing PeekMessage move a reference from the queue into a caller MSG.
pub(in crate::user32) fn removed_directory_input(hwnd: usize, msg: u32, lp: LPARAM) {
    if !matches!(msg, LB_DIR | CB_DIR) || lp == 0 {
        return;
    }
    let Some(inputs) = INPUTS.get() else { return };
    if let Some(entry) = inputs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(&(hwnd, msg, lp))
    {
        if entry.pending != 0 {
            entry.pending -= 1;
            entry.removed = entry.removed.saturating_add(1);
        }
    }
}

pub(in crate::user32) struct DispatchInput(InputKey);

impl Drop for DispatchInput {
    fn drop(&mut self) {
        let Some(inputs) = INPUTS.get() else { return };
        let mut inputs = inputs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = inputs.get_mut(&self.0) else { return };
        entry.active -= 1;
        if entry.pending == 0 && entry.removed == 0 && entry.active == 0 {
            inputs.remove(&self.0);
        }
    }
}

pub(in crate::user32) fn take_directory_input(hwnd: usize, msg: u32, lp: LPARAM) -> Option<DispatchInput> {
    if !matches!(msg, LB_DIR | CB_DIR) || lp == 0 {
        return None;
    }
    let key = (hwnd, msg, lp);
    let mut inputs = INPUTS.get()?.lock().unwrap_or_else(|e| e.into_inner());
    let entry = inputs.get_mut(&key)?;
    entry.removed = entry.removed.saturating_sub(1);
    entry.active += 1;
    Some(DispatchInput(key))
}

pub(super) fn forget(hwnd: usize) {
    let Some(inputs) = INPUTS.get() else { return };
    inputs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|&(target, _, _), entry| {
            if target != hwnd {
                return true;
            }
            entry.pending = 0;
            entry.removed = 0;
            // WM_NCDESTROY may itself be sent from inside the guest subclass.
            entry.active != 0
        });
}

fn post_input(hwnd: usize, msg: u32, flags: u32, mut wide: Vec<u16>) -> bool {
    let lp = wide.as_mut_ptr() as LPARAM;
    let key = (hwnd, msg, lp);
    let inputs = INPUTS.get_or_init(Default::default);
    {
        let mut inputs = inputs.lock().unwrap_or_else(|e| e.into_inner());
        // At most 10,000 distinct MAX_PATH masks can be retained even if
        // the receiver repeatedly removes messages without dispatching.
        if inputs.len() >= 10_000 {
            set_error(1816); // ERROR_NOT_ENOUGH_QUOTA
            return false;
        }
        inputs.insert(
            key,
            PostedInput {
                _wide: wide,
                pending: 0,
                removed: 0,
                active: 0,
            },
        );
    }
    // post_message retains the input before exposing the MSG to the queue.
    if message::post_message(hwnd, msg, flags as WPARAM, lp) == FALSE {
        inputs.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        return false;
    }
    true
}

fn fill(h: usize, combo: bool, mask: &str, mut flags: u32) -> bool {
    let (reset, dir) = if combo {
        (CB_RESETCONTENT, CB_DIR)
    } else {
        (LB_RESETCONTENT, LB_DIR)
    };
    let post = flags & DDL_POSTMSGS != 0;
    if post {
        if message::post_message(h, reset, 0, 0) == FALSE {
            return false;
        }
    } else {
        send_message(h, reset, 0, 0);
    }
    let add = |attrs: u32, pattern: &str| {
        let wide = strings::to_wide_z(pattern);
        if post {
            post_input(h, dir, attrs, wide)
        } else {
            send_message(h, dir, attrs as WPARAM, wide.as_ptr() as LPARAM);
            true
        }
    };
    if flags & !DDL_POSTMSGS == DDL_DRIVES {
        flags |= DDL_EXCLUSIVE;
    }
    if flags & DDL_DIRECTORY != 0 {
        if flags & DDL_EXCLUSIVE == 0 && !add(flags & !(DDL_DIRECTORY | DDL_DRIVES), mask) {
            return false;
        }
        // Directory names are listed independently of the file mask.
        add((flags & (DDL_DIRECTORY | DDL_DRIVES)) | DDL_EXCLUSIVE, "*.*")
    } else {
        add(flags, mask)
    }
}

pub(super) unsafe fn list(
    hdlg: HWND,
    spec: *mut u8,
    id: i32,
    label: i32,
    flags: u32,
    combo: bool,
    unicode: bool,
) -> BOOL {
    if !window::exists(hdlg as usize) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let target = if id != 0 {
        let item = GetDlgItem(hdlg, id) as usize;
        if item == 0 {
            return FALSE;
        }
        if !controls::directory_target(item, combo) {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
        Some(item)
    } else {
        None
    };
    let input = if spec.is_null() {
        String::new()
    } else {
        let Some(text) = guest::text(spec, !unicode, 260) else {
            set_error(e::NOACCESS);
            return FALSE;
        };
        text
    };
    let Some(pattern) = mask(&input) else { return FALSE };
    if let Some(h) = target {
        if !fill(h, combo, &pattern, flags) {
            return FALSE;
        }
    }
    if label != 0 {
        let lower = crate::path::cwd().to_lowercase();
        let text = strings::to_wide_z(&lower);
        SetDlgItemTextW(hdlg, label, text.as_ptr());
    }
    if !spec.is_null() {
        // As in DlgDirList, the input is a writable MAX_PATH path-spec buffer.
        let upper: Vec<u16> = pattern.encode_utf16().map(strings::wupper).collect();
        if unicode {
            if !guest::valid(spec as usize, (upper.len() + 1) * 2, true) {
                set_error(e::NOACCESS);
                return FALSE;
            }
            for (i, u) in upper.iter().copied().chain([0]).enumerate() {
                spec.cast::<u16>().add(i).write_unaligned(u);
            }
        } else {
            let upper = String::from_utf16_lossy(&upper);
            if upper.len() >= 260 || !guest::valid(spec as usize, upper.len() + 1, true) {
                set_error(e::NOACCESS);
                return FALSE;
            }
            strings::write_ansi_buf(&upper, spec, upper.len() + 1);
        }
    }
    TRUE
}

pub(super) unsafe fn select(hdlg: HWND, out: *mut u8, capacity: i32, id: i32, combo: bool, unicode: bool) -> BOOL {
    if out.is_null() || capacity <= 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let item = GetDlgItem(hdlg, id) as usize;
    if item == 0 {
        return FALSE;
    }
    // Snapshot one row. A length query followed by an unbounded LB_GETTEXT
    // could race a selection change or a reentrant list subclass.
    let Some(mut text) = controls::directory_selection(item, combo) else {
        return FALSE;
    };
    let directory = match text.as_slice() {
        [91, 45, drive, 45, 93] => {
            text = vec![*drive, b':' as u16];
            true
        }
        [91, .., 93] => {
            text.remove(0);
            if let Some(end) = text.last_mut() {
                *end = b'\\' as u16;
            }
            true
        }
        _ => {
            if !text.contains(&(b'.' as u16)) {
                text.push(b'.' as u16);
            }
            false
        }
    };
    if unicode {
        let mut count = text.len().min(capacity as usize - 1);
        if count > 0 && count < text.len() && (0xd800..=0xdbff).contains(&text[count - 1]) {
            count -= 1;
        }
        if !guest::valid(out as usize, (count + 1) * 2, true) {
            set_error(e::NOACCESS);
            return FALSE;
        }
        std::ptr::copy_nonoverlapping(text.as_ptr().cast::<u8>(), out, count * 2);
        out.cast::<u16>().add(count).write_unaligned(0);
    } else {
        let ansi = String::from_utf16_lossy(&text);
        let mut count = ansi.len().min(capacity as usize - 1);
        while !ansi.is_char_boundary(count) {
            count -= 1;
        }
        if !guest::valid(out as usize, count + 1, true) {
            set_error(e::NOACCESS);
            return FALSE;
        }
        strings::write_ansi_buf(&ansi[..count], out, count + 1);
    }
    // FALSE also means a regular file was selected and copied successfully.
    directory as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{EXPORTS, TEST_SERIAL};
    use std::ptr::{null, null_mut};

    const LB_GETCOUNT: u32 = 0x18b;
    const LB_FINDSTRINGEXACT: u32 = 0x1a2;
    const LB_SETCURSEL: u32 = 0x186;
    const CB_GETCOUNT: u32 = 0x146;
    const CB_SETCURSEL: u32 = 0x14e;
    const CB_FINDSTRINGEXACT: u32 = 0x158;

    struct Fixture(std::path::PathBuf, String);
    impl Drop for Fixture {
        fn drop(&mut self) {
            crate::path::set_cwd(&self.1);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    unsafe fn control(parent: HWND, class: &str, id: usize) -> HWND {
        let class = strings::to_wide_z(class);
        let style = if parent.is_null() { ws::POPUP } else { ws::CHILD };
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            null(),
            style,
            2,
            2,
            200,
            120,
            parent,
            id,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        h
    }

    unsafe fn choose(h: HWND, combo: bool, label: &str) {
        let label = strings::to_wide_z(label);
        let msg = if combo { CB_FINDSTRINGEXACT } else { LB_FINDSTRINGEXACT };
        let index = SendMessageW(h, msg, usize::MAX, label.as_ptr() as LPARAM);
        assert!(index >= 0);
        let msg = if combo { CB_SETCURSEL } else { LB_SETCURSEL };
        assert_eq!(SendMessageW(h, msg, index as usize, 0), index);
    }

    #[test]
    fn directory_dialog_uses_guest_mounts_and_preserves_posted_mask() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!("user32-dir-{}-{unique}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            let fixture = Fixture(root, crate::path::cwd());
            std::fs::write(fixture.0.join("Example.txt"), b"a").unwrap();
            std::fs::write(fixture.0.join("Noext"), b"b").unwrap();
            std::fs::create_dir(fixture.0.join("Folder")).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\user32-directories", &fixture.0);
            let hwnd = control(null_mut(), "Static", 0);
            let list = control(hwnd, "ListBox", 1);
            let combo = control(hwnd, "ComboBox", 2);
            let label = control(hwnd, "Static", 3);

            let mut buf = [0xaau8; 522];
            let ptr = buf.as_mut_ptr().add(1).cast::<u16>();
            assert!(strings::write_wide_buf(r"Q:\user32-directories\*.txt", ptr, 260).0);
            assert_eq!(DlgDirListW(hwnd, ptr, 1, 3, DDL_DIRECTORY), TRUE);
            assert_eq!(strings::from_wide(ptr), "*.TXT");
            assert_eq!(
                window::internal_text(label as usize).unwrap(),
                strings::to_wide(r"q:\user32-directories")
            );
            choose(list, false, "Example.txt");
            assert_eq!(DlgDirSelectExW(hwnd, ptr, 260, 1), FALSE);
            assert_eq!(strings::from_wide(ptr), "Example.txt");
            choose(list, false, "[Folder]");
            assert_eq!(DlgDirSelectExW(hwnd, ptr, 260, 1), TRUE);
            assert_eq!(strings::from_wide(ptr), "Folder\\");
            assert_eq!((buf[0], buf[521]), (0xaa, 0xaa));

            let mut bytes = [0u8; 260];
            strings::write_ansi_buf("*.none", bytes.as_mut_ptr(), bytes.len());
            assert_eq!(DlgDirListA(hwnd, bytes.as_mut_ptr(), 1, 0, 0), TRUE);
            assert_eq!(SendMessageW(list, LB_GETCOUNT, 0, 0), 0);
            assert_eq!(DlgDirSelectExA(hwnd, bytes.as_mut_ptr(), 260, 1), FALSE);
            assert_eq!(strings::from_ansi(bytes.as_ptr()), "*.NONE");
            strings::write_ansi_buf("Noext", bytes.as_mut_ptr(), bytes.len());
            assert_eq!(DlgDirListA(hwnd, bytes.as_mut_ptr(), 1, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_WILDCARD_CHARACTERS);

            strings::write_ansi_buf("No*", bytes.as_mut_ptr(), bytes.len());
            assert_eq!(DlgDirListComboBoxA(hwnd, bytes.as_mut_ptr(), 2, 0, DDL_POSTMSGS), TRUE);
            bytes.fill(0xff);
            let mut msg = MSG::default();
            assert_eq!(SendMessageW(combo, CB_GETCOUNT, 0, 0), 0);
            let peek = |m: &mut MSG, remove| message::PeekMessageW(m, combo, CB_DIR, CB_RESETCONTENT, remove);
            assert_eq!(peek(&mut msg, 0), TRUE);
            assert_eq!(msg.message, CB_RESETCONTENT);
            assert_eq!(peek(&mut msg, message::PM_REMOVE), TRUE);
            message::DispatchMessageW(&msg);
            assert_eq!(peek(&mut msg, 0), TRUE);
            assert_eq!(msg.message, CB_DIR);
            message::DispatchMessageW(&msg);
            assert_eq!(SendMessageW(combo, CB_GETCOUNT, 0, 0), 1);
            SendMessageW(combo, CB_RESETCONTENT, 0, 0);
            assert_eq!(peek(&mut msg, message::PM_REMOVE), TRUE);
            assert_eq!(msg.message, CB_DIR);
            assert_eq!(strings::from_wide(msg.lparam as LPCWSTR), "No*");
            let key = (combo as usize, msg.message, msg.lparam);
            let retained = || INPUTS.get().unwrap().lock().unwrap().contains_key(&key);
            assert!(retained());
            assert_eq!(message::PostMessageA(combo, CB_DIR, msg.wparam, msg.lparam), TRUE);
            message::DispatchMessageW(&msg);
            assert_eq!(SendMessageW(combo, CB_GETCOUNT, 0, 0), 1);
            assert!(retained());
            assert_eq!(peek(&mut msg, message::PM_REMOVE), TRUE);
            assert_eq!(msg.lparam, key.2);
            message::DispatchMessageA(&msg);
            assert!(!retained());
            assert_eq!(SendMessageW(combo, CB_GETCOUNT, 0, 0), 2);
            choose(combo, true, "Noext");
            assert_eq!(DlgDirSelectComboBoxExA(hwnd, bytes.as_mut_ptr(), 260, 2), FALSE);
            assert_eq!(strings::from_ansi(bytes.as_ptr()), "Noext.");

            assert_eq!(DlgDirListComboBoxW(hwnd, null_mut(), 2, 0, DDL_DRIVES), TRUE);
            choose(combo, true, "[-q-]");
            assert_eq!(DlgDirSelectComboBoxExW(hwnd, ptr, 260, 2), TRUE);
            assert_eq!(strings::from_wide(ptr), "q:");
            assert_eq!(DlgDirSelectComboBoxExW(hwnd, ptr, 0, 2), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(DlgDirListW(hwnd, ptr, 99, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::CONTROL_ID_NOT_FOUND);
            assert_eq!(DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn directory_dialog_exports_use_win64_string_and_handle_types() {
        let _: unsafe extern "win64" fn(HWND, LPWSTR, i32, i32, u32) -> BOOL = DlgDirListW;
        let _: unsafe extern "win64" fn(HWND, LPSTR, i32, i32) -> BOOL = DlgDirSelectComboBoxExA;
        for (name, ptr) in [
            ("DlgDirListA", DlgDirListA as *const ()),
            ("DlgDirListW", DlgDirListW as *const ()),
            ("DlgDirListComboBoxA", DlgDirListComboBoxA as *const ()),
            ("DlgDirListComboBoxW", DlgDirListComboBoxW as *const ()),
            ("DlgDirSelectExA", DlgDirSelectExA as *const ()),
            ("DlgDirSelectExW", DlgDirSelectExW as *const ()),
            ("DlgDirSelectComboBoxExA", DlgDirSelectComboBoxExA as *const ()),
            ("DlgDirSelectComboBoxExW", DlgDirSelectComboBoxExW as *const ()),
        ] {
            assert!(EXPORTS.iter().any(|e| e.name == name && e.ptr.0 == ptr), "{name}");
        }
    }
}
