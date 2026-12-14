//! Live schema DDL conversions (`JetConvertDDL`, `JetConvertDDLA`, `JetConvertDDLW`).
//!
//! ABI and operation semantics follow Microsoft's open-source ESE
//! (`jethdr.w`, `jetapi.cxx`, and `cat.cxx`).

use super::*;

const OP_DDL_ADD_CALLBACK: u32 = 1;
const OP_DDL_CHANGE_COLUMN: u32 = 2;
const OP_DDL_ADD_CONDITIONAL_COLUMNS_TO_ALL_INDEXES: u32 = 3;
const OP_DDL_ADD_COLUMN_CALLBACK: u32 = 4;
const OP_DDL_INCREASE_MAX_COLUMN_SIZE: u32 = 5;
const OP_DDL_CHANGE_INDEX_DENSITY: u32 = 6;
const OP_DDL_CHANGE_CALLBACK_DLL: u32 = 7;

const JET_ERR_DENSITY_INVALID: i32 = -1307;
const JET_ERR_INDEX_NOT_FOUND: i32 = -1404;

const DENSITY_MIN: u32 = 20;
const DENSITY_MAX: u32 = 100;
const JET_CB_COLUMN_MOST: u32 = 255;

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDdlAddCallback {
    sz_table: usize,
    sz_callback: usize,
    cbtyp: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDdlChangeColumn {
    sz_table: usize,
    sz_column: usize,
    coltyp_new: u32,
    grbit_new: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDdlAddConditionalColumns {
    sz_table: usize,
    rg_conditional_column: usize,
    c_conditional_column: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDdlAddColumnCallback {
    sz_table: usize,
    sz_column: usize,
    sz_callback: usize,
    pv_callback_data: usize,
    cb_callback_data: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDdlMaxColumnSize {
    sz_table: usize,
    sz_column: usize,
    cb_max: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDdlIndexDensity {
    sz_table: usize,
    sz_index: usize,
    ul_density: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetDdlCallbackDll {
    sz_old_dll: usize,
    sz_new_dll: usize,
}

const _: () = {
    assert!(size_of::<JetDdlAddCallback>() == 24);
    assert!(size_of::<JetDdlChangeColumn>() == 24);
    assert!(size_of::<JetDdlAddConditionalColumns>() == 24);
    assert!(size_of::<JetDdlAddColumnCallback>() == 40);
    assert!(size_of::<JetDdlMaxColumnSize>() == 24);
    assert!(size_of::<JetDdlIndexDensity>() == 24);
    assert!(size_of::<JetDdlCallbackDll>() == 16);
};

fn valid_coltyp(coltyp: u32) -> bool {
    matches!(coltyp, 1..=12 | 14..=18)
}

unsafe fn read_ddl_struct<T: Copy>(pv: *const c_void, cb: u32) -> Result<T, i32> {
    if cb as usize != size_of::<T>() || !valid_bytes(pv, size_of::<T>(), false) {
        return Err(JET_errInvalidParameter);
    }
    Ok(pv.cast::<T>().read_unaligned())
}

unsafe fn convert_ddl_inner(
    sesid: JET_SESID,
    dbid: JET_DBID,
    convtyp: u32,
    pv_data: *mut c_void,
    cb_data: u32,
    wide: bool,
) -> JET_ERR {
    if pv_data.is_null() || cb_data == 0 {
        return JET_errInvalidParameter;
    }

    let rc = match convtyp {
        OP_DDL_CHANGE_COLUMN => {
            let req: JetDdlChangeColumn = jet_try!(read_ddl_struct(pv_data, cb_data));
            let table_name = jet_try!(object_name(req.sz_table as *const u8, wide));
            let col_name = jet_try!(object_name(req.sz_column as *const u8, wide));
            if !valid_coltyp(req.coltyp_new) {
                return JET_errInvalidColumnType;
            }
            let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
            let db = jet_try!(st.database_mut(sesid, dbid));
            let tkey = table_name.to_ascii_lowercase();
            let table = jet_try!(db.tables.get_mut(&tkey).ok_or(JET_errObjectNotFound));
            let col_idx = jet_try!(table.column_by_name(&col_name));
            let old_coltyp = table.columns[col_idx].def.coltyp;
            let col_id = table.columns[col_idx].def.columnid;
            let old_fixed = columns::fixed_width(old_coltyp);
            let new_fixed = columns::fixed_width(req.coltyp_new);
            if let (Some(old_w), Some(new_w)) = (old_fixed, new_fixed) {
                if new_w < old_w {
                    return JET_errInvalidColumnType;
                }
                if new_w > old_w {
                    for row in table.records.values_mut() {
                        if let Some(vals) = row.get_mut(&col_id) {
                            for v in vals.iter_mut() {
                                if v.len() == old_w {
                                    v.resize(new_w, 0);
                                }
                            }
                        }
                    }
                }
            }
            let col = &mut table.columns[col_idx];
            col.def.coltyp = req.coltyp_new;
            col.def.grbit = req.grbit_new;
            if let Some(w) = new_fixed {
                col.def.cbMax = w as u32;
            }
            table.changed();
            JET_errSuccess
        }
        OP_DDL_INCREASE_MAX_COLUMN_SIZE => {
            let req: JetDdlMaxColumnSize = jet_try!(read_ddl_struct(pv_data, cb_data));
            let table_name = jet_try!(object_name(req.sz_table as *const u8, wide));
            let col_name = jet_try!(object_name(req.sz_column as *const u8, wide));
            let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
            let db = jet_try!(st.database_mut(sesid, dbid));
            let tkey = table_name.to_ascii_lowercase();
            let table = jet_try!(db.tables.get_mut(&tkey).ok_or(JET_errObjectNotFound));
            let col_idx = jet_try!(table.column_by_name(&col_name));
            let col = &mut table.columns[col_idx];
            match col.def.coltyp {
                11 | 12 => {} // JET_coltypLongBinary / JET_coltypLongText
                9 | 10 => {
                    // JET_coltypBinary / JET_coltypText: fixed columns cannot resize.
                    if col.def.grbit & COLUMN_FIXED != 0 || req.cb_max > JET_CB_COLUMN_MOST {
                        return JET_errInvalidParameter;
                    }
                }
                _ => return JET_errInvalidParameter,
            }
            if req.cb_max > 0 && (col.def.cbMax == 0 || col.def.cbMax > req.cb_max) {
                return JET_errInvalidParameter;
            }
            col.def.cbMax = req.cb_max;
            table.changed();
            JET_errSuccess
        }
        OP_DDL_CHANGE_INDEX_DENSITY => {
            let req: JetDdlIndexDensity = jet_try!(read_ddl_struct(pv_data, cb_data));
            if !(DENSITY_MIN..=DENSITY_MAX).contains(&req.ul_density) {
                return JET_ERR_DENSITY_INVALID;
            }
            let table_name = jet_try!(object_name(req.sz_table as *const u8, wide));
            let index_name = if req.sz_index == 0 {
                None
            } else {
                Some(jet_try!(object_name(req.sz_index as *const u8, wide)))
            };
            let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
            let db = jet_try!(st.database_mut(sesid, dbid));
            let tkey = table_name.to_ascii_lowercase();
            let table = jet_try!(db.tables.get_mut(&tkey).ok_or(JET_errObjectNotFound));
            if let Some(iname) = index_name {
                let idx = jet_try!(table
                    .indexes
                    .iter_mut()
                    .find(|i| i.name.eq_ignore_ascii_case(&iname))
                    .ok_or(JET_ERR_INDEX_NOT_FOUND));
                idx.density = req.ul_density;
            } else if let Some(primary) = table
                .indexes
                .iter_mut()
                .find(|i| i.flags & index::PRIMARY != 0)
            {
                primary.density = req.ul_density;
            }
            table.changed();
            JET_errSuccess
        }
        OP_DDL_ADD_CALLBACK => {
            let req: JetDdlAddCallback = jet_try!(read_ddl_struct(pv_data, cb_data));
            let _ = jet_try!(object_name(req.sz_table as *const u8, wide));
            if req.sz_callback == 0 {
                return JET_errInvalidParameter;
            }
            let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
            let _ = jet_try!(st.database_mut(sesid, dbid));
            JET_errFeatureNotAvailable
        }
        OP_DDL_ADD_CONDITIONAL_COLUMNS_TO_ALL_INDEXES => {
            let req: JetDdlAddConditionalColumns = jet_try!(read_ddl_struct(pv_data, cb_data));
            let _ = jet_try!(object_name(req.sz_table as *const u8, wide));
            if req.c_conditional_column > 0 && req.rg_conditional_column == 0 {
                return JET_errInvalidParameter;
            }
            let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
            let _ = jet_try!(st.database_mut(sesid, dbid));
            JET_errFeatureNotAvailable
        }
        OP_DDL_ADD_COLUMN_CALLBACK => {
            let req: JetDdlAddColumnCallback = jet_try!(read_ddl_struct(pv_data, cb_data));
            let _ = jet_try!(object_name(req.sz_table as *const u8, wide));
            let _ = jet_try!(object_name(req.sz_column as *const u8, wide));
            if req.sz_callback == 0 {
                return JET_errInvalidParameter;
            }
            let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
            let _ = jet_try!(st.database_mut(sesid, dbid));
            JET_errFeatureNotAvailable
        }
        OP_DDL_CHANGE_CALLBACK_DLL => {
            let req: JetDdlCallbackDll = jet_try!(read_ddl_struct(pv_data, cb_data));
            if req.sz_old_dll == 0 || req.sz_new_dll == 0 {
                return JET_errInvalidParameter;
            }
            let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
            let _ = jet_try!(st.database_mut(sesid, dbid));
            JET_errFeatureNotAvailable
        }
        _ => JET_errInvalidParameter,
    };

    if rc == JET_errSuccess {
        tracing::emit(
            tracing::JET_TRACETAG_DDL_WRITE,
            Some(dbid),
            "JetConvertDDL",
        );
    }
    rc
}

pub unsafe extern "win64" fn JetConvertDDLA(
    sesid: JET_SESID,
    dbid: JET_DBID,
    convtyp: u32,
    pv_data: *mut c_void,
    cb_data: u32,
) -> JET_ERR {
    convert_ddl_inner(sesid, dbid, convtyp, pv_data, cb_data, false)
}

pub unsafe extern "win64" fn JetConvertDDLW(
    sesid: JET_SESID,
    dbid: JET_DBID,
    convtyp: u32,
    pv_data: *mut c_void,
    cb_data: u32,
) -> JET_ERR {
    convert_ddl_inner(sesid, dbid, convtyp, pv_data, cb_data, true)
}

pub use self::JetConvertDDLA as JetConvertDDL;

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn convert_ddl_resizes_column_changes_type_and_density_with_rollback() {
        unsafe {
            let mut inst = JET_instanceNil;
            assert_eq!(JetCreateInstanceA(&mut inst, b"DdlInst\0".as_ptr()), 0);
            assert_eq!(JetInit(&mut inst), 0);
            let mut sid = JET_sesidNil;
            assert_eq!(JetBeginSessionA(inst, &mut sid, null(), null()), 0);
            let mut db = 0u32;
            assert_eq!(
                JetCreateDatabaseA(sid, b"ddl_test.edb\0".as_ptr(), null(), &mut db, 0),
                0
            );
            let mut tid = 0usize;
            assert_eq!(JetCreateTableA(sid, db, b"Items\0".as_ptr(), 0, 80, &mut tid), 0);

            // Variable text column with cbMax = 8
            let mut col_text = 0u32;
            let text_def = JET_COLUMNDEF {
                cbStruct: 28,
                columnid: 0,
                coltyp: 10, // JET_coltypText
                wCountry: 0,
                langid: 0,
                cp: 1252,
                wCollate: 0,
                cbMax: 8,
                grbit: 0,
            };
            assert_eq!(
                JetAddColumnA(sid, tid, b"Name\0".as_ptr(), &text_def, null(), 0, &mut col_text),
                0
            );

            // Fixed Short column (2 bytes)
            let mut col_num = 0u32;
            let num_def = JET_COLUMNDEF {
                cbStruct: 28,
                columnid: 0,
                coltyp: 3, // JET_coltypShort
                wCountry: 0,
                langid: 0,
                cp: 0,
                wCollate: 0,
                cbMax: 2,
                grbit: COLUMN_FIXED,
            };
            assert_eq!(
                JetAddColumnA(sid, tid, b"Val\0".as_ptr(), &num_def, null(), 0, &mut col_num),
                0
            );

            // Index on Val
            assert_eq!(
                JetCreateIndexA(sid, tid, b"ByVal\0".as_ptr(), 0, b"+Val\0\0".as_ptr(), 6, 80),
                0
            );

            // Insert initial row (Short value 42)
            assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), 0);
            let short_v: u16 = 42;
            assert_eq!(
                JetSetColumn(sid, tid, col_num, (&short_v as *const u16).cast(), 2, 0, null()),
                0
            );
            assert_eq!(
                JetSetColumn(sid, tid, col_text, b"1234567890".as_ptr().cast(), 10, 0, null()),
                columns::COLUMN_MAX_TRUNCATED
            );
            assert_eq!(
                JetSetColumn(sid, tid, col_text, b"short".as_ptr().cast(), 5, 0, null()),
                0
            );
            assert_eq!(JetUpdate(sid, tid, null_mut(), 0, null_mut()), 0);

            // Negative checks: wrong cbData, decreasing cbMax, invalid density, bad convtyp
            let mut bad_sz = JetDdlMaxColumnSize {
                sz_table: b"Items\0".as_ptr() as usize,
                sz_column: b"Name\0".as_ptr() as usize,
                cb_max: 4,
                _pad: 0,
            };
            assert_eq!(
                JetConvertDDLA(sid, db, OP_DDL_INCREASE_MAX_COLUMN_SIZE, (&mut bad_sz as *mut JetDdlMaxColumnSize).cast(), 16),
                JET_errInvalidParameter
            );
            assert_eq!(
                JetConvertDDLA(sid, db, OP_DDL_INCREASE_MAX_COLUMN_SIZE, (&mut bad_sz as *mut JetDdlMaxColumnSize).cast(), 24),
                JET_errInvalidParameter
            );
            let mut bad_den = JetDdlIndexDensity {
                sz_table: b"Items\0".as_ptr() as usize,
                sz_index: b"ByVal\0".as_ptr() as usize,
                ul_density: 10,
                _pad: 0,
            };
            assert_eq!(
                JetConvertDDLA(sid, db, OP_DDL_CHANGE_INDEX_DENSITY, (&mut bad_den as *mut JetDdlIndexDensity).cast(), 24),
                JET_ERR_DENSITY_INVALID
            );

            // Positive: increase Name cbMax from 8 -> 32 via JetConvertDDL (unaligned buffer)
            let grow = JetDdlMaxColumnSize {
                sz_table: b"Items\0".as_ptr() as usize,
                sz_column: b"Name\0".as_ptr() as usize,
                cb_max: 32,
                _pad: 0,
            };
            let mut unaligned = [0u8; 32];
            unaligned.as_mut_ptr().add(1).cast::<JetDdlMaxColumnSize>().write_unaligned(grow);
            assert_eq!(
                JetConvertDDL(sid, db, OP_DDL_INCREASE_MAX_COLUMN_SIZE, unaligned.as_mut_ptr().add(1).cast(), 24),
                0
            );
            assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), 0);
            assert_eq!(
                JetSetColumn(sid, tid, col_text, b"1234567890".as_ptr().cast(), 10, 0, null()),
                0
            );
            assert_eq!(JetUpdate(sid, tid, null_mut(), 0, null_mut()), 0);

            // Positive: widen Val Short -> Long via JetConvertDDLW inside transaction, verify rollback
            let w_tbl = to_wide_z("Items");
            let w_col = to_wide_z("Val");
            let mut widen = JetDdlChangeColumn {
                sz_table: w_tbl.as_ptr() as usize,
                sz_column: w_col.as_ptr() as usize,
                coltyp_new: 4, // JET_coltypLong
                grbit_new: COLUMN_FIXED,
            };
            assert_eq!(JetBeginTransaction(sid), 0);
            assert_eq!(
                JetConvertDDLW(sid, db, OP_DDL_CHANGE_COLUMN, (&mut widen as *mut JetDdlChangeColumn).cast(), 24),
                0
            );
            let mut col_info: JET_COLUMNDEF = std::mem::zeroed();
            assert_eq!(
                JetGetTableColumnInfoA(sid, tid, b"Val\0".as_ptr(), (&mut col_info as *mut JET_COLUMNDEF).cast(), 28, 0),
                0
            );
            assert_eq!(col_info.coltyp, 4);
            assert_eq!(col_info.cbMax, 4);
            // Rollback restores Short
            assert_eq!(JetRollback(sid, 0), 0);
            assert_eq!(
                JetGetTableColumnInfoA(sid, tid, b"Val\0".as_ptr(), (&mut col_info as *mut JET_COLUMNDEF).cast(), 28, 0),
                0
            );
            assert_eq!(col_info.coltyp, 3);

            // Positive: change index density to 95 via JetConvertDDLW
            let w_idx = to_wide_z("ByVal");
            let mut den = JetDdlIndexDensity {
                sz_table: w_tbl.as_ptr() as usize,
                sz_index: w_idx.as_ptr() as usize,
                ul_density: 95,
                _pad: 0,
            };
            assert_eq!(
                JetConvertDDLW(sid, db, OP_DDL_CHANGE_INDEX_DENSITY, (&mut den as *mut JetDdlIndexDensity).cast(), 24),
                0
            );
            let mut density_out = 0u32;
            assert_eq!(
                JetGetTableIndexInfoA(
                    sid,
                    tid,
                    b"ByVal\0".as_ptr(),
                    (&mut density_out as *mut u32).cast(),
                    4,
                    5,
                ),
                0
            );
            assert_eq!(density_out, 95);

            assert_eq!(JetCloseTable(sid, tid), 0);
            assert_eq!(JetCloseDatabase(sid, db, 0), 0);
            assert_eq!(JetEndSession(sid, 0), 0);
            assert_eq!(JetTerm(inst), 0);
        }
    }
}
