//! Process-local ESE callback registration and local storage. No call into
//! guest code may hold the engine mutex. Validation is repeated after a
//! before-callback because guest code may close or move its own cursor.
use super::*;
use std::collections::HashSet;

const BEFORE_INSERT: u32 = 2;
const BEFORE_REPLACE: u32 = 8;
const BEFORE_DELETE: u32 = 32;
const ALL_MUTATIONS: u32 = 0x7e;
const FREE_CURSOR: u32 = 0x200;
const FREE_TABLE: u32 = 0x400;
const LS_NIL: usize = usize::MAX;
const NO_RUNTIME_CALLBACK: i32 = -3000;
const ALREADY_SET: i32 = -3001;
const NOT_SET: i32 = -3002;
const CALLBACK_FAILED: i32 = -2101;

#[derive(Clone, Copy)]
struct Registration {
    table: usize,
    flags: u32,
    callback: usize,
    context: usize,
}

#[derive(Default)]
pub(super) struct Callbacks {
    next: usize,
    entries: BTreeMap<usize, Registration>,
    active: HashSet<usize>,
    locals: BTreeMap<(u32, usize), (usize, usize)>,
}

pub(super) fn valid_callback(callback: usize) -> bool {
    callback != 0
        && !crate::is_unregistered_host_text(callback)
        && valid_bytes(callback as *const c_void, 1, false)
}

pub unsafe extern "win64" fn JetRegisterCallback(
    sid: usize,
    tid: usize,
    flags: u32,
    callback: usize,
    context: usize,
    out: *mut usize,
) -> i32 {
    if flags == 0 || !valid_callback(callback) || !valid_array(out, 1, true) {
        return JET_errInvalidParameter;
    }
    if flags & !ALL_MUTATIONS != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid)).identity;
    let id = jet_try!(st.callbacks.next.checked_add(1).ok_or(JET_errOutOfMemory));
    st.callbacks.next = id;
    st.callbacks.entries.insert(
        id,
        Registration {
            table,
            flags,
            callback,
            context,
        },
    );
    out.write_unaligned(id);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetUnregisterCallback(
    sid: usize,
    tid: usize,
    flags: u32,
    id: usize,
) -> i32 {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = jet_try!(st.table(sid, tid)).identity;
    let Some(item) = st.callbacks.entries.get_mut(&id) else {
        return JET_errInvalidParameter;
    };
    if flags == 0 || item.table != table || flags & !item.flags != 0 {
        return JET_errInvalidParameter;
    }
    item.flags &= !flags;
    if item.flags == 0 {
        st.callbacks.entries.remove(&id);
    }
    JET_errSuccess
}

fn key(c: &JetCursor, tid: usize, flags: u32) -> Result<(u32, usize), i32> {
    if flags & !7 != 0 || flags & 6 == 6 {
        return Err(JET_errInvalidGrbit);
    }
    Ok(if flags & 4 != 0 {
        (FREE_TABLE, c.identity)
    } else {
        (FREE_CURSOR, tid)
    })
}

pub unsafe extern "win64" fn JetGetLS(sid: usize, tid: usize, out: *mut usize, flags: u32) -> i32 {
    if !valid_array(out, 1, true) {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let k = jet_try!(key(jet_try!(st.cursor(sid, tid)), tid, flags));
    let value = if flags & 1 != 0 {
        st.callbacks
            .locals
            .remove(&k)
            .map_or(LS_NIL, |(_, value)| value)
    } else {
        jet_try!(st
            .callbacks
            .locals
            .get(&k)
            .map(|(_, value)| *value)
            .ok_or(NOT_SET))
    };
    out.write_unaligned(value);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetSetLS(sid: usize, tid: usize, value: usize, flags: u32) -> i32 {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let k = jet_try!(key(jet_try!(st.cursor(sid, tid)), tid, flags));
    let instance = &st.instances[&st.sessions[&sid].instance_id];
    let callback = instance
        .params_num
        .get(&73)
        .or_else(|| st.global_params_num.get(&73))
        .copied()
        .unwrap_or(0);
    if !valid_callback(callback) {
        return NO_RUNTIME_CALLBACK;
    }
    if flags & 1 != 0 || value == LS_NIL {
        st.callbacks.locals.remove(&k);
    } else {
        if st.callbacks.locals.contains_key(&k) {
            return ALREADY_SET;
        }
        st.callbacks.locals.insert(k, (callback, value));
    }
    JET_errSuccess
}

// A table's local cache is evicted when its final open cursor goes away.
// Remember the callback that owned the value, even if the instance is gone.
pub(super) fn flush(mut st: std::sync::MutexGuard<'_, EsentState>) {
    if st.callbacks.locals.is_empty() && st.callbacks.entries.is_empty() {
        return;
    }
    let mut release = Vec::new();
    let EsentState {
        callbacks, cursors, ..
    } = &mut *st;
    callbacks
        .entries
        .retain(|_, entry| cursors.values().any(|c| c.identity == entry.table));
    callbacks.locals.retain(|&(kind, id), value| {
        let retained = if kind == FREE_CURSOR {
            cursors.contains_key(&id)
        } else {
            cursors.values().any(|c| c.identity == id)
        };
        if !retained {
            release.push((kind, *value));
        }
        retained
    });
    drop(st);
    for (kind, (callback, value)) in release {
        if valid_callback(callback) {
            unsafe {
                crate::call_guest8(
                    callback,
                    JET_sesidNil as u64,
                    JET_dbidNil as u64,
                    JET_tableidNil as u64,
                    kind as u64,
                    value as u64,
                    0,
                    0,
                    0,
                );
            }
        }
    }
}

pub(super) struct Event {
    sid: usize,
    tid: usize,
    dbid: u32,
    table: usize,
    reason: u32,
    position: Option<u32>,
    active: bool,
}

impl Event {
    fn emit(&self, reason: u32, stop_on_error: bool) -> Result<(), i32> {
        if !self.active {
            return Ok(());
        }
        let handlers: Vec<_> = {
            let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
            st.callbacks
                .entries
                .iter()
                .rev()
                .filter(|(_, r)| r.table == self.table && r.flags & reason != 0)
                .map(|(&id, &r)| (id, r))
                .collect()
        };
        for (id, r) in handlers {
            let registered = {
                let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
                st.callbacks
                    .entries
                    .get(&id)
                    .is_some_and(|entry| entry.flags & reason != 0)
            };
            if !registered {
                continue;
            }
            let rc = if valid_callback(r.callback) {
                unsafe {
                    crate::call_guest8(
                        r.callback,
                        self.sid as u64,
                        self.dbid as u64,
                        self.tid as u64,
                        reason as u64,
                        0,
                        0,
                        r.context as u64,
                        0,
                    ) as i32
                }
            } else {
                CALLBACK_FAILED
            };
            if stop_on_error && rc < 0 {
                return Err(rc);
            }
        }
        Ok(())
    }

    pub(super) fn confirm(&self, c: &JetCursor) -> Result<(), i32> {
        if c.identity != self.table || c.pos != self.position {
            return Err(CALLBACK_FAILED);
        }
        if self.reason != BEFORE_DELETE
            && c.pending_update
                .as_ref()
                .is_none_or(|(prep, _)| (*prep == JET_prepInsert) != (self.reason == BEFORE_INSERT))
        {
            return Err(JET_errUpdateNotPrepared);
        }
        Ok(())
    }

    pub(super) fn after(&self) {
        let _ = self.emit(self.reason << 1, false);
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        if self.active {
            esent_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .callbacks
                .active
                .remove(&self.tid);
        }
    }
}

pub(super) fn before(sid: usize, tid: usize, delete: bool) -> Result<Event, i32> {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let c = st.cursor(sid, tid)?;
    if c.read_only {
        return Err(JET_errPermissionDenied);
    }
    let reason = if delete {
        c.pos.ok_or(JET_errNoCurrentRecord)?;
        BEFORE_DELETE
    } else {
        let (prep, _) = c.pending_update.as_ref().ok_or(JET_errUpdateNotPrepared)?;
        if *prep == JET_prepInsert {
            BEFORE_INSERT
        } else {
            BEFORE_REPLACE
        }
    };
    let table = c.identity;
    let active = st
        .callbacks
        .entries
        .values()
        .any(|r| r.table == table && r.flags & (reason | reason << 1) != 0);
    if st.callbacks.active.contains(&tid) {
        return Err(CALLBACK_FAILED);
    }
    let event = Event {
        sid,
        tid,
        dbid: c.dbid,
        table,
        reason,
        position: c.pos,
        active,
    };
    if active {
        st.callbacks.active.insert(tid);
    }
    drop(st);
    event.emit(reason, true)?;
    Ok(event)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Db;
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CURSOR_LOCAL: AtomicUsize = AtomicUsize::new(0);
    static TABLE_LOCAL: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn notify(
        sid: usize,
        db: u32,
        tid: usize,
        reason: u32,
        a: usize,
        b: usize,
        context: usize,
        _unused: usize,
    ) -> i32 {
        if matches!(reason, FREE_CURSOR | FREE_TABLE) {
            if sid == JET_sesidNil
                && db == JET_dbidNil
                && tid == JET_tableidNil
                && b == 0
                && context == 0
            {
                let storage = if reason == FREE_CURSOR {
                    &CURSOR_LOCAL
                } else {
                    &TABLE_LOCAL
                };
                storage.store(a, Ordering::SeqCst);
            }
            return 0;
        }
        let count = &mut *(context as *mut u32);
        let mut name = [0xffu8; 4];
        if JetGetCurrentIndex(sid, tid, name.as_mut_ptr(), 4) < 0
            || name[0] != 0
            || a != 0
            || b != 0
        {
            return -1003;
        }
        *count = (*count << 8) | reason;
        if *count == BEFORE_INSERT || reason == 4 {
            -1053
        } else {
            0
        }
    }

    #[test]
    fn before_can_veto_after_is_advisory_and_locals_release_outside_the_mutex() {
        unsafe {
            let mut db = Db::open(b"Callbacks\0");
            let (s, t) = (db.sid, db.tid);
            let callback = notify as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let mut events = 0u32;
            let mut handle = 0;
            assert_eq!(
                JetRegisterCallback(
                    s,
                    t,
                    6,
                    callback,
                    std::ptr::addr_of_mut!(events) as usize,
                    &mut handle
                ),
                0
            );
            assert_eq!(JetPrepareUpdate(s, t, 0), 0);
            assert_eq!(JetUpdate(s, t, null_mut(), 0, null_mut()), -1053);
            assert_eq!(events, 2);
            assert_eq!(JetUpdate(s, t, null_mut(), 0, null_mut()), 0);
            assert_eq!(events, 0x20204);
            assert_eq!(JetUnregisterCallback(s, t, 6, handle), 0);
            assert_eq!(
                JetUnregisterCallback(s, t, 6, handle),
                JET_errInvalidParameter
            );
            CURSOR_LOCAL.store(0, Ordering::SeqCst);
            TABLE_LOCAL.store(0, Ordering::SeqCst);
            assert_eq!(JetSetLS(s, t, 22, 0), NO_RUNTIME_CALLBACK);
            assert_eq!(
                JetSetSystemParameterA(&mut db.inst, s, 73, callback, null()),
                0
            );
            assert_eq!(JetSetLS(s, t, 22, 0), 0);
            assert_eq!(JetSetLS(s, t, 33, 2), ALREADY_SET);
            assert_eq!(JetSetLS(s, t, 44, 4), 0);
            let mut copy = 0;
            assert_eq!(JetDupCursor(s, t, &mut copy, 0), 0);
            let mut value = 111;
            assert_eq!(JetGetLS(s, copy, &mut value, 2), NOT_SET);
            assert_eq!(value, 111);
            assert_eq!(JetGetLS(s, copy, &mut value, 4), 0);
            assert_eq!(value, 44);
            assert_eq!(JetCloseTable(s, t), 0);
            assert_eq!(CURSOR_LOCAL.load(Ordering::SeqCst), 22);
            assert_eq!(TABLE_LOCAL.load(Ordering::SeqCst), 0);
            assert_eq!(JetCloseTable(s, copy), 0);
            assert_eq!(TABLE_LOCAL.load(Ordering::SeqCst), 44);
        }
    }
}
