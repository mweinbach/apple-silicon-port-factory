//! Window and desktop enumeration, adapted from Wine 12.0-rc2
//! dlls/win32u/{window,winstation}.c, server/{window,winstation}.c and include/ntuser.h.
//! Copyright 1993-1994, 2001-2002, 2005 Alexandre Julliard and
//! 2021 Jacek Caban for CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;
use crate::user32::ws;
use std::collections::HashSet;
use u32_misc::station::{self, Request, Target};

const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as i32;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xc000_0023u32 as i32;
const STATUS_NO_MEMORY: NTSTATUS = 0xc000_0017u32 as i32;
const HWND_BOTTOM: usize = 1;

/// A Win64 OBJECT_ATTRIBUTES. Client pointers and alignment padding are
/// carried verbatim, but no security descriptor is installed by this runtime.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ObjectAttributes {
    pub length: u32,
    pub _pad: u32,
    pub root: usize,
    pub name: *const UnicodeString,
    pub attributes: u32,
    pub _pad2: u32,
    pub security: *const c_void,
    pub qos: *const c_void,
}
const _: () = assert!(std::mem::size_of::<ObjectAttributes>() == 48);

fn object_error(code: u32) -> usize {
    crate::teb::set_last_error(code);
    0
}

unsafe fn named_object(
    ptr: *const ObjectAttributes,
    desktop: bool,
    create: bool,
    access: u32,
) -> usize {
    const OBJ_INHERIT: u32 = 2;
    const OBJ_CASE_INSENSITIVE: u32 = 0x40;
    const OBJ_OPENIF: u32 = 0x80;
    const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
    if !gdi32::guest_buffer(ptr, 1, false) {
        return object_error(err::ERROR_INVALID_PARAMETER);
    }
    let attrs = ptr.read_unaligned();
    if attrs.length as usize != std::mem::size_of::<ObjectAttributes>()
        || !gdi32::guest_buffer(attrs.name, 1, false)
    {
        return object_error(err::ERROR_INVALID_PARAMETER);
    }
    let supported = OBJ_CASE_INSENSITIVE | OBJ_INHERIT | if create { OBJ_OPENIF } else { 0 };
    if attrs.attributes & !supported != 0 || !attrs.security.is_null() || !attrs.qos.is_null() {
        log::warn!("NtUser desktop or station: unsupported object attributes {:#x}, security descriptor or QoS", attrs.attributes);
        return object_error(err::ERROR_NOT_SUPPORTED);
    }
    let name = attrs.name.read_unaligned();
    if name.length >= 260 * 2 {
        return object_error(ERROR_FILENAME_EXCED_RANGE);
    }
    let count = name.length as usize / 2;
    if count == 0
        || name.length % 2 != 0
        || name.length > name.maximum_length
        || !gdi32::guest_buffer(name.buffer, count, false)
    {
        return object_error(err::ERROR_INVALID_PARAMETER);
    }
    let units = crate::strings::read_wide_slice(name.buffer, count);
    let Ok(name) = String::from_utf16(&units) else {
        return object_error(err::ERROR_INVALID_PARAMETER);
    };
    let insensitive = attrs.attributes & OBJ_CASE_INSENSITIVE != 0;
    let (target, name) = if desktop {
        (Target::Desktop(attrs.root), name.as_str())
    } else {
        // Accept a local name or an absolute station path in this PEB's
        // session. The runtime has no object manager directory handles.
        if attrs.root != 0 {
            return object_error(err::ERROR_INVALID_HANDLE);
        }
        let short = if name.starts_with('\\') {
            let session: u32 =
                crate::teb::field(crate::teb::peb(), crate::teb::peb_off::SESSION_ID);
            let dir = format!("\\Sessions\\{session}\\Windows\\WindowStations\\");
            if !name
                .get(..dir.len())
                .is_some_and(|s| s == dir || (insensitive && s.eq_ignore_ascii_case(&dir)))
            {
                return object_error(err::ERROR_FILE_NOT_FOUND);
            }
            &name[dir.len()..]
        } else {
            &name
        };
        (Target::Station, short)
    };
    let operation = if !create {
        Request::Open
    } else if attrs.attributes & OBJ_OPENIF != 0 {
        Request::OpenIf
    } else {
        Request::Create
    };
    station::open(
        name,
        target,
        operation,
        insensitive,
        attrs.attributes & OBJ_INHERIT != 0,
        access,
    )
}

pub unsafe extern "win64" fn NtUserOpenDesktop(
    attrs: *const ObjectAttributes,
    flags: u32,
    access: u32,
) -> usize {
    if flags != 0 {
        log::warn!("NtUserOpenDesktop: unsupported flags {flags:#x}");
        return object_error(err::ERROR_NOT_SUPPORTED);
    }
    named_object(attrs, true, false, access)
}

pub unsafe extern "win64" fn NtUserCreateDesktopEx(
    attrs: *const ObjectAttributes,
    device: *const UnicodeString,
    mode: *const u8,
    flags: u32,
    access: u32,
    heap_size: u32,
) -> usize {
    if !device.is_null() || !mode.is_null() {
        return object_error(err::ERROR_INVALID_PARAMETER);
    }
    if flags != 0 || heap_size != 0 {
        log::warn!("NtUserCreateDesktopEx: unsupported flags {flags:#x} or heap size {heap_size}");
        return object_error(err::ERROR_NOT_SUPPORTED);
    }
    named_object(attrs, true, true, access)
}

pub unsafe extern "win64" fn NtUserOpenWindowStation(
    attrs: *const ObjectAttributes,
    access: u32,
) -> usize {
    named_object(attrs, false, false, access)
}

pub unsafe extern "win64" fn NtUserCreateWindowStation(
    attrs: *const ObjectAttributes,
    access: u32,
    arg3: u32,
    arg4: u32,
    arg5: u32,
    arg6: u32,
    arg7: u32,
) -> usize {
    // Only the ordinary USER32 form is documented by the pinned caller.
    if arg3 | arg4 | arg5 | arg6 | arg7 != 0 {
        log::warn!("NtUserCreateWindowStation: nondefault client parameters are unavailable");
        return object_error(err::ERROR_NOT_SUPPORTED);
    }
    named_object(attrs, false, true, access)
}

fn enumeration_error(code: u32) -> NTSTATUS {
    match code {
        err::ERROR_ACCESS_DENIED => 0xc000_0022u32 as i32,
        _ => STATUS_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn NtUserBuildNameList(
    station: usize,
    capacity: u32,
    out: *mut u8,
    needed: *mut u32,
) -> NTSTATUS {
    // This buffer holds byte size, total entry count, whole NUL-terminated
    // names, then a second NUL. Even on truncation the entry count is total.
    const HEADER_WITH_FINAL_NUL: u32 = 10;
    if capacity <= HEADER_WITH_FINAL_NUL {
        return STATUS_INVALID_HANDLE;
    }
    let names = match station::names(station) {
        Ok(names) => names,
        Err(code) => return enumeration_error(code),
    };
    let mut required = HEADER_WITH_FINAL_NUL;
    let mut written = HEADER_WITH_FINAL_NUL;
    let mut entries = 0;
    for name in &names {
        let bytes = (name.encode_utf16().count() as u32 + 1) * 2;
        let Some(total) = required.checked_add(bytes) else {
            return STATUS_NO_MEMORY;
        };
        required = total;
        if required <= capacity {
            written = total;
            entries += 1;
        }
    }
    if !gdi32::guest_buffer(out, written as usize, true) || !gdi32::guest_buffer(needed, 1, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    out.cast::<u32>().write_unaligned(written);
    out.add(4).cast::<u32>().write_unaligned(names.len() as u32);
    let mut dst = out.add(8).cast::<u16>();
    for name in names.iter().take(entries) {
        for unit in name.encode_utf16().chain([0]) {
            dst.write_unaligned(unit);
            dst = dst.add(1);
        }
    }
    dst.write_unaligned(0);
    needed.write_unaligned(required);
    if written == required {
        STATUS_SUCCESS
    } else {
        STATUS_BUFFER_TOO_SMALL
    }
}

fn children_of(parent: usize) -> Vec<usize> {
    match parent {
        window::DESKTOP_HWND => window::top_level_windows(),
        window::HWND_MESSAGE => window::message_only_windows(),
        _ => window::children_of(parent),
    }
}

fn descendants(parent: usize, filter_roots: bool) -> Vec<usize> {
    // Preorder in the USER32 z-order. Avoid both recursion on guest-created
    // trees and revisiting a handle if the tree changes during enumeration.
    let mut result = Vec::new();
    let mut seen = HashSet::from([parent]);
    let mut todo = children_of(parent);
    if filter_roots {
        todo.retain(|&h| window::non_immersive(h));
    }
    todo.reverse();
    while let Some(hwnd) = todo.pop() {
        if seen.insert(hwnd) {
            result.push(hwnd);
            todo.extend(window::children_of(hwnd).into_iter().rev());
        }
    }
    result
}

fn siblings_from(hwnd: usize) -> Option<Vec<usize>> {
    if hwnd == window::DESKTOP_HWND {
        let mut roots = vec![hwnd];
        if !window::message_only_windows().is_empty() {
            roots.push(window::HWND_MESSAGE);
        }
        return Some(roots);
    }
    if hwnd == window::HWND_MESSAGE {
        return Some(vec![hwnd]);
    }
    let parent = {
        let window = window::get(hwnd)?;
        let data = window.data();
        if data.message_only {
            window::HWND_MESSAGE
        } else if data.style & ws::CHILD != 0 {
            data.parent
        } else {
            window::DESKTOP_HWND
        }
    };
    let mut siblings = children_of(parent);
    let start = siblings.iter().position(|&other| other == hwnd)?;
    siblings.drain(..start);
    Some(siblings)
}

pub unsafe extern "win64" fn NtUserBuildHwndList(
    desktop: usize,
    hwnd: HWND,
    children: BOOL,
    non_immersive: BOOL,
    thread: u32,
    capacity: u32,
    out: *mut HWND,
    size: *mut u32,
) -> NTSTATUS {
    let hwnd = hwnd as usize;
    let current = crate::teb::thread_id();
    let hosting = if desktop == 0 {
        true
    } else {
        match station::desktop_has_windows(desktop) {
            Ok(hosting) => hosting,
            Err(code) => return enumeration_error(code),
        }
    };
    if (!matches!(hwnd, 0 | window::DESKTOP_HWND | window::HWND_MESSAGE) && !window::exists(hwnd))
        || (thread != 0
            && thread != current
            && crate::thread::find_by_tid(thread).is_none()
            && message::queue_of(thread).is_none()
            && window::windows_of_thread(thread).is_empty())
    {
        return STATUS_INVALID_HANDLE;
    }
    if !gdi32::guest_buffer(size, 1, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    // win32kfull 26100.863 RVAs 61493, 1d9a58 and 6b835: the kernel
    // consults the process bit, never the caller-writable TEB copy. The
    // recursive call at 6b859 drops the filter flag after the first level.
    let filter = non_immersive != FALSE && !window::WINDOW_FILTER_DISABLED.load(
        std::sync::atomic::Ordering::Acquire,
    );
    // A specified desktop
    // takes precedence over a valid input HWND. A null HWND alone selects
    // just the top level even when the children argument is true.
    let mut entries = if !hosting || (desktop != 0 && children != FALSE) {
        Vec::new()
    } else if desktop != 0 || hwnd == 0 {
        window::top_level_windows()
    } else if children != FALSE {
        descendants(hwnd, filter)
    } else {
        let Some(siblings) = siblings_from(hwnd) else {
            return STATUS_INVALID_HANDLE;
        };
        siblings
    };
    if filter && (children == FALSE || hwnd == 0 || desktop != 0) {
        entries.retain(|&h| window::non_immersive(h));
    }
    if thread != 0 {
        entries.retain(|&h| window::get(h).is_some_and(|w| w.tid == thread));
    }
    let Some(required) = u32::try_from(entries.len())
        .ok()
        .and_then(|n| n.checked_add(1))
    else {
        return STATUS_NO_MEMORY;
    };
    if capacity < required {
        size.write_unaligned(required);
        return STATUS_BUFFER_TOO_SMALL;
    }
    if !gdi32::guest_buffer(out, required as usize, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    for (i, &handle) in entries.iter().enumerate() {
        out.add(i).write_unaligned(handle as HWND);
    }
    out.add(entries.len()).write_unaligned(HWND_BOTTOM as HWND);
    size.write_unaligned(required);
    STATUS_SUCCESS
}
