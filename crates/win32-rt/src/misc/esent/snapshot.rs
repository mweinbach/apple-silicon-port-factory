//! Local ESE OS-snapshot (VSS freeze/thaw) state machine.
//!
//! Coordinates `JetOSSnapshotPrepare`, `JetOSSnapshotPrepareInstance`,
//! `JetOSSnapshotFreeze*`, `JetOSSnapshotGetFreezeInfo*`, `JetOSSnapshotThaw`,
//! `JetOSSnapshotTruncateLog*`, `JetOSSnapshotEnd`, and `JetOSSnapshotAbort`.
//! Instance info arrays are allocated through `database::instance_array` and
//! released via `JetFreeBuffer`.

use super::backup::JET_errBackupInProgress;
use super::*;

const JET_errOSSnapshotInvalidSequence: i32 = -2401;
const JET_errOSSnapshotNotAllowed: i32 = -2403;
const JET_errOSSnapshotInvalidSnapId: i32 = -2404;

const JET_bitIncrementalSnapshot: u32 = 1;
const JET_bitCopySnapshot: u32 = 2;
const JET_bitContinueAfterThaw: u32 = 4;
const JET_bitAllDatabasesSnapshot: u32 = 1;
const JET_bitAbortSnapshot: u32 = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Prepared,
    Frozen,
    Thawed,
}

struct ActiveSnapshot {
    id: usize,
    grbit: u32,
    phase: Phase,
    selected: Vec<JET_INSTANCE>,
    frozen_ids: Vec<JET_INSTANCE>,
    frozen_info: Vec<(usize, String, Vec<String>)>,
}

pub(super) struct SnapshotState {
    next_id: usize,
    active: Option<ActiveSnapshot>,
}

impl Default for SnapshotState {
    fn default() -> Self {
        Self {
            next_id: 0xE5E5_0001,
            active: None,
        }
    }
}

impl SnapshotState {
    pub(super) fn on_instance_terminated(&mut self, inst_id: JET_INSTANCE) {
        if let Some(snap) = self.active.as_mut() {
            snap.selected.retain(|&id| id != inst_id);
            snap.frozen_ids.retain(|&id| id != inst_id);
            snap.frozen_info.retain(|(id, _, _)| *id != inst_id);
        }
    }
}

fn unfreeze_instances(st: &mut EsentState, ids: &[JET_INSTANCE], snap_id: Option<usize>) {
    for &id in ids {
        if let Some(inst) = st.instances.get_mut(&id) {
            if snap_id.is_none_or(|sid| inst.frozen_by_snapshot == Some(sid)) {
                inst.frozen_by_snapshot = None;
            }
        }
    }
}

fn rollback_freeze(snap_id: usize, ids: &[JET_INSTANCE]) {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    unfreeze_instances(&mut st, ids, Some(snap_id));
    if let Some(snap) = st.snapshots.active.as_mut() {
        if snap.id == snap_id && snap.phase == Phase::Frozen {
            snap.phase = Phase::Prepared;
            snap.frozen_ids.clear();
            snap.frozen_info.clear();
        }
    }
}

pub unsafe extern "win64" fn JetOSSnapshotPrepare(
    psnap_id: *mut usize,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if !valid_array(psnap_id, 1, true) {
        return JET_errInvalidParameter;
    }
    let valid_mask = JET_bitIncrementalSnapshot | JET_bitCopySnapshot | JET_bitContinueAfterThaw;
    if grbit & !valid_mask != 0
        || (grbit & (JET_bitIncrementalSnapshot | JET_bitCopySnapshot)
            == (JET_bitIncrementalSnapshot | JET_bitCopySnapshot))
    {
        return JET_errInvalidGrbit;
    }
    if grbit & JET_bitIncrementalSnapshot != 0 {
        return JET_errFeatureNotAvailable;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.snapshots.active.is_some() {
        return JET_errOSSnapshotInvalidSequence;
    }
    let id = st.snapshots.next_id;
    st.snapshots.next_id = id.wrapping_add(1).max(1);
    st.snapshots.active = Some(ActiveSnapshot {
        id,
        grbit,
        phase: Phase::Prepared,
        selected: Vec::new(),
        frozen_ids: Vec::new(),
        frozen_info: Vec::new(),
    });
    psnap_id.write_unaligned(id);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetOSSnapshotPrepareInstance(
    snap_id: usize,
    instance: JET_INSTANCE,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if grbit != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst_id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let inst = &st.instances[&inst_id];
    if !inst.initialized {
        return JET_errNotInitialized;
    }
    if inst.backup_active || inst.ext_backup.is_some() {
        return JET_errBackupInProgress;
    }
    let Some(snap) = st.snapshots.active.as_mut() else {
        return JET_errOSSnapshotInvalidSnapId;
    };
    if snap.id != snap_id {
        return JET_errOSSnapshotInvalidSnapId;
    }
    if snap.phase != Phase::Prepared {
        return JET_errOSSnapshotInvalidSequence;
    }
    if snap.selected.contains(&inst_id) {
        return JET_errOSSnapshotInvalidSequence;
    }
    snap.selected.push(inst_id);
    JET_errSuccess
}

unsafe fn freeze_inner(
    snap_id: usize,
    pc_instance_info: *mut u32,
    pa_instance_info: *mut *mut c_void,
    grbit: JET_GRBIT,
    wide: bool,
) -> i32 {
    if grbit != 0 {
        return JET_errInvalidGrbit;
    }
    if !valid_array(pc_instance_info, 1, true) || !valid_array(pa_instance_info, 1, true) {
        return JET_errInvalidParameter;
    }
    let (target_ids, info, dbs_to_sync) = {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(snap) = st.snapshots.active.as_ref() else {
            return JET_errOSSnapshotInvalidSnapId;
        };
        if snap.id != snap_id {
            return JET_errOSSnapshotInvalidSnapId;
        }
        if snap.phase != Phase::Prepared {
            return JET_errOSSnapshotInvalidSequence;
        }
        let target_ids: Vec<JET_INSTANCE> = if snap.selected.is_empty() {
            let mut all: Vec<JET_INSTANCE> = st
                .instances
                .iter()
                .filter(|(_, inst)| inst.initialized)
                .map(|(&id, _)| id)
                .collect();
            all.sort_unstable();
            all
        } else {
            let mut sel = snap.selected.clone();
            sel.sort_unstable();
            sel
        };
        for &id in &target_ids {
            let Some(inst) = st.instances.get(&id) else {
                return JET_errInvalidInstance;
            };
            if !inst.initialized {
                return JET_errNotInitialized;
            }
            if inst.backup_active || inst.ext_backup.is_some() {
                return JET_errBackupInProgress;
            }
        }
        let mut info = Vec::with_capacity(target_ids.len());
        let mut sync_list = Vec::new();
        for &id in &target_ids {
            let inst = st.instances.get_mut(&id).unwrap();
            inst.frozen_by_snapshot = Some(snap_id);
            let mut paths: Vec<String> = inst
                .databases
                .values()
                .filter(|db| db.attached)
                .map(|db| {
                    sync_list.push(db.clone());
                    db.path.clone()
                })
                .collect();
            paths.sort();
            info.push((id, inst.name.clone(), paths));
        }
        let snap = st.snapshots.active.as_mut().unwrap();
        snap.phase = Phase::Frozen;
        snap.frozen_ids = target_ids.clone();
        snap.frozen_info = info.clone();
        (target_ids, info, sync_list)
    };

    for db in &dbs_to_sync {
        if let Err(err) = storage::try_sync_to_vfs(db) {
            rollback_freeze(snap_id, &target_ids);
            return err;
        }
    }
    let rc = database::instance_array(pc_instance_info, pa_instance_info, wide, &info);
    if rc < 0 {
        rollback_freeze(snap_id, &target_ids);
    }
    rc
}

pub unsafe extern "win64" fn JetOSSnapshotFreezeA(
    snap_id: usize,
    pc_instance_info: *mut u32,
    pa_instance_info: *mut *mut c_void,
    grbit: JET_GRBIT,
) -> JET_ERR {
    freeze_inner(snap_id, pc_instance_info, pa_instance_info, grbit, false)
}

pub unsafe extern "win64" fn JetOSSnapshotFreezeW(
    snap_id: usize,
    pc_instance_info: *mut u32,
    pa_instance_info: *mut *mut c_void,
    grbit: JET_GRBIT,
) -> JET_ERR {
    freeze_inner(snap_id, pc_instance_info, pa_instance_info, grbit, true)
}

pub use self::JetOSSnapshotFreezeA as JetOSSnapshotFreeze;

unsafe fn get_freeze_info_inner(
    snap_id: usize,
    pc_instance_info: *mut u32,
    pa_instance_info: *mut *mut c_void,
    grbit: JET_GRBIT,
    wide: bool,
) -> i32 {
    if grbit != 0 {
        return JET_errInvalidGrbit;
    }
    if !valid_array(pc_instance_info, 1, true) || !valid_array(pa_instance_info, 1, true) {
        return JET_errInvalidParameter;
    }
    let info = {
        let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(snap) = st.snapshots.active.as_ref() else {
            return JET_errOSSnapshotInvalidSnapId;
        };
        if snap.id != snap_id {
            return JET_errOSSnapshotInvalidSnapId;
        }
        if snap.phase == Phase::Prepared {
            return JET_errOSSnapshotInvalidSequence;
        }
        snap.frozen_info.clone()
    };
    database::instance_array(pc_instance_info, pa_instance_info, wide, &info)
}

pub unsafe extern "win64" fn JetOSSnapshotGetFreezeInfoA(
    snap_id: usize,
    pc_instance_info: *mut u32,
    pa_instance_info: *mut *mut c_void,
    grbit: JET_GRBIT,
) -> JET_ERR {
    get_freeze_info_inner(snap_id, pc_instance_info, pa_instance_info, grbit, false)
}

pub unsafe extern "win64" fn JetOSSnapshotGetFreezeInfoW(
    snap_id: usize,
    pc_instance_info: *mut u32,
    pa_instance_info: *mut *mut c_void,
    grbit: JET_GRBIT,
) -> JET_ERR {
    get_freeze_info_inner(snap_id, pc_instance_info, pa_instance_info, grbit, true)
}

pub use self::JetOSSnapshotGetFreezeInfoA as JetOSSnapshotGetFreezeInfo;

pub unsafe extern "win64" fn JetOSSnapshotThaw(snap_id: usize, grbit: JET_GRBIT) -> JET_ERR {
    if grbit != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(snap) = st.snapshots.active.as_ref() else {
        return JET_errOSSnapshotInvalidSnapId;
    };
    if snap.id != snap_id {
        return JET_errOSSnapshotInvalidSnapId;
    }
    if snap.phase != Phase::Frozen {
        return JET_errOSSnapshotInvalidSequence;
    }
    let continue_after = snap.grbit & JET_bitContinueAfterThaw != 0;
    let frozen_ids = snap.frozen_ids.clone();
    unfreeze_instances(&mut st, &frozen_ids, Some(snap_id));
    if continue_after {
        st.snapshots.active.as_mut().unwrap().phase = Phase::Thawed;
    } else {
        st.snapshots.active = None;
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetOSSnapshotTruncateLog(
    snap_id: usize,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if grbit & !JET_bitAllDatabasesSnapshot != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(snap) = st.snapshots.active.as_ref() else {
        return JET_errOSSnapshotInvalidSnapId;
    };
    if snap.id != snap_id {
        return JET_errOSSnapshotInvalidSnapId;
    }
    if snap.phase != Phase::Thawed {
        return JET_errOSSnapshotInvalidSequence;
    }
    if snap.grbit & JET_bitCopySnapshot != 0 {
        return JET_errOSSnapshotNotAllowed;
    }
    let ids = snap.frozen_ids.clone();
    for id in ids {
        if let Some(inst) = st.instances.get_mut(&id) {
            inst.log_gen_low = inst.log_gen_high;
        }
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetOSSnapshotTruncateLogInstance(
    snap_id: usize,
    instance: JET_INSTANCE,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if grbit & !JET_bitAllDatabasesSnapshot != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst_id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let Some(snap) = st.snapshots.active.as_ref() else {
        return JET_errOSSnapshotInvalidSnapId;
    };
    if snap.id != snap_id {
        return JET_errOSSnapshotInvalidSnapId;
    }
    if snap.phase != Phase::Thawed {
        return JET_errOSSnapshotInvalidSequence;
    }
    if snap.grbit & JET_bitCopySnapshot != 0 {
        return JET_errOSSnapshotNotAllowed;
    }
    if !snap.frozen_ids.contains(&inst_id) {
        return JET_errInvalidInstance;
    }
    if let Some(inst) = st.instances.get_mut(&inst_id) {
        inst.log_gen_low = inst.log_gen_high;
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetOSSnapshotEnd(snap_id: usize, grbit: JET_GRBIT) -> JET_ERR {
    if grbit & !JET_bitAbortSnapshot != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(snap) = st.snapshots.active.as_ref() else {
        return JET_errOSSnapshotInvalidSnapId;
    };
    if snap.id != snap_id {
        return JET_errOSSnapshotInvalidSnapId;
    }
    if grbit & JET_bitAbortSnapshot == 0 && snap.phase != Phase::Thawed {
        return JET_errOSSnapshotInvalidSequence;
    }
    let frozen_ids = snap.frozen_ids.clone();
    unfreeze_instances(&mut st, &frozen_ids, Some(snap_id));
    st.snapshots.active = None;
    JET_errSuccess
}

pub unsafe extern "win64" fn JetOSSnapshotAbort(snap_id: usize, grbit: JET_GRBIT) -> JET_ERR {
    if grbit != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(snap) = st.snapshots.active.as_ref() else {
        return JET_errOSSnapshotInvalidSnapId;
    };
    if snap.id != snap_id {
        return JET_errOSSnapshotInvalidSnapId;
    }
    let frozen_ids = snap.frozen_ids.clone();
    unfreeze_instances(&mut st, &frozen_ids, Some(snap_id));
    st.snapshots.active = None;
    JET_errSuccess
}
