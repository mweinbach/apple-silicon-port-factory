// ODBC parameter ABI from Wine 12.0-rc2 include/{sqltypes.h,sql.h,sqlext.h}
// and dlls/odbc32/proxyodbc.c. Copyright 1999 Xiang Li, Corel Corporation.
// LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md.
//! Driver-side input binding. See Microsoft's ODBC references for
//! SQLBindParameter, SQLSetStmtAttr and Using Arrays of Parameters.
//! SQLite operates on one set at a time. Reuse a prepared statement and
//! report each successful DML count separately through SQLMoreResults.

use super::*;
use crate::kernel32::memory::inaccessible;
use std::collections::VecDeque;

pub(super) const SQL_ATTR_PARAM_BIND_OFFSET_PTR: i32 = 17;
pub(super) const SQL_ATTR_PARAM_BIND_TYPE: i32 = 18;
pub(super) const SQL_ATTR_PARAM_OPERATION_PTR: i32 = 19;
pub(super) const SQL_ATTR_PARAM_STATUS_PTR: i32 = 20;
const SQL_PARAM_PROCEED: u16 = 0;
const SQL_PARAM_IGNORE: u16 = 1;
const SQL_PARAM_SUCCESS: u16 = 0;
const SQL_PARAM_ERROR: u16 = 5;
const SQL_PARAM_UNUSED: u16 = 7;

fn invalid_length() -> DiagRecord {
    DiagRecord::new("HY090", 0, "Invalid parameter buffer length")
}

fn inaccessible_input() -> DiagRecord {
    DiagRecord::new("HY009", 0, "Inaccessible parameter buffer")
}

fn check_read(address: usize, length: usize) -> Result<(), DiagRecord> {
    if address == 0 || inaccessible(address, length, false).is_some() {
        return Err(inaccessible_input());
    }
    Ok(())
}

// Add the current offset once to the original descriptor addresses. SQLLEN
// fields have their own stride when the parameter is bound column-wise.
fn element(address: usize, offset: usize, row: usize, stride: usize) -> Result<usize, DiagRecord> {
    if address == 0 {
        return Ok(0);
    }
    row.checked_mul(stride)
        .and_then(|bytes| bytes.checked_add(offset))
        .and_then(|bytes| address.checked_add(bytes))
        .ok_or_else(invalid_length)
}

impl BoundParam {
    unsafe fn indicator(&self) -> Result<SQLLEN, DiagRecord> {
        // SQLBindParameter supplies one combined length/indicator pointer.
        // An explicit APD may supply distinct pointers. A null indicator
        // controls the entire value, including whether the length is read.
        if self.ind_ptr != 0 {
            check_read(self.ind_ptr, size_of::<SQLLEN>())?;
            let v = (self.ind_ptr as *const SQLLEN).read_unaligned();
            if self.ind_ptr == self.len_ptr || v == SQL_NULL_DATA {
                return Ok(v);
            }
        }
        if self.len_ptr == 0 {
            return Ok(SQL_NTS as SQLLEN);
        }
        check_read(self.len_ptr, size_of::<SQLLEN>())?;
        Ok((self.len_ptr as *const SQLLEN).read_unaligned())
    }

    unsafe fn at(&self, layout: &Layout, row: usize) -> Result<(Self, SQLLEN), DiagRecord> {
        let mut param = self.clone();
        let stride = if layout.stride == 0 {
            size_of::<SQLLEN>()
        } else {
            layout.stride
        };
        param.ind_ptr = element(self.ind_ptr, layout.offset, row, stride)?;
        param.len_ptr = element(self.len_ptr, layout.offset, row, stride)?;
        let ind = param.indicator()?;
        if ind != SQL_NULL_DATA && !deferred(ind) {
            let stride = if layout.stride != 0 {
                layout.stride
            } else if layout.size > 1 {
                let width = rowset::output_width(self.value_type, self.buf_len)?;
                if width == 0 {
                    return Err(invalid_length());
                }
                width
            } else {
                0
            };
            param.param_ptr = element(self.param_ptr, layout.offset, row, stride)?;
        }
        Ok((param, ind))
    }

    unsafe fn byte_count(&self, ind: SQLLEN, limit: usize) -> Result<i32, DiagRecord> {
        let wide = self.value_type == SQL_C_WCHAR;
        // winsqlite3 copies UTF-16 into aligned storage, with a 64 MiB limit.
        let limit = if wide {
            limit.min(64 * 1024 * 1024)
        } else {
            limit
        };
        let unit = if wide { 2 } else { 1 };
        let too_long = || DiagRecord::new("22001", 0, "Parameter exceeds the SQLite length limit");
        let n = if ind == SQL_NTS as SQLLEN {
            // With no indicator even binary input is NUL-terminated.
            let max = if self.buf_len > 0 {
                (self.buf_len as usize)
                    .checked_sub(unit)
                    .ok_or_else(invalid_length)?
                    .min(limit)
            } else {
                limit
            };
            parameters::terminated_bytes(self.param_ptr as *const u8, wide, max)?.ok_or_else(
                || {
                    if max < limit {
                        invalid_length()
                    } else {
                        too_long()
                    }
                },
            )?
        } else {
            let bytes = usize::try_from(ind).map_err(|_| invalid_length())?;
            if bytes % unit != 0 || (self.buf_len > 0 && bytes > self.buf_len as usize) {
                return Err(invalid_length());
            }
            if bytes > limit {
                return Err(too_long());
            }
            check_read(self.param_ptr, bytes)?;
            bytes
        };
        i32::try_from(n).map_err(|_| too_long())
    }

    unsafe fn bind(
        &self,
        native: *mut c_void,
        idx: i32,
        ind: SQLLEN,
        limit: usize,
    ) -> Result<i32, DiagRecord> {
        if ind == SQL_NULL_DATA {
            return Ok(winsqlite3::sqlite3_bind_null(native, idx));
        }
        if self.param_ptr == 0 {
            return Err(inaccessible_input());
        }
        if ind < 0 && ind != SQL_NTS as SQLLEN {
            return Err(DiagRecord::new(
                "HYC00",
                0,
                "Unsupported parameter indicator",
            ));
        }
        let ptr = self.param_ptr as *const u8;
        if matches!(self.value_type, SQL_C_CHAR | SQL_C_WCHAR | SQL_C_BINARY) {
            let length = self.byte_count(ind, limit)?;
            let copy = winsqlite3::SQLITE_TRANSIENT;
            return Ok(match self.value_type {
                SQL_C_WCHAR => {
                    winsqlite3::sqlite3_bind_text16(native, idx, ptr.cast(), length, copy)
                }
                SQL_C_BINARY => {
                    winsqlite3::sqlite3_bind_blob(native, idx, ptr.cast(), length, copy)
                }
                _ => winsqlite3::sqlite3_bind_text(native, idx, ptr.cast(), length, copy),
            });
        }
        // For fixed-width C values the ODBC BufferLength argument is ignored.
        check_read(self.param_ptr, rowset::output_width(self.value_type, 0)?)?;
        let value = match self.value_type {
            SQL_C_BIT | SQL_C_UTINYINT => i64::from(ptr.read()),
            SQL_C_TINYINT | SQL_C_STINYINT => i64::from(ptr.cast::<i8>().read()),
            SQL_C_USHORT => i64::from(ptr.cast::<u16>().read_unaligned()),
            SQL_C_SHORT | SQL_C_SSHORT => i64::from(ptr.cast::<i16>().read_unaligned()),
            SQL_C_LONG | SQL_C_SLONG => i64::from(ptr.cast::<i32>().read_unaligned()),
            SQL_C_ULONG => i64::from(ptr.cast::<u32>().read_unaligned()),
            SQL_C_SBIGINT => ptr.cast::<i64>().read_unaligned(),
            SQL_C_UBIGINT => i64::try_from(ptr.cast::<u64>().read_unaligned())
                .map_err(|_| DiagRecord::new("22003", 0, "Integer out of range"))?,
            SQL_C_FLOAT | SQL_C_DOUBLE => {
                let value = if self.value_type == SQL_C_FLOAT {
                    ptr.cast::<f32>().read_unaligned() as f64
                } else {
                    ptr.cast::<f64>().read_unaligned()
                };
                return Ok(winsqlite3::sqlite3_bind_double_impl(native, idx, value));
            }
            _ => return Err(DiagRecord::new("HY003", 0, "Unsupported parameter C type")),
        };
        Ok(winsqlite3::sqlite3_bind_int64(native, idx, value))
    }
}

fn deferred(ind: SQLLEN) -> bool {
    ind == -2 || ind <= -100 // SQL_DATA_AT_EXEC / SQL_LEN_DATA_AT_EXEC
}

// Keep the binding definition stable while SQLParamData releases the lock.
// Never retain native statements or references into guest memory across calls.
pub(super) struct Layout {
    size: usize,
    stride: usize,
    offset_ptr: usize,
    offset: usize,
    operations: usize,
    status: usize,
    processed: usize,
    params: HashMap<u16, BoundParam>,
    proceed: Vec<bool>,
}

impl Layout {
    pub(super) fn capture(state: &OdbcState, hstmt: SQLHANDLE) -> Option<Self> {
        let application = descriptor_data(state, hstmt, SQL_ATTR_APP_PARAM_DESC)?;
        let implementation = descriptor_data(state, hstmt, SQL_ATTR_IMP_PARAM_DESC)?;
        Some(Self {
            size: application.array_size.max(1),
            stride: application.bind_type,
            offset_ptr: application.bind_offset_ptr,
            offset: 0,
            operations: application.array_status_ptr,
            status: implementation.array_status_ptr,
            processed: implementation.rows_processed_ptr,
            params: application.bound_parameters(),
            proceed: Vec::new(),
        })
    }

    fn check_outputs(&self) -> Result<(), DiagRecord> {
        if !metadata::writable(self.processed, size_of::<SQLULEN>())
            || !metadata::writable(self.status, self.size * size_of::<u16>())
        {
            return Err(DiagRecord::new(
                "HY009",
                0,
                "Inaccessible parameter status output",
            ));
        }
        Ok(())
    }

    unsafe fn status(&self, row: usize, value: u16) {
        if self.status != 0 {
            (self.status as *mut u16).add(row).write_unaligned(value);
        }
    }

    unsafe fn processed(&self, count: usize) {
        if self.processed != 0 {
            (self.processed as *mut SQLULEN).write_unaligned(count);
        }
    }

    unsafe fn start(&mut self, count: i32) -> Result<(), DiagRecord> {
        if count == 0 {
            // Parameter attributes have no effect on a parameterless query.
            self.size = 1;
            self.operations = 0;
            self.offset_ptr = 0;
            self.status = 0;
        }
        if self.size > MAX_ROWSET {
            return Err(invalid_length());
        }
        self.check_outputs()?;
        if self.offset_ptr != 0 {
            check_read(self.offset_ptr, size_of::<SQLULEN>())?;
            self.offset = (self.offset_ptr as *const SQLULEN).read_unaligned();
        }
        if self.operations != 0 {
            check_read(self.operations, self.size * size_of::<u16>())?;
        }
        for row in 0..self.size {
            let operation = if self.operations == 0 {
                SQL_PARAM_PROCEED
            } else {
                (self.operations as *const u16).add(row).read_unaligned()
            };
            self.proceed.push(match operation {
                SQL_PARAM_PROCEED => true,
                SQL_PARAM_IGNORE => false,
                _ => return Err(DiagRecord::new("HY024", 0, "Invalid parameter operation")),
            });
        }
        self.processed(0);
        for row in 0..self.size {
            self.status(row, SQL_PARAM_UNUSED);
        }
        Ok(())
    }
}

pub(super) struct Batch {
    layout: Layout,
    count: i32,
    row: usize,
    counts: VecDeque<SQLLEN>,
}

impl Batch {
    fn finish(self, stmt: &mut StmtHandle, mut error: Option<DiagRecord>) -> SQLRETURN {
        let rc = match (&mut error, self.counts.is_empty()) {
            (None, _) => SQL_SUCCESS,
            (Some(_), true) => SQL_ERROR,
            (Some(_), false) => SQL_SUCCESS_WITH_INFO,
        };
        if let Some(mut diag) = error {
            if self.count != 0 {
                diag.row = self.row as SQLLEN + 1;
            }
            diag.return_code = rc;
            stmt.diag.push(diag);
        }
        if self.count != 0 {
            stmt.row_count =
                self.counts
                    .front()
                    .copied()
                    .unwrap_or(if rc == SQL_ERROR { -1 } else { 0 });
            if self.layout.size > 1 {
                stmt.batch_counts = self.counts;
            }
        }
        rc
    }

    unsafe fn bind(
        &self,
        native: *mut c_void,
        db: *mut c_void,
        limit: usize,
        supplied: &[DeferredInput],
    ) -> Result<Vec<DeferredInput>, DiagRecord> {
        let mut requested = Vec::new();
        let mut available = supplied.iter().peekable();
        for idx in 1..=self.count {
            let result = if available.peek().is_some_and(|item| item.number == idx) {
                let Some(item) = available.next() else {
                    return Err(DiagRecord::new("HY010", 0, "Missing deferred input"));
                };
                item.bind(native)
            } else {
                let Some(binding) = u16::try_from(idx)
                    .ok()
                    .and_then(|n| self.layout.params.get(&n))
                else {
                    return Err(DiagRecord::new("07002", 0, "Parameter not bound"));
                };
                let annotate = |mut diag: DiagRecord| {
                    diag.column = idx;
                    diag
                };
                let (param, ind) = binding.at(&self.layout, self.row).map_err(annotate)?;
                if deferred(ind) {
                    if !supplied.is_empty() {
                        return Err(DiagRecord::new(
                            "HY010",
                            0,
                            "Deferred binding changed during input",
                        ));
                    }
                    if !matches!(param.value_type, SQL_C_CHAR | SQL_C_WCHAR | SQL_C_BINARY) {
                        return Err(annotate(DiagRecord::new(
                            "HYC00",
                            0,
                            "Unsupported deferred C type",
                        )));
                    }
                    // SQLParamData returns the original token, never a row
                    // address. The processed count identifies the active set.
                    requested.push(DeferredInput {
                        number: idx,
                        token: param.param_ptr,
                        c_type: param.value_type,
                        bytes: Vec::new(),
                        received: false,
                        is_null: false,
                    });
                    continue;
                }
                param.bind(native, idx, ind, limit).map_err(annotate)?
            };
            if result != winsqlite3::SQLITE_OK {
                return Err(database_error(db, "HY000", result));
            }
        }
        Ok(requested)
    }
}

pub(super) unsafe fn execute(
    stmt: &mut StmtHandle,
    db: *mut c_void,
    auto: bool,
    native: *mut c_void,
    sql: &str,
    count: i32,
    layout: Option<Layout>,
    ready: Option<PendingExecution>,
) -> SQLRETURN {
    let (mut batch, mut supplied, limit) = if let Some(ready) = ready {
        if ready.batch.count != count {
            return stmt.error("HY010", "Parameter count changed during input");
        }
        if let Err(diag) = ready.batch.layout.check_outputs() {
            stmt.diag.push(diag);
            return SQL_ERROR;
        }
        (ready.batch, ready.inputs, ready.limit)
    } else {
        let Some(mut layout) = layout else {
            return SQL_INVALID_HANDLE;
        };
        if let Err(diag) = layout.start(count) {
            stmt.diag.push(diag);
            return SQL_ERROR;
        }
        let batch = Batch {
            layout,
            count,
            row: 0,
            counts: VecDeque::new(),
        };
        (
            batch,
            Vec::new(),
            winsqlite3::sqlite3_limit(db, 0, -1).max(0) as usize,
        )
    };
    if batch.layout.size > 1 {
        let keyword = parameters::keyword(sql);
        if winsqlite3::sqlite3_column_count(native) != 0
            || !["INSERT", "UPDATE", "DELETE", "REPLACE"]
                .iter()
                .any(|v| keyword.eq_ignore_ascii_case(v))
        {
            return stmt.error("HYC00", "Parameter arrays require DML without a result set");
        }
    }

    // Stop at the first failing set. Already-completed sets remain subject
    // to the application's transaction. No implicit rollback or retry.
    let mut stepped = false;
    while batch.row < batch.layout.size {
        batch.layout.processed(batch.row + 1);
        if !batch.layout.proceed[batch.row] {
            batch.row += 1;
            continue;
        }
        if stepped {
            let rc = winsqlite3::sqlite3_reset(native);
            if rc != winsqlite3::SQLITE_OK {
                batch.layout.status(batch.row, SQL_PARAM_ERROR);
                return batch.finish(stmt, Some(database_error(db, "HY000", rc)));
            }
            // Every marker is rebound below. Never step after a bind error.
        }
        let requested = match batch.bind(native, db, limit, &supplied) {
            Ok(inputs) => inputs,
            Err(diag) => {
                batch.layout.status(batch.row, SQL_PARAM_ERROR);
                return batch.finish(stmt, Some(diag));
            }
        };
        supplied.clear();
        if !requested.is_empty() {
            stmt.pending = Some(PendingExecution {
                sql: sql.to_owned(),
                requested: 0,
                inputs: requested,
                limit,
                batch,
            });
            return SQL_NEED_DATA;
        }
        if let Err(diag) = execute_bound(stmt, db, auto, native, false) {
            batch.layout.status(batch.row, SQL_PARAM_ERROR);
            return batch.finish(stmt, Some(diag));
        }
        stepped = true;
        batch.layout.status(batch.row, SQL_PARAM_SUCCESS);
        batch.counts.push_back(stmt.row_count);
        batch.row += 1;
    }
    batch.finish(stmt, None)
}

#[cfg(test)]
mod tests;
