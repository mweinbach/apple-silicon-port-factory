//! Private copy-on-write transaction views. Savepoints share their parent
//! until first mutation. A single writer per instance prevents a stale view
//! from overwriting committed changes in another session.
use super::*;
use std::sync::{atomic::Ordering, Arc};

pub(super) type Catalog = HashMap<String, JetDatabase>;
const WRITE_CONFLICT: i32 = -1102;
const TRANS_READ_ONLY: i32 = -1110;
const TRANS_TOO_DEEP: i32 = -1103;
const OS_SNAPSHOT_NOT_ALLOWED: i32 = -2403;
const MAX_DEPTH: u32 = 7;
const INSERT_COPY: u32 = 5;
const INVALID_OPERATION: i32 = -1906;
const COLUMN_DELETE_ON_ZERO: u32 = 0x20000;

pub(super) struct Transaction {
    catalog: Arc<Catalog>,
    base_revision: u64,
    id: u32,
    read_only: bool,
    dirty: bool,
    locks: HashMap<(usize, u32), u32>,
}

impl JetSession {
    pub(super) fn depth(&self) -> u32 {
        self.transactions.len() as u32
    }
    pub(super) fn read_only(&self) -> bool {
        self.transactions.first().is_some_and(|tx| tx.read_only)
    }
}

impl EsentState {
    pub(super) fn catalog(&self, sid: usize) -> Result<&Catalog, i32> {
        let s = self.session(sid)?;
        Ok(if let Some(tx) = s.transactions.last() {
            &tx.catalog
        } else {
            &self.instances[&s.instance_id].databases
        })
    }

    pub(super) fn write_conflict(&self, sid: usize) -> Result<(), i32> {
        let session = self.session(sid)?;
        let instance = &self.instances[&session.instance_id];
        if session
            .transactions
            .first()
            .is_some_and(|tx| tx.base_revision != instance.revision)
            || self.sessions.iter().any(|(&id, other)| {
                id != sid
                    && other.instance_id == session.instance_id
                    && other.transactions.iter().any(|t| t.dirty)
            })
        {
            return Err(WRITE_CONFLICT);
        }
        Ok(())
    }

    pub(super) fn writable(&self, sid: usize) -> Result<(), i32> {
        let session = self.session(sid)?;
        if session.read_only() {
            return Err(TRANS_READ_ONLY);
        }
        let instance = &self.instances[&session.instance_id];
        if instance.frozen_by_snapshot.is_some() {
            return Err(OS_SNAPSHOT_NOT_ALLOWED);
        }
        self.write_conflict(sid)
    }

    pub(super) fn catalog_mut(&mut self, sid: usize) -> Result<&mut Catalog, i32> {
        self.writable(sid)?;
        let s = self.sessions.get_mut(&sid).unwrap();
        if let Some(tx) = s.transactions.last_mut() {
            tx.dirty = true;
            Ok(Arc::make_mut(&mut tx.catalog))
        } else {
            let instance = self.instances.get_mut(&s.instance_id).unwrap();
            instance.revision = instance.revision.wrapping_add(1);
            Ok(Arc::make_mut(&mut instance.databases))
        }
    }

    pub(super) fn same_view(&self, a: usize, b: usize) -> bool {
        a == b || (self.sessions[&a].depth() == 0 && self.sessions[&b].depth() == 0)
    }

    pub(super) fn check_lock(&self, sid: usize, tid: usize, id: u32, lock: u32) -> Result<(), i32> {
        let identity = self.cursor(sid, tid)?.identity;
        if self.sessions.iter().any(|(&other, s)| {
            other != sid
                && s.transactions.iter().any(|tx| {
                    tx.locks
                        .get(&(identity, id))
                        .is_some_and(|&l| lock == 2 || l == 2)
                })
        }) {
            return Err(WRITE_CONFLICT);
        }
        for (&other, c) in &self.cursors {
            if other != tid
                && c.identity == identity
                && c.pos == Some(id)
                && c.pending_update
                    .as_ref()
                    .is_some_and(|(prep, _)| *prep == JET_prepReplace)
            {
                return Err(if c.sesid == sid {
                    -1111
                } else {
                    WRITE_CONFLICT
                });
            }
        }
        Ok(())
    }

    // A committed schema change or a rollback can invalidate cursors or
    // index IDs. Recheck each surviving handle by identity, never by name.
    fn reconcile(&mut self, sid: usize, rollback: bool) {
        let depth = self.sessions[&sid].depth();
        let invalid_dbs: Vec<_> = self.sessions[&sid]
            .open_dbs
            .iter()
            .filter_map(|(&id, key)| (!self.catalog(sid).unwrap().contains_key(key)).then_some(id))
            .collect();
        for id in invalid_dbs {
            let session = self.sessions.get_mut(&sid).unwrap();
            session.open_dbs.remove(&id);
            session.db_options.remove(&id);
        }
        let tids: Vec<_> = self
            .cursors
            .iter()
            .filter_map(|(&tid, c)| (c.sesid == sid).then_some(tid))
            .collect();
        for tid in tids {
            let status = self.table(sid, tid).ok().map(|table| {
                let c = &self.cursors[&tid];
                (
                    c.nav.secondary.is_none() || table.index(c.nav.secondary).is_some(),
                    c.pos.is_some_and(|id| table.records.contains_key(&id)),
                )
            });
            let Some((index_valid, row_valid)) = status else {
                self.cursors.remove(&tid);
                continue;
            };
            let c = self.cursors.get_mut(&tid).unwrap();
            if !index_valid {
                c.nav.select(None);
            }
            if !row_valid {
                c.pos = None;
            }
            if rollback {
                c.pending_update = None;
            }
            c.nav.invalidate();
            c.opened_at = c.opened_at.min(depth);
        }
    }
}

pub(super) fn begin(sid: usize, flags: u32) -> i32 {
    if flags & !1 != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let s = jet_try!(st.session(sid));
    if s.depth() >= MAX_DEPTH {
        return TRANS_TOO_DEEP;
    }
    let (catalog, base_revision, id, read_only) = if let Some(tx) = s.transactions.last() {
        (tx.catalog.clone(), tx.base_revision, tx.id, tx.read_only)
    } else {
        let instance = &st.instances[&s.instance_id];
        let values = (
            instance.databases.clone(),
            instance.revision,
            st.next_tx,
            flags == 1,
        );
        st.next_tx = st.next_tx.wrapping_add(1).max(1);
        values
    };
    let s = st.sessions.get_mut(&sid).unwrap();
    s.transactions.push(Transaction {
        catalog,
        base_revision,
        id,
        read_only,
        dirty: false,
        locks: HashMap::new(),
    });
    JET_errSuccess
}

pub(super) fn commit(sid: usize, flags: u32) -> i32 {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let s = jet_try!(st.session(sid));
    match flags {
        0 | 1 => (),
        // No log queue exists in this memory-only store. Prior commits are
        // synchronously visible once the engine mutex is released.
        2 | 8 => return JET_errSuccess,
        _ => return JET_errInvalidGrbit,
    }
    let instance_id = s.instance_id;
    let Some(tx) = s.transactions.last() else {
        return JET_errNotInTransaction;
    };
    if tx.dirty {
        jet_try!(st.writable(sid));
    }
    let s = st.sessions.get_mut(&sid).unwrap();
    let tx = s.transactions.pop().unwrap();
    let mut published = false;
    if let Some(parent) = s.transactions.last_mut() {
        if tx.dirty {
            parent.dirty = true;
            parent.catalog = tx.catalog;
        }
        for (key, lock) in tx.locks {
            parent
                .locks
                .entry(key)
                .and_modify(|l| *l = lock.max(*l))
                .or_insert(lock);
        }
    } else if tx.dirty {
        let instance = st.instances.get_mut(&instance_id).unwrap();
        instance.databases = tx.catalog;
        instance.revision = instance.revision.wrapping_add(1);
        instance.log_gen_high = instance.log_gen_high.saturating_add(1);
        published = true;
    }
    if published {
        maintenance::record_log(1, 256);
    }
    st.reconcile(sid, false);
    if published {
        let other: Vec<_> = st
            .sessions
            .iter()
            .filter_map(|(&id, s)| {
                (id != sid && s.instance_id == instance_id && s.depth() == 0).then_some(id)
            })
            .collect();
        for id in other {
            st.reconcile(id, false);
        }
    }
    callbacks::flush(st);
    JET_errSuccess
}

pub(super) fn rollback(sid: usize, flags: u32) -> i32 {
    if flags & !1 != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.sessions.get_mut(&sid) else {
        return JET_errInvalidSesid;
    };
    if s.depth() == 0 {
        return JET_errNotInTransaction;
    }
    if flags == 1 {
        s.transactions.clear();
    } else {
        s.transactions.pop();
    }
    let depth = s.depth();
    st.cursors
        .retain(|_, c| c.sesid != sid || c.opened_at <= depth);
    st.reconcile(sid, true);
    st.release_temporary(sid);
    callbacks::flush(st);
    JET_errSuccess
}

#[repr(C)]
struct SessionInfo {
    begin: u32,
    level: u32,
    proc_id: u32,
    flags: u32,
    context: usize,
}

pub unsafe extern "win64" fn JetGetSessionInfo(
    sid: usize,
    out: *mut c_void,
    cb: u32,
    level: u32,
) -> i32 {
    if level != 0 {
        return JET_errInvalidParameter;
    }
    if cb < 24 {
        return JET_errBufferTooSmall;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let s = jet_try!(st.session(sid));
    jet_info_out(
        out,
        cb,
        SessionInfo {
            begin: s.transactions.first().map_or(u32::MAX, |tx| tx.id),
            level: s.depth(),
            proc_id: sid as u32,
            flags: 0,
            context: s.context,
        },
    )
}

pub unsafe extern "win64" fn JetGetLock(sid: usize, tid: usize, flags: u32) -> i32 {
    if !matches!(flags, 1 | 2) {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let c = jet_try!(st.cursor(sid, tid));
    if st.sessions[&sid].depth() == 0 {
        return JET_errNotInTransaction;
    }
    if flags == 2 {
        if c.read_only {
            return JET_errPermissionDenied;
        }
        jet_try!(st.writable(sid));
    }
    let id = jet_try!(c.pos.ok_or(JET_errNoCurrentRecord));
    if !jet_try!(st.table(sid, tid)).records.contains_key(&id) {
        return JET_errNoCurrentRecord;
    }
    jet_try!(st.check_lock(sid, tid, id, flags));
    let key = (c.identity, id);
    let tx = st
        .sessions
        .get_mut(&sid)
        .unwrap()
        .transactions
        .last_mut()
        .unwrap();
    tx.locks
        .entry(key)
        .and_modify(|l| *l = (*l).max(flags))
        .or_insert(flags);
    JET_errSuccess
}

pub(super) fn prepare(sid: usize, tid: usize, prep: u32) -> i32 {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let c = jet_try!(st.cursor(sid, tid));
    if prep == JET_prepCancel {
        if c.pending_update.is_none() {
            return JET_errUpdateNotPrepared;
        }
        st.cursors.get_mut(&tid).unwrap().pending_update = None;
        return JET_errSuccess;
    }
    if c.read_only {
        return JET_errPermissionDenied;
    }
    if c.pending_update.is_some() {
        return JET_errAlreadyPrepared;
    }
    jet_try!(st.writable(sid));
    let table = jet_try!(st.table(sid, tid));
    let mut row = match prep {
        JET_prepInsert => table
            .columns
            .iter()
            .filter_map(|col| col.default_val.clone().map(|v| (col.def.columnid, vec![v])))
            .collect(),
        JET_prepReplace | JET_prepReplaceNoLock | INSERT_COPY => {
            let pos = jet_try!(c.pos.ok_or(JET_errNoCurrentRecord));
            if prep == JET_prepReplace {
                jet_try!(st.check_lock(sid, tid, pos, 2));
            }
            jet_try!(table
                .records
                .get(&pos)
                .cloned()
                .ok_or(JET_errNoCurrentRecord))
        }
        _ => return JET_errInvalidParameter,
    };
    let insert = matches!(prep, JET_prepInsert | INSERT_COPY);
    for col in &table.columns {
        let id = col.def.columnid;
        if insert && col.def.grbit & COLUMN_AUTOINCREMENT != 0 {
            let width = if col.def.coltyp == 4 { 4 } else { 8 };
            let max = if width == 4 {
                i32::MAX as u64
            } else {
                i64::MAX as u64
            };
            // Allocation happens at prepare, so canceled inserts and rolled-back
            // savepoints cannot issue the same autoincrement value again.
            let Ok(n) =
                table
                    .auto_increment
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                        (n <= max).then_some(n + 1)
                    })
            else {
                return -1076;
            };
            row.insert(id, vec![n.to_le_bytes()[..width].to_vec()]);
        }
        if col.def.grbit & COLUMN_VERSION != 0 {
            let v = if insert {
                0
            } else {
                row.get(&id)
                    .and_then(|v| v.first())
                    .and_then(|v| v.as_slice().try_into().ok())
                    .map(u32::from_le_bytes)
                    .unwrap_or(0)
                    .wrapping_add(1)
            };
            row.insert(id, vec![v.to_le_bytes().to_vec()]);
        }
    }
    st.cursors.get_mut(&tid).unwrap().pending_update =
        Some((if insert { JET_prepInsert } else { prep }, row));
    JET_errSuccess
}

pub unsafe extern "win64" fn JetEscrowUpdate(
    sid: usize,
    tid: usize,
    column: u32,
    delta: *const c_void,
    cb: u32,
    old: *mut c_void,
    cap: u32,
    actual: *mut u32,
    flags: u32,
) -> i32 {
    if flags & !1 != 0 {
        return JET_errInvalidGrbit;
    }
    // The in-memory provider has no non-versioned durability channel.
    if flags != 0 {
        return JET_errFeatureNotAvailable;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let c = jet_try!(st.cursor(sid, tid));
    if c.read_only {
        return JET_errPermissionDenied;
    }
    if st.sessions[&sid].depth() == 0 {
        return JET_errNotInTransaction;
    }
    let table = jet_try!(st.table(sid, tid));
    let col = jet_try!(table.column(column));
    if col.def.grbit & COLUMN_ESCROW == 0 || !matches!(col.def.coltyp, 4 | 15) {
        return INVALID_OPERATION;
    }
    let width = if col.def.coltyp == 4 { 4 } else { 8 };
    if cb != width || (!old.is_null() && cap < width) {
        return JET_errInvalidBufferSize;
    }
    if !valid_bytes(delta, width as usize, false)
        || !valid_bytes(old, cap as usize, true)
        || (!actual.is_null() && !valid_array(actual, 1, true))
    {
        return JET_errInvalidParameter;
    }
    let id = jet_try!(c.pos.ok_or(JET_errNoCurrentRecord));
    jet_try!(st.check_lock(sid, tid, id, 2));
    let row = jet_try!(table.records.get(&id).ok_or(JET_errNoCurrentRecord));
    let prior = jet_try!(row
        .get(&column)
        .and_then(|values| values.first())
        .filter(|v| v.len() == width as usize)
        .ok_or(INVALID_OPERATION));
    let mut saved = [0u8; 8];
    saved[..width as usize].copy_from_slice(prior);
    let mut amount = [0u8; 8];
    std::ptr::copy_nonoverlapping(delta.cast::<u8>(), amount.as_mut_ptr(), width as usize);
    let sum = u64::from_le_bytes(saved)
        .wrapping_add(u64::from_le_bytes(amount))
        .to_le_bytes();
    let new = &sum[..width as usize];
    let delete = col.def.grbit & COLUMN_DELETE_ON_ZERO != 0 && new.iter().all(|&b| b == 0);
    if delete {
        jet_try!(st.remove_row(sid, tid, id));
    } else {
        let mut next = row.clone();
        next.insert(column, vec![new.to_vec()]);
        jet_try!(table.check_row(id, &next));
        let table = jet_try!(st.table_mut(sid, tid));
        table.records.insert(id, next);
        table.changed();
    }
    if !old.is_null() {
        std::ptr::copy_nonoverlapping(saved.as_ptr(), old.cast(), width as usize);
    }
    if !actual.is_null() {
        actual.write_unaligned(width);
    }
    JET_errSuccess
}
