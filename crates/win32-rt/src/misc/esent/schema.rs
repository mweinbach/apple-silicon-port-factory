//! Table and column DDL. A combined create is built privately and published
//! only after all columns, defaults and indexes have validated.
use super::*;
use std::ptr::addr_of_mut;

const COLUMN_TAGGED: u32 = 2;
const COLUMN_DELETE_ZERO: u32 = 0x20000;
const COLUMN_IN_USE: i32 = -1046;
const COLUMN_REDUNDANT: i32 = -1510;
const COLUMN_MUST_BE_TAGGED: i32 = -1509;

impl EsentState {
    pub(super) fn database_mut(&mut self, sid: usize, dbid: u32) -> Result<&mut JetDatabase, i32> {
        let key = self
            .session(sid)?
            .open_dbs
            .get(&dbid)
            .ok_or(JET_errInvalidDatabaseId)?
            .clone();
        if self.sessions[&sid].db_options[&dbid] & 1 != 0 {
            return Err(JET_errPermissionDenied);
        }
        self.catalog_mut(sid)?
            .get_mut(&key)
            .ok_or(JET_errInvalidDatabaseId)
    }

    fn publish(&mut self, sid: usize, dbid: u32, table: JetTable) -> Result<usize, i32> {
        let key = table.name.to_ascii_lowercase();
        let tid = table.identity;
        let db = self.database_mut(sid, dbid)?;
        if db.tables.contains_key(&key) {
            return Err(JET_errTableDuplicate);
        }
        db.tables.insert(key, table);
        self.next_tableid = tid.wrapping_add(1).max(1);
        self.cursors.insert(
            tid,
            JetCursor {
                sesid: sid,
                dbid,
                read_only: false,
                opened_at: self.sessions[&sid].depth(),
                identity: tid,
                pos: None,
                pending_update: None,
                nav: navigation::Navigation::default(),
            },
        );
        Ok(tid)
    }
}

pub(super) unsafe fn create_named(
    sid: usize,
    dbid: u32,
    name: *const u8,
    density: u32,
    out: *mut usize,
    wide: bool,
) -> i32 {
    if !valid_array(out, 1, true) || density > 100 {
        return JET_errInvalidParameter;
    }
    let name = jet_try!(object_name(name, wide));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = JetTable::new(name, st.next_tableid);
    let tid = jet_try!(st.publish(sid, dbid, table));
    out.write_unaligned(tid);
    JET_errSuccess
}

unsafe fn default_value(
    def: &JET_COLUMNDEF,
    ptr: *const c_void,
    cb: u32,
) -> Result<Option<Vec<u8>>, i32> {
    if cb == 0 {
        return Ok(None);
    }
    let size = if matches!(def.coltyp, 11 | 12) {
        cb.min(255)
    } else {
        cb
    } as usize;
    if size > 255 {
        return Err(JET_errColumnTooBig);
    }
    if !valid_bytes(ptr, size, false) {
        return Err(JET_errInvalidParameter);
    }
    columns::check_value(def, size)?;
    Ok(Some(
        std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec(),
    ))
}

impl JetTable {
    pub(super) fn column_by_name(&self, name: &str) -> Result<usize, i32> {
        self.columns
            .iter()
            .position(|col| col.name.eq_ignore_ascii_case(name))
            .ok_or(JET_errColumnNotFound)
    }

    fn indexed(&self, id: u32) -> bool {
        self.indexes
            .iter()
            .any(|idx| idx.parts.iter().any(|p| p.id == id))
    }

    pub(super) unsafe fn add_column(
        &mut self,
        name: String,
        mut def: JET_COLUMNDEF,
        default: *const c_void,
        cb: u32,
    ) -> Result<u32, i32> {
        if self.column_by_name(&name).is_ok() {
            return Err(JET_errColumnDuplicate);
        }
        if !matches!(def.coltyp,1..=12|14..=18) {
            return Err(JET_errInvalidColumnType);
        }
        let flags = def.grbit;
        if flags
            & !(COLUMN_FIXED
                | COLUMN_TAGGED
                | COLUMN_NOT_NULL
                | COLUMN_VERSION
                | COLUMN_AUTOINCREMENT
                | COLUMN_MULTI
                | COLUMN_ESCROW
                | COLUMN_DELETE_ZERO)
            != 0
        {
            return Err(JET_errFeatureNotAvailable);
        }
        if flags & COLUMN_TAGGED != 0
            && flags & (COLUMN_VERSION | COLUMN_AUTOINCREMENT | COLUMN_ESCROW) != 0
        {
            return Err(JET_errInvalidGrbit);
        }
        if flags & COLUMN_MULTI != 0 && flags & COLUMN_TAGGED == 0 {
            return Err(COLUMN_MUST_BE_TAGGED);
        }
        if (flags & COLUMN_FIXED != 0 && flags & COLUMN_TAGGED != 0)
            || (flags & COLUMN_DELETE_ZERO != 0 && flags & COLUMN_ESCROW == 0)
            || (flags & (COLUMN_VERSION | COLUMN_AUTOINCREMENT | COLUMN_ESCROW)).count_ones() > 1
        {
            return Err(JET_errInvalidGrbit);
        }
        if flags & (COLUMN_AUTOINCREMENT | COLUMN_ESCROW) != 0 && !matches!(def.coltyp, 4 | 15)
            || flags & COLUMN_VERSION != 0 && def.coltyp != 4
            || flags & COLUMN_ESCROW != 0 && cb == 0
            || flags & (COLUMN_AUTOINCREMENT | COLUMN_VERSION) != 0 && cb != 0
        {
            return Err(JET_errInvalidColumnType);
        }
        if self
            .columns
            .iter()
            .any(|c| c.def.grbit & flags & (COLUMN_AUTOINCREMENT | COLUMN_VERSION) != 0)
        {
            return Err(COLUMN_REDUNDANT);
        }
        if matches!(def.coltyp, 10 | 12) && !matches!(def.cp, 0 | 1252 | 1200) {
            return Err(-1063);
        }
        if let Some(width) = columns::fixed_width(def.coltyp) {
            def.cbMax = width as u32;
        } else if matches!(def.coltyp, 9 | 10) {
            def.cbMax = if def.cbMax == 0 {
                255
            } else {
                def.cbMax.min(255)
            };
        }
        let default_val = default_value(&def, default, cb)?;
        if !self.records.is_empty()
            && default_val.is_none()
            && flags & (COLUMN_NOT_NULL | COLUMN_VERSION | COLUMN_AUTOINCREMENT) != 0
        {
            return Err(-1308);
        }
        let id = self.next_col_id;
        self.next_col_id = id.checked_add(1).ok_or(-1040)?;
        def.columnid = id;
        def.wCollate = 0;
        if let Some(bytes) = &default_val {
            for row in self.records.values_mut() {
                row.insert(id, vec![bytes.clone()]);
            }
        }
        self.columns.push(JetColumn {
            name,
            def,
            default_val,
        });
        self.changed();
        Ok(id)
    }
}

pub(super) unsafe fn add(
    sid: usize,
    tid: usize,
    name: *const u8,
    def: *const JET_COLUMNDEF,
    default: *const c_void,
    cb: u32,
    id: *mut u32,
    wide: bool,
) -> i32 {
    if !valid_array(def, 1, false) || (!id.is_null() && !valid_array(id, 1, true)) {
        return JET_errInvalidParameter;
    }
    let def = def.read_unaligned();
    if def.cbStruct != 28 {
        return JET_errInvalidParameter;
    }
    let name = jet_try!(object_name(name, wide));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let rows = jet_try!(st.table(sid, tid)).records.len();
    if rows != 0 && cb != 0 {
        let bytes = jet_try!(default_value(&def, default, cb)).map_or(0, |v| v.len());
        jet_try!(st.reserve_payload(sid, tid, rows as u64 * bytes as u64));
    }
    let table = jet_try!(st.table_mut(sid, tid));
    let new_id = jet_try!(table.add_column(name, def, default, cb));
    if !id.is_null() {
        id.write_unaligned(new_id);
    }
    JET_errSuccess
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CreateColumn {
    cb: u32,
    name: *const u8,
    kind: u32,
    max: u32,
    flags: u32,
    default: *const c_void,
    cb_default: u32,
    cp: u32,
    id: u32,
    error: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TablePrefix {
    cb: u32,
    name: *const u8,
    template: *const u8,
    pages: u32,
    density: u32,
    columns: *mut CreateColumn,
    c_columns: u32,
    indexes: *mut u8,
    c_indexes: u32,
}

const _: () = {
    assert!(size_of::<CreateColumn>() == 56);
    assert!(std::mem::offset_of!(CreateColumn, id) == 48);
    assert!(std::mem::offset_of!(TablePrefix, c_indexes) == 56);
    assert!(size_of::<TablePrefix>() == 64);
};

unsafe fn combined(
    sid: usize,
    dbid: u32,
    table_create: *mut c_void,
    version: u32,
    wide: bool,
) -> i32 {
    // JET_TABLECREATE, JET_TABLECREATE2 and JET_TABLECREATE3 share a prefix.
    // The Win64 versions differ after cIndexes, even when all hints are null.
    let (size, off_flags, off_id) = match version {
        1 => (80, 60, 64),
        2 => (96, 76, 80),
        _ => (120, 76, 104),
    };
    let p = table_create.cast::<u8>();
    if !valid_bytes(table_create, size, true) || p.cast::<u32>().read_unaligned() != size as u32 {
        return JET_errInvalidParameter;
    }
    let req = p.cast::<TablePrefix>().read_unaligned();
    if req.density > 100 || !valid_array(req.columns, req.c_columns as usize, true) {
        return JET_errInvalidParameter;
    }
    if !req.template.is_null() || p.add(off_flags).cast::<u32>().read_unaligned() != 0 {
        return JET_errFeatureNotAvailable;
    }
    if version > 1
        && (p.add(64).cast::<usize>().read_unaligned() != 0
            || p.add(72).cast::<u32>().read_unaligned() != 0)
    {
        return JET_errFeatureNotAvailable;
    }
    if version == 3
        && (p.add(80).cast::<[usize; 2]>().read_unaligned() != [0, 0]
            || p.add(96).cast::<u32>().read_unaligned() != 0)
    {
        return JET_errFeatureNotAvailable;
    }
    let name = jet_try!(object_name(req.name, wide));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = jet_try!(st.database(sid, dbid));
    if db.tables.contains_key(&name.to_ascii_lowercase()) {
        return JET_errTableDuplicate;
    }
    let mut table = JetTable::new(name, st.next_tableid);
    for i in 0..req.c_columns as usize {
        let ptr = req.columns.add(i);
        let col = ptr.read_unaligned();
        if col.cb != 56 || col.cp > u16::MAX as u32 {
            return JET_errInvalidParameter;
        }
        let def = JET_COLUMNDEF {
            cbStruct: 28,
            columnid: 0,
            coltyp: col.kind,
            wCountry: 0,
            langid: 0,
            cp: col.cp as u16,
            wCollate: 0,
            cbMax: col.max,
            grbit: col.flags,
        };
        let result = object_name(col.name, wide)
            .and_then(|name| table.add_column(name, def, col.default, col.cb_default));
        addr_of_mut!((*ptr).error).write_unaligned(*result.as_ref().err().unwrap_or(&0));
        let id = jet_try!(result);
        addr_of_mut!((*ptr).id).write_unaligned(id);
    }
    if req.c_indexes > 0 {
        let result =
            index::create_batch(&mut table, req.indexes, req.c_indexes, version == 3, wide);
        if result < 0 {
            return result;
        }
    }
    let tid = jet_try!(st.publish(sid, dbid, table));
    p.add(off_id).cast::<usize>().write_unaligned(tid);
    p.add(off_id + 8)
        .cast::<u32>()
        .write_unaligned(1 + req.c_columns + req.c_indexes);
    JET_errSuccess
}

unsafe fn rename_table(sid: usize, dbid: u32, old: *const u8, new: *const u8, wide: bool) -> i32 {
    let old = jet_try!(object_name(old, wide)).to_ascii_lowercase();
    let name = jet_try!(object_name(new, wide));
    let key = name.to_ascii_lowercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = jet_try!(st.database_mut(sid, dbid));
    if !db.tables.contains_key(&old) {
        return JET_errObjectNotFound;
    }
    if old != key && db.tables.contains_key(&key) {
        return JET_errTableDuplicate;
    }
    let mut table = db.tables.remove(&old).unwrap();
    table.name = name;
    db.tables.insert(key, table);
    JET_errSuccess
}

unsafe fn rename_column(
    sid: usize,
    tid: usize,
    old: *const u8,
    new: *const u8,
    flags: u32,
    wide: bool,
) -> i32 {
    if flags != 0 {
        return JET_errInvalidGrbit;
    }
    let old = jet_try!(object_name(old, wide));
    let name = jet_try!(object_name(new, wide));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if jet_try!(st.session(sid)).depth() != 0 {
        return JET_errInTransaction;
    }
    let table = jet_try!(st.table_mut(sid, tid));
    let i = jet_try!(table.column_by_name(&old));
    if table.column_by_name(&name).is_ok_and(|other| other != i) {
        return JET_errColumnDuplicate;
    }
    table.columns[i].name = name;
    JET_errSuccess
}

unsafe fn delete_column(sid: usize, tid: usize, name: *const u8, flags: u32, wide: bool) -> i32 {
    if flags & !1 != 0 {
        return JET_errInvalidGrbit;
    }
    let name = jet_try!(object_name(name, wide));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let i = jet_try!(table.column_by_name(&name));
    let id = table.columns[i].def.columnid;
    if table.indexed(id)
        || st
            .cursors
            .values()
            .any(|c| c.identity == table.identity && c.pending_update.is_some())
    {
        return COLUMN_IN_USE;
    }
    let table = jet_try!(st.table_mut(sid, tid));
    table.columns.remove(i);
    for row in table.records.values_mut() {
        row.remove(&id);
    }
    table.changed();
    JET_errSuccess
}

unsafe fn set_default(
    sid: usize,
    dbid: u32,
    table: *const u8,
    column: *const u8,
    data: *const c_void,
    cb: u32,
    flags: u32,
    wide: bool,
) -> i32 {
    if flags != 0 {
        return JET_errInvalidGrbit;
    }
    if cb == 0 || data.is_null() {
        return JET_errNullInvalid;
    }
    let key = jet_try!(object_name(table, wide)).to_ascii_lowercase();
    let name = jet_try!(object_name(column, wide));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = jet_try!(st.database_mut(sid, dbid));
    let table = jet_try!(db.tables.get_mut(&key).ok_or(JET_errObjectNotFound));
    let i = jet_try!(table.column_by_name(&name));
    let def = table.columns[i].def;
    if table.indexed(def.columnid) {
        return COLUMN_IN_USE;
    }
    if def.grbit & (COLUMN_VERSION | COLUMN_AUTOINCREMENT) != 0 {
        return JET_errInvalidColumnType;
    }
    let new = jet_try!(default_value(&def, data, cb));
    table.columns[i].default_val = new;
    JET_errSuccess
}

unsafe fn get_object(
    sid: usize,
    dbid: u32,
    kind: u32,
    container: *const u8,
    name: *const u8,
    out: *mut c_void,
    cb: u32,
    level: u32,
    wide: bool,
) -> i32 {
    if kind > 1 || !container.is_null() || out.is_null() {
        return JET_errInvalidParameter;
    }
    if matches!(level, 1 | 2) {
        if !name.is_null() && !jet_try!(read_object_name(name, wide, true)).is_empty() {
            return JET_errInvalidParameter;
        }
        return temporary::objects(sid, dbid, out, cb, level == 2);
    }
    if !matches!(level, 0 | 5) {
        return if level == 8 {
            JET_errFeatureNotAvailable
        } else {
            JET_errInvalidParameter
        };
    }
    let key = jet_try!(object_name(name, wide)).to_ascii_lowercase();
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = jet_try!(st.database(sid, dbid));
    let table = jet_try!(db.tables.get(&key).ok_or(JET_errObjectNotFound));
    if cb < 40 {
        return JET_errBufferTooSmall;
    }
    jet_info_out(
        out,
        cb,
        JetObjectInfo {
            cb_struct: 40,
            objtyp: 1,
            dt_create: 0.0,
            dt_update: 0.0,
            grbit: 1,
            flags: 0,
            records: if level == 0 {
                table.records.len() as u32
            } else {
                0
            },
            pages: if level == 0 { table.stats_pages } else { 0 },
        },
    )
}

macro_rules! schema_api {
    ($unit:ty,$wide:expr,$combined:ident,$combined2:ident,$combined3:ident,
     $rt:ident,$rc:ident,$dc:ident,$dc2:ident,$def:ident,$get:ident) => {
        pub unsafe extern "win64" fn $combined(sid: usize, db: u32, create: *mut c_void) -> i32 {
            combined(sid, db, create, 1, $wide)
        }
        pub unsafe extern "win64" fn $combined2(sid: usize, db: u32, create: *mut c_void) -> i32 {
            combined(sid, db, create, 2, $wide)
        }
        pub unsafe extern "win64" fn $combined3(sid: usize, db: u32, create: *mut c_void) -> i32 {
            combined(sid, db, create, 3, $wide)
        }
        pub unsafe extern "win64" fn $rt(
            sid: usize,
            db: u32,
            old: *const $unit,
            new: *const $unit,
        ) -> i32 {
            rename_table(sid, db, old.cast(), new.cast(), $wide)
        }
        pub unsafe extern "win64" fn $rc(
            sid: usize,
            tid: usize,
            old: *const $unit,
            new: *const $unit,
            flags: u32,
        ) -> i32 {
            rename_column(sid, tid, old.cast(), new.cast(), flags, $wide)
        }
        pub unsafe extern "win64" fn $dc(sid: usize, tid: usize, name: *const $unit) -> i32 {
            delete_column(sid, tid, name.cast(), 0, $wide)
        }
        pub unsafe extern "win64" fn $dc2(
            sid: usize,
            tid: usize,
            name: *const $unit,
            flags: u32,
        ) -> i32 {
            delete_column(sid, tid, name.cast(), flags, $wide)
        }
        pub unsafe extern "win64" fn $def(
            sid: usize,
            db: u32,
            table: *const $unit,
            name: *const $unit,
            data: *const c_void,
            cb: u32,
            flags: u32,
        ) -> i32 {
            set_default(sid, db, table.cast(), name.cast(), data, cb, flags, $wide)
        }
        pub unsafe extern "win64" fn $get(
            sid: usize,
            db: u32,
            kind: u32,
            container: *const $unit,
            name: *const $unit,
            out: *mut c_void,
            cb: u32,
            level: u32,
        ) -> i32 {
            get_object(
                sid,
                db,
                kind,
                container.cast(),
                name.cast(),
                out,
                cb,
                level,
                $wide,
            )
        }
    };
}
schema_api!(
    u8,
    false,
    JetCreateTableColumnIndexA,
    JetCreateTableColumnIndex2A,
    JetCreateTableColumnIndex3A,
    JetRenameTableA,
    JetRenameColumnA,
    JetDeleteColumnA,
    JetDeleteColumn2A,
    JetSetColumnDefaultValueA,
    JetGetObjectInfoA
);
schema_api!(
    u16,
    true,
    JetCreateTableColumnIndexW,
    JetCreateTableColumnIndex2W,
    JetCreateTableColumnIndex3W,
    JetRenameTableW,
    JetRenameColumnW,
    JetDeleteColumnW,
    JetDeleteColumn2W,
    JetSetColumnDefaultValueW,
    JetGetObjectInfoW
);
pub use self::{
    JetCreateTableColumnIndex2A as JetCreateTableColumnIndex2,
    JetCreateTableColumnIndexA as JetCreateTableColumnIndex, JetDeleteColumn2A as JetDeleteColumn2,
    JetDeleteColumnA as JetDeleteColumn, JetGetObjectInfoA as JetGetObjectInfo,
    JetRenameColumnA as JetRenameColumn, JetRenameTableA as JetRenameTable,
    JetSetColumnDefaultValueA as JetSetColumnDefaultValue,
};
