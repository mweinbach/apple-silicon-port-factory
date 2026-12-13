//! Column enumeration snapshots the selected row before invoking a guest
//! allocator. Guest callbacks may reenter ESE, including on the same session.
use super::*;
use std::collections::HashSet;

const COPY: u32 = 1;
const IGNORE_DEFAULT: u32 = 0x20;
const PRESENCE: u32 = 0x20000;
const TAGGED: u32 = 0x40000;
const COMPRESS: u32 = 0x80000;
const IGNORE_USER_DEFAULT: u32 = 0x100000;
const IN_RECORD_ONLY: u32 = 0x200000;
const SKIPPED: i32 = 1531;
const PRESENT: i32 = 1535;
const SINGLE: i32 = 1536;
const MAX_SLOTS: usize = 1 << 20;

#[repr(C)]
#[derive(Clone, Copy)]
struct Request {
    column: u32,
    count: u32,
    tags: *const u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Element {
    id: u32,
    status: i32,
    count: u32,
    data: *mut u8,
}

const _: () = {
    assert!(size_of::<Request>() == 16);
    // JET_ENUMCOLUMN and JET_ENUMCOLUMNVALUE share this Win64 layout.
    assert!(size_of::<Element>() == 24);
    assert!(std::mem::offset_of!(Element, data) == 16);
};

impl Element {
    fn empty(id: u32, status: i32) -> Self {
        Self {
            id,
            status,
            count: 0,
            data: std::ptr::null_mut(),
        }
    }
}

struct Plan {
    column: u32,
    status: i32,
    tags: Vec<u32>,
    all: bool,
}

fn tagged(def: &JET_COLUMNDEF) -> bool {
    def.grbit & 2 != 0 || matches!(def.coltyp, 11 | 12)
}

fn current<'a>(table: &'a JetTable, c: &'a JetCursor, copy: bool) -> Result<&'a JetRow, i32> {
    if copy {
        if let Some((_, pending)) = &c.pending_update {
            return Ok(pending);
        }
    }
    c.pos
        .and_then(|id| table.records.get(&id))
        .ok_or(JET_errNoCurrentRecord)
}

unsafe fn snapshot(
    sid: usize,
    tid: usize,
    count: u32,
    requests: *const Request,
    flags: u32,
) -> Result<(JetRow, Vec<Plan>), i32> {
    if flags
        & !(COPY
            | IGNORE_DEFAULT
            | PRESENCE
            | TAGGED
            | COMPRESS
            | IGNORE_USER_DEFAULT
            | IN_RECORD_ONLY)
        != 0
        || flags & TAGGED != 0 && count > 0
    {
        return Err(JET_errInvalidGrbit);
    }
    if !valid_array(requests, count as usize, false) {
        return Err(JET_errInvalidParameter);
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = st.table(sid, tid)?;
    let row = current(table, &st.cursors[&tid], flags & COPY != 0)?;
    let n = if count == 0 {
        table.columns.len()
    } else {
        count as usize
    };
    let mut slots = n;
    if slots > MAX_SLOTS {
        return Err(JET_errOutOfMemory);
    }
    let mut plans = Vec::new();
    let mut values = JetRow::new();
    for i in 0..n {
        let req = if count == 0 {
            let col = &table.columns[i];
            if flags & TAGGED != 0 && !tagged(&col.def) {
                continue;
            }
            if !row.contains_key(&col.def.columnid)
                && (tagged(&col.def) || flags & IGNORE_DEFAULT != 0)
            {
                continue;
            }
            Request {
                column: col.def.columnid,
                count: 0,
                tags: std::ptr::null(),
            }
        } else {
            requests.add(i).read_unaligned()
        };
        let id = req.column;
        let mut plan = Plan {
            column: id,
            status: 0,
            tags: Vec::new(),
            all: req.count == 0,
        };
        if id == 0 {
            plan.status = SKIPPED;
        } else if table.column(id).is_err() {
            plan.status = if id == u32::MAX {
                -1517
            } else {
                JET_errColumnNotFound
            };
        } else {
            let data = row.get(&id);
            let n = if plan.all {
                data.map_or(0, Vec::len)
            } else {
                req.count as usize
            };
            slots += n;
            if slots > MAX_SLOTS {
                return Err(JET_errOutOfMemory);
            }
            if !plan.all && !valid_array(req.tags, n, false) {
                return Err(JET_errInvalidParameter);
            }
            if plan.all && n == 0 {
                plan.status = JET_wrnColumnNull;
            } else if plan.all && flags & PRESENCE != 0 {
                plan.status = PRESENT;
            } else {
                if let Some(data) = data {
                    values.entry(id).or_insert_with(|| data.clone());
                }
                if plan.all {
                    plan.tags.extend(1..=n as u32);
                } else {
                    plan.tags
                        .extend((0..n).map(|j| req.tags.add(j).read_unaligned()));
                }
            }
        }
        plans.push(plan);
    }
    Ok((values, plans))
}

struct GuestArena {
    callback: usize,
    context: usize,
    allocations: Vec<usize>,
    seen: HashSet<usize>,
}
impl GuestArena {
    unsafe fn allocate(&mut self, len: usize) -> Result<*mut u8, i32> {
        if len == 0 {
            return Ok(std::ptr::null_mut());
        }
        let size = u32::try_from(len).map_err(|_| JET_errOutOfMemory)?;
        let p = crate::call_guest8(
            self.callback,
            self.context as u64,
            0,
            size as u64,
            0,
            0,
            0,
            0,
            0,
        ) as usize;
        if p == 0 || !self.seen.insert(p) {
            return Err(JET_errOutOfMemory);
        }
        self.allocations.push(p);
        if !valid_bytes(p as *const c_void, len, true) {
            return Err(JET_errInvalidParameter);
        }
        Ok(p as *mut u8)
    }

    unsafe fn value(&mut self, element: &mut Element, bytes: &[u8]) -> Result<(), i32> {
        element.count = bytes.len() as u32;
        element.data = self.allocate(bytes.len())?;
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), element.data, bytes.len());
        }
        Ok(())
    }

    unsafe fn fill(
        &mut self,
        plans: &[Plan],
        row: &JetRow,
        flags: u32,
    ) -> Result<(*mut c_void, i32), i32> {
        let out = self
            .allocate(plans.len() * size_of::<Element>())?
            .cast::<Element>();
        let mut result = JET_errSuccess;
        for (i, plan) in plans.iter().enumerate() {
            let mut column = Element::empty(plan.column, plan.status);
            let values = row.get(&plan.column);
            if plan.status < 0 && result == 0 {
                result = plan.status;
            }
            if plan.status == 0 {
                if flags & COMPRESS != 0 && plan.all && plan.tags.len() == 1 {
                    column.status = SINGLE;
                    self.value(&mut column, &values.ok_or(JET_errColumnNotFound)?[0])?;
                } else {
                    column.count = plan.tags.len() as u32;
                    let list = self
                        .allocate(plan.tags.len() * size_of::<Element>())?
                        .cast::<Element>();
                    column.data = list.cast();
                    for (j, &tag) in plan.tags.iter().enumerate() {
                        let mut value = Element::empty(tag, 0);
                        if tag == 0 {
                            value.status = SKIPPED;
                        } else if let Some(bytes) = values.and_then(|v| v.get(tag as usize - 1)) {
                            if flags & PRESENCE != 0 {
                                value.status = PRESENT;
                            } else {
                                self.value(&mut value, bytes)?;
                            }
                        } else {
                            value.status = JET_wrnColumnNull;
                        }
                        list.add(j).write_unaligned(value);
                    }
                }
            }
            out.add(i).write_unaligned(column);
        }
        Ok((out.cast(), result))
    }
}

impl Drop for GuestArena {
    fn drop(&mut self) {
        for p in self.allocations.drain(..).rev() {
            unsafe {
                crate::call_guest8(
                    self.callback,
                    self.context as u64,
                    p as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
        }
    }
}

pub unsafe extern "win64" fn JetEnumerateColumns(
    sid: usize,
    tid: usize,
    count: u32,
    requests: *const c_void,
    actual: *mut u32,
    out: *mut *mut c_void,
    callback: usize,
    context: usize,
    _cb_data_most: u32,
    flags: u32,
) -> i32 {
    if !valid_array(actual, 1, true) || !valid_array(out, 1, true) {
        return JET_errInvalidParameter;
    }
    actual.write_unaligned(0);
    out.write_unaligned(std::ptr::null_mut());
    if callback == 0
        || crate::is_unregistered_host_text(callback)
        || !valid_bytes(callback as *const c_void, 1, false)
    {
        return JET_errInvalidParameter;
    }
    // cbDataMost applies only to separated long values. This store keeps
    // every value inline and has no separate long-value tree.
    let (row, plans) = jet_try!(snapshot(sid, tid, count, requests.cast(), flags));
    let mut arena = GuestArena {
        callback,
        context,
        allocations: Vec::new(),
        seen: HashSet::new(),
    };
    let (data, result) = jet_try!(arena.fill(&plans, &row, flags));
    if !valid_array(actual, 1, true) || !valid_array(out, 1, true) {
        return JET_errInvalidParameter;
    }
    out.write_unaligned(data);
    actual.write_unaligned(plans.len() as u32);
    arena.allocations.clear();
    result
}

pub unsafe extern "win64" fn JetRetrieveTaggedColumnList(
    sid: usize,
    tid: usize,
    actual: *mut u32,
    out: *mut c_void,
    cap: u32,
    start: u32,
    flags: u32,
) -> i32 {
    if flags & !(COPY | IGNORE_DEFAULT | 0x10) != 0 {
        return JET_errInvalidGrbit;
    }
    if !valid_array(actual, 1, true)
        || !valid_bytes(out, cap as usize, true)
        || (cap > 0 && cap < 8)
    {
        return JET_errInvalidParameter;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let row = jet_try!(current(table, &st.cursors[&tid], flags & COPY != 0));
    let mut count = 0;
    for col in &table.columns {
        let id = col.def.columnid;
        if !tagged(&col.def) || id < start {
            continue;
        }
        let Some(values) = row.get(&id) else {
            continue;
        };
        let long = matches!(col.def.coltyp, 11 | 12);
        let bits = u16::from(long) | (u16::from(values.is_empty()) << 2);
        if cap != 0 {
            let item = out.cast::<u8>().add(count * 8);
            item.cast::<u32>().write_unaligned(id);
            item.add(4)
                .cast::<u16>()
                .write_unaligned(values.len() as u16);
            item.add(6).cast::<u16>().write_unaligned(bits);
        }
        count += 1;
        if count == cap as usize / 8 {
            break;
        }
    }
    actual.write_unaligned(count as u32);
    JET_errSuccess
}

// JET_RECSIZE and JET_RECSIZE2 use the uncompressed, intrinsic layout here.
// The standard small-page layout has a four-byte page tag, two-byte key
// count, the key itself, a four-byte record header, the fixed null bitmap,
// two-byte variable offsets and four bytes per tagged field (ESE fldenum.cxx).
unsafe fn record_size(sid: usize, tid: usize, out: *mut c_void, flags: u32, words: usize) -> i32 {
    if flags & !7 != 0 {
        return JET_errInvalidGrbit;
    }
    if !valid_bytes(out, words * 8, true) {
        return JET_errInvalidParameter;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid));
    let c = &st.cursors[&tid];
    let copy = flags & COPY != 0;
    let row = jet_try!(current(table, c, copy));
    let mut size = [0u64; 10];
    let key = jet_try!(table.bookmark(row, c.pos.unwrap_or(table.next_row_id)));
    size[2] = 10 + key.len() as u64;
    let mut fixed = 0u64;
    let mut variable = 0u64;
    let large = c.dbid != 0 && jet_try!(st.database(sid, c.dbid)).space.page_size > 8192;
    for col in &table.columns {
        let def = &col.def;
        let Some(values) = row.get(&def.columnid) else {
            continue;
        };
        let count = values.len() as u64;
        let len = values.iter().map(|v| v.len() as u64).sum::<u64>();
        size[0] += len;
        if tagged(def) {
            size[5] += 1;
            size[7] += count.saturating_sub(1);
            let long = matches!(def.coltyp, 11 | 12);
            size[2] += 4 + match count {
                0 | 1 => u64::from(long || large),
                2 if !long && !large => 2,
                _ => 1 + 2 * count,
            };
        } else if columns::fixed_width(def.coltyp).is_some() || def.grbit & COLUMN_FIXED != 0 {
            fixed += 1;
        } else {
            variable += 1;
        }
    }
    size[2] += fixed.div_ceil(8) + 2 * variable;
    size[4] = fixed + variable;
    size[8] = size[0];
    for (i, &value) in size.iter().take(words).enumerate() {
        let field = out.cast::<u64>().add(i);
        let base = if flags & 2 == 0 {
            0
        } else {
            field.read_unaligned()
        };
        field.write_unaligned(value.wrapping_add(base));
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGetRecordSize(
    sid: usize,
    tid: usize,
    out: *mut c_void,
    flags: u32,
) -> i32 {
    record_size(sid, tid, out, flags, 8)
}
pub unsafe extern "win64" fn JetGetRecordSize2(
    sid: usize,
    tid: usize,
    out: *mut c_void,
    flags: u32,
) -> i32 {
    record_size(sid, tid, out, flags, 10)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Db;
    use super::*;
    use std::ptr::{null, null_mut};

    struct Arena {
        sid: usize,
        tid: usize,
        budget: usize,
        owned: Vec<usize>,
    }

    unsafe extern "win64" fn allocate(ctx: usize, ptr: usize, n: u32) -> usize {
        let a = &mut *(ctx as *mut Arena);
        let mut count = 0;
        if JetIndexRecordCount(a.sid, a.tid, &mut count, 0) != 0 {
            return 0;
        }
        if n == 0 {
            a.owned.retain(|&p| p != ptr);
            libc::free(ptr as *mut c_void);
            return 0;
        }
        if a.budget == 0 {
            return 0;
        }
        a.budget -= 1;
        let result = libc::malloc(n as usize) as usize;
        a.owned.push(result);
        result
    }

    #[test]
    fn enumeration_reentrant_reallocator_nested_values_and_cleanup() {
        unsafe {
            let db = Db::open(b"Enumerate\0");
            let (sid, tid) = (db.sid, db.tid);
            let id = db.add(b"Data\0", 11, 0x402, 256);
            assert_eq!(JetPrepareUpdate(sid, tid, 0), 0);
            let info = [12u32, 0, 0];
            for bytes in [b"one", b"two"] {
                assert_eq!(
                    JetSetColumn(
                        sid,
                        tid,
                        id,
                        bytes.as_ptr().cast(),
                        3,
                        0,
                        info.as_ptr().cast()
                    ),
                    0
                );
            }
            assert_eq!(JetUpdate(sid, tid, null_mut(), 0, null_mut()), 0);
            assert_eq!(JetMove(sid, tid, JET_MoveFirst, 0), 0);
            let mut count = 0;
            assert_eq!(
                JetRetrieveTaggedColumnList(sid, tid, &mut count, null_mut(), 0, 0, 0),
                0
            );
            assert_eq!(count, 1);
            let mut tag = [0u32; 2];
            assert_eq!(
                JetRetrieveTaggedColumnList(sid, tid, &mut count, tag.as_mut_ptr().cast(), 8, 0, 0),
                0
            );
            assert_eq!(tag, [id, 0x10002]);
            let mut size = [0u64; 11];
            let ptr = size.as_mut_ptr().cast::<c_void>();
            assert_eq!(JetGetRecordSize2(sid, tid, ptr, 0), 0);
            assert_eq!(
                (size[0], size[1], size[5], size[7], size[8], size[10]),
                (6, 0, 1, 1, 6, 0)
            );
            assert_eq!(JetGetRecordSize(sid, tid, ptr, 2), 0);
            assert_eq!((size[0], size[5], size[7], size[8]), (12, 2, 2, 6));
            let mut state = Arena {
                sid,
                tid,
                budget: 2,
                owned: Vec::new(),
            };
            let ctx = std::ptr::addr_of_mut!(state) as usize;
            let callback = allocate as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let mut out = ptr;
            assert_eq!(
                JetEnumerateColumns(
                    sid,
                    tid,
                    0,
                    null(),
                    &mut count,
                    &mut out,
                    callback,
                    ctx,
                    0,
                    0
                ),
                JET_errOutOfMemory
            );
            assert_eq!(count, 0);
            assert!(out.is_null() && state.owned.is_empty());
            state.budget = 16;
            let tags = [2, 0, 9];
            let requests = [
                Request {
                    column: id,
                    count: 3,
                    tags: tags.as_ptr(),
                },
                Request {
                    column: 0,
                    count: 0,
                    tags: null(),
                },
                Request {
                    column: 999,
                    count: 0,
                    tags: null(),
                },
            ];
            assert_eq!(
                JetEnumerateColumns(
                    sid,
                    tid,
                    3,
                    requests.as_ptr().cast(),
                    &mut count,
                    &mut out,
                    callback,
                    ctx,
                    1,
                    0
                ),
                JET_errColumnNotFound
            );
            assert_eq!(count, 3);
            let cols = out.cast::<[Element; 3]>().read_unaligned();
            assert_eq!(
                (cols[0].count, cols[1].status, cols[2].status),
                (3, SKIPPED, JET_errColumnNotFound)
            );
            let data = cols[0].data.cast::<[Element; 3]>().read_unaligned();
            assert_eq!(
                (data[0].count, data[1].status, data[2].status),
                (3, SKIPPED, JET_wrnColumnNull)
            );
            assert_eq!(data[0].data.cast::<[u8; 3]>().read_unaligned(), *b"two");
            for ptr in state.owned {
                libc::free(ptr as *mut c_void);
            }
        }
    }
}
