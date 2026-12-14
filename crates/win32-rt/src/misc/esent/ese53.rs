//! ESE crash-dump process configuration (`JetConfigureProcessForCrashDump`).
//!
//! Static Win64 ABI evidence verified read-only against Microsoft x64
//! `esent.dll` (`JetConfigureProcessForCrashDump`, ordinal #47, RVA `0x1acf70`,
//! `ErrIsamConfigureProcessForCrashDump` at `0x1acfd4`, and
//! `BFConfigureProcessForCrashDump` at `0x1609d4`, which calls
//! `WerRegisterMemoryBlock`):
//! - Rejects `grbit == 0` or any bit outside `0x8000_00FF` with
//!   `JET_errInvalidGrbit` (`-900`).
//! - Expands `JET_bitConfigDumpMaximum` (`0x02`) to include
//!   `JET_bitConfigDumpCacheMaximum` (`0x08`); otherwise expands
//!   `JET_bitConfigDumpMinimum` (`0x01`) to include
//!   `JET_bitConfigDumpCacheMinimum` (`0x04`).
//! - When no ESE instance is initialized, unregisters any prior ESE crash-dump
//!   WER memory block and returns `JET_errSuccess` (`0`).
//! - When initialized ESE instances exist, builds a bounded diagnostic snapshot
//!   of live ESE cache/database state (filtered by the normalized `grbit`) and
//!   registers it with the guest-local WER memory-block registry via
//!   `WerRegisterMemoryBlock` (replacing any prior ESE registration via
//!   `WerUnregisterMemoryBlock`).
//!
//! Remaining `db/wine12_exports.tsv` `esent.dll` stubs verified and intentionally
//! withheld under the no-inert / no-failure-only / skip-unproven policy:
//! - Unexported in retail x64 `esent.dll`: `JetEnableFaultInjection`, `JetTest`.
//! - Inert void `ret 0` no-ops (`0x2d760`): `DebugExtensionNotify`,
//!   `DebugExtensionUninitialize`.
//! - Failure-only in retail x64 `esent.dll`:
//!   `JetAttachDatabaseWithStreaming{,A,W}` (`-1104`/`-1001`),
//!   `JetCreateDatabaseWithStreaming{,A,W}` (`-1001`), `JetGetCounter` (`-1001`),
//!   `JetResetCounter` (`-1001`), `JetPrepareToCommitTransaction` (`-1001`),
//!   `JetSnapshotStart{,A,W}` (`-1`), `JetSnapshotStop` (`-1`),
//!   `JetUpgradeDatabase{,A,W}` (`-1`).

use super::*;
use crate::misc::wer::{
    WerRegisterMemoryBlock, WerUnregisterMemoryBlock, WER_MAX_MEM_BLOCK_SIZE,
};

const JET_BIT_CONFIG_DUMP_MINIMUM: u32 = 0x0000_0001;
const JET_BIT_CONFIG_DUMP_MAXIMUM: u32 = 0x0000_0002;
const JET_BIT_CONFIG_DUMP_CACHE_MINIMUM: u32 = 0x0000_0004;
const JET_BIT_CONFIG_DUMP_CACHE_MAXIMUM: u32 = 0x0000_0008;
const JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_DIRTY_PAGES: u32 = 0x0000_0010;
const JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_CACHED_PAGES: u32 = 0x0000_0020;
const JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_CORRUPTED_PAGES: u32 = 0x0000_0040;
const JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_ACTIVE_PAGES: u32 = 0x0000_0080;
const JET_BIT_CONFIG_DUMP_FORCE: u32 = 0x8000_0000;

const VALID_CONFIG_DUMP_MASK: u32 = JET_BIT_CONFIG_DUMP_MINIMUM
    | JET_BIT_CONFIG_DUMP_MAXIMUM
    | JET_BIT_CONFIG_DUMP_CACHE_MINIMUM
    | JET_BIT_CONFIG_DUMP_CACHE_MAXIMUM
    | JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_DIRTY_PAGES
    | JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_CACHED_PAGES
    | JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_CORRUPTED_PAGES
    | JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_ACTIVE_PAGES
    | JET_BIT_CONFIG_DUMP_FORCE;

const DUMP_HEADER_MAGIC: [u8; 4] = *b"ESED";
const DUMP_HEADER_VERSION: u32 = 1;
const DUMP_HEADER_BYTES: usize = 48;
const DUMP_ENTRY_BYTES: usize = 64;
const MAX_DUMP_DB_ENTRIES: usize = 256;

const DB_FLAG_DIRTY: u32 = 0x0000_0001;
const DB_FLAG_READ_ONLY: u32 = 0x0000_0002;
const DB_FLAG_IN_USE: u32 = 0x0000_0004;
const DB_FLAG_FROZEN: u32 = 0x0000_0008;

#[derive(Default)]
struct CrashDumpState {
    last_raw_grbit: u32,
    last_effective_grbit: u32,
    registered_block: Option<Box<[u8]>>,
}

fn crash_dump_state() -> &'static Mutex<CrashDumpState> {
    static STATE: OnceLock<Mutex<CrashDumpState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(CrashDumpState::default()))
}

fn normalize_grbit(grbit: JET_GRBIT) -> Option<u32> {
    if grbit == 0 || (grbit & !VALID_CONFIG_DUMP_MASK) != 0 {
        return None;
    }
    let mut effective = grbit;
    if (effective & JET_BIT_CONFIG_DUMP_MAXIMUM) != 0 {
        effective |= JET_BIT_CONFIG_DUMP_CACHE_MAXIMUM;
    } else if (effective & JET_BIT_CONFIG_DUMP_MINIMUM) != 0 {
        effective |= JET_BIT_CONFIG_DUMP_CACHE_MINIMUM;
    }
    Some(effective)
}

struct DbDumpEntry {
    flags: u32,
    page_size: u32,
    reserved_pages: u32,
    used_pages: u32,
    table_count: u32,
    record_count: u32,
    path_tag: [u8; 40],
}

fn encode_path_tag(path: &str) -> [u8; 40] {
    let mut tag = [0u8; 40];
    let bytes = path.as_bytes();
    let copy_len = bytes.len().min(tag.len() - 1);
    tag[..copy_len].copy_from_slice(&bytes[..copy_len]);
    tag
}

fn collect_dump_block(raw_grbit: u32, effective_grbit: u32) -> Option<Box<[u8]>> {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());

    let mut init_ids: Vec<JET_INSTANCE> = st
        .instances
        .iter()
        .filter(|(_, inst)| inst.initialized)
        .map(|(&id, _)| id)
        .collect();
    if init_ids.is_empty() {
        return None;
    }
    init_ids.sort_unstable();

    let include_all = (effective_grbit
        & (JET_BIT_CONFIG_DUMP_CACHE_MAXIMUM
            | JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_CACHED_PAGES
            | JET_BIT_CONFIG_DUMP_CACHE_MINIMUM
            | JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_ACTIVE_PAGES
            | JET_BIT_CONFIG_DUMP_FORCE))
        != 0;
    let include_dirty = (effective_grbit & JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_DIRTY_PAGES) != 0;

    let mut attached_databases: u32 = 0;
    let mut dirty_sessions: u32 = 0;
    let mut total_reserved_pages: u64 = 0;
    let mut total_used_pages: u64 = 0;
    let mut entries: Vec<DbDumpEntry> = Vec::new();

    for &inst_id in &init_ids {
        let inst = &st.instances[&inst_id];

        let mut dirty_db_keys: HashSet<String> = HashSet::new();
        for (&sid, session) in &st.sessions {
            if session.instance_id != inst_id || session.depth() == 0 || session.read_only() {
                continue;
            }
            if let Ok(cat) = st.catalog(sid) {
                if !std::ptr::eq(cat, &*inst.databases) {
                    dirty_sessions = dirty_sessions.saturating_add(1);
                    for key in session.open_dbs.values() {
                        dirty_db_keys.insert(key.clone());
                    }
                    for key in cat.keys() {
                        if !inst.databases.contains_key(key) {
                            dirty_db_keys.insert(key.clone());
                        }
                    }
                }
            }
        }

        let mut keys: Vec<&String> = inst
            .databases
            .iter()
            .filter(|(_, db)| db.attached)
            .map(|(k, _)| k)
            .collect();
        keys.sort();

        for key in keys {
            let db = &inst.databases[key];
            attached_databases = attached_databases.saturating_add(1);
            let reserved = db.space.reserved();
            let used = db.space.used_pages(db.payload_size());
            total_reserved_pages = total_reserved_pages.saturating_add(reserved as u64);
            total_used_pages = total_used_pages.saturating_add(used as u64);

            let is_dirty = dirty_db_keys.contains(key);
            let in_use = st.in_use(inst_id, key);
            let qualifies = include_all || (include_dirty && is_dirty);

            if qualifies && entries.len() < MAX_DUMP_DB_ENTRIES {
                let mut flags = 0u32;
                if is_dirty {
                    flags |= DB_FLAG_DIRTY;
                }
                if db.read_only {
                    flags |= DB_FLAG_READ_ONLY;
                }
                if in_use {
                    flags |= DB_FLAG_IN_USE;
                }
                if inst.frozen_by_snapshot.is_some() {
                    flags |= DB_FLAG_FROZEN;
                }
                let table_count = u32::try_from(db.tables.len()).unwrap_or(u32::MAX);
                let record_count = db
                    .tables
                    .values()
                    .fold(0u32, |acc, tbl| {
                        acc.saturating_add(u32::try_from(tbl.records.len()).unwrap_or(u32::MAX))
                    });
                entries.push(DbDumpEntry {
                    flags,
                    page_size: db.space.page_size,
                    reserved_pages: reserved,
                    used_pages: used,
                    table_count,
                    record_count,
                    path_tag: encode_path_tag(&db.path),
                });
            }
        }
    }

    drop(st);

    let max_bytes = WER_MAX_MEM_BLOCK_SIZE as usize;
    let max_entries = max_bytes
        .saturating_sub(DUMP_HEADER_BYTES)
        / DUMP_ENTRY_BYTES;
    if entries.len() > max_entries {
        entries.truncate(max_entries);
    }

    let total_bytes = DUMP_HEADER_BYTES + entries.len() * DUMP_ENTRY_BYTES;
    let mut buf = Vec::with_capacity(total_bytes);
    buf.extend_from_slice(&DUMP_HEADER_MAGIC);
    buf.extend_from_slice(&DUMP_HEADER_VERSION.to_le_bytes());
    buf.extend_from_slice(&raw_grbit.to_le_bytes());
    buf.extend_from_slice(&effective_grbit.to_le_bytes());
    buf.extend_from_slice(&(u32::try_from(init_ids.len()).unwrap_or(u32::MAX)).to_le_bytes());
    buf.extend_from_slice(&attached_databases.to_le_bytes());
    buf.extend_from_slice(&dirty_sessions.to_le_bytes());
    buf.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    buf.extend_from_slice(&total_reserved_pages.to_le_bytes());
    buf.extend_from_slice(&total_used_pages.to_le_bytes());
    debug_assert_eq!(buf.len(), DUMP_HEADER_BYTES);

    for entry in &entries {
        buf.extend_from_slice(&entry.flags.to_le_bytes());
        buf.extend_from_slice(&entry.page_size.to_le_bytes());
        buf.extend_from_slice(&entry.reserved_pages.to_le_bytes());
        buf.extend_from_slice(&entry.used_pages.to_le_bytes());
        buf.extend_from_slice(&entry.table_count.to_le_bytes());
        buf.extend_from_slice(&entry.record_count.to_le_bytes());
        buf.extend_from_slice(&entry.path_tag);
    }
    debug_assert_eq!(buf.len(), total_bytes);
    Some(buf.into_boxed_slice())
}

/// Configure ESE buffer-cache inclusion for process crash dumps.
///
/// Validates `grbit` against the retail Windows x64 `esent.dll` mask
/// (`0x8000_00FF`, non-zero), expands `JET_bitConfigDumpMaximum`/`Minimum`,
/// and registers a bounded snapshot of initialized ESE cache/database state
/// with guest WER via `WerRegisterMemoryBlock`.
pub unsafe extern "win64" fn JetConfigureProcessForCrashDump(grbit: JET_GRBIT) -> JET_ERR {
    let Some(effective) = normalize_grbit(grbit) else {
        return JET_errInvalidGrbit;
    };

    let next_block = collect_dump_block(grbit, effective);

    let mut dump_st = crash_dump_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old_block) = dump_st.registered_block.take() {
        let _ = WerUnregisterMemoryBlock(old_block.as_ptr() as LPVOID);
        drop(old_block);
    }

    if let Some(new_block) = next_block {
        let len = new_block.len();
        if len == 0 || len > WER_MAX_MEM_BLOCK_SIZE as usize
            || WerRegisterMemoryBlock(new_block.as_ptr() as LPVOID, len as u32) != S_OK {
            return JET_errOutOfMemory;
        }
        dump_st.registered_block = Some(new_block);
    }

    dump_st.last_raw_grbit = grbit;
    dump_st.last_effective_grbit = effective;
    JET_errSuccess
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::err::ERROR_NOT_FOUND;
    use std::ptr::{null, null_mut};

    const HR_ERROR_NOT_FOUND: HRESULT = (0x8007_0000u32 | (ERROR_NOT_FOUND & 0xFFFF)) as i32;

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn read_u64_le(buf: &[u8], off: usize) -> u64 {
        u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    }

    #[test]
    fn crash_dump_rejects_invalid_grbits_and_tracks_live_ese_wer_block() {
        unsafe {
            // Invalid grbits rejected without mutating WER registration.
            for bad in [
                0u32,
                0x0000_0100,
                0x0000_1000,
                0x4000_0000,
                0x7FFF_FF00,
                0x7FFF_FFFF,
                0x8000_0100,
            ] {
                assert_eq!(JetConfigureProcessForCrashDump(bad), JET_errInvalidGrbit);
            }

            // Uninitialized state succeeds and clears any prior ESE WER block.
            assert_eq!(
                JetConfigureProcessForCrashDump(JET_BIT_CONFIG_DUMP_MAXIMUM),
                JET_errSuccess
            );
            {
                let st = crash_dump_state().lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(st.last_raw_grbit, JET_BIT_CONFIG_DUMP_MAXIMUM);
                assert_eq!(
                    st.last_effective_grbit,
                    JET_BIT_CONFIG_DUMP_MAXIMUM | JET_BIT_CONFIG_DUMP_CACHE_MAXIMUM
                );
            }

            // Bring up a live ESE instance, database, table, committed row, and dirty tx.
            let mut inst = JET_instanceNil;
            assert_eq!(
                JetCreateInstanceA(&mut inst, b"Ese53CrashDumpInst\0".as_ptr()),
                JET_errSuccess
            );
            assert_eq!(JetInit(&mut inst), JET_errSuccess);

            let mut sid = JET_sesidNil;
            assert_eq!(
                JetBeginSessionA(inst, &mut sid, null(), null()),
                JET_errSuccess
            );

            let mut dbid = JET_dbidNil;
            assert_eq!(
                JetCreateDatabaseA(
                    sid,
                    b"C:\\Temp\\ese53_dump.edb\0".as_ptr(),
                    null(),
                    &mut dbid,
                    0,
                ),
                JET_errSuccess
            );

            let mut tid = JET_tableidNil;
            assert_eq!(
                JetCreateTableA(sid, dbid, b"Items\0".as_ptr(), 16, 80, &mut tid),
                JET_errSuccess
            );

            let coldef = JET_COLUMNDEF {
                cbStruct: size_of::<JET_COLUMNDEF>() as u32,
                columnid: 0,
                coltyp: 4, // JET_coltypLong
                wCountry: 0,
                langid: 0,
                cp: 0,
                wCollate: 0,
                cbMax: 4,
                grbit: COLUMN_FIXED,
            };
            let mut cid = 0u32;
            assert_eq!(
                JetAddColumnA(sid, tid, b"Val\0".as_ptr(), &coldef, null(), 0, &mut cid),
                JET_errSuccess
            );

            // Commit one row.
            assert_eq!(JetBeginTransaction(sid), JET_errSuccess);
            assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), JET_errSuccess);
            let committed_v: u32 = 0x1122_3344;
            assert_eq!(
                JetSetColumn(
                    sid,
                    tid,
                    cid,
                    (&committed_v as *const u32).cast(),
                    4,
                    0,
                    null(),
                ),
                JET_errSuccess
            );
            assert_eq!(
                JetUpdate(sid, tid, null_mut(), 0, null_mut()),
                JET_errSuccess
            );
            assert_eq!(JetCommitTransaction(sid, 0), JET_errSuccess);

            // Start an uncommitted dirty transaction.
            assert_eq!(JetBeginTransaction(sid), JET_errSuccess);
            assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), JET_errSuccess);
            let dirty_v: u32 = 0x5566_7788;
            assert_eq!(
                JetSetColumn(
                    sid,
                    tid,
                    cid,
                    (&dirty_v as *const u32).cast(),
                    4,
                    0,
                    null(),
                ),
                JET_errSuccess
            );
            assert_eq!(
                JetUpdate(sid, tid, null_mut(), 0, null_mut()),
                JET_errSuccess
            );

            // Minimum + DirtyPages expands 0x01 -> 0x05 and registers a live WER block.
            let grbit1 = JET_BIT_CONFIG_DUMP_MINIMUM
                | JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_DIRTY_PAGES;
            assert_eq!(JetConfigureProcessForCrashDump(grbit1), JET_errSuccess);

            let first_ptr: usize;
            {
                let st = crash_dump_state().lock().unwrap_or_else(|e| e.into_inner());
                let block = st.registered_block.as_ref().expect("WER block registered");
                first_ptr = block.as_ptr() as usize;
                assert!(block.len() >= DUMP_HEADER_BYTES + DUMP_ENTRY_BYTES);
                assert!(block.len() <= WER_MAX_MEM_BLOCK_SIZE as usize);
                assert_eq!(&block[0..4], &DUMP_HEADER_MAGIC);
                assert_eq!(read_u32_le(block, 4), DUMP_HEADER_VERSION);
                assert_eq!(read_u32_le(block, 8), grbit1);
                assert_eq!(
                    read_u32_le(block, 12),
                    grbit1 | JET_BIT_CONFIG_DUMP_CACHE_MINIMUM
                );
                assert!(read_u32_le(block, 16) >= 1); // initialized_instances
                assert!(read_u32_le(block, 20) >= 1); // attached_databases
                assert!(read_u32_le(block, 24) >= 1); // dirty_sessions
                assert!(read_u32_le(block, 28) >= 1); // included_databases
                assert!(read_u64_le(block, 32) >= 256); // total_reserved_pages
                assert!(read_u64_le(block, 40) >= 1); // total_used_pages
                // First entry should carry dirty + in_use flags.
                let entry_flags = read_u32_le(block, DUMP_HEADER_BYTES);
                assert_ne!(entry_flags & DB_FLAG_DIRTY, 0);
                assert_ne!(entry_flags & DB_FLAG_IN_USE, 0);
            }

            // Dirty-only filter when uncommitted tx is rolled back -> included_databases drops to 0.
            assert_eq!(JetRollback(sid, 0), JET_errSuccess);
            assert_eq!(
                JetConfigureProcessForCrashDump(
                    JET_BIT_CONFIG_DUMP_CACHE_INCLUDE_DIRTY_PAGES
                ),
                JET_errSuccess
            );
            // Prior WER block was unregistered cleanly on replacement.
            assert_eq!(
                WerUnregisterMemoryBlock(first_ptr as LPVOID),
                HR_ERROR_NOT_FOUND
            );
            {
                let st = crash_dump_state().lock().unwrap_or_else(|e| e.into_inner());
                let block = st.registered_block.as_ref().expect("control header block");
                assert_eq!(read_u32_le(block, 24), 0); // dirty_sessions
                assert_eq!(read_u32_le(block, 28), 0); // included_databases (dirty-only)
            }

            // Maximum takes precedence over Minimum when both bits are passed (0x03 -> 0x0B).
            assert_eq!(
                JetConfigureProcessForCrashDump(
                    JET_BIT_CONFIG_DUMP_MINIMUM | JET_BIT_CONFIG_DUMP_MAXIMUM
                ),
                JET_errSuccess
            );
            {
                let st = crash_dump_state().lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(
                    st.last_effective_grbit,
                    JET_BIT_CONFIG_DUMP_MINIMUM
                        | JET_BIT_CONFIG_DUMP_MAXIMUM
                        | JET_BIT_CONFIG_DUMP_CACHE_MAXIMUM
                );
                let block = st.registered_block.as_ref().expect("cache-max block");
                assert!(read_u32_le(block, 28) >= 1);
            }

            // Force flag (0x8000_0000) + Minimum expands cleanly (0x8000_0005).
            assert_eq!(
                JetConfigureProcessForCrashDump(
                    JET_BIT_CONFIG_DUMP_FORCE | JET_BIT_CONFIG_DUMP_MINIMUM
                ),
                JET_errSuccess
            );
            let prev_ptr = {
                let st = crash_dump_state().lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(
                    st.last_effective_grbit,
                    JET_BIT_CONFIG_DUMP_FORCE
                        | JET_BIT_CONFIG_DUMP_MINIMUM
                        | JET_BIT_CONFIG_DUMP_CACHE_MINIMUM
                );
                st.registered_block.as_ref().unwrap().as_ptr() as usize
            };

            // Invalid call leaves active registration untouched.
            assert_eq!(
                JetConfigureProcessForCrashDump(0x0000_0200),
                JET_errInvalidGrbit
            );
            {
                let st = crash_dump_state().lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(
                    st.registered_block.as_ref().map(|b| b.as_ptr() as usize),
                    Some(prev_ptr)
                );
            }

            // Committed row remains intact and readable via unaligned buffer.
            assert_eq!(JetMove(sid, tid, JET_MoveFirst, 0), JET_errSuccess);
            let mut raw = [0xAAu8; 10];
            let out_ptr = raw.as_mut_ptr().add(1).cast::<c_void>();
            let mut actual = 0u32;
            assert_eq!(
                JetRetrieveColumn(sid, tid, cid, out_ptr, 4, &mut actual, 0, null_mut()),
                JET_errSuccess
            );
            assert_eq!(actual, 4);
            assert_eq!(out_ptr.cast::<u32>().read_unaligned(), committed_v);
            assert_eq!((raw[0], raw[5]), (0xAA, 0xAA));

            // Tear down ESE instance and clear WER block cleanly.
            assert_eq!(JetCloseTable(sid, tid), JET_errSuccess);
            assert_eq!(JetCloseDatabase(sid, dbid, 0), JET_errSuccess);
            assert_eq!(JetEndSession(sid, 0), JET_errSuccess);
            assert_eq!(JetTerm(inst), JET_errSuccess);

            assert_eq!(
                JetConfigureProcessForCrashDump(JET_BIT_CONFIG_DUMP_MAXIMUM),
                JET_errSuccess
            );
            assert_eq!(
                WerUnregisterMemoryBlock(prev_ptr as LPVOID),
                HR_ERROR_NOT_FOUND
            );
            {
                let st = crash_dump_state().lock().unwrap_or_else(|e| e.into_inner());
                assert!(st.registered_block.is_none());
            }
        }
    }
}
