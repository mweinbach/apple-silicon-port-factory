//! Ordered keys and index definitions for the process-local record store.
//! The encoding follows the public ESE key format (Microsoft ESE fldnorm.cxx,
//! jethdr.w). A cursor always identifies a row by its stable private ID.
use super::*;
use std::sync::Arc;

pub(super) const UNIQUE: u32 = 1;
pub(super) const PRIMARY: u32 = 2;
const DISALLOW_NULL: u32 = 4;
const IGNORE_NULL: u32 = 8;
const IGNORE_ANY_NULL: u32 = 0x20;
const IGNORE_FIRST_NULL: u32 = 0x40;
pub(super) const NULLS_HIGH: u32 = 0x400;
const DISALLOW_TRUNCATION: u32 = 0x10000;
const DOTNET_GUID: u32 = 0x40000;
const KEY_MOST: u32 = 0x8000;
const INVALID_INDEX_ID: i32 = -1416;
const INDEX_NOT_FOUND: i32 = -1404;
const INDEX_INVALID_DEF: i32 = -1406;
const INDEX_HAS_PRIMARY: i32 = -1402;
const INDEX_DUPLICATE: i32 = -1403;
const INDEX_MUST_STAY: i32 = -1405;
const INDEX_IN_USE: i32 = -1051;
const TABLE_NOT_EMPTY: i32 = -1308;
const KEY_TRUNCATED: i32 = -346;
const NULL_KEY_DISALLOWED: i32 = -1053;
pub(super) const KEY_DUPLICATE: i32 = -1605;
const RECORD_PRIMARY_CHANGED: i32 = -1604;
pub(super) const NO_INDEX: i32 = -1515;

#[derive(Clone)]
pub(super) struct Part {
    pub(super) id: u32,
    pub(super) descending: bool,
}

#[derive(Clone)]
pub(super) struct Index {
    pub(super) id: u32,
    pub(super) name: String,
    pub(super) parts: Vec<Part>,
    pub(super) flags: u32,
    pub(super) density: u32,
    pub(super) max: u16,
    pub(super) max_segment: u16,
    pub(super) locale: u32,
    pub(super) stats_pages: u32,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Entry {
    pub(super) key: Vec<u8>,
    pub(super) bookmark: Vec<u8>,
    pub(super) id: u32,
}

impl Index {
    pub(super) fn secondary(&self) -> Option<u32> {
        (self.flags & PRIMARY == 0).then_some(self.id)
    }

    pub(super) fn unique(&self) -> bool {
        self.flags & (PRIMARY | UNIQUE) != 0
    }

    // A null segment compares independently of a zero-length segment. Descending
    // order inverts the complete segment, including its type marker.
    pub(super) fn segment(
        &self,
        table: &JetTable,
        ordinal: usize,
        bytes: Option<&[u8]>,
        key: &mut Vec<u8>,
    ) -> Result<(), i32> {
        let part = self.parts.get(ordinal).ok_or(-1516)?; // JET_errKeyIsMade
        let col = &table.column(part.id)?.def;
        let start = key.len();
        let limit = (self.max as usize).min(start + self.max_segment as usize);
        if let Some(value) = bytes {
            if let Some(width) = columns::fixed_width(col.coltyp) {
                if value.len() != width {
                    return Err(JET_errInvalidBufferSize);
                }
            }
            if value.is_empty() {
                key.push(0x40);
            } else {
                key.push(0x7f);
                match col.coltyp {
                    1 => key.push(if value[0] == 0 { 0 } else { 0xff }),
                    2 | 3 | 4 | 5 | 6 | 7 | 8 | 14 | 15 | 17 | 18 => {
                        key.extend(value.iter().rev());
                        let number = &mut key[start + 1..];
                        match col.coltyp {
                            6..=8 if number[0] & 0x80 != 0 => {
                                for b in number {
                                    *b = !*b;
                                }
                            }
                            3..=8 | 15 => number[0] ^= 0x80,
                            _ => {}
                        }
                    }
                    9 if col.grbit & COLUMN_FIXED != 0 => {
                        let n = col.cbMax as usize;
                        if n == 0 || n > 255 || value.len() > n {
                            return Err(JET_errInvalidBufferSize);
                        }
                        key.extend_from_slice(value);
                        key.resize(start + 1 + n, 0);
                    }
                    9 | 11 => {
                        for (i, chunk) in value.chunks(8).enumerate() {
                            if key.len() > limit {
                                break;
                            }
                            key.extend_from_slice(chunk);
                            key.resize(key.len() + 8 - chunk.len(), 0);
                            key.push(if (i + 1) * 8 < value.len() {
                                9
                            } else {
                                chunk.len() as u8
                            });
                        }
                    }
                    10 | 12 if matches!(col.cp, 0 | 1252) && value.is_ascii() => {
                        key.extend(
                            value
                                .iter()
                                .take_while(|&&b| b != 0)
                                .take(limit + 1)
                                .map(u8::to_ascii_uppercase),
                        );
                        key.push(0);
                    }
                    16 => {
                        let order = if self.flags & DOTNET_GUID != 0 {
                            [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15]
                        } else {
                            [10, 11, 12, 13, 14, 15, 8, 9, 6, 7, 4, 5, 0, 1, 2, 3]
                        };
                        key.extend(order.map(|i| value[i]));
                    }
                    _ => return Err(JET_errFeatureNotAvailable),
                }
            }
        } else {
            key.push(if self.flags & NULLS_HIGH != 0 {
                0xc0
            } else {
                0
            });
        }
        if key.len() > limit {
            if self.flags & DISALLOW_TRUNCATION != 0 {
                return Err(KEY_TRUNCATED);
            }
            key.truncate(limit);
        }
        if part.descending {
            for b in &mut key[start..] {
                *b = !*b;
            }
        }
        Ok(())
    }

    pub(super) fn key(&self, table: &JetTable, row: &JetRow) -> Result<Option<Vec<u8>>, i32> {
        let mut out = Vec::new();
        let mut nulls = 0;
        for (i, part) in self.parts.iter().enumerate() {
            let value = row.get(&part.id).and_then(|values| values.first());
            if value.is_none() {
                if self.flags & DISALLOW_NULL != 0 {
                    return Err(NULL_KEY_DISALLOWED);
                }
                if self.flags & IGNORE_ANY_NULL != 0
                    || (self.flags & IGNORE_FIRST_NULL != 0 && i == 0)
                {
                    return Ok(None);
                }
                nulls += 1;
            }
            self.segment(table, i, value.map(Vec::as_slice), &mut out)?;
        }
        if self.flags & IGNORE_NULL != 0 && nulls == self.parts.len() {
            Ok(None)
        } else {
            Ok(Some(out))
        }
    }

    fn opaque_id(&self, table: &JetTable) -> [u32; 5] {
        [
            20,
            table.identity as u32,
            (table.identity >> 32) as u32,
            self.id,
            0,
        ]
    }
}

impl JetTable {
    pub(super) fn index(&self, secondary: Option<u32>) -> Option<&Index> {
        self.indexes
            .iter()
            .find(|index| index.secondary() == secondary)
    }

    pub(super) fn bookmark(&self, row: &JetRow, id: u32) -> Result<Vec<u8>, i32> {
        if let Some(primary) = self.index(None) {
            primary.key(self, row)?.ok_or(NULL_KEY_DISALLOWED)
        } else {
            Ok(id.to_be_bytes().into())
        }
    }

    pub(super) fn entry(&self, id: u32, secondary: Option<u32>) -> Result<Entry, i32> {
        let row = self.records.get(&id).ok_or(JET_errNoCurrentRecord)?;
        let bookmark = self.bookmark(row, id)?;
        let key = if secondary.is_some() {
            self.index(secondary)
                .ok_or(INDEX_NOT_FOUND)?
                .key(self, row)?
                .ok_or(JET_errNoCurrentRecord)?
        } else {
            bookmark.clone()
        };
        Ok(Entry { key, bookmark, id })
    }

    pub(super) fn scan(&self, secondary: Option<u32>) -> Result<Arc<[Entry]>, i32> {
        let mut entries = Vec::new();
        entries
            .try_reserve(self.records.len())
            .map_err(|_| JET_errOutOfMemory)?;
        for id in self.records.keys() {
            match self.entry(*id, secondary) {
                Ok(entry) => entries.push(entry),
                Err(JET_errNoCurrentRecord) if secondary.is_some() => continue,
                Err(err) => return Err(err),
            }
        }
        entries.sort_unstable();
        Ok(entries.into())
    }

    pub(super) fn first(&self) -> Option<u32> {
        if self.index(None).is_none() {
            self.records.keys().next().copied()
        } else {
            self.scan(None).ok()?.first().map(|entry| entry.id)
        }
    }

    pub(super) fn check_row(&self, id: u32, row: &JetRow) -> Result<(), i32> {
        for col in &self.columns {
            if col.def.grbit & COLUMN_NOT_NULL != 0 && !row.contains_key(&col.def.columnid) {
                return Err(JET_errNullInvalid);
            }
        }
        for index in &self.indexes {
            let Some(key) = index.key(self, row)? else {
                continue;
            };
            if !index.unique() {
                continue;
            }
            for (other_id, existing) in &self.records {
                let same = index.key(self, existing)?.as_ref() == Some(&key);
                if *other_id == id {
                    if !same && index.flags & PRIMARY != 0 {
                        return Err(RECORD_PRIMARY_CHANGED);
                    }
                } else if same {
                    return Err(KEY_DUPLICATE);
                }
            }
        }
        Ok(())
    }
}

// Read szKey as a bounded, counted sequence of signed column names.
// Both A and W count bytes, and a final empty item terminates the list.
unsafe fn parts(table: &JetTable, key: *const u8, cb: u32, wide: bool) -> Result<Vec<Part>, i32> {
    if cb < 4 || cb > 8192 || (wide && cb % 2 != 0) || !valid_bytes(key.cast(), cb as usize, false)
    {
        return Err(INDEX_INVALID_DEF);
    }
    let raw = std::slice::from_raw_parts(key, cb as usize);
    let text = if wide {
        let chars: Vec<_> = raw
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16(&chars).map_err(|_| INDEX_INVALID_DEF)?
    } else {
        std::str::from_utf8(raw)
            .map_err(|_| INDEX_INVALID_DEF)?
            .to_owned()
    };
    let body = text.strip_suffix("\0\0").ok_or(INDEX_INVALID_DEF)?;
    let mut fields = Vec::new();
    for token in body.split('\0') {
        let descending = match token.as_bytes().first() {
            Some(b'+') => false,
            Some(b'-') => true,
            _ => return Err(INDEX_INVALID_DEF),
        };
        let col = table
            .columns
            .iter()
            .find(|col| col.name.eq_ignore_ascii_case(&token[1..]))
            .ok_or(JET_errColumnNotFound)?;
        if col.def.grbit & COLUMN_MULTI != 0
            || (matches!(col.def.coltyp, 10 | 12) && !matches!(col.def.cp, 0 | 1252))
        {
            return Err(JET_errFeatureNotAvailable);
        }
        if fields.len() >= 16 || fields.iter().any(|p: &Part| p.id == col.def.columnid) {
            return Err(INDEX_INVALID_DEF);
        }
        fields.push(Part {
            id: col.def.columnid,
            descending,
        });
    }
    Ok(fields)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Create {
    cb: u32,
    name: *const u8,
    key: *const u8,
    cb_key: u32,
    flags: u32,
    density: u32,
    locale: usize,
    max_segment: usize,
    conditional: usize,
    c_conditional: u32,
    error: i32,
    max: u32,
}

const _: () = {
    assert!(size_of::<Create>() == 80);
    assert!(std::mem::offset_of!(Create, error) == 68);
    assert!(std::mem::offset_of!(Create, max) == 72);
};

unsafe fn definition(
    table: &JetTable,
    indexes: &[Index],
    id: u32,
    req: &Create,
    wide: bool,
) -> Result<Index, i32> {
    let name = object_name(req.name, wide)?;
    let flags = req.flags;
    let omit = IGNORE_NULL | IGNORE_ANY_NULL | IGNORE_FIRST_NULL;
    if flags
        & !(PRIMARY
            | UNIQUE
            | DISALLOW_NULL
            | omit
            | 0x80
            | NULLS_HIGH
            | KEY_MOST
            | DISALLOW_TRUNCATION
            | DOTNET_GUID)
        != 0
        || req.c_conditional != 0
    {
        return Err(JET_errFeatureNotAvailable);
    }
    if (flags & (PRIMARY | DISALLOW_NULL) != 0 && flags & omit != 0) || req.density > 100 {
        return Err(INDEX_INVALID_DEF);
    }
    if indexes
        .iter()
        .any(|idx| idx.name.eq_ignore_ascii_case(&name))
    {
        return Err(INDEX_DUPLICATE);
    }
    if flags & PRIMARY != 0 {
        if indexes.iter().any(|idx| idx.flags & PRIMARY != 0) {
            return Err(INDEX_HAS_PRIMARY);
        }
        if !table.records.is_empty() {
            return Err(TABLE_NOT_EMPTY);
        }
    }
    let max = if flags & KEY_MOST != 0 { req.max } else { 255 };
    let max_segment = req.max_segment as u32;
    if !(1..=2000).contains(&max) || max_segment > max {
        return Err(INDEX_INVALID_DEF);
    }
    let index = Index {
        id,
        name,
        flags,
        parts: parts(table, req.key, req.cb_key, wide)?,
        max: max as u16,
        max_segment: if max_segment == 0 {
            max as u16
        } else {
            max_segment as u16
        },
        density: if req.density == 0 { 80 } else { req.density },
        locale: req.locale as u32,
        stats_pages: 0,
    };
    let mut keys = std::collections::HashSet::new();
    for row in table.records.values() {
        if let Some(key) = index.key(table, row)? {
            if index.unique() && !keys.insert(key) {
                return Err(KEY_DUPLICATE);
            }
        }
    }
    Ok(index)
}

pub(super) unsafe fn create_batch(
    table: &mut JetTable,
    reqs: *mut u8,
    count: u32,
    latest: bool,
    wide: bool,
) -> JET_ERR {
    if count == 0 {
        return JET_errInvalidParameter;
    }
    if !valid_bytes(reqs.cast(), 4, false) {
        return JET_errInvalidParameter;
    }
    let stride = reqs.cast::<u32>().read_unaligned() as usize;
    if (latest && stride != 88)
        || (!latest && !matches!(stride, 72 | 80))
        || !valid_bytes(reqs.cast(), stride * count as usize, true)
    {
        return JET_errInvalidParameter;
    }
    let mut indexes = table.indexes.clone();
    let mut next_id = table.next_index;
    for i in 0..count as usize {
        let src = reqs.add(i * stride);
        if src.cast::<u32>().read_unaligned() as usize != stride {
            return JET_errInvalidParameter;
        }
        if latest && src.add(80).cast::<usize>().read_unaligned() != 0 {
            return JET_errFeatureNotAvailable;
        }
        let mut req: Create = std::mem::zeroed();
        std::ptr::copy_nonoverlapping(
            src,
            std::ptr::addr_of_mut!(req).cast(),
            stride.min(size_of::<Create>()),
        );
        let index = definition(table, &indexes, next_id, &req, wide);
        let err = src.add(std::mem::offset_of!(Create, error)).cast::<i32>();
        err.write_unaligned(*index.as_ref().err().unwrap_or(&0));
        indexes.push(jet_try!(index));
        next_id = jet_try!(next_id.checked_add(1).ok_or(-1015));
    }
    table.indexes = indexes;
    table.next_index = next_id;
    table.changed();
    JET_errSuccess
}

unsafe fn create(
    sid: usize,
    tid: usize,
    name: *const u8,
    flags: u32,
    key: *const u8,
    cb: u32,
    density: u32,
    wide: bool,
) -> i32 {
    let mut req: Create = std::mem::zeroed();
    req.cb = size_of::<Create>() as u32;
    req.name = name;
    req.key = key;
    req.cb_key = cb;
    req.flags = flags;
    req.density = density;
    batch(sid, tid, std::ptr::addr_of_mut!(req).cast(), 1, false, wide)
}

unsafe fn batch(
    sid: usize,
    tid: usize,
    items: *mut c_void,
    count: u32,
    latest: bool,
    wide: bool,
) -> i32 {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table_mut(sid, tid));
    create_batch(table, items.cast(), count, latest, wide)
}

unsafe fn delete(sid: usize, tid: usize, name: *const u8, wide: bool) -> i32 {
    let name = jet_try!(object_name(name, wide));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let Some(pos) = table
        .indexes
        .iter()
        .position(|idx| idx.name.eq_ignore_ascii_case(&name))
    else {
        return INDEX_NOT_FOUND;
    };
    let Some(id) = table.indexes[pos].secondary() else {
        return INDEX_MUST_STAY;
    };
    if st
        .cursors
        .values()
        .any(|c| c.identity == table.identity && c.nav.secondary == Some(id))
    {
        return INDEX_IN_USE;
    }
    let table = jet_try!(st.table_mut(sid, tid));
    table.indexes.remove(pos);
    table.changed();
    JET_errSuccess
}

unsafe fn select(
    sid: usize,
    tid: usize,
    name: *const u8,
    index_id: *const c_void,
    flags: u32,
    wide: bool,
) -> i32 {
    if flags & !2 != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let index = if !index_id.is_null() {
        if !valid_bytes(index_id, 20, false) {
            return INVALID_INDEX_ID;
        }
        let id = index_id.cast::<[u32; 5]>().read_unaligned();
        let Some(idx) = table.indexes.iter().find(|i| i.opaque_id(table) == id) else {
            return INVALID_INDEX_ID;
        };
        idx.secondary()
    } else if name.is_null() {
        None
    } else {
        let name = jet_try!(read_object_name(name, wide, true));
        if name.is_empty() {
            None
        } else {
            let Some(idx) = table
                .indexes
                .iter()
                .find(|i| i.name.eq_ignore_ascii_case(&name))
            else {
                return INDEX_NOT_FOUND;
            };
            idx.secondary()
        }
    };
    let c = &st.cursors[&tid];
    if c.nav.secondary == index {
        return JET_errSuccess;
    }
    let pos = if flags & 2 != 0 {
        let id = jet_try!(c.pos.ok_or(JET_errNoCurrentRecord));
        jet_try!(table.entry(id, index));
        Some(id)
    } else {
        jet_try!(table.scan(index)).first().map(|entry| entry.id)
    };
    let cursor = st.cursors.get_mut(&tid).unwrap();
    cursor.pending_update = None;
    cursor.pos = pos;
    cursor.nav.select(index);
    JET_errSuccess
}

unsafe fn current(sid: usize, tid: usize, buf: *mut u8, count: u32, wide: bool) -> i32 {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let index = table.index(st.cursors[&tid].nav.secondary);
    let name = index.map_or("", |i| i.name.as_str());
    if count == 0 {
        return JET_wrnBufferTruncated;
    }
    if !valid_bytes(buf.cast(), count as usize * if wide { 2 } else { 1 }, true) {
        return JET_errInvalidParameter;
    }
    // JetGetCurrentIndex reports success when at least the terminator fits.
    if wide {
        write_wide_z(buf.cast(), count as usize, name);
    } else {
        write_ansi_z(buf, count as usize, name);
    }
    JET_errSuccess
}

unsafe fn get_info(
    sid: usize,
    object: Result<usize, (u32, *const u8)>,
    name: *const u8,
    out: *mut c_void,
    bytes: u32,
    level: u32,
    wide: bool,
) -> i32 {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = match object {
        Ok(tid) => jet_try!(st.table(sid, tid)),
        Err((dbid, table_name)) => {
            let key = jet_try!(object_name(table_name, wide)).to_ascii_lowercase();
            let db = jet_try!(st.database(sid, dbid));
            jet_try!(db.tables.get(&key).ok_or(JET_errObjectNotFound))
        }
    };
    if level == 7 {
        return jet_info_out(out, bytes, table.indexes.len() as u32);
    }
    let index = if name.is_null() {
        table.index(None)
    } else {
        let name = jet_try!(object_name(name, wide));
        table
            .indexes
            .iter()
            .find(|idx| idx.name.eq_ignore_ascii_case(&name))
    };
    if matches!(level, 0 | 1) {
        if !name.is_null() && index.is_none() {
            return INDEX_NOT_FOUND;
        }
        let rows = jet_try!(temporary::index_rows(
            table,
            if name.is_null() { None } else { index }
        ));
        return temporary::publish_indexes(&mut st, sid, rows, out, bytes);
    }
    let Some(index) = index else {
        return INDEX_NOT_FOUND;
    };
    match level {
        5 => jet_info_out(out, bytes, index.density),
        6 => jet_info_out(out, bytes, index.locale),
        8 => jet_info_out(
            out,
            bytes,
            if index.max_segment == index.max {
                0u16
            } else {
                index.max_segment
            },
        ),
        9 => jet_info_out(out, bytes, index.opaque_id(table)),
        10 => jet_info_out(out, bytes, index.max),
        _ => JET_errFeatureNotAvailable,
    }
}

// The unsuffixed spellings use their ANSI entry points. All sizes in the
// index APIs count bytes, except JetGetCurrentIndex's character count.
macro_rules! index_api {
    ($unit:ty, $wide:expr, $create:ident, $batch:ident, $batch3:ident, $delete:ident, $get:ident,
     $set:ident, $set2:ident, $set3:ident, $set4:ident, $info:ident, $table_info:ident) => {
        pub unsafe extern "win64" fn $create(
            s: usize,
            t: usize,
            n: *const $unit,
            g: u32,
            k: *const $unit,
            b: u32,
            d: u32,
        ) -> i32 {
            create(s, t, n.cast(), g, k.cast(), b, d, $wide)
        }
        pub unsafe extern "win64" fn $batch(
            s: usize,
            t: usize,
            items: *mut c_void,
            count: u32,
        ) -> i32 {
            batch(s, t, items, count, false, $wide)
        }
        pub unsafe extern "win64" fn $batch3(
            s: usize,
            t: usize,
            items: *mut c_void,
            count: u32,
        ) -> i32 {
            batch(s, t, items, count, true, $wide)
        }
        pub unsafe extern "win64" fn $delete(s: usize, t: usize, n: *const $unit) -> i32 {
            delete(s, t, n.cast(), $wide)
        }
        pub unsafe extern "win64" fn $get(s: usize, t: usize, out: *mut $unit, n: u32) -> i32 {
            current(s, t, out.cast(), n, $wide)
        }
        pub unsafe extern "win64" fn $set(s: usize, t: usize, n: *const $unit) -> i32 {
            select(s, t, n.cast(), std::ptr::null(), 0, $wide)
        }
        pub unsafe extern "win64" fn $set2(s: usize, t: usize, n: *const $unit, g: u32) -> i32 {
            select(s, t, n.cast(), std::ptr::null(), g, $wide)
        }
        pub unsafe extern "win64" fn $set3(
            s: usize,
            t: usize,
            n: *const $unit,
            g: u32,
            _itag: u32,
        ) -> i32 {
            // itagSequence applies only to multi-valued index keys, which are rejected at creation.
            select(s, t, n.cast(), std::ptr::null(), g, $wide)
        }
        pub unsafe extern "win64" fn $set4(
            s: usize,
            t: usize,
            n: *const $unit,
            id: *const c_void,
            g: u32,
            _itag: u32,
        ) -> i32 {
            select(s, t, n.cast(), id, g, $wide)
        }
        pub unsafe extern "win64" fn $info(
            s: usize,
            db: u32,
            table: *const $unit,
            index: *const $unit,
            out: *mut c_void,
            cb: u32,
            level: u32,
        ) -> i32 {
            get_info(
                s,
                Err((db, table.cast())),
                index.cast(),
                out,
                cb,
                level,
                $wide,
            )
        }
        pub unsafe extern "win64" fn $table_info(
            s: usize,
            t: usize,
            index: *const $unit,
            out: *mut c_void,
            cb: u32,
            level: u32,
        ) -> i32 {
            get_info(s, Ok(t), index.cast(), out, cb, level, $wide)
        }
    };
}

index_api!(
    u8,
    false,
    JetCreateIndexA,
    JetCreateIndex2A,
    JetCreateIndex3A,
    JetDeleteIndexA,
    JetGetCurrentIndexA,
    JetSetCurrentIndexA,
    JetSetCurrentIndex2A,
    JetSetCurrentIndex3A,
    JetSetCurrentIndex4A,
    JetGetIndexInfoA,
    JetGetTableIndexInfoA
);
index_api!(
    u16,
    true,
    JetCreateIndexW,
    JetCreateIndex2W,
    JetCreateIndex3W,
    JetDeleteIndexW,
    JetGetCurrentIndexW,
    JetSetCurrentIndexW,
    JetSetCurrentIndex2W,
    JetSetCurrentIndex3W,
    JetSetCurrentIndex4W,
    JetGetIndexInfoW,
    JetGetTableIndexInfoW
);
pub use self::{
    JetCreateIndex2A as JetCreateIndex2, JetCreateIndexA as JetCreateIndex,
    JetDeleteIndexA as JetDeleteIndex, JetGetCurrentIndexA as JetGetCurrentIndex,
    JetGetIndexInfoA as JetGetIndexInfo, JetGetTableIndexInfoA as JetGetTableIndexInfo,
    JetSetCurrentIndex2A as JetSetCurrentIndex2, JetSetCurrentIndex3A as JetSetCurrentIndex3,
    JetSetCurrentIndex4A as JetSetCurrentIndex4, JetSetCurrentIndexA as JetSetCurrentIndex,
};
