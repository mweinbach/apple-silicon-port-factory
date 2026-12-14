//! Session-private materialized temporary tables and result cursors. A
//! temporary table survives cursor duplication and disappears on last close.
use super::*;
use std::collections::{BTreeSet, HashSet};
use std::ptr::addr_of_mut;

const TOO_MANY_SORTS: i32 = -1701;
const FORWARD_ONLY: u32 = 0x40;
const CANNOT_MATERIALIZE: i32 = -1113;
const TT_KEY: u32 = 0x40;
const TT_DESCENDING: u32 = 0x80;

impl EsentState {
    pub(super) fn temporary_count(&self, instance: JET_INSTANCE) -> usize {
        self.sessions
            .values()
            .filter(|s| s.instance_id == instance)
            .map(|s| s.temporary.len())
            .sum()
    }

    pub(super) fn temporary_limit(&self, instance: JET_INSTANCE) -> Option<usize> {
        self.instances[&instance]
            .params_num
            .get(&JET_paramMaxTemporaryTables)
            .or_else(|| self.global_params_num.get(&JET_paramMaxTemporaryTables))
            .copied()
    }

    pub(super) fn release_temporary(&mut self, sid: usize) {
        let cursors = &self.cursors;
        if let Some(s) = self.sessions.get_mut(&sid) {
            s.temporary
                .retain(|id, _| cursors.values().any(|c| c.identity == *id));
        }
    }

    fn publish_temporary(
        &mut self,
        sid: usize,
        mut table: JetTable,
        read_only: bool,
    ) -> Result<usize, i32> {
        let s = self.session(sid)?;
        if let Some(max) = self.temporary_limit(s.instance_id) {
            if self.temporary_count(s.instance_id) >= max {
                return Err(TOO_MANY_SORTS);
            }
        }
        let tid = self.next_tableid;
        table.identity = tid;
        let c = JetCursor {
            sesid: sid,
            dbid: 0,
            read_only,
            identity: tid,
            opened_at: s.depth(),
            pos: table.first(),
            pending_update: None,
            nav: navigation::Navigation::default(),
        };
        self.next_tableid = tid.wrapping_add(1).max(1);
        self.sessions
            .get_mut(&sid)
            .unwrap()
            .temporary
            .insert(tid, table);
        self.cursors.insert(tid, c);
        Ok(tid)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Open {
    cb: u32,
    defs: *const JET_COLUMNDEF,
    count: u32,
    unicode: *const u32,
    flags: u32,
    columns: *mut u32,
    key_max: u32,
    segment_max: u32,
    tid: usize,
}
const _: () = {
    assert!(size_of::<Open>() == 64);
    assert!(std::mem::offset_of!(Open, tid) == 56);
};

unsafe fn open(
    sid: usize,
    defs: *const JET_COLUMNDEF,
    count: u32,
    locale: u32,
    unicode: *const u32,
    flags: u32,
    out: *mut usize,
    columns: *mut u32,
    key_max: u32,
    segment_max: u32,
) -> i32 {
    if count == 0
        || !valid_array(defs, count as usize, false)
        || !valid_array(columns, count as usize, true)
        || !valid_array(out, 1, true)
    {
        return JET_errInvalidParameter;
    }
    if count > 65535 {
        return -1040;
    }
    if flags & !0x1ff != 0 {
        return JET_errInvalidGrbit;
    }
    // We use the materialized strategy. JET_bitTTForwardOnly explicitly
    // forbids fallback to materialization.
    if flags & FORWARD_ONLY != 0 {
        return CANNOT_MATERIALIZE;
    }
    let max = if key_max == 0 { 255 } else { key_max };
    if max > 2000 || segment_max > max {
        return -1406;
    }
    let (locale, normalization) = if unicode.is_null() {
        (locale, 0)
    } else {
        if !valid_array(unicode, 2, false) {
            return JET_errInvalidParameter;
        }
        (unicode.read_unaligned(), unicode.add(1).read_unaligned())
    };
    let mut table = JetTable::new(String::new(), 0);
    let mut parts = Vec::new();
    for i in 0..count {
        let mut def = defs.add(i as usize).read_unaligned();
        if def.cbStruct != 28 {
            return JET_errInvalidParameter;
        }
        if !matches!(def.coltyp,1..=12|14..=18) {
            return JET_errInvalidColumnType;
        }
        if matches!(def.coltyp, 10 | 12) && !matches!(def.cp, 0 | 1200 | 1252) {
            return -1063;
        }
        let id = i + 1;
        if def.grbit & TT_KEY != 0 && parts.len() < 16 {
            if matches!(def.coltyp, 10 | 12)
                && (def.cp == 1200 || normalization != 0 || !matches!(locale, 0 | 0x409))
            {
                return JET_errFeatureNotAvailable;
            }
            parts.push(index::Part {
                id,
                descending: def.grbit & TT_DESCENDING != 0,
            });
        }
        // JetOpenTempTable ignores unsupported permanent-column attributes.
        def.grbit &= 3;
        def.columnid = id;
        if let Some(width) = columns::fixed_width(def.coltyp) {
            def.cbMax = width as u32;
        }
        table.columns.push(JetColumn {
            name: String::new(),
            def,
            default_val: None,
        });
    }
    table.next_col_id = count + 1;
    if !parts.is_empty() {
        let sort = if flags & 0x10 != 0 {
            index::NULLS_HIGH
        } else {
            0
        };
        let guid = if flags & 0x100 != 0 { 0x40000 } else { 0 };
        table.indexes.push(index::Index {
            id: 1,
            name: String::new(),
            parts,
            flags: index::PRIMARY | index::UNIQUE | sort | guid,
            density: 80,
            max: max as u16,
            max_segment: if segment_max == 0 {
                max as u16
            } else {
                segment_max as u16
            },
            locale,
            stats_pages: 0,
        });
        table.next_index = 2;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let tid = jet_try!(st.publish_temporary(sid, table, false));
    for i in 0..count {
        columns.add(i as usize).write_unaligned(i + 1);
    }
    out.write_unaligned(tid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetOpenTempTable(
    sid: usize,
    defs: *const JET_COLUMNDEF,
    count: u32,
    flags: u32,
    tid: *mut usize,
    columns: *mut u32,
) -> i32 {
    open(
        sid,
        defs,
        count,
        0,
        std::ptr::null(),
        flags,
        tid,
        columns,
        0,
        0,
    )
}

pub unsafe extern "win64" fn JetOpenTempTable2(
    sid: usize,
    defs: *const JET_COLUMNDEF,
    count: u32,
    locale: u32,
    flags: u32,
    tid: *mut usize,
    columns: *mut u32,
) -> i32 {
    open(
        sid,
        defs,
        count,
        locale,
        std::ptr::null(),
        flags,
        tid,
        columns,
        0,
        0,
    )
}

pub unsafe extern "win64" fn JetOpenTempTable3(
    sid: usize,
    defs: *const JET_COLUMNDEF,
    count: u32,
    unicode: *const u32,
    flags: u32,
    tid: *mut usize,
    columns: *mut u32,
) -> i32 {
    open(sid, defs, count, 0, unicode, flags, tid, columns, 0, 0)
}

pub unsafe extern "win64" fn JetOpenTemporaryTable(sid: usize, request: *mut c_void) -> i32 {
    let p = request.cast::<Open>();
    if !valid_array(p, 1, true) {
        return JET_errInvalidParameter;
    }
    let args = p.read_unaligned();
    if args.cb != 64 {
        return JET_errInvalidParameter;
    }
    open(
        sid,
        args.defs,
        args.count,
        0,
        args.unicode,
        args.flags,
        addr_of_mut!((*p).tid),
        args.columns,
        args.key_max,
        args.segment_max,
    )
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Range {
    cb: u32,
    tid: usize,
    flags: u32,
}

pub unsafe extern "win64" fn JetIntersectIndexes(
    sid: usize,
    ranges: *const c_void,
    count: u32,
    list: *mut c_void,
    flags: u32,
) -> i32 {
    if flags != 0 {
        return JET_errInvalidGrbit;
    }
    let ranges = ranges.cast::<Range>();
    if !(1..=64).contains(&count)
        || !valid_array(ranges, count as usize, false)
        || !valid_bytes(list, 24, true)
        || list.cast::<u32>().read_unaligned() != 24
    {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut table = None;
    let mut indexes = HashSet::new();
    let mut result: Option<BTreeSet<Vec<u8>>> = None;
    for i in 0..count as usize {
        let range = ranges.add(i).read_unaligned();
        if range.cb != 24 {
            return JET_errInvalidParameter;
        }
        if range.flags != 1 {
            return JET_errInvalidGrbit;
        }
        let c = jet_try!(st.cursor(sid, range.tid));
        let secondary = jet_try!(c.nav.secondary.ok_or(JET_errInvalidParameter));
        if !indexes.insert(secondary) || *table.get_or_insert(c.identity) != c.identity {
            return JET_errInvalidParameter;
        }
        let entries = jet_try!(st.ordered(sid, range.tid, false));
        let c = &st.cursors[&range.tid];
        let start = entries
            .iter()
            .position(|e| c.pos == Some(e.id))
            .unwrap_or(entries.len());
        let bookmarks: BTreeSet<_> = entries[start..]
            .iter()
            .take_while(|e| c.nav.contains(e))
            .map(|e| e.bookmark.clone())
            .collect();
        if let Some(set) = result.as_mut() {
            set.retain(|key| bookmarks.contains(key));
        } else {
            result = Some(bookmarks);
        }
    }
    let mut rows = result_table(&[11]);
    for mark in result.unwrap_or_default() {
        push_row(&mut rows, vec![Some(mark)]);
    }
    publish_list(&mut st, sid, rows, list, 24, 24)
}

fn result_table(types: &[u32]) -> JetTable {
    let mut table = JetTable::new(String::new(), 0);
    for (i, &ty) in types.iter().enumerate() {
        let id = i as u32 + 1;
        let def = JET_COLUMNDEF {
            cbStruct: 28,
            columnid: id,
            coltyp: ty,
            wCountry: 0,
            langid: 0,
            cp: if ty == 10 { 1252 } else { 0 },
            wCollate: 0,
            cbMax: columns::fixed_width(ty).map_or(0, |v| v as u32),
            grbit: 0,
        };
        table.columns.push(JetColumn {
            name: String::new(),
            def,
            default_val: None,
        });
        table.next_col_id = id + 1;
    }
    table
}

fn push_row(table: &mut JetTable, data: Vec<Option<Vec<u8>>>) {
    let fields = data
        .into_iter()
        .enumerate()
        .filter_map(|(i, v)| v.map(|v| (i as u32 + 1, vec![v])))
        .collect();
    table.records.insert(table.next_row_id, fields);
    table.next_row_id += 1;
}

unsafe fn publish_list(
    st: &mut EsentState,
    sid: usize,
    table: JetTable,
    out: *mut c_void,
    cb: u32,
    size: u32,
) -> i32 {
    if cb < size {
        return JET_errBufferTooSmall;
    }
    if !valid_bytes(out, size as usize, true) {
        return JET_errInvalidParameter;
    }
    let count = table.records.len() as u32;
    let cols = table.columns.len();
    let tid = jet_try!(st.publish_temporary(sid, table, true));
    out.cast::<u32>().write_unaligned(size);
    out.cast::<usize>().add(1).write_unaligned(tid);
    out.cast::<u32>().add(4).write_unaligned(count);
    for i in 0..cols {
        out.cast::<u32>().add(5 + i).write_unaligned(i as u32 + 1);
    }
    JET_errSuccess
}

fn long(value: u32) -> Option<Vec<u8>> {
    Some(value.to_le_bytes().to_vec())
}
fn short(value: u16) -> Option<Vec<u8>> {
    Some(value.to_le_bytes().to_vec())
}

pub(super) unsafe fn objects(sid: usize, dbid: u32, out: *mut c_void, cb: u32, stats: bool) -> i32 {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = jet_try!(st.database(sid, dbid));
    let mut rows = result_table(&[10, 10, 4, 8, 8, 4, 4, 4, 4]);
    let mut tables: Vec<_> = db.tables.iter().collect();
    tables.sort_by_key(|(key, _)| *key);
    let updatable = u32::from(st.sessions[&sid].db_options[&dbid] & 1 == 0);
    for (_, table) in tables {
        let count = if stats {
            long(table.records.len() as u32)
        } else {
            None
        };
        let pages = if stats { long(table.stats_pages) } else { None };
        push_row(
            &mut rows,
            vec![
                None,
                Some(table.name.as_bytes().to_vec()),
                long(1),
                None,
                None,
                long(updatable),
                long(0),
                count,
                pages,
            ],
        );
    }
    publish_list(&mut st, sid, rows, out, cb, 56)
}

pub(super) fn index_rows(table: &JetTable, only: Option<&index::Index>) -> Result<JetTable, i32> {
    let mut rows = result_table(&[10, 4, 4, 4, 4, 4, 4, 4, 4, 3, 3, 3, 3, 4, 10, 4]);
    for index in &table.indexes {
        if only.is_some_and(|idx| idx.id != index.id) {
            continue;
        }
        let entries = table.scan(index.secondary())?;
        let distinct = entries
            .iter()
            .map(|e| &e.key)
            .collect::<BTreeSet<_>>()
            .len();
        for (n, part) in index.parts.iter().enumerate() {
            let col = table.column(part.id)?;
            let def = &col.def;
            push_row(
                &mut rows,
                vec![
                    Some(index.name.as_bytes().to_vec()),
                    long(index.flags),
                    long(distinct as u32),
                    long(entries.len() as u32),
                    long(index.stats_pages),
                    long(index.parts.len() as u32),
                    long(n as u32),
                    long(part.id),
                    long(def.coltyp),
                    short(def.wCountry),
                    short(def.langid),
                    short(def.cp),
                    short(def.wCollate),
                    long(u32::from(part.descending)),
                    Some(col.name.as_bytes().to_vec()),
                    long(0),
                ],
            );
        }
    }
    Ok(rows)
}

pub(super) unsafe fn publish_indexes(
    st: &mut EsentState,
    sid: usize,
    rows: JetTable,
    out: *mut c_void,
    cb: u32,
) -> i32 {
    publish_list(st, sid, rows, out, cb, 88)
}
