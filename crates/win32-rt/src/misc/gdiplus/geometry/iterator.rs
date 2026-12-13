// Path iterator behavior adapted from Wine 12.0-rc2 dlls/gdiplus/pathiterator.c.
// Copyright (C) 2007 Google (Evan Stade), 2008 Nikolay Sivov.
// SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

#[derive(Default)]
struct PathIterator {
    entries: Vec<Vertex>,
    subpath: usize,
    marker: usize,
    segment: usize,
}

fn iterators() -> &'static Table<PathIterator> {
    static ITERATORS: OnceLock<Table<PathIterator>> = OnceLock::new();
    ITERATORS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn clear() {
    iterators()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

pub unsafe extern "win64" fn GdipCreatePathIter(out: *mut Handle, path: Handle) -> GpStatus {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut iter = PathIterator::default();
    if !path.is_null() {
        let status = access(paths(), path, |p| {
            if iter.entries.try_reserve_exact(p.entries.len()).is_err() {
                return STATUS_OUT_OF_MEMORY;
            }
            iter.entries.extend_from_slice(&p.entries);
            STATUS_OK
        });
        if status != STATUS_OK {
            return status;
        }
    }
    insert(iterators(), iter, out)
}

pub unsafe extern "win64" fn GdipDeletePathIter(h: Handle) -> GpStatus {
    remove(iterators(), h)
}

pub unsafe extern "win64" fn GdipPathIterGetCount(h: Handle, count: *mut i32) -> GpStatus {
    query(iterators(), h, count, |i| i.entries.len() as i32)
}

pub unsafe extern "win64" fn GdipPathIterGetSubpathCount(h: Handle, count: *mut i32) -> GpStatus {
    query(iterators(), h, count, |i| {
        i.entries.iter().filter(|v| v.kind == START).count() as i32
    })
}

pub unsafe extern "win64" fn GdipPathIterHasCurve(h: Handle, out: *mut BOOL) -> GpStatus {
    query(iterators(), h, out, |i| {
        i.entries.iter().any(|v| v.kind & TYPE_MASK == BEZIER) as BOOL
    })
}

pub unsafe extern "win64" fn GdipPathIterIsValid(h: Handle, out: *mut BOOL) -> GpStatus {
    query(iterators(), h, out, |i| {
        (i.subpath <= i.entries.len() && i.segment <= i.subpath && i.marker <= i.entries.len())
            as BOOL
    })
}

pub unsafe extern "win64" fn GdipPathIterRewind(h: Handle) -> GpStatus {
    access(iterators(), h, |i| {
        i.subpath = 0;
        i.marker = 0;
        i.segment = 0;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipPathIterCopyData(
    h: Handle,
    count: *mut i32,
    points: *mut GpPointF,
    types: *mut u8,
    start: i32,
    end: i32,
) -> GpStatus {
    if count.is_null() || points.is_null() || types.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    access(iterators(), h, |i| {
        if start < 0 || end < start || end as usize >= i.entries.len() {
            count.write_unaligned(0);
            return STATUS_OK;
        }
        let n = (end - start + 1) as usize;
        if !guest_buffer(points, n, true) || !guest_buffer(types, n, true) {
            return STATUS_INVALID_PARAMETER;
        }
        for (j, v) in i.entries[start as usize..=end as usize].iter().enumerate() {
            points.add(j).write_unaligned(v.point);
            types.add(j).write_unaligned(v.kind);
        }
        count.write_unaligned(end - start + 1);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipPathIterEnumerate(
    h: Handle,
    count: *mut i32,
    points: *mut GpPointF,
    types: *mut u8,
    requested: i32,
) -> GpStatus {
    if count.is_null() || requested < 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if requested == 0 {
        count.write_unaligned(0);
        return STATUS_OK;
    }
    GdipPathIterCopyData(h, count, points, types, 0, requested - 1)
}

impl PathIterator {
    // Marker and subpath iteration are independent. The path-type cursor is
    // scoped to the most recently returned subpath and shares its endpoints.
    fn next(&mut self, by_marker: bool) -> std::ops::Range<usize> {
        if by_marker {
            let start = self.marker;
            let n = self.entries.len();
            if n <= 1 || start >= n {
                return n..n;
            }
            self.marker = (start.max(1)..n)
                .find(|&k| self.entries[k].kind & MARKER != 0)
                .map_or(n, |k| k + 1);
            start..self.marker
        } else {
            let start = self.subpath;
            let n = self.entries.len();
            if start >= n {
                return n..n;
            }
            self.segment = start;
            self.subpath = (start + 1..n)
                .find(|&k| self.entries[k].kind == START)
                .unwrap_or(n);
            start..self.subpath
        }
    }
}

unsafe fn next_range(
    h: Handle,
    count: *mut i32,
    start: *mut i32,
    end: *mut i32,
    closed: *mut BOOL,
    path: Option<Handle>,
    by_marker: bool,
) -> GpStatus {
    if count.is_null()
        || (!by_marker && closed.is_null())
        || (path.is_none() && (start.is_null() || end.is_null()))
    {
        return STATUS_INVALID_PARAMETER;
    }
    access(iterators(), h, |i| {
        let range = i.next(by_marker);
        count.write_unaligned(range.len() as i32);
        if range.is_empty() {
            if !by_marker && !i.entries.is_empty() {
                closed.write_unaligned(1);
                if path.is_none() {
                    start.write_unaligned(0);
                    end.write_unaligned(0);
                }
            }
            return STATUS_OK;
        }
        if !by_marker {
            closed.write_unaligned((i.entries[range.end - 1].kind & CLOSE != 0) as BOOL);
        }
        if let Some(dst) = path {
            if dst.is_null() {
                return STATUS_OK;
            }
            access(paths(), dst, |p| {
                let mut copy = PathData::new(0);
                if let Err(status) = copy.reserve(range.len()) {
                    return status;
                }
                copy.entries.extend_from_slice(&i.entries[range]);
                *p = copy;
                STATUS_OK
            })
        } else {
            start.write_unaligned(range.start as i32);
            end.write_unaligned(range.end as i32 - 1);
            STATUS_OK
        }
    })
}

pub unsafe extern "win64" fn GdipPathIterNextMarker(
    h: Handle,
    count: *mut i32,
    start: *mut i32,
    end: *mut i32,
) -> GpStatus {
    next_range(h, count, start, end, std::ptr::null_mut(), None, true)
}
pub unsafe extern "win64" fn GdipPathIterNextMarkerPath(
    h: Handle,
    count: *mut i32,
    path: Handle,
) -> GpStatus {
    next_range(
        h,
        count,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        Some(path),
        true,
    )
}
pub unsafe extern "win64" fn GdipPathIterNextSubpath(
    h: Handle,
    count: *mut i32,
    start: *mut i32,
    end: *mut i32,
    closed: *mut BOOL,
) -> GpStatus {
    next_range(h, count, start, end, closed, None, false)
}
pub unsafe extern "win64" fn GdipPathIterNextSubpathPath(
    h: Handle,
    count: *mut i32,
    path: Handle,
    closed: *mut BOOL,
) -> GpStatus {
    next_range(
        h,
        count,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        closed,
        Some(path),
        false,
    )
}

pub unsafe extern "win64" fn GdipPathIterNextPathType(
    h: Handle,
    count: *mut i32,
    kind: *mut u8,
    start: *mut i32,
    end: *mut i32,
) -> GpStatus {
    if count.is_null() || kind.is_null() || start.is_null() || end.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    access(iterators(), h, |i| {
        if i.segment >= i.subpath {
            count.write_unaligned(0);
            return STATUS_OK;
        }
        if i.entries[i.segment].kind & TYPE_MASK == START {
            i.segment += 1;
        }
        let first = i.segment.saturating_sub(1);
        if i.segment < i.subpath {
            let ty = i.entries[i.segment].kind & TYPE_MASK;
            if ty != START {
                kind.write_unaligned(ty);
                while i.segment < i.subpath && i.entries[i.segment].kind & TYPE_MASK == ty {
                    i.segment += 1;
                }
            }
        }
        start.write_unaligned(first as i32);
        end.write_unaligned(i.segment as i32 - 1);
        count.write_unaligned((i.segment - first) as i32);
        STATUS_OK
    })
}
