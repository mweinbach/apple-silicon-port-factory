//! ESE database compaction, online defragmentation, statistics computation,
//! cursor conflict checks, instance log signatures, and thread statistics.

use super::backup::{invoke_status, JetSnprog};
use super::*;
use std::cell::Cell;

const JET_errDatabaseInUse: i32 = -1202;
const JET_errOSSnapshotNotAllowed: i32 = -2403;
const JET_wrnDefragAlreadyRunning: i32 = 2000;
const JET_wrnDefragNotRunning: i32 = 2001;
const JET_wrnDatabaseScanAlreadyRunning: i32 = 2002;
const JET_wrnDatabaseScanNotRunning: i32 = 2003;

const JET_bitDatabaseScanBatchStart: u32 = 0x10;
const JET_bitDatabaseScanBatchStop: u32 = 0x20;
const JET_bitDatabaseScanZeroPages: u32 = 0x40;
const JET_bitDatabaseScanBatchStartContinuous: u32 = 0x80;
const JET_cbtypScanCompleted: u32 = 0x8000;

const JET_snpCompact: u32 = 4;
const JET_sntProgress: u32 = 0;
const JET_sntFail: u32 = 3;
const JET_sntBegin: u32 = 5;
const JET_sntComplete: u32 = 6;

const JET_bitCompactStats: u32 = 0x20;
const JET_bitCompactRepair: u32 = 0x40;

const JET_bitDefragmentBatchStart: u32 = 0x1;
const JET_bitDefragmentBatchStop: u32 = 0x2;
const JET_bitDefragmentAvailSpaceTreesOnly: u32 = 0x40;
const JET_bitDefragmentNoPartialMerges: u32 = 0x80;
const JET_bitDefragmentBTree: u32 = 0x100;
const JET_cbtypOnlineDefragCompleted: u32 = 0x100;

const JET_InstanceMiscInfoLogSignature: u32 = 0;

// ---------------------------------------------------------------------------
// Thread-local statistics (JET_THREADSTATS / JET_THREADSTATS2)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct JetThreadStats {
    cb_struct: u32,
    c_page_referenced: u32,
    c_page_read: u32,
    c_page_preread: u32,
    c_page_dirtied: u32,
    c_page_redirtied: u32,
    c_log_record: u32,
    cb_log_record: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct JetThreadStats2 {
    cb_struct: u32,
    c_page_referenced: u32,
    c_page_read: u32,
    c_page_preread: u32,
    c_page_dirtied: u32,
    c_page_redirtied: u32,
    c_log_record: u32,
    cb_log_record: u32,
    cusec_page_cache_miss: u64,
    c_page_cache_miss: u32,
    _pad: u32,
}

#[derive(Clone, Copy)]
struct ThreadCounters {
    referenced: u32,
    read: u32,
    preread: u32,
    dirtied: u32,
    redirtied: u32,
    log_records: u32,
    log_bytes: u32,
}

impl ThreadCounters {
    const fn zero() -> Self {
        Self {
            referenced: 0,
            read: 0,
            preread: 0,
            dirtied: 0,
            redirtied: 0,
            log_records: 0,
            log_bytes: 0,
        }
    }
}

const _: () = {
    assert!(size_of::<JetThreadStats>() == 32);
    assert!(size_of::<JetThreadStats2>() == 48);
};

thread_local! {
    static THREAD_STATS: Cell<ThreadCounters> = const { Cell::new(ThreadCounters::zero()) };
}

pub(super) fn record_read(pages: u32) {
    THREAD_STATS.with(|cell| {
        let mut s = cell.get();
        s.referenced = s.referenced.saturating_add(pages);
        s.read = s.read.saturating_add(pages);
        cell.set(s);
    });
}

pub(super) fn record_dirty(pages: u32) {
    THREAD_STATS.with(|cell| {
        let mut s = cell.get();
        s.referenced = s.referenced.saturating_add(pages);
        if s.dirtied > 0 {
            s.redirtied = s.redirtied.saturating_add(pages);
        }
        s.dirtied = s.dirtied.saturating_add(pages);
        cell.set(s);
    });
}

pub(super) fn record_log(records: u32, bytes: u32) {
    THREAD_STATS.with(|cell| {
        let mut s = cell.get();
        s.log_records = s.log_records.saturating_add(records);
        s.log_bytes = s.log_bytes.saturating_add(bytes);
        cell.set(s);
    });
}

pub(super) fn make_instance_signature(seed: u32) -> [u8; 28] {
    let mut sig = [0u8; 28];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let mix = (seed as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (now.as_nanos() as u64)
        ^ ((std::process::id() as u64) << 17);
    let random = ((mix ^ (mix >> 32)) as u32).max(1);
    sig[0..4].copy_from_slice(&random.to_le_bytes());

    let secs = now.as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&secs, &mut tm);
    }
    sig[4] = tm.tm_sec.clamp(0, 59) as u8;
    sig[5] = tm.tm_min.clamp(0, 59) as u8;
    sig[6] = tm.tm_hour.clamp(0, 23) as u8;
    sig[7] = tm.tm_mday.clamp(1, 31) as u8;
    sig[8] = (tm.tm_mon + 1).clamp(1, 12) as u8;
    sig[9] = tm.tm_year.clamp(0, 255) as u8;
    sig[10] = 0;
    sig[11] = 0;

    let host = crate::config::app_config().computer_name;
    let bytes = host.as_bytes();
    let copy_len = bytes.len().min(15);
    sig[12..12 + copy_len].copy_from_slice(&bytes[..copy_len]);
    sig[12 + copy_len] = 0;
    sig
}

pub unsafe extern "win64" fn JetGetThreadStats(pv_result: *mut c_void, cb_max: u32) -> JET_ERR {
    if pv_result.is_null() {
        return JET_errInvalidParameter;
    }
    if cb_max as usize != size_of::<JetThreadStats>()
        && cb_max as usize != size_of::<JetThreadStats2>()
    {
        return JET_errInvalidBufferSize;
    }
    if !valid_bytes(pv_result, cb_max as usize, true) {
        return JET_errInvalidParameter;
    }
    let s = THREAD_STATS.with(Cell::get);
    if cb_max as usize == size_of::<JetThreadStats2>() {
        pv_result.cast::<JetThreadStats2>().write_unaligned(JetThreadStats2 {
            cb_struct: size_of::<JetThreadStats2>() as u32,
            c_page_referenced: s.referenced,
            c_page_read: s.read,
            c_page_preread: s.preread,
            c_page_dirtied: s.dirtied,
            c_page_redirtied: s.redirtied,
            c_log_record: s.log_records,
            cb_log_record: s.log_bytes,
            cusec_page_cache_miss: 0,
            c_page_cache_miss: 0,
            _pad: 0,
        });
    } else {
        pv_result.cast::<JetThreadStats>().write_unaligned(JetThreadStats {
            cb_struct: size_of::<JetThreadStats>() as u32,
            c_page_referenced: s.referenced,
            c_page_read: s.read,
            c_page_preread: s.preread,
            c_page_dirtied: s.dirtied,
            c_page_redirtied: s.redirtied,
            c_log_record: s.log_records,
            cb_log_record: s.log_bytes,
        });
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGetInstanceMiscInfo(
    instance: JET_INSTANCE,
    pv_result: *mut c_void,
    cb_max: u32,
    info_level: u32,
) -> JET_ERR {
    if info_level != JET_InstanceMiscInfoLogSignature {
        return JET_errInvalidParameter;
    }
    if pv_result.is_null() {
        return JET_errInvalidParameter;
    }
    if cb_max != 28 {
        return JET_errInvalidBufferSize;
    }
    if !valid_bytes(pv_result, 28, true) {
        return JET_errInvalidParameter;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = st.resolve_instance(instance) else {
        return JET_errInvalidInstance;
    };
    let inst = &st.instances[&id];
    if !inst.initialized {
        return JET_errNotInitialized;
    }
    let sig = inst.signature;
    drop(st);
    std::ptr::copy_nonoverlapping(sig.as_ptr(), pv_result.cast::<u8>(), 28);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGetCursorInfo(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    pv_result: *mut c_void,
    cb_max: u32,
    info_level: u32,
) -> JET_ERR {
    if info_level != 0 {
        return JET_errInvalidParameter;
    }
    if !pv_result.is_null() && cb_max > 0 && !valid_bytes(pv_result, cb_max as usize, true) {
        return JET_errInvalidParameter;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let cursor = jet_try!(st.cursor(sesid, tableid));
    let pos = jet_try!(cursor.pos.ok_or(JET_errNoCurrentRecord));
    let table = jet_try!(st.table(sesid, tableid));
    if !table.records.contains_key(&pos) {
        return JET_errNoCurrentRecord;
    }
    jet_try!(st.check_lock(sesid, tableid, pos, 2));
    jet_try!(st.write_conflict(sesid));
    JET_errSuccess
}

pub unsafe extern "win64" fn JetComputeStats(sesid: JET_SESID, tableid: JET_TABLEID) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let cursor = jet_try!(st.cursor(sesid, tableid));
    if cursor.read_only {
        return JET_errPermissionDenied;
    }
    let dbid = cursor.dbid;
    jet_try!(st.writable(sesid));
    let page_size = if dbid == 0 {
        4096u64
    } else {
        jet_try!(st.database(sesid, dbid)).space.page_size.max(1) as u64
    };
    let table = jet_try!(st.table(sesid, tableid));
    let table_payload: u64 = table
        .records
        .values()
        .flat_map(|row| row.values())
        .flatten()
        .map(|v| v.len() as u64)
        .sum();
    let table_pages = if table.records.is_empty() {
        0
    } else {
        (table_payload.div_ceil(page_size) as u32).max(1)
    };
    let index_count = table.indexes.len().max(1) as u32;
    let mut pages_touched = table_pages.max(1);
    let mut idx_stats = Vec::with_capacity(table.indexes.len());
    for idx in &table.indexes {
        let entries = jet_try!(table.scan(idx.secondary()));
        let idx_bytes: u64 = entries
            .iter()
            .map(|e| (e.key.len() + e.bookmark.len()) as u64)
            .sum();
        let idx_pages = if entries.is_empty() {
            0
        } else {
            (idx_bytes.div_ceil(page_size) as u32).max(1)
        };
        pages_touched = pages_touched.saturating_add((entries.len() as u32).max(1));
        idx_stats.push((idx.id, idx_pages));
    }
    let table_mut = jet_try!(st.table_mut(sesid, tableid));
    table_mut.stats_pages = table_pages;
    for (idx_id, idx_pages) in idx_stats {
        if let Some(idx) = table_mut.indexes.iter_mut().find(|i| i.id == idx_id) {
            idx.stats_pages = idx_pages;
        }
    }
    table_mut.changed();
    drop(st);
    record_read(pages_touched.max(index_count));
    record_dirty(index_count);
    JET_errSuccess
}

// ---------------------------------------------------------------------------
// Offline Compaction (JetCompact*)
// ---------------------------------------------------------------------------

unsafe fn compact_inner(
    sesid: JET_SESID,
    sz_src: *const u8,
    sz_dest: *const u8,
    pfn_status: usize,
    pconvert: *const c_void,
    grbit: JET_GRBIT,
    wide: bool,
) -> i32 {
    if grbit & !(JET_bitCompactStats | JET_bitCompactRepair) != 0 {
        return JET_errInvalidGrbit;
    }
    if grbit & JET_bitCompactRepair != 0 || !pconvert.is_null() {
        return JET_errFeatureNotAvailable;
    }
    if pfn_status != 0 && !callbacks::valid_callback(pfn_status) {
        return JET_errInvalidParameter;
    }
    let src_win = jet_try!(database::filename(sz_src, wide));
    let dest_win = jet_try!(database::filename(sz_dest, wide));
    let src_key = src_win.to_ascii_uppercase();
    let dest_key = dest_win.to_ascii_uppercase();
    if src_key == dest_key {
        return JET_errDatabaseDuplicate;
    }

    let (inst_id, mut compacted) = {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let session = jet_try!(st.session(sesid));
        if session.depth() != 0 {
            return JET_errInTransaction;
        }
        let inst_id = session.instance_id;
        if st.instances[&inst_id].frozen_by_snapshot.is_some() {
            return JET_errOSSnapshotNotAllowed;
        }
        if st.in_use(inst_id, &src_key) {
            return JET_errDatabaseInUse;
        }
        let catalog = jet_try!(st.catalog(sesid));
        if catalog.contains_key(&dest_key) {
            return JET_errDatabaseDuplicate;
        }
        let src_db = if let Some(existing) = catalog.get(&src_key) {
            existing.clone()
        } else {
            let mut next_id = st.next_tableid;
            let Some(loaded) = storage::try_load_from_vfs(&src_win, &mut next_id) else {
                return JET_errFileNotFound;
            };
            let db = jet_try!(loaded);
            st.next_tableid = next_id;
            db
        };
        (inst_id, src_db)
    };

    let rc = invoke_status(pfn_status, sesid, JET_snpCompact, JET_sntBegin, None);
    if rc < 0 {
        let _ = invoke_status(pfn_status, sesid, JET_snpCompact, JET_sntFail, None);
        return rc;
    }

    let payload = compacted.payload_size();
    compacted.path = dest_win.clone();
    compacted.attached = false;
    compacted.read_only = false;
    compacted.space.compact(payload);

    let total = (compacted.tables.len() as u32).max(1);
    let mut stats_report = String::new();
    let mut tables: Vec<&JetTable> = compacted.tables.values().collect();
    tables.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    for (idx, tbl) in tables.iter().enumerate() {
        stats_report.push_str(&format!(
            "{}\trecords={}\tindexes={}\n",
            tbl.name,
            tbl.records.len(),
            tbl.indexes.len()
        ));
        let prog = JetSnprog {
            cb_struct: size_of::<JetSnprog>() as u32,
            cunit_done: idx as u32 + 1,
            cunit_total: total,
        };
        let rc = invoke_status(pfn_status, sesid, JET_snpCompact, JET_sntProgress, Some(&prog));
        if rc < 0 {
            let _ = invoke_status(pfn_status, sesid, JET_snpCompact, JET_sntFail, None);
            return rc;
        }
    }

    if let Some(dest_host) = crate::path::to_host(&dest_win) {
        if dest_host.exists() {
            let _ = invoke_status(pfn_status, sesid, JET_snpCompact, JET_sntFail, None);
            return JET_errDatabaseDuplicate;
        }
        let encoded = storage::encode_database(&compacted);
        if let Err(e) = storage::write_guest_file(&dest_host, &encoded) {
            let _ = invoke_status(pfn_status, sesid, JET_snpCompact, JET_sntFail, None);
            return e;
        }
        if grbit & JET_bitCompactStats != 0 {
            if let Some(parent) = dest_host.parent() {
                if let Err(e) = storage::write_guest_file(
                    &parent.join("DFRGINFO.TXT"),
                    stats_report.as_bytes(),
                ) {
                    let _ = invoke_status(pfn_status, sesid, JET_snpCompact, JET_sntFail, None);
                    return e;
                }
            }
        }
    }

    {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(inst) = st.instances.get_mut(&inst_id) else {
            return JET_errInvalidInstance;
        };
        if inst.frozen_by_snapshot.is_some() {
            drop(st);
            let _ = invoke_status(pfn_status, sesid, JET_snpCompact, JET_sntFail, None);
            return JET_errOSSnapshotNotAllowed;
        }
        let catalog = Arc::make_mut(&mut inst.databases);
        if catalog.contains_key(&dest_key) {
            drop(st);
            let _ = invoke_status(pfn_status, sesid, JET_snpCompact, JET_sntFail, None);
            return JET_errDatabaseDuplicate;
        }
        catalog.insert(dest_key, compacted);
    }

    record_read(total);
    record_dirty(total);
    let _ = invoke_status(pfn_status, sesid, JET_snpCompact, JET_sntComplete, None);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetCompactA(
    sesid: JET_SESID,
    sz_database_src: LPCSTR,
    sz_database_dest: LPCSTR,
    pfn_status: usize,
    pconvert: *const c_void,
    grbit: JET_GRBIT,
) -> JET_ERR {
    compact_inner(
        sesid,
        sz_database_src,
        sz_database_dest,
        pfn_status,
        pconvert,
        grbit,
        false,
    )
}

pub unsafe extern "win64" fn JetCompactW(
    sesid: JET_SESID,
    sz_database_src: LPCWSTR,
    sz_database_dest: LPCWSTR,
    pfn_status: usize,
    pconvert: *const c_void,
    grbit: JET_GRBIT,
) -> JET_ERR {
    compact_inner(
        sesid,
        sz_database_src.cast(),
        sz_database_dest.cast(),
        pfn_status,
        pconvert,
        grbit,
        true,
    )
}

pub use self::JetCompactA as JetCompact;

// ---------------------------------------------------------------------------
// Online Defragmentation (JetDefragment{,2,3}{,A,W})
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
unsafe fn defragment_inner(
    sesid: JET_SESID,
    target: Result<JET_DBID, *const u8>,
    sz_table_name: *const u8,
    pc_passes: *mut u32,
    pc_seconds: *mut u32,
    callback: usize,
    pv_context: *const c_void,
    grbit: JET_GRBIT,
    wide: bool,
) -> i32 {
    let valid_mask = JET_bitDefragmentBatchStart
        | JET_bitDefragmentBatchStop
        | JET_bitDefragmentAvailSpaceTreesOnly
        | JET_bitDefragmentNoPartialMerges
        | JET_bitDefragmentBTree;
    if grbit & !valid_mask != 0 {
        return JET_errInvalidGrbit;
    }
    let start = grbit & JET_bitDefragmentBatchStart != 0;
    let stop = grbit & JET_bitDefragmentBatchStop != 0;
    if start == stop {
        return JET_errInvalidGrbit;
    }
    let btree_flags = JET_bitDefragmentAvailSpaceTreesOnly
        | JET_bitDefragmentNoPartialMerges
        | JET_bitDefragmentBTree;
    if grbit & btree_flags != 0 {
        return JET_errFeatureNotAvailable;
    }
    // On BatchStart, pc_passes and pc_seconds are input-only limits;
    // on BatchStop, they are output-only statistics.
    if (!pc_passes.is_null() && !valid_array(pc_passes, 1, stop))
        || (!pc_seconds.is_null() && !valid_array(pc_seconds, 1, stop))
    {
        return JET_errInvalidParameter;
    }
    if callback != 0 && !callbacks::valid_callback(callback) {
        return JET_errInvalidParameter;
    }
    let run_pass = if start {
        let max_passes = (!pc_passes.is_null()).then(|| pc_passes.read_unaligned());
        let max_seconds = (!pc_seconds.is_null()).then(|| pc_seconds.read_unaligned());
        max_passes != Some(0) && max_seconds != Some(0)
    } else {
        false
    };

    let table_filter = if sz_table_name.is_null() {
        None
    } else {
        let name = jet_try!(object_name(sz_table_name, wide));
        Some(name.to_ascii_lowercase())
    };
    let db_name_key = match target {
        Ok(_) => None,
        Err(ptr) => Some(jet_try!(database::filename(ptr, wide)).to_ascii_uppercase()),
    };

    let (inst_id, db_key, dbid_for_cb) = {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let session = jet_try!(st.session(sesid));
        let inst_id = session.instance_id;
        let (db_key, dbid_val) = match target {
            Ok(dbid) => {
                let key = jet_try!(session.open_dbs.get(&dbid).ok_or(JET_errInvalidDatabaseId))
                    .clone();
                (key, dbid)
            }
            Err(_) => {
                let key = db_name_key.unwrap();
                let db = jet_try!(jet_try!(st.catalog(sesid))
                    .get(&key)
                    .filter(|d| d.attached)
                    .ok_or(JET_errDatabaseNotFound));
                let _ = db;
                (key, JET_dbidNil)
            }
        };
        let db = jet_try!(jet_try!(st.catalog(sesid))
            .get(&db_key)
            .ok_or(JET_errDatabaseNotFound));
        if db.read_only {
            return JET_errPermissionDenied;
        }
        if let Some(ref tkey) = table_filter {
            if !db.tables.contains_key(tkey) {
                return JET_errObjectNotFound;
            }
        }
        if stop {
            let inst = st.instances.get_mut(&inst_id).unwrap();
            if !inst.defrag_active.remove(&db_key) {
                return JET_wrnDefragNotRunning;
            }
            if !pc_passes.is_null() {
                pc_passes.write_unaligned(1);
            }
            if !pc_seconds.is_null() {
                pc_seconds.write_unaligned(0);
            }
            return JET_errSuccess;
        }
        if st.instances[&inst_id].defrag_active.contains(&db_key) {
            return JET_wrnDefragAlreadyRunning;
        }
        let catalog_mut = jet_try!(st.catalog_mut(sesid));
        if run_pass {
            if let Some(db_mut) = catalog_mut.get_mut(&db_key) {
                let payload = db_mut.payload_size();
                db_mut.space.compact(payload);
                for tbl in db_mut.tables.values_mut() {
                    if table_filter
                        .as_ref()
                        .is_none_or(|t| tbl.name.eq_ignore_ascii_case(t))
                    {
                        tbl.changed();
                    }
                }
            }
        }
        st.instances
            .get_mut(&inst_id)
            .unwrap()
            .defrag_active
            .insert(db_key.clone());
        (inst_id, db_key, dbid_val)
    };

    if run_pass {
        record_read(1);
        record_dirty(1);
    }

    if callback != 0 {
        // Invoke completion callback outside the mutex while defrag_active is set.
        let _ = crate::call_guest8(
            callback,
            sesid as u64,
            dbid_for_cb as u64,
            JET_tableidNil as u64,
            JET_cbtypOnlineDefragCompleted as u64,
            0,
            0,
            pv_context as usize as u64,
            0,
        );
    }
    // Synchronous pass has finished; clear defrag_active unconditionally so it
    // never remains stuck when callback == 0.
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(inst) = st.instances.get_mut(&inst_id) {
        inst.defrag_active.remove(&db_key);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetDefragmentA(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCSTR,
    pc_passes: *mut u32,
    pc_seconds: *mut u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    defragment_inner(
        sesid,
        Ok(dbid),
        sz_table_name,
        pc_passes,
        pc_seconds,
        0,
        std::ptr::null(),
        grbit,
        false,
    )
}

pub unsafe extern "win64" fn JetDefragmentW(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCWSTR,
    pc_passes: *mut u32,
    pc_seconds: *mut u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    defragment_inner(
        sesid,
        Ok(dbid),
        sz_table_name.cast(),
        pc_passes,
        pc_seconds,
        0,
        std::ptr::null(),
        grbit,
        true,
    )
}

pub use self::JetDefragmentA as JetDefragment;

pub unsafe extern "win64" fn JetDefragment2A(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCSTR,
    pc_passes: *mut u32,
    pc_seconds: *mut u32,
    callback: usize,
    grbit: JET_GRBIT,
) -> JET_ERR {
    defragment_inner(
        sesid,
        Ok(dbid),
        sz_table_name,
        pc_passes,
        pc_seconds,
        callback,
        std::ptr::null(),
        grbit,
        false,
    )
}

pub unsafe extern "win64" fn JetDefragment2W(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCWSTR,
    pc_passes: *mut u32,
    pc_seconds: *mut u32,
    callback: usize,
    grbit: JET_GRBIT,
) -> JET_ERR {
    defragment_inner(
        sesid,
        Ok(dbid),
        sz_table_name.cast(),
        pc_passes,
        pc_seconds,
        callback,
        std::ptr::null(),
        grbit,
        true,
    )
}

pub use self::JetDefragment2A as JetDefragment2;

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn JetDefragment3A(
    sesid: JET_SESID,
    sz_database_name: LPCSTR,
    sz_table_name: LPCSTR,
    pc_passes: *mut u32,
    pc_seconds: *mut u32,
    callback: usize,
    pv_context: *const c_void,
    grbit: JET_GRBIT,
) -> JET_ERR {
    defragment_inner(
        sesid,
        Err(sz_database_name),
        sz_table_name,
        pc_passes,
        pc_seconds,
        callback,
        pv_context,
        grbit,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn JetDefragment3W(
    sesid: JET_SESID,
    sz_database_name: LPCWSTR,
    sz_table_name: LPCWSTR,
    pc_passes: *mut u32,
    pc_seconds: *mut u32,
    callback: usize,
    pv_context: *const c_void,
    grbit: JET_GRBIT,
) -> JET_ERR {
    defragment_inner(
        sesid,
        Err(sz_database_name.cast()),
        sz_table_name.cast(),
        pc_passes,
        pc_seconds,
        callback,
        pv_context,
        grbit,
        true,
    )
}

pub use self::JetDefragment3A as JetDefragment3;

// ---------------------------------------------------------------------------
// Online Database Scan (JetDatabaseScan)
// Microsoft ESE jethdr.w:692-697, jetapi.cxx:20119-20129, dbscan.cxx:2590-2601
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn JetDatabaseScan(
    sesid: JET_SESID,
    dbid: JET_DBID,
    pc_seconds: *mut u32,
    _cmsec_sleep: u32,
    pfn_callback: usize,
    grbit: JET_GRBIT,
) -> JET_ERR {
    let valid_mask = JET_bitDatabaseScanBatchStart
        | JET_bitDatabaseScanBatchStop
        | JET_bitDatabaseScanZeroPages
        | JET_bitDatabaseScanBatchStartContinuous;
    if grbit & !valid_mask != 0 {
        return JET_errInvalidGrbit;
    }
    let start = (grbit & JET_bitDatabaseScanBatchStart) != 0;
    let stop = (grbit & JET_bitDatabaseScanBatchStop) != 0;
    let continuous = (grbit & JET_bitDatabaseScanBatchStartContinuous) != 0;
    if u8::from(start) + u8::from(stop) + u8::from(continuous) != 1 {
        return JET_errInvalidGrbit;
    }
    if !pc_seconds.is_null() && !valid_array(pc_seconds, 1, true) {
        return JET_errInvalidParameter;
    }
    if pfn_callback != 0 && !callbacks::valid_callback(pfn_callback) {
        return JET_errInvalidParameter;
    }

    let (inst_id, db_key, cpg_pass) = {
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        let session = jet_try!(st.session(sesid));
        let inst_id = session.instance_id;
        let db_key = jet_try!(session.open_dbs.get(&dbid).ok_or(JET_errInvalidDatabaseId)).clone();
        let db = jet_try!(jet_try!(st.catalog(sesid))
            .get(&db_key)
            .ok_or(JET_errDatabaseNotFound));

        if stop {
            let inst = st.instances.get_mut(&inst_id).unwrap();
            if !inst.scan_active.remove(&db_key) {
                return JET_wrnDatabaseScanNotRunning;
            }
            if !pc_seconds.is_null() {
                pc_seconds.write_unaligned(0);
            }
            return JET_errSuccess;
        }

        if st.instances[&inst_id].scan_active.contains(&db_key) {
            return JET_wrnDatabaseScanAlreadyRunning;
        }

        // Verify in-memory table & index consistency and compute logical scanned pages.
        for tbl in db.tables.values() {
            for idx in &tbl.indexes {
                for part in &idx.parts {
                    jet_try!(tbl.column(part.id));
                }
            }
        }
        let cpg = db.space.reserved().max(1);
        st.instances
            .get_mut(&inst_id)
            .unwrap()
            .scan_active
            .insert(db_key.clone());
        (inst_id, db_key, cpg)
    };

    record_read(cpg_pass);

    if start {
        if pfn_callback != 0 {
            let mut csec_pass: i64 = 0;
            let mut cpg_arg: u32 = cpg_pass;
            let _ = crate::call_guest8(
                pfn_callback,
                sesid as u64,
                dbid as u64,
                JET_tableidNil as u64,
                JET_cbtypScanCompleted as u64,
                std::ptr::addr_of_mut!(csec_pass) as usize as u64,
                std::ptr::addr_of_mut!(cpg_arg) as usize as u64,
                0,
                0,
            );
        }
        let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(inst) = st.instances.get_mut(&inst_id) {
            inst.scan_active.remove(&db_key);
        }
        if !pc_seconds.is_null() {
            pc_seconds.write_unaligned(0);
        }
    }

    tracing::emit(tracing::JET_TRACETAG_API, Some(dbid), "JetDatabaseScan");
    JET_errSuccess
}
