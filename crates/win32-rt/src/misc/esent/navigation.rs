//! In-memory cursor positioning, range limits and bookmarks. Normalized keys are
//! sorted by index order, with the primary bookmark breaking secondary ties.
use super::index::{Entry, NO_INDEX};
use super::*;
use std::sync::Arc;

const KEY_NOT_MADE: i32 = -1608;
const RECORD_DELETED: i32 = -1017;
const INVALID_BOOKMARK: i32 = -1045;
const INVALID_OPERATION: i32 = -1906;
const SEEK_NOT_EQUAL: i32 = 1039;
const UNIQUE_KEY: i32 = 345;
const MAX_BOOKMARK: usize = 2000;

#[derive(Clone, Default)]
struct Search {
    bytes: Vec<u8>,
    made: usize,
}

#[derive(Clone)]
struct Limit {
    key: Vec<u8>,
    upper: bool,
    inclusive: bool,
}

impl Limit {
    fn contains(&self, e: &Entry) -> bool {
        (if self.upper {
            e.key < self.key
        } else {
            e.key > self.key
        }) || (self.inclusive && e.key == self.key)
    }
}

#[derive(Clone, Default)]
pub(super) struct Navigation {
    pub(super) secondary: Option<u32>,
    search: Option<Search>,
    limit: Option<Limit>,
    // In between keys after a failed seek or deletion. A missing anchor means
    // the cursor is before the first or after the last entry.
    anchor: Option<(Vec<u8>, Vec<u8>)>,
    after_last: bool,
    sequential: bool,
    cache: Option<(u64, Arc<[Entry]>)>,
}

impl Navigation {
    pub(super) fn select(&mut self, secondary: Option<u32>) {
        *self = Self {
            secondary,
            sequential: self.sequential,
            ..Self::default()
        };
    }

    pub(super) fn invalidate(&mut self) {
        self.cache = None;
    }
    pub(super) fn contains(&self, entry: &Entry) -> bool {
        self.limit.as_ref().is_none_or(|lim| lim.contains(entry))
    }
}

impl JetCursor {
    fn clear_navigation(&mut self) {
        self.pending_update = None;
        self.nav.search = None;
        self.nav.limit = None;
    }

    fn position(&mut self, id: Option<u32>) {
        self.pos = id;
        self.nav.anchor = None;
        self.nav.after_last = false;
    }
}

impl EsentState {
    // Sequential scans and explicit prereads retain a sorted snapshot. DML
    // and schema changes advance the revision before the next lookup.
    pub(super) fn ordered(
        &mut self,
        sid: usize,
        tid: usize,
        preread: bool,
    ) -> Result<Arc<[Entry]>, i32> {
        let table = self.table(sid, tid)?;
        let rev = table.revision;
        let nav = &self.cursors[&tid].nav;
        if let Some((_, entries)) = nav.cache.as_ref().filter(|(r, _)| *r == rev) {
            return Ok(entries.clone());
        }
        let entries = table.scan(nav.secondary)?;
        if preread || nav.sequential || nav.cache.is_some() {
            self.cursors.get_mut(&tid).unwrap().nav.cache = Some((rev, entries.clone()));
        }
        Ok(entries)
    }
}

fn valid_out(out: *mut c_void, cap: u32, actual: *mut u32) -> bool {
    valid_bytes(out, cap as usize, true) && (actual.is_null() || valid_array(actual, 1, true))
}

unsafe fn copy_key(data: &[u8], out: *mut c_void, cap: u32, actual: *mut u32) -> bool {
    let len = data.len().min(cap as usize);
    if len > 0 {
        std::ptr::copy_nonoverlapping(data.as_ptr(), out.cast(), len);
    }
    if !actual.is_null() {
        actual.write_unaligned(data.len() as u32);
    }
    len == data.len()
}

unsafe fn read_key(ptr: *const c_void, n: u32) -> Result<Vec<u8>, i32> {
    if n == 0 || n as usize > MAX_BOOKMARK || !valid_bytes(ptr, n as usize, false) {
        return Err(INVALID_BOOKMARK);
    }
    Ok(std::slice::from_raw_parts(ptr.cast(), n as usize).to_vec())
}

pub(super) unsafe fn update(
    sid: usize,
    tid: usize,
    out: *mut c_void,
    cap: u32,
    actual: *mut u32,
) -> i32 {
    if !valid_out(out, cap, actual) {
        return JET_errInvalidParameter;
    }
    let event = jet_try!(callbacks::before(sid, tid, false));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let c = &st.cursors[&tid];
    jet_try!(event.confirm(c));
    let Some((prep, row)) = &c.pending_update else {
        return JET_errUpdateNotPrepared;
    };
    let insert = *prep == JET_prepInsert;
    let id = if insert {
        if table.next_row_id == u32::MAX {
            return -1078;
        } // JET_errOutOfSequentialIndexValues
        table.next_row_id
    } else {
        jet_try!(c
            .pos
            .filter(|id| table.records.contains_key(id))
            .ok_or(JET_errNoCurrentRecord))
    };
    if !insert {
        jet_try!(st.check_lock(sid, tid, id, 2));
    }
    jet_try!(table.check_row(id, row));
    let bookmark = jet_try!(table.bookmark(row, id));
    if !out.is_null() && (cap as usize) < bookmark.len() {
        if !actual.is_null() {
            actual.write_unaligned(bookmark.len() as u32);
        }
        return JET_errBufferTooSmall;
    }
    let row = row.clone();
    jet_try!(st.reserve_row(sid, tid, id, &row));
    let table = jet_try!(st.table_mut(sid, tid));
    table.records.insert(id, row);
    if insert {
        table.next_row_id += 1;
    }
    table.changed();
    let c = st.cursors.get_mut(&tid).unwrap();
    c.pending_update = None;
    // An insert leaves the cursor at its prior position. Its bookmark
    // can be passed to JetGotoBookmark to select the newly written row.
    if !insert {
        c.position(Some(id));
    }
    copy_key(&bookmark, out, cap, actual);
    drop(st);
    event.after();
    JET_errSuccess
}

pub(super) fn delete(sid: usize, tid: usize) -> i32 {
    let event = jet_try!(callbacks::before(sid, tid, true));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let c = &st.cursors[&tid];
    jet_try!(event.confirm(c));
    if c.read_only {
        return JET_errPermissionDenied;
    }
    let id = jet_try!(c
        .pos
        .filter(|id| table.records.contains_key(id))
        .ok_or(JET_errNoCurrentRecord));
    jet_try!(st.remove_row(sid, tid, id));
    drop(st);
    event.after();
    JET_errSuccess
}

impl EsentState {
    pub(super) fn remove_row(&mut self, sid: usize, tid: usize, id: u32) -> Result<(), i32> {
        self.check_lock(sid, tid, id, 2)?;
        let table = self.table(sid, tid)?;
        let mut positions = Vec::new();
        for (&other, cursor) in &self.cursors {
            if cursor.identity == table.identity
                && cursor.pos == Some(id)
                && self.same_view(sid, cursor.sesid)
            {
                positions.push((other, table.entry(id, cursor.nav.secondary).ok()));
            }
        }
        let table = self.table_mut(sid, tid)?;
        table.records.remove(&id);
        table.changed();
        for (other, entry) in positions {
            let c = self.cursors.get_mut(&other).unwrap();
            c.pos = None;
            c.pending_update = None;
            c.nav.anchor = entry.map(|e| (e.key, e.bookmark));
        }
        Ok(())
    }
}

pub(super) fn move_cursor(sid: usize, tid: usize, delta: i32, flags: u32) -> i32 {
    if flags & !1 != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let entries = jet_try!(st.ordered(sid, tid, false));
    let c = st.cursors.get_mut(&tid).unwrap();
    c.pending_update = None;
    let target = match delta {
        JET_MoveFirst | JET_MoveLast => {
            c.nav.limit = None;
            if delta == JET_MoveFirst {
                entries.first()
            } else {
                entries.last()
            }
        }
        _ => {
            let current = c.pos.and_then(|id| entries.iter().position(|e| e.id == id));
            let start = if let Some(i) = current {
                i as i64
            } else if let Some((key, bm)) = &c.nav.anchor {
                let i = entries.partition_point(|e| (&e.key, &e.bookmark) < (key, bm));
                i as i64 - i64::from(delta > 0)
            } else if c.nav.after_last {
                entries.len() as i64
            } else {
                -1
            };
            let mut i = start;
            if delta == 0 && current.is_none() {
                return JET_errNoCurrentRecord;
            }
            if flags == 0 {
                i += i64::from(delta);
            } else {
                let dir = i64::from(delta.signum());
                for _ in 0..delta.unsigned_abs() {
                    let prev = entries.get(i as usize);
                    i += dir;
                    while let (Some(prev), Some(next)) = (prev, entries.get(i as usize)) {
                        if prev.key != next.key {
                            break;
                        }
                        i += dir;
                    }
                    if i < 0 || i >= entries.len() as i64 {
                        break;
                    }
                }
            }
            entries.get(i as usize).filter(|e| c.nav.contains(e))
        }
    };
    c.position(target.map(|e| e.id));
    if target.is_some() {
        JET_errSuccess
    } else {
        c.nav.after_last = delta >= 0;
        JET_errNoCurrentRecord
    }
}

pub(super) unsafe fn count(sid: usize, tid: usize, out: *mut u32, max: u32) -> i32 {
    if !valid_array(out, 1, true) {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let entries = jet_try!(st.ordered(sid, tid, false));
    let c = &st.cursors[&tid];
    let count = if entries.is_empty() {
        0
    } else {
        let start = jet_try!(entries
            .iter()
            .position(|e| Some(e.id) == c.pos)
            .ok_or(JET_errNoCurrentRecord));
        entries[start..]
            .iter()
            .take_while(|e| c.nav.contains(e))
            .take(if max == 0 { usize::MAX } else { max as usize })
            .count()
    };
    out.write_unaligned(count as u32);
    JET_errSuccess
}

pub(super) unsafe fn make_key(
    sid: usize,
    tid: usize,
    data: *const c_void,
    len: u32,
    flags: u32,
) -> i32 {
    if len > 16 * 1024 * 1024 || !valid_bytes(data, len as usize, false) {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let nav = &st.cursors[&tid].nav;
    let idx = table.index(nav.secondary);
    let bytes = if len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(data.cast::<u8>(), len as usize)
    };
    let search = if flags & 8 != 0 {
        if len == 0 || len as usize > idx.map_or(4, |i| i.max as usize) {
            return JET_errInvalidBufferSize;
        }
        Search {
            bytes: bytes.to_vec(),
            made: usize::MAX,
        }
    } else {
        let Some(index) = idx else {
            return NO_INDEX;
        };
        if flags & !(1 | 16 | 0x100 | 0x200) != 0 || flags & 0x300 == 0x300 {
            return JET_errInvalidGrbit;
        }
        let mut search = if flags & 1 != 0 {
            Search::default()
        } else {
            jet_try!(nav.search.clone().ok_or(KEY_NOT_MADE))
        };
        let value = (len > 0 || flags & 16 != 0).then_some(bytes);
        jet_try!(index.segment(table, search.made, value, &mut search.bytes));
        search.made += 1;
        if flags & 0x200 != 0 {
            search.bytes.resize(index.max as usize, 0xff);
        }
        if flags & 0x300 != 0 {
            search.made = usize::MAX;
        }
        search
    };
    st.cursors.get_mut(&tid).unwrap().nav.search = Some(search);
    JET_errSuccess
}

pub(super) fn seek(sid: usize, tid: usize, flags: u32) -> i32 {
    let predicate = flags & 31;
    if predicate.count_ones() != 1 || flags & !0x7f != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let entries = jet_try!(st.ordered(sid, tid, false));
    let c = st.cursors.get_mut(&tid).unwrap();
    let search = c.nav.search.take();
    c.clear_navigation();
    let key = jet_try!(search.ok_or(KEY_NOT_MADE)).bytes;
    let lo = entries.partition_point(|e| e.key < key);
    let hi = entries.partition_point(|e| e.key <= key);
    let target = match predicate {
        1 if hi > lo => entries.get(lo),
        2 => lo.checked_sub(1).and_then(|i| entries.get(i)),
        4 => hi.checked_sub(1).and_then(|i| entries.get(i)),
        8 => entries.get(lo),
        16 => entries.get(hi),
        _ => None,
    };
    if let Some(entry) = target {
        c.position(Some(entry.id));
        if predicate == 1 && flags & 32 != 0 {
            c.nav.limit = Some(Limit {
                key: key.clone(),
                upper: true,
                inclusive: true,
            });
        }
        if predicate == 1 && flags & 64 != 0 && hi - lo == 1 {
            UNIQUE_KEY
        } else if entry.key != key {
            SEEK_NOT_EQUAL
        } else {
            JET_errSuccess
        }
    } else {
        c.position(None);
        c.nav.anchor = Some((key, Vec::new()));
        JET_errRecordNotFound
    }
}

pub unsafe extern "win64" fn JetSetIndexRange(sid: usize, tid: usize, flags: u32) -> i32 {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let c = &st.cursors[&tid];
    let selection = c.nav.secondary;
    let index = table.index(selection).is_some();
    let entry = c.pos.and_then(|id| table.entry(id, selection).ok());
    let c = st.cursors.get_mut(&tid).unwrap();
    let previous = c.nav.limit.take();
    if flags & 8 != 0 {
        return if previous.is_some() {
            JET_errSuccess
        } else {
            INVALID_OPERATION
        };
    }
    if flags & !7 != 0 {
        return JET_errInvalidGrbit;
    }
    if !index {
        return NO_INDEX;
    }
    let key = jet_try!(c.nav.search.take().ok_or(KEY_NOT_MADE)).bytes;
    let limit = Limit {
        key,
        upper: flags & 2 != 0,
        inclusive: flags & 1 != 0,
    };
    let inside = entry.is_some_and(|e| limit.contains(&e));
    if flags & 4 == 0 {
        c.nav.limit = Some(limit);
    }
    if inside {
        JET_errSuccess
    } else {
        JET_errNoCurrentRecord
    }
}

pub unsafe extern "win64" fn JetRetrieveKey(
    sid: usize,
    tid: usize,
    out: *mut c_void,
    cap: u32,
    actual: *mut u32,
    flags: u32,
) -> i32 {
    if flags & !1 != 0 {
        return JET_errInvalidGrbit;
    }
    if !valid_out(out, cap, actual) {
        return JET_errInvalidParameter;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let c = &st.cursors[&tid];
    if flags == 1 {
        let search = jet_try!(c.nav.search.as_ref().ok_or(KEY_NOT_MADE));
        // The Windows search-key variant reports truncation only via pcbActual.
        copy_key(&search.bytes, out, cap, actual);
        return JET_errSuccess;
    }
    let id = jet_try!(c.pos.ok_or(JET_errNoCurrentRecord));
    let entry = jet_try!(table.entry(id, c.nav.secondary));
    if copy_key(&entry.key, out, cap, actual) {
        0
    } else {
        JET_wrnBufferTruncated
    }
}

pub unsafe extern "win64" fn JetGetBookmark(
    sid: usize,
    tid: usize,
    out: *mut c_void,
    cap: u32,
    actual: *mut u32,
) -> i32 {
    if !valid_out(out, cap, actual) {
        return JET_errInvalidParameter;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let id = jet_try!(st.cursors[&tid].pos.ok_or(JET_errNoCurrentRecord));
    let entry = jet_try!(table.entry(id, None));
    if copy_key(&entry.bookmark, out, cap, actual) {
        0
    } else {
        JET_errBufferTooSmall
    }
}

pub unsafe extern "win64" fn JetGetSecondaryIndexBookmark(
    sid: usize,
    tid: usize,
    secondary: *mut c_void,
    cap_secondary: u32,
    cb_secondary: *mut u32,
    primary: *mut c_void,
    cap_primary: u32,
    cb_primary: *mut u32,
    flags: u32,
) -> i32 {
    if flags != 0 {
        return JET_errInvalidGrbit;
    }
    if !valid_out(secondary, cap_secondary, cb_secondary)
        || !valid_out(primary, cap_primary, cb_primary)
    {
        return JET_errInvalidParameter;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let c = &st.cursors[&tid];
    if c.nav.secondary.is_none() {
        return NO_INDEX;
    }
    let entry = jet_try!(table.entry(
        jet_try!(c.pos.ok_or(JET_errNoCurrentRecord)),
        c.nav.secondary
    ));
    let key_fits = copy_key(&entry.key, secondary, cap_secondary, cb_secondary);
    let bm_fits = copy_key(&entry.bookmark, primary, cap_primary, cb_primary);
    if key_fits && bm_fits {
        0
    } else {
        JET_errBufferTooSmall
    }
}

pub unsafe extern "win64" fn JetGotoBookmark(
    sid: usize,
    tid: usize,
    data: *const c_void,
    len: u32,
) -> i32 {
    let key = jet_try!(read_key(data, len));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let secondary = st.cursors[&tid].nav.secondary;
    let id = table
        .records
        .iter()
        .find_map(|(&id, row)| (table.bookmark(row, id).ok().as_ref() == Some(&key)).then_some(id));
    let result = id
        .ok_or(RECORD_DELETED)
        .and_then(|id| table.entry(id, secondary));
    let c = st.cursors.get_mut(&tid).unwrap();
    c.clear_navigation();
    let entry = jet_try!(result);
    c.position(Some(entry.id));
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGotoSecondaryIndexBookmark(
    sid: usize,
    tid: usize,
    secondary: *const c_void,
    cb_secondary: u32,
    primary: *const c_void,
    cb_primary: u32,
    flags: u32,
) -> i32 {
    if flags & !1 != 0 {
        return JET_errInvalidGrbit;
    }
    let key = jet_try!(read_key(secondary, cb_secondary));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let selection = st.cursors[&tid].nav.secondary;
    if selection.is_none() {
        return NO_INDEX;
    }
    let unique = jet_try!(table.index(selection).ok_or(NO_INDEX)).unique();
    let bookmark = if unique && cb_primary == 0 {
        Vec::new()
    } else {
        jet_try!(read_key(primary, cb_primary))
    };
    let entries = jet_try!(st.ordered(sid, tid, false));
    let c = st.cursors.get_mut(&tid).unwrap();
    c.clear_navigation();
    if let Some(entry) = entries
        .iter()
        .find(|e| e.key == key && (bookmark.is_empty() || e.bookmark == bookmark))
    {
        c.position(Some(entry.id));
        return JET_errSuccess;
    }
    if flags == 1 {
        c.position(None);
        c.nav.anchor = Some((key, bookmark));
    }
    RECORD_DELETED
}

pub unsafe extern "win64" fn JetGetRecordPosition(
    sid: usize,
    tid: usize,
    out: *mut c_void,
    cb: u32,
) -> i32 {
    if cb < 16 || !valid_bytes(out, 16, true) {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let entries = jet_try!(st.ordered(sid, tid, false));
    let c = &st.cursors[&tid];
    let i = jet_try!(entries
        .iter()
        .position(|e| Some(e.id) == c.pos)
        .ok_or(JET_errNoCurrentRecord));
    out.cast::<[u32; 4]>()
        .write_unaligned([16, i as u32, 1, entries.len() as u32]);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGotoPosition(sid: usize, tid: usize, recpos: *const c_void) -> i32 {
    if !valid_bytes(recpos, 16, false) {
        return JET_errInvalidParameter;
    }
    let [cb, lt, _, total] = recpos.cast::<[u32; 4]>().read_unaligned();
    if cb != 16 || lt > total {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let entries = jet_try!(st.ordered(sid, tid, false));
    let c = st.cursors.get_mut(&tid).unwrap();
    c.clear_navigation();
    if entries.is_empty() {
        return JET_errRecordNotFound;
    }
    let rank = (lt as usize * entries.len() / total.max(1) as usize).min(entries.len() - 1);
    c.position(Some(entries[rank].id));
    JET_errSuccess
}

pub unsafe extern "win64" fn JetSetTableSequential(sid: usize, tid: usize, flags: u32) -> i32 {
    if flags > 2 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    jet_try!(st.ordered(sid, tid, true));
    st.cursors.get_mut(&tid).unwrap().nav.sequential = true;
    JET_errSuccess
}

pub unsafe extern "win64" fn JetResetTableSequential(sid: usize, tid: usize, flags: u32) -> i32 {
    if flags != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    jet_try!(st.cursor(sid, tid));
    let nav = &mut st.cursors.get_mut(&tid).unwrap().nav;
    nav.sequential = false;
    nav.invalidate();
    JET_errSuccess
}

pub unsafe extern "win64" fn JetPrereadKeys(
    sid: usize,
    tid: usize,
    keys: *const *const c_void,
    sizes: *const u32,
    count: i32,
    actual: *mut i32,
    flags: u32,
) -> i32 {
    if flags != 1 && flags != 2 {
        return JET_errInvalidGrbit;
    }
    if count <= 0
        || !valid_array(keys, count as usize, false)
        || !valid_array(sizes, count as usize, false)
        || (!actual.is_null() && !valid_array(actual, 1, true))
    {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let nav = &st.cursors[&tid].nav;
    let max = table.index(nav.secondary).map_or(4, |i| i.max as u32);
    let mut prev = None;
    for i in 0..count as usize {
        let len = sizes.add(i).read_unaligned();
        if len == 0 || len > max {
            return JET_errInvalidBufferSize;
        }
        let key = jet_try!(
            read_key(keys.add(i).read_unaligned(), len).map_err(|_| JET_errInvalidParameter)
        );
        if prev
            .as_ref()
            .is_some_and(|p| if flags == 1 { p > &key } else { p < &key })
        {
            return JET_errInvalidParameter;
        }
        prev = Some(key);
    }
    // This storage engine is memory-only. Building the full ordered cache
    // materializes every requested search position, including misses.
    jet_try!(st.ordered(sid, tid, true));
    if !actual.is_null() {
        actual.write_unaligned(count);
    }
    JET_errSuccess
}
