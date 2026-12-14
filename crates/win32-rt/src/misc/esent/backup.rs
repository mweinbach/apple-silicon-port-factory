//! Local ESE directory backup/restore, streaming external backup, file handle
//! reads, log range queries, truncation, and external restore.
//!
//! All file I/O resolves exclusively through `crate::path::to_host` (guest VFS)
//! and uses the deterministic `ESE0`/`ESB0` serialization format in `storage.rs`.

use super::storage::{
    BackupManifest, JET_errBackupDirectoryNotEmpty, JET_errFileAccessDenied, JET_errInvalidBackup,
    JET_errInvalidPath, JET_errMakeBackupDirectoryFail, JET_errNoBackupDirectory,
};
use super::*;
use std::sync::atomic::Ordering;

pub(super) const JET_errBackupInProgress: i32 = -505;
const JET_errNoBackup: i32 = -520;
const JET_errBackupAbortByServer: i32 = -801;
const JET_errOSSnapshotNotAllowed: i32 = -2403;

static STAGE_COUNTER: AtomicU64 = AtomicU64::new(1);

const JET_bitBackupIncremental: u32 = 1;
const JET_bitBackupAtomic: u32 = 4;
const JET_bitBackupEndNormal: u32 = 1;
const JET_bitBackupEndAbort: u32 = 2;
const JET_bitBackupTruncateDone: u32 = 0x100;

const JET_snpRestore: u32 = 8;
const JET_snpBackup: u32 = 9;
const JET_sntProgress: u32 = 0;
const JET_sntFail: u32 = 3;
const JET_sntBegin: u32 = 5;
const JET_sntComplete: u32 = 6;

const MANIFEST_FILE: &str = "ese_backup.chk";

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct JetSnprog {
    pub(super) cb_struct: u32,
    pub(super) cunit_done: u32,
    pub(super) cunit_total: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetLogInfoA {
    cb_size: u32,
    ul_gen_low: u32,
    ul_gen_high: u32,
    sz_base_name: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetLogInfoW {
    cb_size: u32,
    ul_gen_low: u32,
    ul_gen_high: u32,
    sz_base_name: [u16; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetRstMap {
    sz_database_name: usize,
    sz_new_database_name: usize,
}

const _: () = {
    assert!(size_of::<JetSnprog>() == 12);
    assert!(size_of::<JetLogInfoA>() == 16);
    assert!(size_of::<JetLogInfoW>() == 20);
    assert!(size_of::<JetRstMap>() == 16);
};

pub(super) struct OpenBackupFile {
    data: std::sync::Arc<[u8]>,
    offset: usize,
}

struct SnapshotFile {
    path: String,
    page_size: u32,
    data: std::sync::Arc<[u8]>,
}

pub(super) struct ExternalBackup {
    base_name: [u8; 3],
    db_files: Vec<SnapshotFile>,
    open_files: BTreeMap<usize, OpenBackupFile>,
    surrogate: bool,
    surrogate_gen_first: u32,
    surrogate_gen_last: u32,
}

pub(super) unsafe fn invoke_status(
    pfn: usize,
    sesid: JET_SESID,
    snp: u32,
    snt: u32,
    prog: Option<&JetSnprog>,
) -> i32 {
    if pfn == 0 {
        return JET_errSuccess;
    }
    if !callbacks::valid_callback(pfn) {
        return JET_errInvalidParameter;
    }
    let pv = prog.map_or(0u64, |p| (p as *const JetSnprog) as usize as u64);
    crate::call_guest8(pfn, sesid as u64, snp as u64, snt as u64, pv, 0, 0, 0, 0) as i32
}

fn instance_base_name(inst: &JetInstance, st: &EsentState) -> [u8; 3] {
    let raw = inst
        .params_str
        .get(&3)
        .or_else(|| st.global_params_str.get(&3))
        .map(String::as_str)
        .unwrap_or("edb");
    let bytes = raw.as_bytes();
    let mut out = *b"edb";
    if bytes.len() >= 3 && bytes[..3].iter().all(|b| b.is_ascii_alphanumeric()) {
        out.copy_from_slice(&bytes[..3]);
    }
    out
}

fn read_opt_path(ptr: *const u8, wide: bool) -> Result<Option<String>, i32> {
    if ptr.is_null() {
        return Ok(None);
    }
    let text = crate::kernel32::memory::read_terminated_text(ptr as usize, wide, 4096)
        .map_err(|_| JET_errInvalidPath)?;
    if text.is_empty() {
        Ok(None)
    } else {
        Ok(Some(text))
    }
}

fn encode_szz(items: &[String], wide: bool) -> Vec<u8> {
    let mut out = Vec::new();
    if wide {
        for item in items {
            for u in item.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out.extend_from_slice(&0u16.to_le_bytes());
        }
        if items.is_empty() {
            out.extend_from_slice(&0u16.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    } else {
        for item in items {
            out.extend_from_slice(item.as_bytes());
            out.push(0);
        }
        if items.is_empty() {
            out.push(0);
        }
        out.push(0);
    }
    out
}

/// Write a double-null-terminated multi-string following Microsoft Learn's
/// `JetGetAttachInfo` / `JetGetLogInfo` contract: returns `JET_errSuccess`
/// even when `cb_max` is smaller than the full list, writing the required byte
/// length into `pcb_actual` so callers can detect truncation.
unsafe fn write_szz_out(
    dst: *mut c_void,
    cb_max: u32,
    pcb_actual: *mut u32,
    items: &[String],
    wide: bool,
) -> i32 {
    if !pcb_actual.is_null() && !valid_array(pcb_actual, 1, true) {
        return JET_errInvalidParameter;
    }
    if cb_max > 0 && !valid_bytes(dst, cb_max as usize, true) {
        return JET_errInvalidParameter;
    }
    let bytes = encode_szz(items, wide);
    if !pcb_actual.is_null() {
        pcb_actual.write_unaligned(bytes.len() as u32);
    }
    if !dst.is_null() && cb_max > 0 {
        let out = dst.cast::<u8>();
        if wide {
            let cap = (cb_max as usize) & !1;
            if cap >= bytes.len() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
            } else if cap >= 4 {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, cap - 4);
                std::ptr::write_bytes(out.add(cap - 4), 0, 4);
            } else if cap == 2 {
                std::ptr::write_bytes(out, 0, 2);
            }
        } else {
            let cap = cb_max as usize;
            if cap >= bytes.len() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
            } else if cap >= 2 {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, cap - 2);
                std::ptr::write_bytes(out.add(cap - 2), 0, 2);
            } else if cap == 1 {
                std::ptr::write_bytes(out, 0, 1);
            }
        }
    }
    JET_errSuccess
}

// ---------------------------------------------------------------------------
// Directory Backup & StopBackup
// ---------------------------------------------------------------------------

unsafe fn backup_instance_inner(
    instance: JET_INSTANCE,
    sz_backup_path: *const u8,
    grbit: JET_GRBIT,
    pfn_status: usize,
    wide: bool,
) -> i32 {
    let valid_mask = JET_bitBackupIncremental | JET_bitBackupAtomic;
    if grbit & !valid_mask != 0 || (grbit & valid_mask == valid_mask) {
        return JET_errInvalidGrbit;
    }
    if grbit & JET_bitBackupIncremental != 0 {
        // Local ESE0 backups have no physical JTX redo/undo transaction logs.
        return JET_errFeatureNotAvailable;
    }
    if pfn_status != 0 && !callbacks::valid_callback(pfn_status) {
        return JET_errInvalidParameter;
    }
    let backup_win = jet_try!(database::filename(sz_backup_path, wide));
    let backup_host = jet_try!(storage::resolve_guest_path(&backup_win));
    let atomic = grbit & JET_bitBackupAtomic != 0;

    let (inst_id, base_name, sig, gen_low, gen_high, create_dir, db_snapshots) = {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(id) = st.resolve_instance(instance) else {
            return JET_errInvalidInstance;
        };
        let create_dir = st.instances[&id]
            .params_num
            .get(&100)
            .or_else(|| st.global_params_num.get(&100))
            .copied()
            .unwrap_or(1)
            != 0;
        let base_name = instance_base_name(&st.instances[&id], &st);
        let inst = st.instances.get_mut(&id).unwrap();
        if !inst.initialized {
            return JET_errNotInitialized;
        }
        if inst.frozen_by_snapshot.is_some() {
            return JET_errOSSnapshotNotAllowed;
        }
        if inst.backup_active || inst.ext_backup.is_some() {
            return JET_errBackupInProgress;
        }
        let mut dbs: Vec<(String, JetDatabase)> = inst
            .databases
            .values()
            .filter(|db| db.attached)
            .map(|db| (db.path.clone(), db.clone()))
            .collect();
        dbs.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));
        inst.backup_active = true;
        inst.backup_abort = false;
        (
            id,
            base_name,
            inst.signature,
            inst.log_gen_low,
            inst.log_gen_high,
            create_dir,
            dbs,
        )
    };

    let finish = |err: i32| -> i32 {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(inst) = st.instances.get_mut(&inst_id) {
            inst.backup_active = false;
            inst.backup_abort = false;
        }
        drop(st);
        let snt = if err >= 0 { JET_sntComplete } else { JET_sntFail };
        let _ = unsafe { invoke_status(pfn_status, JET_sesidNil, JET_snpBackup, snt, None) };
        err
    };

    let rc = invoke_status(pfn_status, JET_sesidNil, JET_snpBackup, JET_sntBegin, None);
    if rc < 0 {
        return finish(rc);
    }

    let clean_target: std::path::PathBuf = backup_host.components().collect();
    if crate::path::is_protected_host_write(&clean_target) {
        return finish(JET_errFileAccessDenied);
    }

    let (write_dir, atomic_swap) = if atomic {
        if clean_target.exists() && !clean_target.is_dir() {
            return finish(JET_errInvalidPath);
        }
        if !clean_target.exists() && !create_dir {
            return finish(JET_errNoBackupDirectory);
        }
        let Some(parent) = clean_target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        else {
            return finish(JET_errInvalidPath);
        };
        if crate::path::is_protected_host_write(parent) {
            return finish(JET_errFileAccessDenied);
        }
        if !parent.is_dir() {
            if parent.exists() {
                return finish(JET_errInvalidPath);
            }
            if create_dir {
                if std::fs::create_dir_all(parent).is_err() {
                    return finish(JET_errMakeBackupDirectoryFail);
                }
            } else {
                return finish(JET_errNoBackupDirectory);
            }
        }
        let seq = STAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let stage_dir = parent.join(format!(".ese_atomic_stage_{}_{}", std::process::id(), seq));
        let prev_dir = parent.join(format!(".ese_atomic_prev_{}_{}", std::process::id(), seq));
        if crate::path::is_protected_host_write(&stage_dir)
            || crate::path::is_protected_host_write(&prev_dir)
        {
            return finish(JET_errFileAccessDenied);
        }
        if std::fs::create_dir_all(&stage_dir).is_err() {
            return finish(JET_errMakeBackupDirectoryFail);
        }
        (stage_dir.clone(), Some((stage_dir, prev_dir)))
    } else {
        if let Err(e) = storage::ensure_backup_dir(&clean_target, create_dir) {
            return finish(e);
        }
        match storage::dir_is_empty(&clean_target) {
            Ok(true) => {}
            Ok(false) => return finish(JET_errBackupDirectoryNotEmpty),
            Err(e) => return finish(e),
        }
        (clean_target.clone(), None)
    };

    let mut written_files: Vec<std::path::PathBuf> = Vec::new();
    let cleanup_on_err = |written: &[std::path::PathBuf]| {
        if let Some((ref stage_dir, _)) = atomic_swap {
            let _ = std::fs::remove_dir_all(stage_dir);
        } else {
            for p in written {
                let _ = std::fs::remove_file(p);
            }
        }
    };

    let total_steps = (db_snapshots.len() as u32).saturating_add(1);
    let mut manifest_entries = Vec::with_capacity(db_snapshots.len());
    let mut used_names = std::collections::HashSet::new();
    for (idx, (orig_path, db)) in db_snapshots.iter().enumerate() {
        if is_backup_aborted(inst_id) {
            cleanup_on_err(&written_files);
            return finish(JET_errBackupAbortByServer);
        }
        let base = storage::win_basename(orig_path);
        let rel = if used_names.insert(base.to_ascii_lowercase()) {
            base
        } else {
            format!("{idx}_{base}")
        };
        let encoded = storage::encode_database(db);
        let out_file = write_dir.join(&rel);
        if let Err(e) = storage::write_guest_file(&out_file, &encoded) {
            cleanup_on_err(&written_files);
            return finish(e);
        }
        written_files.push(out_file);
        maintenance::record_read(db.space.reserved().min(8).max(1));
        manifest_entries.push((orig_path.clone(), rel));
        let prog = JetSnprog {
            cb_struct: size_of::<JetSnprog>() as u32,
            cunit_done: idx as u32 + 1,
            cunit_total: total_steps,
        };
        let rc = invoke_status(
            pfn_status,
            JET_sesidNil,
            JET_snpBackup,
            JET_sntProgress,
            Some(&prog),
        );
        if rc < 0 {
            cleanup_on_err(&written_files);
            return finish(rc);
        }
        if is_backup_aborted(inst_id) {
            cleanup_on_err(&written_files);
            return finish(JET_errBackupAbortByServer);
        }
    }

    let manifest = BackupManifest {
        gen_low,
        gen_high,
        base_name,
        signature: sig,
        databases: manifest_entries,
    };
    let manifest_file = write_dir.join(MANIFEST_FILE);
    if let Err(e) = storage::write_guest_file(&manifest_file, &storage::encode_manifest(&manifest)) {
        cleanup_on_err(&written_files);
        return finish(e);
    }
    written_files.push(manifest_file);
    let prog = JetSnprog {
        cb_struct: size_of::<JetSnprog>() as u32,
        cunit_done: total_steps,
        cunit_total: total_steps,
    };
    let rc = invoke_status(
        pfn_status,
        JET_sesidNil,
        JET_snpBackup,
        JET_sntProgress,
        Some(&prog),
    );
    if rc < 0 {
        cleanup_on_err(&written_files);
        return finish(rc);
    }
    if is_backup_aborted(inst_id) {
        cleanup_on_err(&written_files);
        return finish(JET_errBackupAbortByServer);
    }

    if let Some((ref stage_dir, ref prev_dir)) = atomic_swap {
        if clean_target.exists() {
            if std::fs::rename(&clean_target, prev_dir).is_err() {
                let _ = std::fs::remove_dir_all(stage_dir);
                return finish(JET_errFileAccessDenied);
            }
            if std::fs::rename(stage_dir, &clean_target).is_err() {
                let _ = std::fs::rename(prev_dir, &clean_target);
                let _ = std::fs::remove_dir_all(stage_dir);
                return finish(JET_errFileAccessDenied);
            }
            let _ = std::fs::remove_dir_all(prev_dir);
        } else if std::fs::rename(stage_dir, &clean_target).is_err() {
            let _ = std::fs::remove_dir_all(stage_dir);
            return finish(JET_errMakeBackupDirectoryFail);
        }
    }
    finish(JET_errSuccess)
}

fn is_backup_aborted(inst_id: JET_INSTANCE) -> bool {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    st.instances
        .get(&inst_id)
        .is_none_or(|inst| inst.backup_abort)
}

pub unsafe extern "win64" fn JetBackupInstanceA(
    instance: JET_INSTANCE,
    sz_backup_path: LPCSTR,
    grbit: JET_GRBIT,
    pfn_status: usize,
) -> JET_ERR {
    backup_instance_inner(instance, sz_backup_path, grbit, pfn_status, false)
}

pub unsafe extern "win64" fn JetBackupInstanceW(
    instance: JET_INSTANCE,
    sz_backup_path: LPCWSTR,
    grbit: JET_GRBIT,
    pfn_status: usize,
) -> JET_ERR {
    backup_instance_inner(instance, sz_backup_path.cast(), grbit, pfn_status, true)
}

pub use self::JetBackupInstanceA as JetBackupInstance;

pub unsafe extern "win64" fn JetBackupA(
    sz_backup_path: LPCSTR,
    grbit: JET_GRBIT,
    pfn_status: usize,
) -> JET_ERR {
    backup_instance_inner(0, sz_backup_path, grbit, pfn_status, false)
}

pub unsafe extern "win64" fn JetBackupW(
    sz_backup_path: LPCWSTR,
    grbit: JET_GRBIT,
    pfn_status: usize,
) -> JET_ERR {
    backup_instance_inner(0, sz_backup_path.cast(), grbit, pfn_status, true)
}

pub use self::JetBackupA as JetBackup;

pub unsafe extern "win64" fn JetStopBackupInstance(instance: JET_INSTANCE) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let inst = st.instances.get_mut(&id).unwrap();
    if !inst.initialized {
        return JET_errNotInitialized;
    }
    if inst.backup_active || inst.ext_backup.is_some() {
        inst.backup_abort = true;
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetStopBackup() -> JET_ERR {
    JetStopBackupInstance(0)
}

// ---------------------------------------------------------------------------
// Directory Restore
// ---------------------------------------------------------------------------

unsafe fn restore_instance_inner(
    instance: JET_INSTANCE,
    allow_default_create: bool,
    sz_source: *const u8,
    sz_dest: *const u8,
    pfn_status: usize,
    wide: bool,
) -> i32 {
    if pfn_status != 0 && !callbacks::valid_callback(pfn_status) {
        return JET_errInvalidParameter;
    }
    let src_win = jet_try!(database::filename(sz_source, wide));
    let dest_win = jet_try!(read_opt_path(sz_dest, wide));
    let src_host = jet_try!(storage::resolve_guest_path(&src_win));
    if !src_host.is_dir() {
        return JET_errFileNotFound;
    }
    let dest_host = match dest_win.as_deref() {
        Some(d) => {
            let host = jet_try!(storage::resolve_guest_path(d));
            jet_try!(storage::ensure_backup_dir(&host, true));
            Some(host)
        }
        None => None,
    };

    let inst_id = {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let id = if let Some(existing) = st.resolve_instance(instance) {
            existing
        } else if allow_default_create && (instance == 0 || instance == JET_instanceNil) {
            st.alloc_instance("default".to_string(), "default".to_string())
        } else {
            return JET_errInvalidInstance;
        };
        if st.instances[&id].initialized {
            return JET_errAlreadyInitialized;
        }
        id
    };

    let manifest_raw = jet_try!(storage::read_guest_file(&src_host.join(MANIFEST_FILE)));
    let manifest = jet_try!(storage::decode_manifest(&manifest_raw));

    let rc = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntBegin, None);
    if rc < 0 {
        let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
        return rc;
    }

    let total = (manifest.databases.len() as u32).max(1);
    let mut validated: Vec<(String, Option<std::path::PathBuf>, Vec<u8>)> =
        Vec::with_capacity(manifest.databases.len());
    for (idx, (orig_path, rel_name)) in manifest.databases.iter().enumerate() {
        if !storage::is_safe_rel_filename(rel_name) {
            let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
            return JET_errInvalidBackup;
        }
        let raw = match storage::read_guest_file(&src_host.join(rel_name)) {
            Ok(b) => b,
            Err(e) => {
                let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
                return e;
            }
        };
        let target_win = match dest_win.as_deref() {
            Some(d) => storage::join_win_path(d, &storage::win_basename(orig_path)),
            None => orig_path.clone(),
        };
        let mut probe_id = 1usize;
        if let Err(e) = storage::decode_database(&raw, target_win.clone(), &mut probe_id) {
            let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
            return e;
        }
        let out_host = if let Some(ref dh) = dest_host {
            Some(dh.join(storage::win_basename(orig_path)))
        } else {
            crate::path::to_host(&target_win)
        };
        validated.push((target_win, out_host, raw));
        let prog = JetSnprog {
            cb_struct: size_of::<JetSnprog>() as u32,
            cunit_done: idx as u32 + 1,
            cunit_total: total,
        };
        let rc = invoke_status(
            pfn_status,
            JET_sesidNil,
            JET_snpRestore,
            JET_sntProgress,
            Some(&prog),
        );
        if rc < 0 {
            let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
            return rc;
        }
    }

    // Verify instance state before writing any files to the destination VFS.
    {
        let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(inst) = st.instances.get(&inst_id) else {
            drop(st);
            let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
            return JET_errInvalidInstance;
        };
        if inst.initialized {
            drop(st);
            let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
            return JET_errAlreadyInitialized;
        }
    }

    for (_, out_host, raw) in &validated {
        if let Some(ref host) = out_host {
            if let Err(e) = storage::write_guest_file(host, raw) {
                let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
                return e;
            }
        }
    }

    {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let mut next_id = st.next_tableid;
        let mut decoded = Vec::with_capacity(validated.len());
        for (target_win, _, raw) in validated {
            match storage::decode_database(&raw, target_win.clone(), &mut next_id) {
                Ok(db) => decoded.push((target_win.to_ascii_uppercase(), db)),
                Err(e) => {
                    drop(st);
                    let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
                    return e;
                }
            }
        }
        st.next_tableid = next_id;
        if let Some(inst) = st.instances.get_mut(&inst_id) {
            if inst.initialized {
                drop(st);
                let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
                return JET_errAlreadyInitialized;
            }
            inst.signature = manifest.signature;
            inst.log_gen_low = manifest.gen_low.max(1);
            inst.log_gen_high = manifest.gen_high.max(inst.log_gen_low);
            let catalog = Arc::make_mut(&mut inst.databases);
            for (k, db) in decoded {
                catalog.insert(k, db);
            }
        } else {
            drop(st);
            let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
            return JET_errInvalidInstance;
        }
    }

    let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntComplete, None);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetRestoreInstanceA(
    instance: JET_INSTANCE,
    sz: LPCSTR,
    sz_dest: LPCSTR,
    pfn: usize,
) -> JET_ERR {
    restore_instance_inner(instance, false, sz, sz_dest, pfn, false)
}

pub unsafe extern "win64" fn JetRestoreInstanceW(
    instance: JET_INSTANCE,
    sz: LPCWSTR,
    sz_dest: LPCWSTR,
    pfn: usize,
) -> JET_ERR {
    restore_instance_inner(instance, false, sz.cast(), sz_dest.cast(), pfn, true)
}

pub use self::JetRestoreInstanceA as JetRestoreInstance;

pub unsafe extern "win64" fn JetRestore2A(sz: LPCSTR, sz_dest: LPCSTR, pfn: usize) -> JET_ERR {
    restore_instance_inner(0, true, sz, sz_dest, pfn, false)
}

pub unsafe extern "win64" fn JetRestore2W(sz: LPCWSTR, sz_dest: LPCWSTR, pfn: usize) -> JET_ERR {
    restore_instance_inner(0, true, sz.cast(), sz_dest.cast(), pfn, true)
}

pub use self::JetRestore2A as JetRestore2;

pub unsafe extern "win64" fn JetRestoreA(sz_source: LPCSTR, pfn: usize) -> JET_ERR {
    restore_instance_inner(0, true, sz_source, std::ptr::null(), pfn, false)
}

pub unsafe extern "win64" fn JetRestoreW(sz_source: LPCWSTR, pfn: usize) -> JET_ERR {
    restore_instance_inner(0, true, sz_source.cast(), std::ptr::null(), pfn, true)
}

pub use self::JetRestoreA as JetRestore;

// ---------------------------------------------------------------------------
// External Streaming Backup & Log/Attach/File APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn JetBeginExternalBackupInstance(
    instance: JET_INSTANCE,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if grbit & !JET_bitBackupIncremental != 0 {
        return JET_errInvalidGrbit;
    }
    if grbit & JET_bitBackupIncremental != 0 {
        // Local ESE0 external backups have no physical JTX transaction logs.
        return JET_errFeatureNotAvailable;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let base_name = instance_base_name(&st.instances[&id], &st);
    let inst = st.instances.get_mut(&id).unwrap();
    if !inst.initialized {
        return JET_errNotInitialized;
    }
    if inst.frozen_by_snapshot.is_some() {
        return JET_errOSSnapshotNotAllowed;
    }
    if inst.backup_active || inst.ext_backup.is_some() {
        return JET_errBackupInProgress;
    }
    let mut db_files = Vec::new();
    let mut attached: Vec<&JetDatabase> =
        inst.databases.values().filter(|d| d.attached).collect();
    attached.sort_by(|a, b| a.path.to_ascii_uppercase().cmp(&b.path.to_ascii_uppercase()));
    for db in attached {
        db_files.push(SnapshotFile {
            path: db.path.clone(),
            page_size: db.space.page_size,
            data: storage::encode_database(db).into(),
        });
    }
    inst.backup_abort = false;
    inst.ext_backup = Some(ExternalBackup {
        base_name,
        db_files,
        open_files: BTreeMap::new(),
        surrogate: false,
        surrogate_gen_first: 0,
        surrogate_gen_last: 0,
    });
    JET_errSuccess
}

pub unsafe extern "win64" fn JetBeginExternalBackup(grbit: JET_GRBIT) -> JET_ERR {
    JetBeginExternalBackupInstance(0, grbit)
}

pub unsafe extern "win64" fn JetEndExternalBackupInstance2(
    instance: JET_INSTANCE,
    grbit: JET_GRBIT,
) -> JET_ERR {
    let valid_mask = JET_bitBackupEndNormal | JET_bitBackupEndAbort | JET_bitBackupTruncateDone;
    if grbit & !valid_mask != 0
        || (grbit & (JET_bitBackupEndNormal | JET_bitBackupEndAbort)
            == (JET_bitBackupEndNormal | JET_bitBackupEndAbort))
    {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let inst = st.instances.get_mut(&id).unwrap();
    if inst.ext_backup.is_none() {
        return JET_errNoBackup;
    }
    let aborted = inst.backup_abort && (grbit & JET_bitBackupEndAbort == 0);
    inst.ext_backup = None;
    inst.backup_abort = false;
    if aborted {
        JET_errBackupAbortByServer
    } else {
        JET_errSuccess
    }
}

pub unsafe extern "win64" fn JetEndExternalBackupInstance(instance: JET_INSTANCE) -> JET_ERR {
    JetEndExternalBackupInstance2(instance, JET_bitBackupEndNormal)
}

pub unsafe extern "win64" fn JetEndExternalBackup() -> JET_ERR {
    JetEndExternalBackupInstance2(0, JET_bitBackupEndNormal)
}

// ---------------------------------------------------------------------------
// Surrogate Backup (JetBeginSurrogateBackup / JetEndSurrogateBackup)
// Microsoft ESE jethdr.w, jetapi.cxx:18195-18263, backup.cxx:1547-1614
// ---------------------------------------------------------------------------

const JET_PARAM_CIRCULAR_LOG: u32 = 17;

pub unsafe extern "win64" fn JetBeginSurrogateBackup(
    instance: JET_INSTANCE,
    lgen_first: u32,
    lgen_last: u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if grbit & !JET_bitBackupIncremental != 0 {
        return JET_errInvalidGrbit;
    }
    if lgen_first > lgen_last {
        return JET_errInvalidParameter;
    }
    {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(id) = st.resolve_instance(instance) else {
            return JET_errInvalidInstance;
        };
        let circular = st.instances[&id]
            .params_num
            .get(&JET_PARAM_CIRCULAR_LOG)
            .or_else(|| st.global_params_num.get(&JET_PARAM_CIRCULAR_LOG))
            .copied()
            .unwrap_or(0)
            != 0;
        let base_name = instance_base_name(&st.instances[&id], &st);
        let inst = st.instances.get_mut(&id).unwrap();
        if !inst.initialized {
            return JET_errNotInitialized;
        }
        if circular {
            return JET_errInvalidBackup;
        }
        if lgen_last > inst.log_gen_high {
            return JET_errInvalidParameter;
        }
        if inst.frozen_by_snapshot.is_some() {
            return JET_errOSSnapshotNotAllowed;
        }
        if inst.backup_active || inst.ext_backup.is_some() {
            return JET_errBackupInProgress;
        }
        inst.backup_abort = false;
        inst.ext_backup = Some(ExternalBackup {
            base_name,
            db_files: Vec::new(),
            open_files: BTreeMap::new(),
            surrogate: true,
            surrogate_gen_first: lgen_first,
            surrogate_gen_last: lgen_last,
        });
    }
    tracing::emit(tracing::JET_TRACETAG_BACKUP, None, "JetBeginSurrogateBackup");
    JET_errSuccess
}

pub unsafe extern "win64" fn JetEndSurrogateBackup(
    instance: JET_INSTANCE,
    grbit: JET_GRBIT,
) -> JET_ERR {
    let valid_mask = JET_bitBackupEndNormal | JET_bitBackupEndAbort | JET_bitBackupTruncateDone;
    if grbit & !valid_mask != 0 {
        return JET_errInvalidGrbit;
    }
    let normal = (grbit & JET_bitBackupEndNormal) != 0;
    let abort = (grbit & JET_bitBackupEndAbort) != 0;
    if normal == abort {
        return JET_errInvalidParameter;
    }
    let rc = {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(id) = st.resolve_instance(instance) else {
            return JET_errInvalidInstance;
        };
        let inst = st.instances.get_mut(&id).unwrap();
        let Some(ext) = inst.ext_backup.as_ref() else {
            return JET_errNoBackup;
        };
        if !ext.surrogate {
            return JET_errNoBackup;
        }
        let ext = inst.ext_backup.take().unwrap();
        let server_aborted = inst.backup_abort;
        inst.backup_abort = false;
        if normal {
            if server_aborted {
                JET_errBackupAbortByServer
            } else {
                let target_low = ext.surrogate_gen_last.min(inst.log_gen_high);
                if target_low >= ext.surrogate_gen_first {
                    inst.log_gen_low = inst.log_gen_low.max(target_low);
                }
                JET_errSuccess
            }
        } else {
            JET_errSuccess
        }
    };
    if rc == JET_errSuccess {
        tracing::emit(tracing::JET_TRACETAG_BACKUP, None, "JetEndSurrogateBackup");
    }
    rc
}

unsafe fn attach_info_inner(
    instance: JET_INSTANCE,
    szz: *mut c_void,
    cb_max: u32,
    pcb_actual: *mut u32,
    wide: bool,
) -> i32 {
    let items: Vec<String> = {
        let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(id) = st.resolve_instance(instance) else {
            return JET_errInvalidInstance;
        };
        let Some(ext) = st.instances[&id].ext_backup.as_ref() else {
            return JET_errNoBackup;
        };
        ext.db_files.iter().map(|file| file.path.clone()).collect()
    };
    write_szz_out(szz, cb_max, pcb_actual, &items, wide)
}

pub unsafe extern "win64" fn JetGetAttachInfoInstanceA(
    instance: JET_INSTANCE,
    szz: LPSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    attach_info_inner(instance, szz.cast(), cb_max, pcb_actual, false)
}

pub unsafe extern "win64" fn JetGetAttachInfoInstanceW(
    instance: JET_INSTANCE,
    szz: LPWSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    attach_info_inner(instance, szz.cast(), cb_max, pcb_actual, true)
}

pub use self::JetGetAttachInfoInstanceA as JetGetAttachInfoInstance;

pub unsafe extern "win64" fn JetGetAttachInfoA(
    szz: LPSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    attach_info_inner(0, szz.cast(), cb_max, pcb_actual, false)
}

pub unsafe extern "win64" fn JetGetAttachInfoW(
    szz: LPWSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    attach_info_inner(0, szz.cast(), cb_max, pcb_actual, true)
}

pub use self::JetGetAttachInfoA as JetGetAttachInfo;

unsafe fn log_info_inner(
    instance: JET_INSTANCE,
    szz: *mut c_void,
    cb_max: u32,
    pcb_actual: *mut u32,
    plog_info: *mut c_void,
    wide: bool,
) -> i32 {
    if !plog_info.is_null() {
        let needed = if wide {
            size_of::<JetLogInfoW>()
        } else {
            size_of::<JetLogInfoA>()
        };
        if !valid_bytes(plog_info, needed, true) {
            return JET_errInvalidParameter;
        }
    }
    let base_name = {
        let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(id) = st.resolve_instance(instance) else {
            return JET_errInvalidInstance;
        };
        let Some(ext) = st.instances[&id].ext_backup.as_ref() else {
            return JET_errNoBackup;
        };
        ext.base_name
    };
    // Self-contained ESE0 snapshots have no physical JTX transaction log files.
    let rc = write_szz_out(szz, cb_max, pcb_actual, &[], wide);
    if rc != JET_errSuccess {
        return rc;
    }
    if !plog_info.is_null() {
        if wide {
            let mut sz = [0u16; 4];
            for i in 0..3 {
                sz[i] = base_name[i] as u16;
            }
            plog_info.cast::<JetLogInfoW>().write_unaligned(JetLogInfoW {
                cb_size: size_of::<JetLogInfoW>() as u32,
                ul_gen_low: 0,
                ul_gen_high: 0,
                sz_base_name: sz,
            });
        } else {
            let sz = [base_name[0], base_name[1], base_name[2], 0];
            plog_info.cast::<JetLogInfoA>().write_unaligned(JetLogInfoA {
                cb_size: size_of::<JetLogInfoA>() as u32,
                ul_gen_low: 0,
                ul_gen_high: 0,
                sz_base_name: sz,
            });
        }
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGetLogInfoInstance2A(
    instance: JET_INSTANCE,
    szz: LPSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
    plog_info: *mut c_void,
) -> JET_ERR {
    log_info_inner(instance, szz.cast(), cb_max, pcb_actual, plog_info, false)
}

pub unsafe extern "win64" fn JetGetLogInfoInstance2W(
    instance: JET_INSTANCE,
    szz: LPWSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
    plog_info: *mut c_void,
) -> JET_ERR {
    log_info_inner(instance, szz.cast(), cb_max, pcb_actual, plog_info, true)
}

pub use self::JetGetLogInfoInstance2A as JetGetLogInfoInstance2;

pub unsafe extern "win64" fn JetGetLogInfoInstanceA(
    instance: JET_INSTANCE,
    szz: LPSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    log_info_inner(instance, szz.cast(), cb_max, pcb_actual, std::ptr::null_mut(), false)
}

pub unsafe extern "win64" fn JetGetLogInfoInstanceW(
    instance: JET_INSTANCE,
    szz: LPWSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    log_info_inner(instance, szz.cast(), cb_max, pcb_actual, std::ptr::null_mut(), true)
}

pub use self::JetGetLogInfoInstanceA as JetGetLogInfoInstance;

pub unsafe extern "win64" fn JetGetLogInfoA(
    szz: LPSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    log_info_inner(0, szz.cast(), cb_max, pcb_actual, std::ptr::null_mut(), false)
}

pub unsafe extern "win64" fn JetGetLogInfoW(
    szz: LPWSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    log_info_inner(0, szz.cast(), cb_max, pcb_actual, std::ptr::null_mut(), true)
}

pub use self::JetGetLogInfoA as JetGetLogInfo;

unsafe fn truncate_log_info_inner(
    instance: JET_INSTANCE,
    szz: *mut c_void,
    cb_max: u32,
    pcb_actual: *mut u32,
    wide: bool,
) -> i32 {
    {
        let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(id) = st.resolve_instance(instance) else {
            return JET_errInvalidInstance;
        };
        if st.instances[&id].ext_backup.is_none() {
            return JET_errNoBackup;
        }
    }
    // No physical JTX transaction log files exist to truncate.
    write_szz_out(szz, cb_max, pcb_actual, &[], wide)
}

pub unsafe extern "win64" fn JetGetTruncateLogInfoInstanceA(
    instance: JET_INSTANCE,
    szz: LPSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    truncate_log_info_inner(instance, szz.cast(), cb_max, pcb_actual, false)
}

pub unsafe extern "win64" fn JetGetTruncateLogInfoInstanceW(
    instance: JET_INSTANCE,
    szz: LPWSTR,
    cb_max: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    truncate_log_info_inner(instance, szz.cast(), cb_max, pcb_actual, true)
}

pub use self::JetGetTruncateLogInfoInstanceA as JetGetTruncateLogInfoInstance;

pub unsafe extern "win64" fn JetTruncateLogInstance(instance: JET_INSTANCE) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let inst = st.instances.get_mut(&id).unwrap();
    if inst.ext_backup.is_none() {
        return JET_errNoBackup;
    }
    inst.log_gen_low = inst.log_gen_high;
    JET_errSuccess
}

pub unsafe extern "win64" fn JetTruncateLog() -> JET_ERR {
    JetTruncateLogInstance(0)
}

unsafe fn open_file_inner(
    instance: JET_INSTANCE,
    sz_file_name: *const u8,
    phf_file: *mut usize,
    pul_file_size_low: *mut u32,
    pul_file_size_high: *mut u32,
    wide: bool,
    offset: u64,
) -> i32 {
    if !valid_array(phf_file, 1, true)
        || (!pul_file_size_low.is_null() && !valid_array(pul_file_size_low, 1, true))
        || (!pul_file_size_high.is_null() && !valid_array(pul_file_size_high, 1, true))
    {
        return JET_errInvalidParameter;
    }
    let path = jet_try!(database::filename(sz_file_name, wide));
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let data = {
        let Some(ext) = st.instances[&id].ext_backup.as_ref() else {
            return JET_errNoBackup;
        };
        ext.db_files.iter().find(|file| file.path.eq_ignore_ascii_case(&path))
    };
    let Some(file) = data else {
        return JET_errFileNotFound;
    };
    // ESE backup.cxx, ErrBKOpenFile: a resumed read starts on a page
    // boundary after the two header pages and the first database page.
    let page = u64::from(file.page_size);
    if offset != 0 && (offset < 3 * page || offset % page != 0 || offset > file.data.len() as u64) {
        return JET_errInvalidParameter;
    }
    let data = file.data.clone();
    let len = data.len() as u64;
    let hf = st.next_file_handle;
    st.next_file_handle = hf.wrapping_add(1).max(1);
    st.instances
        .get_mut(&id)
        .unwrap()
        .ext_backup
        .as_mut()
        .unwrap()
        .open_files
        .insert(hf, OpenBackupFile { data, offset: offset as usize });
    phf_file.write_unaligned(hf);
    if !pul_file_size_low.is_null() {
        pul_file_size_low.write_unaligned(len as u32);
    }
    if !pul_file_size_high.is_null() {
        pul_file_size_high.write_unaligned((len >> 32) as u32);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetOpenFileInstanceA(
    instance: JET_INSTANCE,
    sz_file_name: LPCSTR,
    phf_file: *mut usize,
    pul_file_size_low: *mut u32,
    pul_file_size_high: *mut u32,
) -> JET_ERR {
    open_file_inner(
        instance,
        sz_file_name,
        phf_file,
        pul_file_size_low,
        pul_file_size_high,
        false,
        0,
    )
}

pub unsafe extern "win64" fn JetOpenFileInstanceW(
    instance: JET_INSTANCE,
    sz_file_name: LPCWSTR,
    phf_file: *mut usize,
    pul_file_size_low: *mut u32,
    pul_file_size_high: *mut u32,
) -> JET_ERR {
    open_file_inner(
        instance,
        sz_file_name.cast(),
        phf_file,
        pul_file_size_low,
        pul_file_size_high,
        true,
        0,
    )
}

pub use self::JetOpenFileInstanceA as JetOpenFileInstance;

// Microsoft Extensible-Storage-Engine, jethdr.w and jetapi.cxx:
// section index is ignored, requests for multiple sections return JET_wrnNyi.
const JET_wrnNyi: JET_ERR = -1;

pub unsafe extern "win64" fn JetOpenFileSectionInstanceA(
    instance: JET_INSTANCE, name: LPCSTR, handle: *mut usize, _index: i32,
    sections: i32, offset: u64, low: *mut u32, high: *mut i32,
) -> JET_ERR {
    if sections > 1 {
        return JET_wrnNyi;
    }
    open_file_inner(instance, name, handle, low, high.cast(), false, offset)
}

pub unsafe extern "win64" fn JetOpenFileSectionInstanceW(
    instance: JET_INSTANCE, name: LPCWSTR, handle: *mut usize, _index: i32,
    sections: i32, offset: u64, low: *mut u32, high: *mut i32,
) -> JET_ERR {
    if sections > 1 {
        return JET_wrnNyi;
    }
    open_file_inner(instance, name.cast(), handle, low, high.cast(), true, offset)
}

pub use self::JetOpenFileSectionInstanceA as JetOpenFileSectionInstance;

pub unsafe extern "win64" fn JetOpenFileA(
    sz_file_name: LPCSTR,
    phf_file: *mut usize,
    pul_file_size_low: *mut u32,
    pul_file_size_high: *mut u32,
) -> JET_ERR {
    open_file_inner(
        0,
        sz_file_name,
        phf_file,
        pul_file_size_low,
        pul_file_size_high,
        false,
        0,
    )
}

pub unsafe extern "win64" fn JetOpenFileW(
    sz_file_name: LPCWSTR,
    phf_file: *mut usize,
    pul_file_size_low: *mut u32,
    pul_file_size_high: *mut u32,
) -> JET_ERR {
    open_file_inner(
        0,
        sz_file_name.cast(),
        phf_file,
        pul_file_size_low,
        pul_file_size_high,
        true,
        0,
    )
}

pub use self::JetOpenFileA as JetOpenFile;

pub unsafe extern "win64" fn JetReadFileInstance(
    instance: JET_INSTANCE,
    hf_file: usize,
    pv: *mut c_void,
    cb: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    if !valid_array(pcb_actual, 1, true) || !valid_bytes(pv, cb as usize, true) {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let inst = st.instances.get_mut(&id).unwrap();
    if inst.backup_abort {
        return JET_errBackupAbortByServer;
    }
    let Some(ext) = inst.ext_backup.as_mut() else {
        return JET_errNoBackup;
    };
    let Some(file) = ext.open_files.get_mut(&hf_file) else {
        return JET_errInvalidParameter;
    };
    let remaining = file.data.len().saturating_sub(file.offset);
    let to_copy = remaining.min(cb as usize);
    if to_copy > 0 {
        std::ptr::copy_nonoverlapping(file.data.as_ptr().add(file.offset), pv.cast::<u8>(), to_copy);
        file.offset += to_copy;
        maintenance::record_read(1);
    }
    pcb_actual.write_unaligned(to_copy as u32);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetReadFile(
    hf_file: usize,
    pv: *mut c_void,
    cb: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    JetReadFileInstance(0, hf_file, pv, cb, pcb_actual)
}

pub unsafe extern "win64" fn JetCloseFileInstance(
    instance: JET_INSTANCE,
    hf_file: usize,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let Some(ext) = st.instances.get_mut(&id).unwrap().ext_backup.as_mut() else {
        return JET_errNoBackup;
    };
    if ext.open_files.remove(&hf_file).is_none() {
        return JET_errInvalidParameter;
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetCloseFile(hf_file: usize) -> JET_ERR {
    JetCloseFileInstance(0, hf_file)
}

// ---------------------------------------------------------------------------
// External Restore
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
unsafe fn external_restore_inner(
    sz_checkpoint_path: *const u8,
    sz_log_path: *const u8,
    rgrstmap: *const c_void,
    crstfilemap: i32,
    sz_backup_log_path: *const u8,
    gen_low: i32,
    gen_high: i32,
    plog_info: *mut c_void,
    sz_target_instance: *const u8,
    sz_target_log_path: *const u8,
    sz_target_ckpt_path: *const u8,
    pfn_status: usize,
    wide: bool,
) -> i32 {
    if crstfilemap < 0
        || (crstfilemap > 0 && !valid_array(rgrstmap.cast::<JetRstMap>(), crstfilemap as usize, false))
    {
        return JET_errInvalidParameter;
    }
    if pfn_status != 0 && !callbacks::valid_callback(pfn_status) {
        return JET_errInvalidParameter;
    }
    let ckpt = jet_try!(read_opt_path(sz_checkpoint_path, wide));
    let log = jet_try!(read_opt_path(sz_log_path, wide));
    let bak_log = jet_try!(read_opt_path(sz_backup_log_path, wide));
    let target_name = jet_try!(read_opt_path(sz_target_instance, wide));
    let target_log = jet_try!(read_opt_path(sz_target_log_path, wide));
    let target_ckpt = jet_try!(read_opt_path(sz_target_ckpt_path, wide));

    let has_log_range = if !plog_info.is_null() {
        let min_cb = if wide {
            size_of::<JetLogInfoW>() as u32
        } else {
            size_of::<JetLogInfoA>() as u32
        };
        if !valid_bytes(plog_info, min_cb as usize, false) {
            return JET_errInvalidParameter;
        }
        let (cb_size, lo, hi) = if wide {
            let info = plog_info.cast::<JetLogInfoW>().read_unaligned();
            (info.cb_size, info.ul_gen_low, info.ul_gen_high)
        } else {
            let info = plog_info.cast::<JetLogInfoA>().read_unaligned();
            (info.cb_size, info.ul_gen_low, info.ul_gen_high)
        };
        if cb_size < min_cb || lo > hi {
            return JET_errInvalidParameter;
        }
        lo != 0 || hi != 0
    } else {
        if gen_low < 0 || gen_high < gen_low {
            return JET_errInvalidParameter;
        }
        gen_low != 0 || gen_high != 0
    };

    // Reject log/checkpoint replay requests rather than succeeding silently
    // without replaying transaction logs.
    if ckpt.is_some()
        || log.is_some()
        || bak_log.is_some()
        || target_log.is_some()
        || target_ckpt.is_some()
        || has_log_range
        || crstfilemap == 0
    {
        return JET_errFeatureNotAvailable;
    }

    let mut pairs: Vec<(String, String)> = Vec::with_capacity(crstfilemap as usize);
    for i in 0..(crstfilemap as usize) {
        let entry = rgrstmap.cast::<JetRstMap>().add(i).read_unaligned();
        let old_p = jet_try!(database::filename(entry.sz_database_name as *const u8, wide));
        let new_p = jet_try!(database::filename(entry.sz_new_database_name as *const u8, wide));
        pairs.push((old_p, new_p));
    }

    // Reject restoring onto an already-initialized target instance.
    {
        let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let target_inst = if let Some(ref name) = target_name {
            st.instances
                .iter()
                .find(|(_, i)| i.name.eq_ignore_ascii_case(name))
                .map(|(&id, _)| id)
        } else {
            st.default_instance
        };
        if let Some(id) = target_inst {
            if st.instances[&id].initialized {
                return JET_errAlreadyInitialized;
            }
        }
    }

    let rc = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntBegin, None);
    if rc < 0 {
        let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
        return rc;
    }

    let total = (pairs.len() as u32).max(1);
    let mut validated: Vec<(String, Option<std::path::PathBuf>, Vec<u8>)> =
        Vec::with_capacity(pairs.len());
    for (idx, (old_p, new_p)) in pairs.iter().enumerate() {
        let new_host = match storage::resolve_guest_path(new_p) {
            Ok(h) => h,
            Err(e) => {
                let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
                return e;
            }
        };
        let (raw, copy_to) = if new_host.is_file() {
            match storage::read_guest_file(&new_host) {
                Ok(b) => (b, None),
                Err(e) => {
                    let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
                    return e;
                }
            }
        } else if let Ok(old_host) = storage::resolve_guest_path(old_p) {
            match storage::read_guest_file(&old_host) {
                Ok(b) => (b, Some(new_host)),
                Err(e) => {
                    let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
                    return e;
                }
            }
        } else {
            let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
            return JET_errFileNotFound;
        };
        let mut probe_id = 1usize;
        if let Err(e) = storage::decode_database(&raw, new_p.clone(), &mut probe_id) {
            let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
            return e;
        }
        validated.push((new_p.clone(), copy_to, raw));
        let prog = JetSnprog {
            cb_struct: size_of::<JetSnprog>() as u32,
            cunit_done: idx as u32 + 1,
            cunit_total: total,
        };
        let rc = invoke_status(
            pfn_status,
            JET_sesidNil,
            JET_snpRestore,
            JET_sntProgress,
            Some(&prog),
        );
        if rc < 0 {
            let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
            return rc;
        }
    }

    for (_, copy_to, raw) in &validated {
        if let Some(ref dest) = copy_to {
            if let Err(e) = storage::write_guest_file(dest, raw) {
                let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
                return e;
            }
        }
    }

    {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let mut next_id = st.next_tableid;
        let mut decoded = Vec::with_capacity(validated.len());
        for (target_win, _, raw) in validated {
            match storage::decode_database(&raw, target_win.clone(), &mut next_id) {
                Ok(db) => decoded.push((target_win.to_ascii_uppercase(), db)),
                Err(e) => {
                    drop(st);
                    let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
                    return e;
                }
            }
        }
        st.next_tableid = next_id;
        let target_inst = if let Some(ref name) = target_name {
            st.instances
                .iter()
                .find(|(_, i)| i.name.eq_ignore_ascii_case(name))
                .map(|(&id, _)| id)
        } else {
            st.default_instance
        };
        if let Some(id) = target_inst {
            if let Some(inst) = st.instances.get_mut(&id) {
                if inst.initialized {
                    drop(st);
                    let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntFail, None);
                    return JET_errAlreadyInitialized;
                }
                let catalog = Arc::make_mut(&mut inst.databases);
                for (k, db) in decoded {
                    catalog.insert(k, db);
                }
            }
        }
    }

    let _ = invoke_status(pfn_status, JET_sesidNil, JET_snpRestore, JET_sntComplete, None);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetExternalRestoreA(
    sz_checkpoint_file_path: LPCSTR,
    sz_log_path: LPCSTR,
    rgrstmap: *const c_void,
    crstfilemap: i32,
    sz_backup_log_path: LPCSTR,
    gen_low: i32,
    gen_high: i32,
    pfn: usize,
) -> JET_ERR {
    external_restore_inner(
        sz_checkpoint_file_path,
        sz_log_path,
        rgrstmap,
        crstfilemap,
        sz_backup_log_path,
        gen_low,
        gen_high,
        std::ptr::null_mut(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        pfn,
        false,
    )
}

pub unsafe extern "win64" fn JetExternalRestoreW(
    sz_checkpoint_file_path: LPCWSTR,
    sz_log_path: LPCWSTR,
    rgrstmap: *const c_void,
    crstfilemap: i32,
    sz_backup_log_path: LPCWSTR,
    gen_low: i32,
    gen_high: i32,
    pfn: usize,
) -> JET_ERR {
    external_restore_inner(
        sz_checkpoint_file_path.cast(),
        sz_log_path.cast(),
        rgrstmap,
        crstfilemap,
        sz_backup_log_path.cast(),
        gen_low,
        gen_high,
        std::ptr::null_mut(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        pfn,
        true,
    )
}

pub use self::JetExternalRestoreA as JetExternalRestore;

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn JetExternalRestore2A(
    sz_checkpoint_file_path: LPCSTR,
    sz_log_path: LPCSTR,
    rgrstmap: *const c_void,
    crstfilemap: i32,
    sz_backup_log_path: LPCSTR,
    plog_info: *mut c_void,
    sz_target_instance_name: LPCSTR,
    sz_target_instance_log_path: LPCSTR,
    sz_target_instance_checkpoint_path: LPCSTR,
    pfn: usize,
) -> JET_ERR {
    external_restore_inner(
        sz_checkpoint_file_path,
        sz_log_path,
        rgrstmap,
        crstfilemap,
        sz_backup_log_path,
        0,
        0,
        plog_info,
        sz_target_instance_name,
        sz_target_instance_log_path,
        sz_target_instance_checkpoint_path,
        pfn,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn JetExternalRestore2W(
    sz_checkpoint_file_path: LPCWSTR,
    sz_log_path: LPCWSTR,
    rgrstmap: *const c_void,
    crstfilemap: i32,
    sz_backup_log_path: LPCWSTR,
    plog_info: *mut c_void,
    sz_target_instance_name: LPCWSTR,
    sz_target_instance_log_path: LPCWSTR,
    sz_target_instance_checkpoint_path: LPCWSTR,
    pfn: usize,
) -> JET_ERR {
    external_restore_inner(
        sz_checkpoint_file_path.cast(),
        sz_log_path.cast(),
        rgrstmap,
        crstfilemap,
        sz_backup_log_path.cast(),
        0,
        0,
        plog_info,
        sz_target_instance_name.cast(),
        sz_target_instance_log_path.cast(),
        sz_target_instance_checkpoint_path.cast(),
        pfn,
        true,
    )
}

pub use self::JetExternalRestore2A as JetExternalRestore2;
