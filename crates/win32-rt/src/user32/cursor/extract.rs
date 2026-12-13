//! PrivateExtractIcons and PrivateExtractIconEx, adapted from Wine 12.0-rc2
//! dlls/user32/exticon.c and dlls/user32/tests/resource.c. Copyright 2000
//! Juergen Schmied, 2004 Ferenc Wagner, 2003-2004 Mike McCormack.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Only static ICO and PE32/PE32+ RT_GROUP_ICON resources are supported.
//! A PE image is opened as guest data and never loaded as an executable.

use super::*;
use crate::kernel32::{file::SearchPathW, memory::inaccessible, sysinfo::SYSTEM_DIR};
use crate::types::err;
use crate::user32::misc::GetSystemMetrics;
use crate::user32::resources::{open_disk, Name, Resources, MAX_BYTES};
use std::os::unix::fs::FileExt;
use std::ptr::{null, null_mut};

const GROUP: Name<'static> = Name::Id(RT_GROUP_ICON);
const SUPPORTED_FLAGS: u32 = 0x02 | 0x10 | LR_DEFAULTSIZE; // LR_COLOR | LR_LOADFROMFILE

enum Library {
    BuiltinShell,
    Ico(Vec<u8>),
    Pe(Resources),
}

/// Return the zero-based group index for a shell association. A negative
/// index names an RT_GROUP_ICON id, not the child RT_ICON image resource.
pub(crate) unsafe fn icon_group_index(file: LPCWSTR, index: i32) -> Option<usize> {
    let library = Library::open(file.cast(), false).ok()?;
    if matches!(library, Library::BuiltinShell) {
        return crate::misc::shell32::builtin_icon_index(index);
    }
    library.start(index).filter(|&i| i < library.count())
}

/// Decode the exact, already-open disk object a shell caller has
/// validated. Resolving the path a second time could select different data.
pub(crate) unsafe fn file_icon(
    file: &std::fs::File,
    path: &str,
    index: i32,
    width: i32,
    height: i32,
) -> Option<usize> {
    if !(0..=1024).contains(&width) || !(0..=1024).contains(&height) {
        return None;
    }
    let library = Library::from_file(file, path).ok()?;
    let mut handle = 0;
    let n = library.extract(index, width, height, &mut handle, null_mut(), 1, 0);
    (n == 1 && handle != 0).then_some(handle)
}

/// One page of privately owned 48-pixel previews. A malformed group
/// leaves just its own cell empty. The picker can continue with later
/// groups while the same VFS file and checked PE offsets remain in use.
pub(crate) unsafe fn icon_previews(file: LPCWSTR, start: usize, out: &mut [usize]) {
    out.fill(0);
    let Ok(library) = Library::open(file.cast(), false) else {
        return;
    };
    let limit = library.count().saturating_sub(start).min(256);
    for (offset, slot) in out.iter_mut().take(limit).enumerate() {
        let group = start + offset;
        if matches!(library, Library::BuiltinShell) {
            let mut handle = 0;
            if crate::misc::shell32::extract_builtin_icons(
                group as i32,
                48,
                48,
                &mut handle,
                null_mut(),
                1,
                0,
            ) == 1
            {
                *slot = handle;
            }
        } else if let Some((mut data, _)) = library.frame(group, 48, 48, 0) {
            // The scaled preview is authoritative. Do not retain the
            // potentially much larger encoded resource behind each cell.
            data.raw_data = Vec::new();
            data.is_png = false;
            *slot = icon_api::install_image(data);
        }
    }
}

/// Reverse an RT_ICON child ID from ExtractAssociatedIconEx. Different
/// group resources can share an image, so choose the first group whose
/// normal size/depth selection produces that exact image.
pub(crate) unsafe fn icon_group_by_image(
    file: LPCWSTR,
    id: u16,
    cx: i32,
    cy: i32,
) -> Option<usize> {
    if !(0..=1024).contains(&cx) || !(0..=1024).contains(&cy) {
        return None;
    }
    let library = Library::open(file.cast(), false).ok()?;
    match &library {
        Library::BuiltinShell if id == 0 => None,
        Library::BuiltinShell => crate::misc::shell32::builtin_icon_index(-(id as i32)),
        Library::Ico(_) => (library.frame(0, cx, cy, 0)?.1 == id as u32).then_some(0),
        Library::Pe(pe) => {
            pe.get(Name::Id(RT_ICON), Name::Id(id))?;
            // A malformed tree can alias the same enormous directory from
            // every group. Limit the aggregate parsing work to one PE budget.
            let mut remaining = MAX_BYTES;
            for index in 0..pe.count(GROUP) {
                let Some(group) = pe.at(GROUP, index) else {
                    continue;
                };
                if group.len() < 6 {
                    continue;
                }
                let count = u16::from_le_bytes([group[4], group[5]]) as usize;
                remaining = remaining.checked_sub((6 + 14 * count).min(group.len()))?;
                if Library::entry(group, cx, cy).is_some_and(|(entry, _, _)| entry.icon_id == id) {
                    return Some(index);
                }
            }
            None
        }
    }
}

/// Matching a name alone is insufficient. A guest can supply a real
/// shell32.dll or mount a different file at the system path.
pub(super) fn builtin_shell_base(handle: usize) -> Option<usize> {
    let loader = crate::try_loader()?;
    let base = if handle & 3 != 0 {
        loader.datafile_mapping(handle)?.0
    } else {
        handle
    };
    if !loader.is_builtin_module(base)
        || loader.get_module_handle(Some("shell32.dll")) != Some(base)
    {
        return None;
    }
    let expected = format!(r"{}\shell32.dll", SYSTEM_DIR);
    loader
        .module_path(Some(base))?
        .replace('/', "\\")
        .eq_ignore_ascii_case(&expected)
        .then_some(base)
}

/// The loader materializes its synthetic PE at the guest System32 path.
/// Only the exact resource-free bytes of that live image can stand in for
/// the built-in icon set. A changed byte requires ordinary PE processing.
pub(super) unsafe fn same_image(file: &std::fs::File, base: usize, len: usize) -> bool {
    if len == 0
        || len > MAX_BYTES
        || file.metadata().ok().map(|m| m.len()) != Some(len as u64)
        || inaccessible(base, len, false).is_some()
    {
        return false;
    }
    let mut disk = [0u8; 4096];
    let mut image = [0u8; 4096];
    for offset in (0..len).step_by(disk.len()) {
        let n = (len - offset).min(disk.len());
        if file.read_exact_at(&mut disk[..n], offset as u64).is_err()
            || crate::kernel32::memory::read_guest_io_bytes(
                (base + offset) as *const u8,
                &mut image[..n],
            )
            .is_err()
            || disk[..n] != image[..n]
        {
            return false;
        }
    }
    true
}

unsafe fn materialized_builtin(file: &std::fs::File, path: &str) -> bool {
    let system = format!(r"{}\shell32.dll", SYSTEM_DIR);
    if !path.replace('/', "\\").eq_ignore_ascii_case(&system) {
        return false;
    }
    let Some(loader) = crate::try_loader() else {
        return false;
    };
    let Some(base) = loader
        .get_module_handle(Some("shell32.dll"))
        .and_then(builtin_shell_base)
    else {
        return false;
    };
    let Some((size, _)) = loader.module_image_info(base) else {
        return false;
    };
    same_image(file, base, size as usize)
}

impl Library {
    unsafe fn open(path: *const u8, ansi: bool) -> Result<Self, u32> {
        let Some(name) = image_file::file_name(path, ansi) else {
            set_error(e::INVALID_PARAMETER);
            return Err(u32::MAX);
        };
        let mut resolved = [0u16; 260];
        let name_w = crate::strings::to_wide_z(&name);
        let len = SearchPathW(
            null(),
            name_w.as_ptr(),
            null(),
            resolved.len() as u32,
            resolved.as_mut_ptr(),
            null_mut(),
        ) as usize;
        if len == 0 {
            // Never mask a broken or inaccessible on-disk library.
            let system_shell = format!(r"{}\shell32.dll", SYSTEM_DIR);
            if crate::teb::last_error() == err::ERROR_FILE_NOT_FOUND
                && (name.eq_ignore_ascii_case("shell32.dll")
                    || name.replace('/', "\\").eq_ignore_ascii_case(&system_shell))
            {
                return Ok(Self::BuiltinShell);
            }
            return Err(u32::MAX);
        }
        if len >= resolved.len() {
            return Err(u32::MAX);
        }
        let path = String::from_utf16_lossy(&resolved[..len]);
        let file = open_disk(&path).map_err(|code| {
            set_error(code);
            0u32
        })?;
        Self::from_file(file.file(), &path)
    }

    unsafe fn from_file(file: &std::fs::File, path: &str) -> Result<Self, u32> {
        if materialized_builtin(file, path) {
            return Ok(Self::BuiltinShell);
        }
        let mut header = [0; 6];
        file.read_exact_at(&mut header, 0).map_err(|_| 0u32)?;
        if header[..4] == [0, 0, 1, 0] {
            let entries = u16::from_le_bytes([header[4], header[5]]) as usize;
            let len = file.metadata().map_err(|_| 0u32)?.len() as usize;
            if entries == 0 || !(6 + entries * 16..=MAX_BYTES).contains(&len) {
                return Err(0);
            }
            let mut bytes = vec![0; len];
            file.read_exact_at(&mut bytes, 0).map_err(|_| 0u32)?;
            Ok(Self::Ico(bytes))
        } else {
            Resources::from_file(file).map(Self::Pe).ok_or(0)
        }
    }

    fn count(&self) -> usize {
        match self {
            Self::BuiltinShell => unsafe {
                crate::misc::shell32::extract_builtin_icons(0, 0, 0, null_mut(), null_mut(), 0, 0)
                    as usize
            },
            Self::Ico(_) => 1,
            Self::Pe(pe) => pe.count(GROUP),
        }
    }

    fn start(&self, index: i32) -> Option<usize> {
        if index >= 0 {
            return Some(index as usize);
        }
        match self {
            Self::Pe(pe) => pe.index(GROUP, Name::Id(index.unsigned_abs().try_into().ok()?)),
            Self::Ico(_) if index == -1 => Some(0),
            _ => None,
        }
    }

    fn entry(group: &[u8], w: i32, h: i32) -> Option<(GrpIconDirEntry, i32, i32)> {
        if !group.starts_with(&[0, 0, 1, 0]) || group.len() < 6 {
            return None;
        }
        let count = u16::from_le_bytes([group[4], group[5]]) as usize;
        if count == 0 || group.len() < 6 + 14 * count {
            return None;
        }
        let entries = parse_group_icon_dir(group);
        let select_w = if w == 0 {
            unsafe { GetSystemMetrics(11) }
        } else {
            w
        };
        let select_h = if h == 0 {
            unsafe { GetSystemMetrics(12) }
        } else {
            h
        };
        let best = icon_api::select_entry(
            entries
                .iter()
                .enumerate()
                .map(|(i, e)| (e.width as i32, e.height as i32, e.bpp, i as i32)),
            true,
            select_w,
            select_h,
            32,
        );
        Some((*entries.get(best as usize)?, select_w, select_h))
    }

    fn frame(&self, group: usize, w: i32, h: i32, flags: u32) -> Option<(IconData, u32)> {
        let pe = match self {
            Self::Ico(bytes) => return image_file::decode(bytes, true, w, h, flags, true),
            Self::Pe(pe) => pe,
            Self::BuiltinShell => return None,
        };
        let group = pe.at(GROUP, group)?;
        let (entry, select_w, select_h) = Self::entry(group, w, h)?;
        let image = pe.get(Name::Id(RT_ICON), Name::Id(entry.icon_id))?;
        let mut data =
            decode_icon_resource_bytes(image, true, entry.width, entry.height, entry.bpp, false)?;
        let width = if w == 0 && flags & LR_DEFAULTSIZE == 0 {
            data.width
        } else {
            select_w as u32
        };
        let height = if h == 0 && flags & LR_DEFAULTSIZE == 0 {
            data.height
        } else {
            select_h as u32
        };
        resize_icon_data(&mut data, width, height);
        Some((data, entry.icon_id as u32))
    }

    unsafe fn extract(
        &self,
        index: i32,
        cx: i32,
        cy: i32,
        out: *mut usize,
        ids: *mut u32,
        count: u32,
        flags: u32,
    ) -> u32 {
        if out.is_null() && ids.is_null() {
            return self.count() as u32;
        }
        // Vista rejects odd sized pairs. Never round up into the caller's
        // next output element, even if another version of Windows did.
        let pair = cx as u32 >> 16 != 0 && cy as u32 >> 16 != 0;
        if count == 0 || (pair && count & 1 != 0) {
            return 0;
        }
        if flags & !SUPPORTED_FLAGS != 0 {
            set_error(err::ERROR_NOT_SUPPORTED);
            return 0;
        }
        let sizes = [
            (cx & 0xffff, cy & 0xffff),
            ((cx >> 16) & 0xffff, (cy >> 16) & 0xffff),
        ];
        let per_group = if pair { 2 } else { 1 };
        if sizes[..per_group]
            .iter()
            .any(|&(w, h)| w > 1024 || h > 1024)
        {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        if matches!(self, Self::BuiltinShell) {
            return crate::misc::shell32::extract_builtin_icons(
                index, cx, cy, out, ids, count, flags,
            );
        }
        let start = self.start(index).unwrap_or(usize::MAX);
        let n = self
            .count()
            .saturating_sub(start)
            .saturating_mul(per_group)
            .min(count as usize);
        if !valid_outputs(out, ids, n.max(1)) {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        if !ids.is_null() {
            ids.write_unaligned(u32::MAX);
        }
        let mut written = 0;
        let mut remaining = MAX_BYTES;
        for group in 0..n / per_group {
            let mut frames = Vec::with_capacity(per_group);
            for &(w, h) in &sizes[..per_group] {
                let Some((frame, id)) = self.frame(start + group, w, h, flags) else {
                    set_error(err::ERROR_INVALID_DATA);
                    return written as u32;
                };
                // A corrupt directory can refer to the same large image over
                // and over. Bound retained raster data per extraction request.
                let bytes = frame.raw_data.len()
                    + frame.bgra_pixels.len()
                    + frame.and_mask.len()
                    + frame.mono_xor.as_ref().map_or(0, Vec::len);
                let Some(left) = remaining.checked_sub(bytes) else {
                    set_error(err::ERROR_NOT_ENOUGH_MEMORY);
                    return written as u32;
                };
                remaining = left;
                frames.push((frame, id));
            }
            // Publish a complete group only. Unreturned handles never escape.
            for (frame, id) in frames {
                if !out.is_null() {
                    out.add(written)
                        .write_unaligned(icon_api::install_image(frame));
                }
                if !ids.is_null() {
                    ids.add(written).write_unaligned(id);
                }
                written += 1;
            }
        }
        written as u32
    }

    unsafe fn extract_ex(
        &self,
        index: i32,
        large: *mut usize,
        small: *mut usize,
        count: u32,
    ) -> u32 {
        if index == -1 {
            return self.count() as u32;
        }
        if count == 0 || (large.is_null() && small.is_null()) {
            return 0;
        }
        let (cx, cy) = (GetSystemMetrics(11), GetSystemMetrics(12));
        let (sx, sy) = (GetSystemMetrics(49), GetSystemMetrics(50));
        if large.is_null() {
            return self.extract(index, sx, sy, small, null_mut(), count, 0);
        }
        if small.is_null() {
            return self.extract(index, cx, cy, large, null_mut(), count, 0);
        }
        let n = self.count().min(count as usize);
        if n == 0 || !valid_outputs(large, small, n) {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        let mut handles = vec![0usize; n * 2];
        let got = self.extract(
            index,
            cx | (sx << 16),
            cy | (sy << 16),
            handles.as_mut_ptr(),
            null_mut(),
            handles.len() as u32,
            0,
        );
        if got & 1 != 0 {
            DestroyIcon(handles[got as usize - 1]);
        }
        for (i, pair) in handles[..got as usize].chunks_exact(2).enumerate() {
            large.add(i).write_unaligned(pair[0]);
            small.add(i).write_unaligned(pair[1]);
        }
        // Wine's one-pair fast path returns the number of handles. The
        // multi-group path returns the number of entries in each array.
        if count == 1 {
            got & !1
        } else {
            got / 2
        }
    }
}

unsafe fn valid_outputs<T>(left: *mut usize, right: *mut T, n: usize) -> bool {
    let a = n * std::mem::size_of::<usize>();
    let b = n * std::mem::size_of::<T>();
    let valid = |p: *mut u8, size| {
        p.is_null()
            || (inaccessible(p as usize, size, true).is_none()
                && crate::heap::size(p.cast()).is_none_or(|len| len >= size))
    };
    valid(left.cast(), a)
        && valid(right.cast(), b)
        && (left.is_null()
            || right.is_null()
            || left as usize + a <= right as usize
            || right as usize + b <= left as usize)
}

pub unsafe extern "win64" fn PrivateExtractIconsW(
    name: LPCWSTR,
    index: i32,
    cx: i32,
    cy: i32,
    out: *mut usize,
    ids: *mut u32,
    count: u32,
    flags: u32,
) -> u32 {
    match Library::open(name.cast(), false) {
        Ok(library) => library.extract(index, cx, cy, out, ids, count, flags),
        Err(ret) => ret,
    }
}

pub unsafe extern "win64" fn PrivateExtractIconsA(
    name: LPCSTR,
    index: i32,
    cx: i32,
    cy: i32,
    out: *mut usize,
    ids: *mut u32,
    count: u32,
    flags: u32,
) -> u32 {
    match Library::open(name.cast(), true) {
        Ok(library) => library.extract(index, cx, cy, out, ids, count, flags),
        Err(ret) => ret,
    }
}

pub unsafe extern "win64" fn PrivateExtractIconExW(
    name: LPCWSTR,
    index: i32,
    large: *mut usize,
    small: *mut usize,
    count: u32,
) -> u32 {
    match Library::open(name.cast(), false) {
        Ok(library) => library.extract_ex(index, large, small, count),
        Err(ret) => ret,
    }
}

pub unsafe extern "win64" fn PrivateExtractIconExA(
    name: LPCSTR,
    index: i32,
    large: *mut usize,
    small: *mut usize,
    count: u32,
) -> u32 {
    match Library::open(name.cast(), true) {
        Ok(library) => library.extract_ex(index, large, small, count),
        Err(ret) => ret,
    }
}
