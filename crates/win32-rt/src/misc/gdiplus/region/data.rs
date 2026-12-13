//! GDI+ region data and path records. Adapted from Wine 12.0-rc2
//! dlls/gdiplus/region.c and dlls/gdiplus/graphicspath.c.
//! Copyright (C) 2008 Google (Lei Zhang), 2013 Dmitry Timoshkov,
//! 2007 Google (Evan Stade) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::geometry::{PathData, Vertex};
use super::*;
use crate::misc::gdi32::guest_buffer;

const MAGIC: u32 = 0xdbc01002;
const RECT: u32 = 0x10000000;
const PATH: u32 = 0x10000001;
const EMPTY: u32 = 0x10000002;
const INFINITE: u32 = 0x10000003;
const INT_PATH: u32 = 0x4000;
const MAX_NODES: usize = 1 << 18;
const MAX_POINTS: usize = 1 << 20;
const MAX_DATA: usize = 64 * 1024 * 1024;

// Region records are prefix expressions. Store leaves with their original
// floating coordinates and control points. Flat storage avoids recursively
// evaluating or dropping a deeply nested stream supplied by a guest.
#[derive(Clone)]
enum Item {
    Op(u32),
    Leaf(Region),
}
pub(super) struct Expression {
    prefix: Vec<Item>,
    pub(super) raster: RegionData,
    points: usize,
}

impl Region {
    fn nodes(&self) -> usize {
        if let Self::Combined(expr) = self {
            expr.prefix.len()
        } else {
            1
        }
    }
    fn point_count(&self) -> usize {
        match self {
            Self::Path(path) => path.entries.len(),
            Self::Scans(scans) => scans.rects.len().saturating_mul(4),
            Self::Combined(expr) => expr.points,
            _ => 0,
        }
    }
    fn append_to(&self, prefix: &mut Vec<Item>) {
        if let Self::Combined(expr) = self {
            prefix.extend_from_slice(&expr.prefix);
        } else {
            prefix.push(Item::Leaf(self.clone()));
        }
    }
}

pub(super) fn join(left: Region, right: Region, mode: u32) -> R<Region> {
    if mode > 5 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if mode == 0 {
        return Ok(right);
    }
    let n = left.nodes() + right.nodes() + 1;
    let points = left.point_count().saturating_add(right.point_count());
    if n > MAX_NODES || points > MAX_POINTS {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let raster = combine(
        &left.scans(&MATRIX_IDENTITY)?,
        &right.scans(&MATRIX_IDENTITY)?,
        mode,
    )?;
    let mut prefix = Vec::new();
    prefix
        .try_reserve_exact(n)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    prefix.push(Item::Op(mode));
    left.append_to(&mut prefix);
    right.append_to(&mut prefix);
    Ok(Region::Combined(Arc::new(Expression {
        prefix,
        raster,
        points,
    })))
}

fn evaluate(mut prefix: Vec<Item>) -> R<Region> {
    if prefix.len() == 1 {
        let Some(Item::Leaf(leaf)) = prefix.pop() else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        return Ok(leaf);
    }
    let mut stack: Vec<RegionData> = Vec::new();
    let mut remaining = 1usize << 22;
    let mut points = 0usize;
    for item in prefix.iter().rev() {
        let raster = match item {
            Item::Leaf(region) => {
                points = points
                    .checked_add(region.point_count())
                    .filter(|&n| n <= MAX_POINTS)
                    .ok_or(STATUS_OUT_OF_MEMORY)?;
                region.scans(&MATRIX_IDENTITY)?
            }
            Item::Op(mode) => {
                let left = stack.pop().ok_or(STATUS_INVALID_PARAMETER)?;
                let right = stack.pop().ok_or(STATUS_INVALID_PARAMETER)?;
                combine(&left, &right, *mode)?
            }
        };
        // Account for all intermediate bands, even if a later intersection
        // would discard the bulk of them.
        remaining = remaining
            .checked_sub(raster.rects.len())
            .ok_or(STATUS_OUT_OF_MEMORY)?;
        stack.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
        stack.push(raster);
    }
    if stack.len() != 1 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let raster = stack.pop().ok_or(STATUS_INVALID_PARAMETER)?;
    Ok(Region::Combined(Arc::new(Expression {
        prefix,
        raster,
        points,
    })))
}

pub(super) fn transformed(expr: &Expression, m: &Matrix) -> R<Region> {
    let mut prefix = Vec::new();
    prefix
        .try_reserve_exact(expr.prefix.len())
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    for item in &expr.prefix {
        prefix.push(match item {
            Item::Op(mode) => Item::Op(*mode),
            Item::Leaf(r) => Item::Leaf(r.transformed(m)?),
        });
    }
    evaluate(prefix)
}

pub(super) fn path_from_scans(scans: &RegionData) -> R<PathData> {
    let mut path = PathData::new(0);
    if scans.rects.len() > MAX_POINTS / 4 {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    path.reserve(scans.rects.len() * 4)?;
    for &rc in &scans.rects {
        let status = path.add_rect(rectf(rc));
        if status != STATUS_OK {
            return Err(status);
        }
    }
    Ok(path)
}

fn as_short(v: f32) -> bool {
    v.is_finite() && v == (v as i16) as f32
}

fn packed(path: &PathData) -> bool {
    !path.entries.is_empty()
        && path
            .entries
            .iter()
            .all(|v| as_short(v.point.x) && as_short(v.point.y))
}

fn path_size(count: usize, integer: bool) -> R<usize> {
    if count > MAX_POINTS {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    Ok(12 + count * if integer { 4 } else { 8 } + count.next_multiple_of(4))
}

fn leaf_len(leaf: &Region) -> R<usize> {
    match leaf {
        Region::Infinite => Ok(4),
        Region::Rect(_) => Ok(20),
        Region::Scans(r) if r.rects.is_empty() => Ok(4),
        Region::Scans(r) => {
            let path = path_from_scans(r)?;
            Ok(8 + path_size(path.entries.len(), packed(&path))?)
        }
        Region::Path(path) => Ok(8 + path_size(path.entries.len(), packed(path))?),
        Region::Combined(_) => Err(STATUS_INVALID_PARAMETER),
    }
}

pub(super) fn length(region: &Region) -> R<usize> {
    let mut size = 16;
    match region {
        Region::Combined(expr) => {
            for item in &expr.prefix {
                size += match item {
                    Item::Op(_) => 4,
                    Item::Leaf(r) => leaf_len(r)?,
                };
                if size > MAX_DATA {
                    return Err(STATUS_OUT_OF_MEMORY);
                }
            }
        }
        _ => size += leaf_len(region)?,
    }
    Ok(size)
}

fn word(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_path(out: &mut Vec<u8>, path: &PathData) -> R<()> {
    let n = path.entries.len();
    let integer = packed(path);
    word(out, PATH);
    word(out, path_size(n, integer)? as u32);
    word(out, MAGIC);
    word(out, n as u32);
    word(out, if integer { INT_PATH } else { 0 });
    for v in &path.entries {
        for coordinate in [v.point.x, v.point.y] {
            if integer {
                out.extend_from_slice(&(coordinate as i16).to_le_bytes());
            } else {
                word(out, coordinate.to_bits());
            }
        }
    }
    out.extend(path.entries.iter().map(|v| v.kind));
    out.resize(out.len().next_multiple_of(4), 0);
    Ok(())
}

fn write_leaf(out: &mut Vec<u8>, leaf: &Region) -> R<()> {
    match leaf {
        Region::Infinite => word(out, INFINITE),
        Region::Rect(r) => {
            word(out, RECT);
            for v in [r.x, r.y, r.width, r.height] {
                word(out, v.to_bits());
            }
        }
        Region::Path(path) => write_path(out, path)?,
        Region::Scans(r) if r.rects.is_empty() => word(out, EMPTY),
        Region::Scans(r) => write_path(out, &path_from_scans(r)?)?,
        Region::Combined(_) => return Err(STATUS_INVALID_PARAMETER),
    }
    Ok(())
}

fn encode(region: &Region, size: usize) -> R<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve_exact(size)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    word(&mut out, (size - 8) as u32);
    word(&mut out, 0);
    word(&mut out, MAGIC);
    word(&mut out, (region.nodes() - 1) as u32);
    if let Region::Combined(expr) = region {
        for item in &expr.prefix {
            match item {
                Item::Op(mode) => word(&mut out, *mode),
                Item::Leaf(r) => write_leaf(&mut out, r)?,
            }
        }
    } else {
        write_leaf(&mut out, region)?;
    }
    if out.len() != size {
        return Err(STATUS_GENERIC_ERROR);
    }
    Ok(out)
}

pub(super) unsafe fn write(
    handle: Handle,
    buffer: *mut u8,
    size: u32,
    needed: *mut u32,
) -> GpStatus {
    if buffer.is_null() || size == 0 || (!needed.is_null() && !guest_buffer(needed, 1, true)) {
        return STATUS_INVALID_PARAMETER;
    }
    let r = match snapshot(handle) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let n = match length(&r) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if (size as usize) < n {
        // GDI+ writes the available size on this error, not the required size.
        if !needed.is_null() {
            needed.write_unaligned(size);
        }
        return STATUS_INSUFFICIENT_BUFFER;
    }
    if !guest_buffer(buffer, n, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let bytes = match encode(&r, n) {
        Ok(data) => data,
        Err(e) => return e,
    };
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, n);
    if !needed.is_null() {
        needed.write_unaligned(n as u32);
    }
    STATUS_OK
}

struct Reader<'a> {
    bytes: &'a [u8],
    remaining_points: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> R<&'a [u8]> {
        let (data, rest) = self
            .bytes
            .split_at_checked(n)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        self.bytes = rest;
        Ok(data)
    }
    fn u32(&mut self) -> R<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?
                .try_into()
                .map_err(|_| STATUS_INVALID_PARAMETER)?,
        ))
    }
    fn real(&mut self) -> R<f32> {
        let v = f32::from_bits(self.u32()?);
        if v.is_finite() {
            Ok(v)
        } else {
            Err(STATUS_INVALID_PARAMETER)
        }
    }
    fn magic(&mut self) -> R<()> {
        if self.u32()? & 0xfffff000 != 0xdbc01000 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(())
    }
    fn path(&mut self) -> R<Region> {
        let declared = self.u32()? as usize;
        self.magic()?;
        let n = self.u32()? as usize;
        let flags = self.u32()?;
        if n == 0 {
            return Err(STATUS_GENERIC_ERROR);
        }
        if flags & !INT_PATH != 0 {
            return Err(STATUS_NOT_IMPLEMENTED);
        }
        let integer = flags & INT_PATH != 0;
        let size = path_size(n, integer)?;
        if declared != size || size - 12 > self.bytes.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        self.remaining_points = self
            .remaining_points
            .checked_sub(n)
            .ok_or(STATUS_OUT_OF_MEMORY)?;
        let mut path = PathData::new(0);
        path.reserve(n)?;
        for _ in 0..n {
            let point = if integer {
                let pair = self.u32()?;
                GpPointF {
                    x: (pair as i16) as f32,
                    y: ((pair >> 16) as i16) as f32,
                }
            } else {
                GpPointF {
                    x: self.real()?,
                    y: self.real()?,
                }
            };
            path.entries.push(Vertex { point, kind: 0 });
        }
        let kinds = self.take(n.next_multiple_of(4))?;
        let mut bezier = 0;
        for (index, (vertex, &kind)) in path.entries.iter_mut().zip(kinds).enumerate() {
            let ty = kind & 7;
            if index == 0 && ty != 0 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            match ty {
                3 => bezier = (bezier + 1) % 3,
                0 | 1 if bezier == 0 => (),
                _ => return Err(STATUS_INVALID_PARAMETER),
            }
            vertex.kind = kind;
        }
        if bezier != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(Region::Path(Arc::new(path)))
    }
    fn read(mut self) -> R<Region> {
        let declared = self.u32()? as usize;
        let _checksum = self.u32()?;
        if declared < 12 || declared > self.bytes.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        self.bytes = &self.bytes[..declared];
        self.magic()?;
        // The actual prefix stream is authoritative. Never use the declared
        // number of children for allocation or unchecked indexing.
        let _children = self.u32()?;
        let mut pending = 1usize;
        let mut prefix = Vec::new();
        while pending != 0 {
            if prefix.len() >= MAX_NODES {
                return Err(STATUS_OUT_OF_MEMORY);
            }
            pending -= 1;
            let tag = self.u32()?;
            let item = match tag {
                0..=5 => {
                    pending += 2;
                    Item::Op(tag)
                }
                RECT => Item::Leaf(Region::Rect(GpRectF {
                    x: self.real()?,
                    y: self.real()?,
                    width: self.real()?,
                    height: self.real()?,
                })),
                PATH => Item::Leaf(self.path()?),
                EMPTY => Item::Leaf(from_scans(RegionData::empty())),
                INFINITE => Item::Leaf(Region::Infinite),
                _ => return Err(STATUS_INVALID_PARAMETER),
            };
            prefix.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
            prefix.push(item);
        }
        evaluate(prefix)
    }
}

pub(super) unsafe fn read(bytes: *const u8, size: i32, out: *mut Handle) -> GpStatus {
    if size < 20 || !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let n = size as usize;
    if n > MAX_DATA {
        return STATUS_OUT_OF_MEMORY;
    }
    if !guest_buffer(bytes, n, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut data = Vec::<u8>::new();
    if data.try_reserve_exact(n).is_err() {
        return STATUS_OUT_OF_MEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes, data.as_mut_ptr(), n);
    data.set_len(n);
    if u32::from_le_bytes([data[8], data[9], data[10], data[11]]) & 0xfffff000 != 0xdbc01000 {
        return STATUS_INVALID_PARAMETER;
    }
    let reader = Reader {
        bytes: &data,
        remaining_points: MAX_POINTS,
    };
    match reader.read() {
        Ok(region) => create(region, out),
        Err(status) => {
            out.write_unaligned(std::ptr::null_mut());
            status
        }
    }
}
