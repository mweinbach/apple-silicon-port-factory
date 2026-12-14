// ODBC entry points, types and constants adapted from Wine 12.0-rc2,
// dlls/odbc32/{odbc32.spec,proxyodbc.c} and include/{sqltypes.h,sql.h,sqlext.h}.
// Copyright 1999 Xiang Li, Corel Corporation. LGPL-2.1-or-later.
//! Block fetches over the local driver's materialized, read-only cursor.
//! See Microsoft's ODBC references for SQLFetchScroll, SQLBindCol and
//! SQLBulkOperations. A bookmark is an opaque eight-byte binary value.
//! Its range belongs to exactly one open result, independent of row values,
//! primary keys and changes to the underlying database.

use super::*;
use crate::kernel32::memory::inaccessible;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) const SQL_ATTR_ROW_BIND_TYPE: i32 = 5;
pub(super) const SQL_ATTR_RETRIEVE_DATA: i32 = 11;
pub(super) const SQL_ATTR_USE_BOOKMARKS: i32 = 12;
pub(super) const SQL_ATTR_FETCH_BOOKMARK_PTR: i32 = 16;
pub(super) const SQL_ATTR_ROW_BIND_OFFSET_PTR: i32 = 23;
pub(super) const SQL_ATTR_ROW_STATUS_PTR: i32 = 25;
pub(super) const SQL_ATTR_ROWS_FETCHED_PTR: i32 = 26;
pub(super) const SQL_UB_VARIABLE: usize = 2;
pub(super) const BOOKMARK_BYTES: usize = size_of::<u64>();
pub(super) const MAX_ROWSET: usize = u16::MAX as usize;
const SQL_FETCH_BOOKMARK: u16 = 8;
const SQL_FETCH_BY_BOOKMARK: i16 = 7;
const SQL_ROW_SUCCESS: u16 = 0;
const SQL_ROW_NOROW: u16 = 3;
const SQL_ROW_ERROR: u16 = 5;
const SQL_ROW_SUCCESS_WITH_INFO: u16 = 6;

#[derive(Default)]
pub(super) struct Rowset {
    // SQLSetPos changes the selected row but scrolling is still relative to
    // the first row of the block, using the previous size for FETCH_NEXT.
    pub(super) first: usize,
    pub(super) count: usize,
    pub(super) capacity: usize,
    pub(super) failed_slots: Vec<usize>,
    extended: bool,
    after_bulk: bool,
    bookmark_base: u64,
}

impl StmtHandle {
    pub(super) fn bookmarks_enabled(&self) -> bool {
        self.attrs.get(&SQL_ATTR_USE_BOOKMARKS) == Some(&SQL_UB_VARIABLE)
    }

    fn reserve_bookmarks(&mut self) -> Result<(), DiagRecord> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if self.bookmarks_enabled() && self.rowset.bookmark_base == 0 && !self.rows.is_empty() {
            self.rowset.bookmark_base = NEXT
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |base| {
                    base.checked_add(self.rows.len() as u64)
                })
                .map_err(|_| DiagRecord::new("HY001", 0, "Bookmark space exhausted"))?;
        }
        Ok(())
    }

    pub(super) fn bookmark(&self, row: usize) -> u64 {
        self.rowset.bookmark_base + row as u64
    }

    fn bookmark_row(&self, bookmark: u64) -> Option<usize> {
        let base = self.rowset.bookmark_base;
        let row = bookmark.checked_sub(base)? as usize;
        (base != 0 && row < self.rows.len()).then_some(row)
    }
}

// SQL_DESC_BIND_OFFSET_PTR is read at fetch time. Check the complete extent
// of every array before touching any row. This also rejects arithmetic wrap,
// including a stride supplied by the guest for row-wise structures.
fn check_array(
    address: usize,
    count: usize,
    stride: usize,
    bytes: usize,
    write: bool,
) -> Result<(), DiagRecord> {
    if count == 0 {
        return Ok(());
    }
    let span = (count - 1)
        .checked_mul(stride)
        .and_then(|n| n.checked_add(bytes))
        .ok_or_else(|| DiagRecord::new("HY090", 0, "Row binding length overflow"))?;
    // A zero-size variable-length output still computes the row address.
    if address.checked_add(span).is_none() {
        return Err(DiagRecord::new("HY090", 0, "Row address overflow"));
    }
    if address == 0 || (bytes != 0 && inaccessible(address, span, write).is_some()) {
        return Err(DiagRecord::new("HY009", 0, "Inaccessible row buffer"));
    }
    Ok(())
}

struct Binding {
    number: u16,
    kind: i16,
    buffer: usize,
    capacity: isize,
    indicator: usize,
    length: usize,
    stride: usize,
    length_stride: usize,
}

pub(super) fn output_width(kind: i16, capacity: SQLLEN) -> Result<usize, DiagRecord> {
    match kind {
        SQL_C_BIT | SQL_C_TINYINT | SQL_C_STINYINT | SQL_C_UTINYINT => Ok(1),
        SQL_C_SHORT | SQL_C_SSHORT | SQL_C_USHORT => Ok(2),
        SQL_C_LONG | SQL_C_SLONG | SQL_C_ULONG | SQL_C_FLOAT => Ok(4),
        SQL_C_DOUBLE | SQL_C_SBIGINT | SQL_C_UBIGINT => Ok(8),
        SQL_C_BINARY | SQL_C_WCHAR | SQL_C_CHAR => usize::try_from(capacity)
            .map_err(|_| DiagRecord::new("HY090", 0, "Negative column length")),
        _ => Err(DiagRecord::new("HY003", 0, "Unsupported C type")),
    }
}

impl Binding {
    fn new(
        number: u16,
        bound: &BoundCol,
        stmt: &StmtHandle,
        count: usize,
        offset: usize,
        row_stride: usize,
        bulk: bool,
    ) -> Result<Self, DiagRecord> {
        let meta = stmt
            .column_meta(number)
            .ok_or_else(|| DiagRecord::new("07009", 0, "Invalid bound column"))?;
        if number == 0 {
            if bulk && bound.target_ptr == 0 {
                return Err(DiagRecord::new(
                    "HY092",
                    0,
                    "Bookmark column has no input buffer",
                ));
            }
            if bound.target_type != SQL_C_BINARY {
                return Err(DiagRecord::new("07006", 0, "Expected SQL_C_VARBOOKMARK"));
            }
            if bound.target_ptr != 0 && bound.buf_len < BOOKMARK_BYTES as isize {
                return Err(DiagRecord::new(
                    if bulk { "HY090" } else { "22001" },
                    0,
                    "Bookmark buffer too short",
                ));
            }
        }
        let kind = default_target(meta, bound.target_type);
        let width = output_width(kind, bound.buf_len)?;
        let stride = if row_stride != 0 { row_stride } else { width };
        let length_stride = if row_stride != 0 {
            row_stride
        } else {
            size_of::<SQLLEN>()
        };
        let adjust = |ptr: usize| {
            if ptr == 0 {
                return Ok(0);
            }
            ptr.checked_add(offset)
                .ok_or_else(|| DiagRecord::new("HY090", 0, "Row offset overflow"))
        };
        let buffer = adjust(bound.target_ptr)?;
        let input = number == 0 && bulk;
        if buffer != 0 {
            check_array(
                buffer,
                count,
                stride,
                if number == 0 { BOOKMARK_BYTES } else { width },
                !input,
            )?;
        }
        let indicator = adjust(bound.ind_ptr)?;
        let length = adjust(bound.len_ptr)?;
        if !input {
            if indicator != 0 {
                check_array(indicator, count, length_stride, size_of::<SQLLEN>(), true)?;
            }
            if length != 0 && length != indicator {
                check_array(length, count, length_stride, size_of::<SQLLEN>(), true)?;
            }
        }
        Ok(Self {
            number,
            kind,
            buffer,
            capacity: bound.buf_len,
            indicator,
            length,
            stride,
            length_stride,
        })
    }

    unsafe fn write(&self, slot: usize, cell: &CellVal) -> Conversion {
        let indicator = if self.indicator == 0 {
            std::ptr::null_mut()
        } else {
            (self.indicator + slot * self.length_stride) as *mut SQLLEN
        };
        let length = if self.length == 0 {
            std::ptr::null_mut()
        } else {
            (self.length + slot * self.length_stride) as *mut SQLLEN
        };
        let out = if matches!(cell, CellVal::Null) {
            if indicator.is_null() {
                return Err(DiagRecord::new(
                    "22002",
                    0,
                    "Null value requires an indicator",
                ));
            }
            indicator
        } else {
            length
        };
        let target = if self.buffer == 0 {
            std::ptr::null_mut()
        } else {
            (self.buffer + slot * self.stride) as SQLPOINTER
        };
        let rc = write_cell_to_guest(cell, self.kind, target, self.capacity, out)?;
        if !indicator.is_null() && indicator != out {
            indicator.write_unaligned(0);
        }
        Ok(rc)
    }
}

// The ARD can be shared between statements. Snapshot the binding values
// while holding the handle lock, then apply that statement's cursor metadata.
#[derive(Clone, Copy, PartialEq)]
enum WriteMode {
    Fetch,
    Bulk,
    Refresh(usize), // one-based row number or zero for the whole block
}

struct Buffers {
    mode: WriteMode,
    columns: Vec<Binding>,
    status: *mut u16,
    fetched: *mut usize,
    capacity: usize,
}

impl Buffers {
    unsafe fn new(
        stmt: &StmtHandle,
        desc: &RowBindings,
        capacity: usize,
        count: usize,
        mode: WriteMode,
        extended: Option<(*mut usize, *mut u16)>,
    ) -> Result<Self, DiagRecord> {
        let bulk = mode == WriteMode::Bulk;
        let (fetched, status) =
            extended.unwrap_or((desc.fetched as *mut usize, desc.status as *mut u16));
        let fetched = if matches!(mode, WriteMode::Refresh(row) if row != 0) {
            std::ptr::null_mut()
        } else {
            fetched
        };
        if !status.is_null() {
            check_array(status as usize, capacity, 2, 2, true)?;
        }
        if !fetched.is_null() {
            check_array(fetched as usize, 1, 0, size_of::<usize>(), true)?;
        }
        let mut columns = Vec::new();
        if count != 0 {
            let bindings = &desc.columns;
            if bulk && !bindings.contains_key(&0) {
                return Err(DiagRecord::new("HY092", 0, "Bookmark column is not bound"));
            }
            // SQL_RD_OFF positions the cursor and can still retrieve bookmarks.
            let retrieve =
                mode != WriteMode::Fetch || stmt.attrs.get(&SQL_ATTR_RETRIEVE_DATA) != Some(&0);
            let offset_ptr = desc.bind_offset_ptr;
            let offset = if offset_ptr != 0
                && (bindings.contains_key(&0) || (retrieve && !bindings.is_empty()))
            {
                check_array(offset_ptr, 1, 0, size_of::<usize>(), false)?;
                (offset_ptr as *const usize).read_unaligned()
            } else {
                0
            };
            let stride = desc.bind_type;
            for (&column, binding) in bindings {
                if !retrieve && column != 0 {
                    continue;
                }
                columns.push(Binding::new(
                    column, binding, stmt, count, offset, stride, bulk,
                )?);
            }
            columns.sort_unstable_by_key(|col| col.number);
        }
        Ok(Self {
            mode,
            columns,
            status,
            fetched,
            capacity,
        })
    }

    unsafe fn finish(&self, count: usize, valid: usize) {
        if !self.fetched.is_null() {
            self.fetched.write_unaligned(valid);
        }
        if !self.status.is_null() {
            for i in count..self.capacity {
                self.status.add(i).write_unaligned(SQL_ROW_NOROW);
            }
        }
    }

    unsafe fn transfer(
        &self,
        stmt: &mut StmtHandle,
        indices: impl ExactSizeIterator<Item = Option<usize>>,
    ) -> SQLRETURN {
        let mut failures = 0;
        let count = indices.len();
        let bulk = self.mode == WriteMode::Bulk;
        let first_slot = match self.mode {
            WriteMode::Refresh(row) => row.saturating_sub(1),
            _ => 0,
        };
        for (slot, index) in (first_slot..).zip(indices) {
            let was_unavailable = matches!(self.mode, WriteMode::Refresh(_))
                && stmt.rowset.failed_slots.binary_search(&slot).is_ok();
            let index = index.filter(|_| !was_unavailable);
            let mut status = SQL_ROW_SUCCESS;
            if let Some(index) = index {
                for bound in &self.columns {
                    let bookmark;
                    let value = if bound.number == 0 {
                        if bulk {
                            continue; // column zero is input for SQL_FETCH_BY_BOOKMARK
                        }
                        bookmark = CellVal::Blob(stmt.bookmark(index).to_le_bytes().to_vec());
                        &bookmark
                    } else {
                        &stmt.rows[index][bound.number as usize - 1]
                    };
                    let mut diagnostic = match bound.write(slot, value) {
                        Ok(None) => continue,
                        Ok(Some(warning)) => {
                            if status != SQL_ROW_ERROR {
                                status = SQL_ROW_SUCCESS_WITH_INFO;
                            }
                            warning
                        }
                        Err(diag) => {
                            status = SQL_ROW_ERROR;
                            diag
                        }
                    };
                    diagnostic.row = (slot + 1) as SQLLEN;
                    diagnostic.column = i32::from(bound.number);
                    // Record numbers are positive SQLSMALLINT values. Avoid
                    // retaining millions of unreachable truncation records.
                    if stmt.diag.len() < i16::MAX as usize {
                        stmt.diag.push(diagnostic);
                    }
                    if status == SQL_ROW_ERROR {
                        break;
                    }
                }
            } else {
                status = SQL_ROW_ERROR;
                let mut diagnostic = if was_unavailable {
                    DiagRecord::new("HY109", 0, "Row was not fetched")
                } else {
                    DiagRecord::new("HY111", 0, "Invalid bookmark for this cursor")
                };
                diagnostic.row = (slot + 1) as SQLLEN;
                if bulk {
                    diagnostic.column = 0;
                }
                if stmt.diag.len() < i16::MAX as usize {
                    stmt.diag.push(diagnostic);
                }
            }
            if status == SQL_ROW_ERROR {
                failures += 1;
                if self.mode == WriteMode::Fetch {
                    stmt.rowset.failed_slots.push(slot);
                } else if !bulk && !was_unavailable {
                    let at = stmt.rowset.failed_slots.partition_point(|v| *v < slot);
                    stmt.rowset.failed_slots.insert(at, slot);
                }
            }
            if !self.status.is_null() {
                self.status.add(slot).write_unaligned(status);
            }
        }
        let valid = if bulk { count - failures } else { count };
        if !matches!(self.mode, WriteMode::Refresh(row) if row != 0) {
            self.finish(count, valid);
        }
        if let Some(first) = stmt.diag.first_mut() {
            first.return_code = if failures == count {
                SQL_ERROR
            } else {
                SQL_SUCCESS_WITH_INFO
            };
            first.return_code
        } else {
            SQL_SUCCESS
        }
    }
}

unsafe fn start_of_block(
    stmt: &mut StmtHandle,
    orientation: u16,
    offset: SQLLEN,
    capacity: usize,
) -> Result<isize, DiagRecord> {
    if stmt.attrs.get(&SQL_ATTR_CURSOR_TYPE) == Some(&0) && orientation != SQL_FETCH_NEXT {
        return Err(DiagRecord::new("HY106", 0, "Forward-only cursor"));
    }
    if stmt.rowset.after_bulk
        && matches!(
            orientation,
            SQL_FETCH_NEXT | SQL_FETCH_PRIOR | SQL_FETCH_RELATIVE
        )
    {
        return Err(DiagRecord::new(
            "HY010",
            0,
            "Reposition the cursor after a bulk fetch",
        ));
    }
    let current = if stmt.rowset.count > 0 {
        stmt.rowset.first as isize
    } else {
        stmt.row_cursor
    };
    let len = stmt.rows.len() as isize;
    let size = capacity as isize;
    let absolute = || if offset < 0 { len + offset } else { offset - 1 };
    let (next, overlap) = match orientation {
        SQL_FETCH_NEXT if current < 0 => (0, false),
        SQL_FETCH_NEXT => (current + stmt.rowset.count as isize, false),
        SQL_FETCH_PRIOR if current <= 0 => (-1, false),
        SQL_FETCH_PRIOR => (current - size, true),
        SQL_FETCH_FIRST => (0, false),
        SQL_FETCH_LAST => ((len - size).max(0), false),
        SQL_FETCH_ABSOLUTE => (absolute(), offset < 0 && offset >= -size),
        SQL_FETCH_RELATIVE if (current < 0 && offset > 0) || (current >= len && offset < 0) => {
            (absolute(), offset < 0 && offset >= -size)
        }
        SQL_FETCH_RELATIVE => (
            current.saturating_add(offset),
            current > 0 && offset >= -size,
        ),
        SQL_FETCH_BOOKMARK => {
            if !stmt.bookmarks_enabled() {
                return Err(DiagRecord::new("HY106", 0, "Bookmarks are disabled"));
            }
            let pointer = stmt
                .attrs
                .get(&SQL_ATTR_FETCH_BOOKMARK_PTR)
                .copied()
                .unwrap_or(0);
            check_array(pointer, 1, 0, BOOKMARK_BYTES, false)?;
            let bookmark = (pointer as *const u64).read_unaligned();
            let Some(row) = stmt.bookmark_row(bookmark) else {
                return Err(DiagRecord::new(
                    "HY111",
                    0,
                    "Invalid bookmark for this cursor",
                ));
            };
            ((row as isize).saturating_add(offset), false)
        }
        _ => return Err(DiagRecord::new("HY106", 0, "Invalid fetch orientation")),
    };
    if overlap && next < 0 && len > 0 {
        stmt.diag.push(DiagRecord::new(
            "01S06",
            0,
            "Fetch overlaps start of result",
        ));
        Ok(0)
    } else {
        Ok(next.clamp(-1, len))
    }
}

// Only copy actual bindings and the three relevant header fields. Descriptor
// record names and other metadata are not needed to fetch a block.
struct RowBindings {
    status: usize,
    fetched: usize,
    columns: HashMap<u16, BoundCol>,
    bind_type: usize,
    bind_offset_ptr: usize,
    array_size: usize,
}

unsafe fn transfer_rows(
    hstmt: SQLHANDLE,
    request: Request,
    extended: Option<(*mut usize, *mut u16)>,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let (Some(application), Some(implementation)) = (
        descriptor_data(&state, hstmt, SQL_ATTR_APP_ROW_DESC),
        descriptor_data(&state, hstmt, SQL_ATTR_IMP_ROW_DESC),
    ) else {
        return SQL_INVALID_HANDLE;
    };
    let descriptor = RowBindings {
        columns: application.bound_rows(),
        bind_type: application.bind_type,
        bind_offset_ptr: application.bind_offset_ptr,
        array_size: application.array_size.max(1),
        status: implementation.array_status_ptr,
        fetched: implementation.rows_processed_ptr,
    };
    let (stmt, _, _, _) = match connected_statement(&mut state, hstmt) {
        Ok(parts) => parts,
        Err(rc) => return rc,
    };
    if stmt.pending.is_some() {
        return stmt.error("HY010", "Parameter input is pending");
    }
    let mode = match request {
        Request::Scroll(..) => WriteMode::Fetch,
        Request::Bulk(_) => WriteMode::Bulk,
        Request::Refresh(row) => WriteMode::Refresh(row),
    };
    let bulk = mode == WriteMode::Bulk;
    if bulk && (stmt.rowset.extended || stmt.row_count < 0) {
        return stmt.error("HY010", "Invalid sequence for a bulk operation");
    }
    if stmt.cols.is_empty() {
        return stmt.error("24000", "No open result set");
    }
    let capacity =
        if extended.is_some() || (stmt.rowset.extended && matches!(request, Request::Refresh(_))) {
            stmt.attrs.get(&SQL_ROWSET_SIZE).copied().unwrap_or(1)
        } else {
            descriptor.array_size
        };
    let start = match request {
        Request::Refresh(row) => {
            if stmt.attrs.get(&SQL_ATTR_CURSOR_TYPE) == Some(&0) {
                return stmt.error("HY109", "Forward-only cursor");
            }
            if stmt.rowset.count == 0 {
                return stmt.error("24000", "No current rowset");
            }
            if row > stmt.rowset.count {
                return stmt.error("HY107", "No such row in the current rowset");
            }
            // A static cursor retains the original membership and values.
            // Refresh re-applies current bindings without executing SQL again.
            let end = if row == 0 { stmt.rowset.count } else { row };
            if end > capacity {
                return stmt.error("HY107", "Current row bindings do not cover this rowset");
            }
            let buffers = match Buffers::new(stmt, &descriptor, end, end, mode, None) {
                Ok(b) => b,
                Err(diag) => {
                    stmt.diag.push(diag);
                    return SQL_ERROR;
                }
            };
            let first = stmt.rowset.first;
            let slots = row.saturating_sub(1)..end;
            let rc = buffers.transfer(stmt, slots.map(|slot| Some(first + slot)));
            if rc != SQL_ERROR {
                if row != 0 {
                    stmt.row_cursor = (first + row - 1) as isize;
                }
                stmt.get_data = None;
            }
            return rc;
        }
        Request::Bulk(operation) => {
            if operation != SQL_FETCH_BY_BOOKMARK {
                return stmt.error(
                    "HY092",
                    "Only fetch by bookmark is valid on a read-only cursor",
                );
            }
            if !stmt.bookmarks_enabled() {
                return stmt.error("HY092", "Bookmarks are disabled");
            }
            None
        }
        Request::Scroll(orientation, offset) => {
            match start_of_block(stmt, orientation, offset, capacity) {
                Ok(start) => Some(start),
                Err(diag) => {
                    stmt.diag.push(diag);
                    return SQL_ERROR;
                }
            }
        }
    };
    let count = match start {
        Some(start) if start < 0 => 0,
        Some(start) => capacity.min(stmt.rows.len().saturating_sub(start as usize)),
        None => capacity,
    };
    let buffers = match Buffers::new(stmt, &descriptor, capacity, count, mode, extended) {
        Ok(b) => b,
        Err(diag) => {
            stmt.diag.push(diag);
            return SQL_ERROR;
        }
    };
    if let Some(start) = start {
        if let Err(diag) = stmt.reserve_bookmarks() {
            stmt.diag.push(diag);
            return SQL_ERROR;
        }
        stmt.row_cursor = start;
        stmt.rowset.first = start.max(0) as usize;
        stmt.rowset.count = count;
        stmt.rowset.capacity = capacity;
        stmt.rowset.failed_slots.clear();
        stmt.rowset.extended = extended.is_some();
        stmt.rowset.after_bulk = false;
        stmt.get_data = None;
        if count == 0 {
            buffers.finish(0, 0);
            return SQL_NO_DATA;
        }
        buffers.transfer(stmt, (0..count).map(|slot| Some(slot + start as usize)))
    } else {
        // Read all bookmark inputs before any output stores. Applications can
        // bind the input and output fields in the same unaligned structure.
        let Some(bookmarks) = buffers.columns.first().filter(|b| b.number == 0) else {
            return stmt.error("HY092", "Bookmark column is not bound");
        };
        let rows = (0..count)
            .map(|slot| {
                let ptr = (bookmarks.buffer + slot * bookmarks.stride) as *const u64;
                stmt.bookmark_row(ptr.read_unaligned())
            })
            .collect::<Vec<_>>();
        stmt.get_data = None;
        stmt.row_cursor = -1;
        stmt.rowset.count = 0;
        stmt.rowset.after_bulk = true;
        buffers.transfer(stmt, rows.into_iter())
    }
}

enum Request {
    Scroll(u16, SQLLEN),
    Bulk(i16),
    Refresh(usize),
}

pub(super) unsafe fn refresh(hstmt: SQLHANDLE, row: usize) -> SQLRETURN {
    transfer_rows(hstmt, Request::Refresh(row), None)
}

pub(super) unsafe fn fetch(
    hstmt: SQLHANDLE,
    orientation: u16,
    offset: SQLLEN,
    extended: Option<(*mut usize, *mut u16)>,
) -> SQLRETURN {
    transfer_rows(hstmt, Request::Scroll(orientation, offset), extended)
}

pub unsafe extern "win64" fn SQLBulkOperations(
    hstmt: SQLHANDLE,
    operation: SQLSMALLINT,
) -> SQLRETURN {
    transfer_rows(hstmt, Request::Bulk(operation), None)
}

#[cfg(test)]
mod tests;
