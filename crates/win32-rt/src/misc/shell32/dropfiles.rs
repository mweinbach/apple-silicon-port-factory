//! DROPFILES layout and shell32 query semantics from Wine 12.0-rc2,
//! dlls/shell32/shellole.c, Copyright 1997 Marcus Meissner and
//! 1998 Juergen Schmied. SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::memory::{GlobalLock, GlobalSize, GlobalUnlock};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::types::*;

// The HDROP can be movable. Keep it locked until all reads, including
// conversion of the requested file name, have completed.
pub(super) struct GlobalView {
    handle: HANDLE,
    pub(super) data: *const u8,
    pub(super) size: usize,
}

impl GlobalView {
    pub(super) unsafe fn lock(handle: HANDLE) -> Option<Self> {
        let data = GlobalLock(handle);
        if data.is_null() {
            return None;
        }
        Some(Self {
            handle,
            data: data.cast(),
            size: GlobalSize(handle),
        })
    }

    pub(super) unsafe fn word<T: Copy>(&self, pos: usize) -> Option<T> {
        if pos.checked_add(std::mem::size_of::<T>())? > self.size {
            return None;
        }
        Some(self.data.add(pos).cast::<T>().read_unaligned())
    }
}

impl Drop for GlobalView {
    fn drop(&mut self) {
        unsafe {
            GlobalUnlock(self.handle);
        }
    }
}

const HEADER: usize = 20;

pub(super) unsafe fn point(handle: HANDLE, pt: *mut i32) -> BOOL {
    if pt.is_null() {
        return FALSE;
    }
    let Some(view) = GlobalView::lock(handle) else {
        return FALSE;
    };
    if view.size < HEADER {
        return FALSE;
    }
    pt.write_unaligned(view.word::<i32>(4).unwrap());
    pt.add(1).write_unaligned(view.word::<i32>(8).unwrap());
    (view.word::<BOOL>(12) == Some(FALSE)) as BOOL
}

enum Query {
    Count(u32),
    Name(Vec<u16>),
}

unsafe fn query(handle: HANDLE, index: u32) -> Option<Query> {
    let view = GlobalView::lock(handle)?;
    let mut pos = view.word::<u32>(0)? as usize;
    let wide = view.word::<BOOL>(16)? != FALSE;
    let stride = if wide { 2 } else { 1 };
    if pos < HEADER || pos >= view.size {
        return None;
    }
    let mut n = 0;
    loop {
        let start = pos;
        loop {
            let unit = if wide {
                view.word::<u16>(pos)?
            } else {
                view.word::<u8>(pos)? as u16
            };
            if unit == 0 {
                break;
            }
            pos += stride;
        }
        if start == pos {
            return (index == u32::MAX).then_some(Query::Count(n));
        }
        if n == index {
            let name = if wide {
                let mut name = Vec::with_capacity((pos - start) / 2);
                for offset in (start..pos).step_by(2) {
                    name.push(view.word::<u16>(offset)?);
                }
                name
            } else {
                mb_to_wide(
                    0,
                    0,
                    std::slice::from_raw_parts(view.data.add(start), pos - start),
                )
                .ok()?
            };
            return Some(Query::Name(name));
        }
        pos += stride;
        n = n.checked_add(1)?;
    }
}

unsafe fn copy_name<T: Copy + Default>(src: &[T], out: *mut T, capacity: u32) -> u32 {
    if out.is_null() || capacity == 0 {
        return src.len() as u32;
    }
    let n = src.len().min(capacity as usize - 1);
    std::ptr::copy_nonoverlapping(
        src.as_ptr().cast::<u8>(),
        out.cast(),
        n * std::mem::size_of::<T>(),
    );
    out.add(n).write_unaligned(T::default());
    n as u32
}

pub(super) unsafe fn wide(handle: HANDLE, index: u32, out: *mut u16, capacity: u32) -> u32 {
    match query(handle, index) {
        Some(Query::Count(n)) => n,
        Some(Query::Name(name)) => copy_name(&name, out, capacity),
        None => 0,
    }
}

pub(super) unsafe fn ansi(handle: HANDLE, index: u32, out: *mut u8, capacity: u32) -> u32 {
    match query(handle, index) {
        Some(Query::Count(n)) => n,
        Some(Query::Name(name)) => match wide_to_mb(0, 0, &name, None) {
            Ok((bytes, _)) => copy_name(&bytes, out, capacity),
            Err(_) => 0,
        },
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DragFinish, DragQueryFileA, DragQueryFileW, DragQueryPoint};
    use super::*;
    use crate::kernel32::memory::GlobalAlloc;
    use std::ptr::null_mut;

    #[test]
    fn file_list_queries_are_bounded_and_convert_between_encodings() {
        unsafe {
            for wide in [false, true] {
                let names = "One\0Other\0\0";
                let bytes = if wide {
                    names
                        .encode_utf16()
                        .flat_map(u16::to_le_bytes)
                        .collect::<Vec<_>>()
                } else {
                    names.as_bytes().to_vec()
                };
                let handle = GlobalAlloc(0x42, 21 + bytes.len());
                let p = GlobalLock(handle).cast::<u8>();
                assert!(!p.is_null());
                p.cast::<u32>().write_unaligned(21);
                p.add(4).cast::<i32>().write_unaligned(-12);
                p.add(8).cast::<i32>().write_unaligned(7);
                p.add(12).cast::<BOOL>().write_unaligned(wide as BOOL);
                p.add(16).cast::<BOOL>().write_unaligned(wide as BOOL);
                p.add(21)
                    .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
                GlobalUnlock(handle);
                assert_eq!(DragQueryFileW(handle, u32::MAX, null_mut(), 0), 2);
                assert_eq!(DragQueryFileA(handle, 1, null_mut(), 0), 5);
                let mut out = [0xffu8; 16];
                let w = out.as_mut_ptr().add(1).cast::<u16>();
                assert_eq!(DragQueryFileW(handle, 1, w, 3), 2);
                assert_eq!(&out[..8], &[255, b'O', 0, b't', 0, 0, 0, 255]);
                assert_eq!(DragQueryFileA(handle, 0, out.as_mut_ptr(), 4), 3);
                assert_eq!(&out[..4], b"One\0");
                assert_eq!(DragQueryFileA(handle, 2, out.as_mut_ptr(), 8), 0);
                assert_eq!(&out[..4], b"One\0");
                let point = out.as_mut_ptr().add(1).cast::<i32>();
                assert_eq!(DragQueryPoint(handle, point), (!wide) as BOOL);
                assert_eq!(
                    (point.read_unaligned(), point.add(1).read_unaligned()),
                    (-12, 7)
                );
                let p = GlobalLock(handle).cast::<u32>();
                p.write_unaligned(u32::MAX);
                GlobalUnlock(handle);
                assert_eq!(DragQueryFileW(handle, 0, null_mut(), 0), 0);
                DragFinish(handle);
            }
        }
    }
}
