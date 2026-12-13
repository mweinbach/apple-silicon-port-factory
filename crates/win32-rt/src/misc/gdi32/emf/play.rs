//! Enhanced metafile rendering and enumeration, adapted from Wine
//! 12.0-rc2 dlls/gdi32/enhmetafile.c. Copyright 1998 Douglas Ridgway,
//! 1999 Huw D M Davies. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Each invocation owns its handle table and a separate set of objects to
//! release. A callback may edit its record, recurse or delete the original
//! HENHMETAFILE. Never hold a GDI lock or borrow across guest code.

use super::{dword, enhanced_metafile_bits, fail, BAD, LIMIT, NO_MEMORY};
use crate::misc::gdi32::{self as gdi, guest_buffer, wmf, GdiRect, Obj, POINT, XFORM};
use crate::types::{err, BOOL, FALSE, TRUE};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

mod mapping;
mod render;
use mapping::Mapping;

type Checked<T> = Result<T, u32>;
const UNSUPPORTED: u32 = err::ERROR_NOT_SUPPORTED;
const INVALID: u32 = err::ERROR_INVALID_PARAMETER;

fn complete(result: Checked<()>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(code) => fail(code) as BOOL,
    }
}

#[derive(Clone, Copy)]
struct Record<'a>(&'a [u8]);
impl<'a> Record<'a> {
    fn data(self, at: usize, size: usize) -> Checked<&'a [u8]> {
        self.0.get(at..at.checked_add(size).ok_or(BAD)?).ok_or(BAD)
    }
    fn u(self, at: usize) -> Checked<u32> {
        Ok(dword(self.data(at, 4)?, 0))
    }
    fn i(self, at: usize) -> Checked<i32> {
        Ok(self.u(at)? as i32)
    }
    fn f(self, at: usize) -> Checked<f32> {
        let n = f32::from_bits(self.u(at)?);
        n.is_finite().then_some(n).ok_or(BAD)
    }
    fn matrix(self, at: usize) -> Checked<XFORM> {
        Ok(XFORM {
            eM11: self.f(at)?,
            eM12: self.f(at + 4)?,
            eM21: self.f(at + 8)?,
            eM22: self.f(at + 12)?,
            eDx: self.f(at + 16)?,
            eDy: self.f(at + 20)?,
        })
    }
}

#[derive(Clone, Copy)]
struct Table {
    base: *mut usize,
    count: usize,
    hdc: usize,
}

struct Frame {
    table: Table,
    record: (usize, usize),
    owned: HashSet<usize>,
    mapping: Mapping,
    saved: Vec<(i32, Mapping)>,
}
thread_local! {static FRAMES:RefCell<Vec<Frame>>=const{RefCell::new(Vec::new())};}

impl Table {
    fn frame<T>(self, action: impl FnOnce(&mut Frame) -> T) -> Option<T> {
        FRAMES.with(|frames| {
            frames
                .borrow_mut()
                .iter_mut()
                .rev()
                .find(|f| f.table.base == self.base && f.table.hdc == self.hdc)
                .map(action)
        })
    }

    fn bounded(self, ptr: usize, bytes: usize) -> bool {
        let Some(end) = ptr.checked_add(bytes) else {
            return false;
        };
        let base = self.base as usize;
        let Some(stop) = base.checked_add(self.count * size_of::<usize>()) else {
            return false;
        };
        FRAMES.with(|frames| {
            frames.borrow().iter().all(|f| {
                let table = f.table.base as usize;
                let limit = table + f.table.count * size_of::<usize>();
                let (record, size) = f.record;
                let last = record + size;
                if base < limit
                    && stop > table
                    && (base != table || stop > limit || self.hdc != f.table.hdc)
                {
                    return false;
                }
                if ptr < last && end > record && (ptr < record || end > last) {
                    return false;
                }
                !(base < last && stop > record || ptr < limit && end > table)
            })
        })
    }

    unsafe fn slot(self, id: u32) -> Checked<*mut usize> {
        if id == 0 || id as usize >= self.count {
            return Err(BAD);
        }
        Ok(self.base.add(id as usize))
    }

    unsafe fn object(self, id: u32) -> Checked<usize> {
        let handle = if id & 0x8000_0000 != 0 {
            gdi::GetStockObject((id & 0x7fff_ffff) as i32)
        } else {
            self.slot(id)?.read_unaligned()
        };
        if handle == 0 || gdi::GetObjectType(handle) == 0 {
            return Err(BAD);
        }
        Ok(handle)
    }

    unsafe fn create(self, id: u32, make: impl FnOnce() -> usize) -> Checked<()> {
        let slot = self.slot(id)?;
        if slot.read_unaligned() != 0 {
            return Err(BAD);
        }
        if self
            .frame(|f| f.owned.len() >= u16::MAX as usize || f.owned.try_reserve(1).is_err())
            .unwrap_or(false)
        {
            return Err(NO_MEMORY);
        }
        let handle = make();
        if handle == 0 {
            return Err(0);
        }
        slot.write_unaligned(handle);
        self.frame(|f| {
            f.owned.insert(handle);
        });
        Ok(())
    }

    unsafe fn delete(self, id: u32) -> Checked<()> {
        let slot = self.slot(id)?;
        let handle = slot.read_unaligned();
        if handle == 0 || self.frame(|f| !f.owned.contains(&handle)).unwrap_or(false) {
            return Err(BAD);
        }
        if gdi::DeleteObject(handle) == FALSE {
            return Err(0);
        }
        slot.write_unaligned(0);
        self.frame(|f| {
            f.owned.remove(&handle);
        });
        Ok(())
    }

    unsafe fn save(self) -> Checked<()> {
        if self
            .frame(|f| f.saved.len() >= 256 || f.saved.try_reserve(1).is_err())
            .unwrap_or(false)
        {
            return Err(NO_MEMORY);
        }
        let level = gdi::SaveDC(self.hdc);
        if level <= 0 {
            return Err(0);
        }
        self.frame(|f| f.saved.push((level, f.mapping.clone())));
        Ok(())
    }

    unsafe fn restore(self, which: i32) -> Checked<()> {
        let lookup = self.frame(|f| {
            let n = if which < 0 {
                f.saved.len().checked_sub(which.unsigned_abs() as usize)?
            } else {
                (which as usize).checked_sub(1)?
            };
            f.saved.get(n).map(|(level, _)| (n, *level))
        });
        let (index, level) = lookup.unwrap_or(Some((0, which))).ok_or(BAD)?;
        if gdi::RestoreDC(self.hdc, level) == FALSE {
            return Err(0);
        }
        self.frame(|f| {
            f.mapping = f.saved[index].1.clone();
            f.saved.truncate(index);
        });
        Ok(())
    }
}

unsafe fn visit(
    table: Table,
    mut bits: &[u8],
    callback: Option<(usize, isize)>,
    active: Option<&AtomicBool>,
) -> Checked<()> {
    let mut scratch = Vec::new();
    while !bits.is_empty() {
        let size = Record(bits).u(4)? as usize;
        if size < 8 || size > bits.len() {
            return Err(BAD);
        }
        let (record, next) = bits.split_at(size);
        if let Some((proc_, data)) = callback {
            if !wmf::valid_callback(proc_) {
                return Err(INVALID);
            }
            scratch.clear();
            scratch.try_reserve(size).map_err(|_| NO_MEMORY)?;
            scratch.extend_from_slice(record);
            let ptr = scratch.as_mut_ptr() as usize;
            table.frame(|f| f.record = (ptr, size));
            let result = crate::call_guest8(
                proc_,
                table.hdc as u64,
                table.base as u64,
                ptr as u64,
                table.count as u64,
                data as u64,
                0,
                0,
                0,
            );
            table.frame(|f| f.record = (0, 0));
            if result as i32 == FALSE {
                return Err(0);
            }
        } else {
            render::apply(table, Record(record))?;
        }
        if active.is_some_and(|t| t.load(Ordering::Acquire)) {
            return Err(995);
        }
        bits = next;
    }
    Ok(())
}

unsafe fn enumerate(
    hdc: usize,
    hmf: usize,
    callback: Option<(usize, isize)>,
    rect: *const GdiRect,
) -> Checked<()> {
    let bits = enhanced_metafile_bits(hmf).ok_or(err::ERROR_INVALID_HANDLE)?;
    if FRAMES.with(|f| f.borrow().len() >= 64) {
        return Err(NO_MEMORY);
    }
    if callback.is_some_and(|(p, _)| !wmf::valid_callback(p)) {
        return Err(INVALID);
    }
    if hdc == 0 && callback.is_none() {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let active = wmf::playback(hdc)?;
    let target = if hdc != 0 {
        if !guest_buffer(rect, 1, false) {
            return Err(INVALID);
        }
        Some(rect.read_unaligned())
    } else {
        None
    };
    let count = dword(&bits, 56) as u16 as usize;
    let mut handles = vec![0usize; count];
    handles[0] = hmf;
    let table = Table {
        base: handles.as_mut_ptr(),
        count,
        hdc,
    };
    let frame = Frame {
        table,
        record: (0, 0),
        owned: HashSet::new(),
        mapping: Mapping::new(hdc, Record(&bits), target)?,
        saved: Vec::new(),
    };
    let saved = if hdc == 0 {
        0
    } else {
        let level = gdi::SaveDC(hdc);
        if level <= 0 {
            return Err(0);
        }
        if let Err(code) = frame.mapping.setup(hdc) {
            gdi::RestoreDC(hdc, level);
            return Err(code);
        }
        level
    };

    FRAMES.with(|frames| frames.borrow_mut().push(frame));
    let mut result = visit(table, &bits, callback, active.as_deref());
    let last = crate::teb::last_error();
    let finished = FRAMES.with(|frames| frames.borrow_mut().pop().unwrap());
    if saved > 0 && gdi::RestoreDC(hdc, saved) == FALSE && result.is_ok() {
        result = Err(err::ERROR_INVALID_HANDLE);
    }
    for h in finished.owned {
        gdi::DeleteObject(h);
    }
    crate::teb::set_last_error(last);
    result
}

pub unsafe extern "win64" fn EnumEnhMetaFile(
    hdc: usize,
    hmf: usize,
    callback: usize,
    data: isize,
    rect: *const GdiRect,
) -> BOOL {
    complete(enumerate(hdc, hmf, Some((callback, data)), rect))
}

pub unsafe extern "win64" fn PlayEnhMetaFile(hdc: usize, hmf: usize, rect: *const GdiRect) -> BOOL {
    complete(enumerate(hdc, hmf, None, rect))
}

unsafe fn play_one(table: Table, record: *const u8) -> Checked<()> {
    if table.hdc == 0 {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let _active = wmf::playback(table.hdc)?;
    if table.count > u16::MAX as usize
        || (table.count != 0 && !guest_buffer(table.base, table.count, true))
    {
        return Err(INVALID);
    }
    if !table.bounded(record as usize, 8) || !guest_buffer(record, 8, false) {
        return Err(INVALID);
    }
    let size = record.add(4).cast::<u32>().read_unaligned() as usize;
    if !(8..=LIMIT).contains(&size)
        || size % 4 != 0
        || !table.bounded(record as usize, size)
        || !guest_buffer(record, size, false)
    {
        return Err(BAD);
    }
    let mut copy = Vec::new();
    copy.try_reserve_exact(size).map_err(|_| NO_MEMORY)?;
    copy.extend_from_slice(std::slice::from_raw_parts(record, size));
    if dword(&copy, 4) as usize != size {
        return Err(BAD);
    }
    render::apply(table, Record(&copy))
}

pub unsafe extern "win64" fn PlayEnhMetaFileRecord(
    hdc: usize,
    handles: *mut usize,
    record: *const u8,
    count: u32,
) -> BOOL {
    complete(play_one(
        Table {
            hdc,
            base: handles,
            count: count as usize,
        },
        record,
    ))
}

#[cfg(test)]
mod tests {
    use crate::misc::gdi32::*;
    use std::ptr::null;

    unsafe fn file(records: &[&[u32]]) -> usize {
        let mut words = vec![
            1,
            108,
            0,
            0,
            10,
            10,
            0,
            0,
            100,
            100,
            0x464d4520,
            0x10000,
            0,
            records.len() as u32 + 2,
            3,
            0,
            0,
            0,
            1000,
            1000,
            100,
            100,
            0,
            0,
            0,
            100000,
            100000,
        ];
        for record in records {
            words.extend_from_slice(record);
        }
        words.extend([14, 20, 0, 16, 20]);
        words[12] = words.len() as u32 * 4;
        SetEnhMetaFileBits(words[12], words.as_ptr().cast())
    }

    #[test]
    fn playback_scales_frame_restores_callers_dc_and_limits_relative_saves() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bmp = CreateCompatibleBitmap(dc, 32, 32);
            let old = SelectObject(dc, bmp);
            let brush = GetCurrentObject(dc, OBJ_BRUSH);
            let dest = GdiRect {
                left: 4,
                top: 6,
                right: 24,
                bottom: 26,
            };
            let h = file(&[
                &[39, 24, 1, 0, 0x334455, 0],
                &[37, 12, 1],
                &[37, 12, 0x80000008],
                &[43, 24, 1, 1, 9, 9],
                &[33, 8],
                &[10, 16, 1, 1],
                &[15, 20, 2, 2, 0x112233],
                &[34, 12, u32::MAX],
                &[15, 20, 3, 3, 0x556677],
            ]);
            assert_ne!(h, 0);
            assert_eq!(PlayEnhMetaFile(dc, h, null()), FALSE);
            assert_eq!(EnumEnhMetaFile(dc, h, 0, 0, &dest), FALSE);
            assert_eq!(GetCurrentObject(dc, OBJ_BRUSH), brush);
            assert_eq!(SetBkColor(dc, 0x112233), 0xffffff);
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(PlayEnhMetaFile(dc, h, &dest), TRUE);
            assert_eq!(GetPixel(dc, 7, 9), 0x334455);
            assert_eq!(GetPixel(dc, 6, 8), 0x112233);
            assert_eq!(GetPixel(dc, 10, 12), 0x556677);
            assert_eq!(GetPixel(dc, 5, 9), 0);
            assert_eq!(GetBkColor(dc), 0x112233);
            assert_eq!(GetCurrentObject(dc, OBJ_BRUSH), brush);
            assert_eq!(GetGraphicsMode(dc), 1);
            assert_eq!(DeleteEnhMetaFile(h), TRUE);
            let wrong = file(&[&[34, 12, u32::MAX]]);
            assert_eq!(PlayEnhMetaFile(dc, wrong, &dest), FALSE);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(RestoreDC(dc, -1), FALSE);
            assert_eq!(DeleteEnhMetaFile(wrong), TRUE);
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
        }
    }

    #[test]
    fn standalone_record_checks_table_size_and_payload_extent_before_mutation() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut data = [0u8; 18];
            let table = data.as_mut_ptr().add(1).cast::<usize>();
            let mut command = [39u32, 24, 1, 0, 0xaabbcc, 0];
            let raw = command.as_ptr().cast();
            assert_eq!(PlayEnhMetaFileRecord(dc, table, raw, 1), FALSE);
            assert_eq!(data, [0; 18]);
            command[1] = 20;
            assert_eq!(
                PlayEnhMetaFileRecord(dc, table, command.as_ptr().cast(), 2),
                FALSE
            );
            assert_eq!(data, [0; 18]);
            command[1] = 24;
            assert_eq!(
                PlayEnhMetaFileRecord(dc, table, command.as_ptr().cast(), 2),
                TRUE
            );
            let brush = table.add(1).read_unaligned();
            assert_eq!(GetObjectType(brush), OBJ_BRUSH);
            assert_eq!(
                PlayEnhMetaFileRecord(dc, table, [40u32, 12, 1].as_ptr().cast(), 2),
                TRUE
            );
            assert_eq!(GetObjectType(brush), 0);
            assert_eq!(data, [0; 18]);
            assert_eq!(
                PlayEnhMetaFileRecord(dc, table, [3u32, 28, 0, 0, 10, 10, 4].as_ptr().cast(), 2),
                FALSE
            );
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
