//! Win64 JET_SETCOLUMN, JET_RETRIEVECOLUMN, JET_SETINFO and JET_RETINFO.
//! Microsoft ESE jethdr.w and the JetSetColumns/JetRetrieveColumns contracts
//! require atomic failure, separate per-column warnings and one-based tags.
use super::*;
use std::ptr::addr_of_mut;

const SET_APPEND: u32 = 1;
const SET_OVERWRITE: u32 = 4;
const SET_SIZE: u32 = 8;
const SET_EMPTY: u32 = 0x20;
const SET_UNIQUE: u32 = 0x80;
const SET_REVERT: u32 = 0x200;
const SET_INTRINSIC: u32 = 0x400;
const RETRIEVE_COPY: u32 = 1;
const RETRIEVE_TAG: u32 = 8;
const MAX_BYTES: usize = 16 * 1024 * 1024;
pub(super) const COLUMN_MAX_TRUNCATED: i32 = 1512;
const MULTI_DUPLICATE: i32 = -1525;

#[derive(Clone, Copy)]
#[repr(C)]
struct Set {
    column: u32,
    data: *const c_void,
    size: u32,
    flags: u32,
    offset: u32,
    sequence: u32,
    error: i32,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Get {
    column: u32,
    data: *mut c_void,
    size: u32,
    actual: u32,
    flags: u32,
    offset: u32,
    sequence: u32,
    next_tag: u32,
    error: i32,
}

const _: () = {
    assert!(size_of::<Set>() == 40);
    assert!(size_of::<Get>() == 48);
    assert!(std::mem::offset_of!(Set, error) == 32);
    assert!(std::mem::offset_of!(Get, error) == 40);
};

pub(super) fn fixed_width(ty: u32) -> Option<usize> {
    match ty {
        1 | 2 => Some(1),
        3 | 17 => Some(2),
        4 | 6 | 14 => Some(4),
        5 | 7 | 8 | 15 | 18 => Some(8),
        16 => Some(16),
        _ => None,
    }
}

pub(super) fn check_value(def: &JET_COLUMNDEF, size: usize) -> Result<(), JET_ERR> {
    if let Some(width) = fixed_width(def.coltyp) {
        if size != width {
            return Err(JET_errInvalidBufferSize);
        }
    }
    if size > MAX_BYTES || (def.cbMax != 0 && size > def.cbMax as usize) {
        return Err(JET_errColumnTooBig);
    }
    Ok(())
}

unsafe fn stage_one(table: &JetTable, prep: u32, row: &mut JetRow, item: Set) -> Result<i32, i32> {
    let col = table.column(item.column)?;
    let def = &col.def;
    let flags = item.flags;
    let long = matches!(def.coltyp, 11 | 12);
    let multi = def.grbit & COLUMN_MULTI != 0;
    let mode = flags & (SET_APPEND | SET_OVERWRITE | SET_SIZE);
    if flags
        & !(SET_APPEND
            | SET_OVERWRITE
            | SET_SIZE
            | SET_EMPTY
            | SET_UNIQUE
            | SET_REVERT
            | SET_INTRINSIC)
        != 0
        || (mode != 0 && (!long || mode.count_ones() > 1 || flags & SET_EMPTY != 0))
        || (flags & SET_UNIQUE != 0 && !multi)
        || (flags & SET_INTRINSIC != 0 && !long)
    {
        return Err(JET_errInvalidGrbit);
    }
    if def.grbit & COLUMN_AUTOINCREMENT != 0
        || (def.grbit & COLUMN_VERSION != 0 && prep != JET_prepInsert)
    {
        return Err(JET_errInvalidColumnType);
    }
    let mut count = item.size as usize;
    if count > MAX_BYTES {
        return Err(JET_errColumnTooBig);
    }
    if mode != SET_SIZE && count > 0 && !valid_bytes(item.data, count, false) {
        return Err(JET_errInvalidParameter);
    }
    let values = row.entry(item.column).or_default();
    if !multi && item.sequence > 1 {
        return Err(JET_errInvalidParameter);
    }
    let index = if multi && item.sequence == 0 {
        values.len()
    } else {
        item.sequence.saturating_sub(1) as usize
    };
    if index > values.len() {
        return Err(JET_errInvalidParameter);
    }
    if count == 0 && flags & SET_EMPTY == 0 && mode == 0 {
        if def.grbit & COLUMN_NOT_NULL != 0 {
            return Err(JET_errNullInvalid);
        }
        if index < values.len() {
            values.remove(index);
        }
        if values.is_empty() {
            if let Some(default) = col.default_val.as_ref().filter(|_| flags & SET_REVERT != 0) {
                values.push(default.clone());
            } else {
                row.remove(&item.column);
            }
        }
        return Ok(JET_errSuccess);
    }
    let mut status = JET_errSuccess;
    if matches!(def.coltyp, 9 | 10) && def.grbit & COLUMN_FIXED == 0 {
        let max = if def.cbMax == 0 {
            255
        } else {
            def.cbMax.min(255)
        } as usize;
        if count > max {
            count = max;
            status = COLUMN_MAX_TRUNCATED;
        }
    }
    let mut value = if mode == 0 {
        Vec::new()
    } else {
        values.get(index).cloned().unwrap_or_default()
    };
    let start = match mode {
        SET_APPEND => value.len(),
        SET_OVERWRITE => item.offset as usize,
        _ => 0,
    };
    let end = start.checked_add(count).ok_or(JET_errColumnTooBig)?;
    if start > value.len() {
        return Err(JET_errInvalidParameter);
    }
    let len = if mode == SET_OVERWRITE {
        value.len().max(end)
    } else {
        end
    };
    if flags & SET_INTRINSIC != 0 && len > 1024 {
        return Err(JET_errColumnTooBig);
    }
    check_value(def, len)?;
    value.resize(len, 0);
    if count > 0 && mode != SET_SIZE {
        std::ptr::copy_nonoverlapping(item.data.cast::<u8>(), value.as_mut_ptr().add(start), count);
    }
    if flags & SET_UNIQUE != 0
        && values
            .iter()
            .enumerate()
            .any(|(i, v)| i != index && v == &value)
    {
        return Err(MULTI_DUPLICATE);
    }
    if index == values.len() {
        values.push(value);
    } else {
        values[index] = value;
    }
    Ok(status)
}

unsafe fn set(sesid: JET_SESID, tid: JET_TABLEID, requests: *mut Set, count: usize) -> JET_ERR {
    if !valid_array(requests, count, true) {
        return JET_errInvalidParameter;
    }
    let mut state = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(state.table(sesid, tid));
    let Some((prep, row)) = &state.cursors[&tid].pending_update else {
        return JET_errUpdateNotPrepared;
    };
    let mut copy = row.clone();
    let mut last = JET_errSuccess;
    for i in 0..count {
        let field = requests.add(i);
        let status = stage_one(table, *prep, &mut copy, field.read_unaligned());
        last = status.unwrap_or_else(|e| e);
        addr_of_mut!((*field).error).write_unaligned(last);
        if last < 0 {
            return last;
        }
    }
    let prep = *prep;
    state.cursors.get_mut(&tid).unwrap().pending_update = Some((prep, copy));
    last
}

pub(super) unsafe fn set_one(
    sesid: JET_SESID,
    tid: JET_TABLEID,
    column: u32,
    data: *const c_void,
    size: u32,
    flags: u32,
    info: *const c_void,
) -> JET_ERR {
    let [_, offset, sequence] = if info.is_null() {
        [12, 0, 1]
    } else {
        if !valid_bytes(info, 12, false) || info.cast::<u32>().read_unaligned() != 12 {
            return JET_errInvalidParameter;
        }
        info.cast::<[u32; 3]>().read_unaligned()
    };
    let mut request = Set {
        column,
        data,
        size,
        flags,
        offset,
        sequence,
        error: 0,
    };
    set(sesid, tid, &mut request, 1)
}

pub unsafe extern "win64" fn JetSetColumns(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    requests: *mut c_void,
    count: u32,
) -> JET_ERR {
    set(sesid, tableid, requests.cast(), count as usize)
}

fn requested_value<'a>(
    table: &'a JetTable,
    cursor: &'a JetCursor,
    item: &mut Get,
) -> Result<&'a [u8], i32> {
    if item.flags & !(RETRIEVE_COPY | RETRIEVE_TAG) != 0 {
        return Err(JET_errInvalidGrbit);
    }
    let column = table.column(item.column)?;
    let pending = cursor
        .pending_update
        .as_ref()
        .filter(|_| item.flags & RETRIEVE_COPY != 0);
    let row = match pending {
        Some((_, row)) => row,
        None => cursor
            .pos
            .and_then(|i| table.records.get(&i))
            .ok_or(JET_errNoCurrentRecord)?,
    };
    item.actual = 0;
    item.error = JET_errSuccess;
    let values = row.get(&item.column);
    if item.sequence == 0 {
        item.sequence = values.map_or(0, |v| v.len() as u32);
        return Ok(&[]);
    }
    let Some(bytes) = values.and_then(|v| v.get(item.sequence as usize - 1)) else {
        item.error = JET_wrnColumnNull;
        return Ok(&[]);
    };
    let offset = if matches!(column.def.coltyp, 11 | 12) {
        item.offset as usize
    } else {
        0
    };
    let slice = bytes.get(offset..).unwrap_or_default();
    item.actual = slice.len() as u32;
    if item.actual > item.size {
        if column.def.grbit & COLUMN_ESCROW != 0 {
            return Err(JET_errInvalidBufferSize);
        }
        item.error = JET_wrnBufferTruncated;
    }
    Ok(&slice[..slice.len().min(item.size as usize)])
}

unsafe fn get(sesid: JET_SESID, tid: JET_TABLEID, requests: *mut Get, count: usize) -> JET_ERR {
    if !valid_array(requests, count, true) {
        return JET_errInvalidParameter;
    }
    let state = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(state.table(sesid, tid));
    let cursor = &state.cursors[&tid];
    let mut staged = Vec::new();
    if staged.try_reserve_exact(count).is_err() {
        return JET_errOutOfMemory;
    }
    let mut rc = JET_errSuccess;
    for i in 0..count {
        let mut request = requests.add(i).read_unaligned();
        if request.size != 0 && !valid_bytes(request.data.cast_const(), request.size as usize, true)
        {
            return JET_errInvalidParameter;
        }
        let bytes = jet_try!(requested_value(table, cursor, &mut request));
        if request.error == JET_wrnBufferTruncated {
            rc = JET_wrnBufferTruncated;
        }
        staged.push((request, bytes));
    }
    // No output buffers are touched until every request is known to be valid.
    for (i, (field, bytes)) in staged.into_iter().enumerate() {
        let dst = requests.add(i);
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), field.data.cast(), bytes.len());
        }
        addr_of_mut!((*dst).actual).write_unaligned(field.actual);
        addr_of_mut!((*dst).sequence).write_unaligned(field.sequence);
        addr_of_mut!((*dst).error).write_unaligned(field.error);
    }
    rc
}

pub(super) unsafe fn get_one(
    sesid: JET_SESID,
    tid: JET_TABLEID,
    column: u32,
    data: *mut c_void,
    size: u32,
    actual: *mut u32,
    flags: u32,
    info: *mut c_void,
) -> JET_ERR {
    if !actual.is_null() && !valid_array(actual, 1, true) {
        return JET_errInvalidParameter;
    }
    let [_, offset, sequence, next_tag] = if info.is_null() {
        [16, 0, 1, 0]
    } else {
        if !valid_bytes(info, 16, true) || info.cast::<u32>().read_unaligned() < 16 {
            return JET_errInvalidParameter;
        }
        info.cast::<[u32; 4]>().read_unaligned()
    };
    if sequence == 0 {
        return JET_errInvalidParameter;
    }
    let mut request = Get {
        column,
        data,
        size,
        actual: 0,
        flags,
        offset,
        sequence,
        next_tag,
        error: 0,
    };
    let rc = get(sesid, tid, &mut request, 1);
    if rc < 0 {
        return rc;
    }
    if !actual.is_null() {
        actual.write_unaligned(request.actual);
    }
    if !info.is_null() && flags & RETRIEVE_TAG != 0 {
        info.cast::<u32>().add(2).write_unaligned(request.sequence);
    }
    request.error
}

pub unsafe extern "win64" fn JetRetrieveColumns(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    requests: *mut c_void,
    count: u32,
) -> JET_ERR {
    get(sesid, tableid, requests.cast(), count as usize)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Db;
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn bulk_set_rolls_back_earlier_changes_and_reads_validate_before_copy() {
        unsafe {
            let db = Db::open(b"Bulk\0");
            let (s, t) = (db.sid, db.tid);
            let id = db.add(b"Long\0", 11, 0x402, 128);
            assert_eq!(JetPrepareUpdate(s, t, 0), 0);
            let mut sets = [Set {
                column: id,
                data: b"abcd".as_ptr().cast(),
                size: 4,
                flags: 0,
                offset: 0,
                sequence: 0,
                error: 42,
            }; 2];
            sets[1].column = 54;
            assert_eq!(
                JetSetColumns(s, t, sets.as_mut_ptr().cast(), 2),
                JET_errColumnNotFound
            );
            assert_eq!((sets[0].error, sets[1].error), (0, JET_errColumnNotFound));
            sets[1].column = id;
            sets[1].data = b"efgh".as_ptr().cast();
            assert_eq!(JetSetColumns(s, t, sets.as_mut_ptr().cast(), 2), 0);
            sets[1].flags = SET_UNIQUE;
            assert_eq!(
                JetSetColumns(s, t, sets.as_mut_ptr().add(1).cast(), 1),
                MULTI_DUPLICATE
            );
            let mut data = [0xaau8; 6];
            let mut gets = [Get {
                column: id,
                data: data.as_mut_ptr().add(1).cast(),
                size: 4,
                actual: 55,
                flags: RETRIEVE_COPY,
                offset: 0,
                sequence: 1,
                next_tag: 0,
                error: 99,
            }; 2];
            gets[1].column = 55;
            assert_eq!(
                JetRetrieveColumns(s, t, gets.as_mut_ptr().cast(), 2),
                JET_errColumnNotFound
            );
            assert_eq!(data, [0xaa; 6]);
            assert_eq!(gets[0].actual, 55);
            gets[1].column = id;
            gets[1].sequence = 0;
            gets[1].data = null_mut();
            gets[1].size = 0;
            gets[0].sequence = 2;
            gets[0].size = 2;
            gets[0].offset = 1;
            assert_eq!(
                JetRetrieveColumns(s, t, gets.as_mut_ptr().cast(), 2),
                JET_wrnBufferTruncated
            );
            assert_eq!(
                (gets[0].actual, gets[0].error, gets[1].sequence),
                (3, JET_wrnBufferTruncated, 2)
            );
            assert_eq!(data, [0xaa, b'f', b'g', 0xaa, 0xaa, 0xaa]);
            let info = [12u32, 1, 2];
            assert_eq!(
                JetSetColumn(
                    s,
                    t,
                    id,
                    b"X".as_ptr().cast(),
                    1,
                    SET_OVERWRITE,
                    info.as_ptr().cast()
                ),
                0
            );
            assert_eq!(JetUpdate(s, t, null_mut(), 0, null_mut()), 0);
            assert_eq!(JetMove(s, t, JET_MoveFirst, 0), 0);
            gets[0].size = 4;
            gets[0].offset = 0;
            gets[0].flags = 0;
            assert_eq!(JetRetrieveColumns(s, t, gets.as_mut_ptr().cast(), 1), 0);
            assert_eq!(&data[1..5], b"eXgh");
        }
    }
}
