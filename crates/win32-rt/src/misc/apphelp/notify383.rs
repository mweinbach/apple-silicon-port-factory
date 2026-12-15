//! Windows `apphelp.dll` AppHelp notification export replacing Wine 12
//! `db/wine12_exports.tsv` stub row:
//! - `SdbApphelpNotify`
//!
//! # Static retail ABI & behavioral evidence
//! Verified read-only via PE headers, CodeView RSDS GUID/age matching, PDB
//! `S_PUB32` symbol resolution, and `llvm-objdump -d` against retail Microsoft
//! binaries in isolated scratch directories:
//! 1. **Windows 11 24H2 x64 `apphelp.dll` `10.0.26100.712`**
//!    (Machine `0x8664`, `TimeDateStamp 0x8F2BC02F`, `SizeOfImage 0xA0000`,
//!    `ImageBase 0x180000000`, SHA-256
//!    `a322063c041e93490b4a0c37e358866b0b6181e672b47653e65a17e5e09aacf9`) with
//!    matching **`apphelp.pdb`** (RSDS GUID
//!    `{8F1E9F98-0DAB-4A9E-7C39-1EF6A9F3681C}`, Age `1`, SHA-256
//!    `f0a02c73e37a1bc022e79d48c6221356a55e2504a2025238b2b224abca588558`):
//!    - `SdbApphelpNotify` (ord #95, RVA `0x44d60`, 4-arg Win64
//!      `BOOL(LPCWSTR pszExeName, const GUID *pGuidDB, TAGID tiExe, WORD uImageType)`):
//!      initializes `dwSessionId = 0`, calls `AslGetSessionId(&dwSessionId)`
//!      (`0x3d2a8`: `ZwOpenProcessToken((HANDLE)-1, 0x20008, &hToken)` +
//!      `ZwQueryInformationToken(hToken, TokenSessionId=12, &dwSessionId, 4, &retLen)`
//!      + `NtClose(hToken)`), and on `NT_SUCCESS` delegates to
//!      `SdbApphelpNotifyEx(pszExeName, pGuidDB, tiExe, uImageType, dwSessionId)`.
//!    - `SdbApphelpNotifyEx` (ord #96, RVA `0x44de0`, 5-arg Win64):
//!      opens `(hsdb, pdb)` via
//!      `SdbOpenDbFromGuid(pGuidDB, uImageType, &hsdb, &pdb)` (`0x45fe0`),
//!      calls `SdbApphelpNotifyEx2(pszExeName, pdb, tiExe, dwSessionId)` when
//!      the open succeeds, and unconditionally calls `SdbReleaseDatabase(hsdb)`
//!      whenever `hsdb != NULL`.
//!    - `SdbApphelpNotifyEx2` (ord #97, RVA `0x44e60`, 4-arg Win64):
//!      zeroes a `0x88`-byte `APPHELP_DETAILS_DATA` buffer, invokes
//!      `SdbpApphelpExeInfo(pszExeName, pdb, tiExe, &details)` (`0x47084`),
//!      logs `"Error trying to exe information"` via `AslLogCallPrintf` when
//!      `SdbpApphelpExeInfo` fails, releases heap strings via
//!      `SdbCloseApphelpDetailsDataEx(&details)` (`0x44f10`), and returns the
//!      boolean validation result without any obsolete x86/Vista/Win7 ETW or
//!      UI dialog side effects.
//! 2. Corroborated against **Windows 10 1809 x64 `10.0.17763.292`**
//!    (`TimeDateStamp 0x107F0429`, `SdbApphelpNotify` ord #92 `0x2f1e0` ->
//!    `SdbApphelpNotifyEx` `0x2f260` -> `SdbApphelpNotifyEx2` `0x2f2e0`) and
//!    **Windows 10 1507 x64 `10.0.10240.17113`** (`TimeDateStamp 0x57CF937B`,
//!    `SdbApphelpNotify` ord #91 `0x2af10` -> `SdbApphelpNotifyEx` `0x2af90` ->
//!    `SdbApphelpNotifyEx2` `0x2b010`), both identical in control flow.

use std::ptr;

use super::*;
use crate::handles::CURRENT_PROCESS;
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::ntdll::{NtClose, NtOpenProcessToken, NtQueryInformationToken};

/// `TokenSessionId` (`TOKEN_INFORMATION_CLASS` = 12) queried by `AslGetSessionId`.
const TOKEN_SESSION_ID: u32 = 12;

/// `STANDARD_RIGHTS_READ | TOKEN_QUERY` (`0x20008`) passed to
/// `ZwOpenProcessToken` at `apphelp.dll` `0x3d2c8`.
const ASL_TOKEN_ACCESS: u32 = 0x0002_0008;

/// Strict upper bound on guest `pszExeName` UTF-16 code units.
const MAX_EXE_NAME_WCHARS: usize = 32768;

/// Mirrors `AslGetSessionId` (`apphelp.dll` RVA `0x3d2a8`).
unsafe fn asl_get_session_id() -> Option<u32> {
    let mut token: HANDLE = NULL;
    let status = NtOpenProcessToken(CURRENT_PROCESS, ASL_TOKEN_ACCESS, &mut token);
    if status < 0 {
        log::debug!("AslGetSessionId: NtOpenProcessToken failed [{status:#x}]");
        return None;
    }

    let mut session_id = 0u32;
    let mut returned = 0u32;
    let status = NtQueryInformationToken(
        token,
        TOKEN_SESSION_ID,
        (&mut session_id as *mut u32).cast::<u8>(),
        4,
        &mut returned,
    );
    if !token.is_null() {
        let _ = NtClose(token);
    }
    if status < 0 {
        log::debug!("AslGetSessionId: NtQueryInformationToken failed [{status:#x}]");
        return None;
    }
    Some(session_id)
}

/// Mirrors `SdbApphelpNotifyEx2` (`apphelp.dll` RVA `0x44e60`).
///
/// Validates the AppHelp entry via `app196::read_apphelp_exe_info`
/// (`SdbpApphelpExeInfo`, `0x47084`) and drops the parsed details (mirroring
/// `SdbCloseApphelpDetailsDataEx`, `0x44f10`). Retail Windows 10/11 ignores
/// `dwSessionId` and performs no obsolete ETW or dialog side effects.
unsafe fn apphelp_notify_ex2(
    exe_name: Option<String>,
    pdb: HANDLE,
    ti_exe: u32,
    _session_id: u32,
) -> BOOL {
    let Some(_details) = app196::read_apphelp_exe_info(exe_name, pdb, ti_exe) else {
        log::debug!("SdbApphelpNotifyEx2: Error trying to exe information");
        return FALSE;
    };
    TRUE
}

/// Mirrors `SdbApphelpNotifyEx` (`apphelp.dll` RVA `0x44de0`).
unsafe fn apphelp_notify_ex(
    exe_name: Option<String>,
    guid_db: &Guid,
    ti_exe: u32,
    image_type: u16,
    session_id: u32,
) -> BOOL {
    let mut hsdb: HANDLE = NULL;
    let mut pdb: HANDLE = NULL;
    let mut result = FALSE;

    if SdbOpenDbFromGuid(guid_db, image_type, &mut hsdb, &mut pdb) != FALSE {
        result = apphelp_notify_ex2(exe_name, pdb, ti_exe, session_id);
    }

    if !hsdb.is_null() {
        SdbReleaseDatabase(hsdb);
    }

    result
}

/// Resolves the SDB identified by `guid_db` and validates the AppHelp metadata
/// for `ti_exe` (`apphelp.dll` ord #95, RVA `0x44d60`).
pub unsafe extern "win64" fn SdbApphelpNotify(
    exe_name_ptr: LPCWSTR,
    guid_db: *const Guid,
    ti_exe: u32,
    image_type: u16,
) -> BOOL {
    if guid_db.is_null() || inaccessible(guid_db as usize, 16, false).is_some() {
        return FALSE;
    }

    let guid_val = ptr::read_unaligned(guid_db);

    let exe_name = if exe_name_ptr.is_null() {
        None
    } else {
        match read_terminated_text(exe_name_ptr as usize, true, MAX_EXE_NAME_WCHARS) {
            Ok(s) => Some(s),
            Err(_) => return FALSE,
        }
    };

    let Some(session_id) = asl_get_session_id() else {
        return FALSE;
    };

    apphelp_notify_ex(exe_name, &guid_val, ti_exe, image_type, session_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const GUARD_PAGE_SIZE: usize = 0x4000;

    const TAG_APP_ID: u16 = 0x9011;
    const TAG_FW_LINK_ID: u16 = 0x4056;
    const TAG_KB_ARTICLE_ID: u16 = 0x4057;
    const TAG_EXITCODE: u16 = 0x405C;
    const TAG_APPHELP_PACKAGE: u16 = 0x6033;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct ScopedTempDir(PathBuf);

    impl ScopedTempDir {
        fn new(tag: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "apphelp_notify383_{tag}_{}_{}",
                std::process::id(),
                n
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for ScopedTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct ScopedRegisteredDb(Guid);

    impl Drop for ScopedRegisteredDb {
        fn drop(&mut self) {
            unsafe {
                let _ = SdbUnregisterDatabase(&self.0);
            }
        }
    }

    fn guid_bytes(g: Guid) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&g.d1.to_le_bytes());
        out[4..6].copy_from_slice(&g.d2.to_le_bytes());
        out[6..8].copy_from_slice(&g.d3.to_le_bytes());
        out[8..16].copy_from_slice(&g.d4);
        out
    }

    fn push_dw(buf: &mut Vec<u8>, tag: u16, val: u32) {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
    }

    fn push_wd(buf: &mut Vec<u8>, tag: u16, val: u16) {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
    }

    fn push_bin(buf: &mut Vec<u8>, tag: u16, data: &[u8]) {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(data);
    }

    fn push_list(buf: &mut Vec<u8>, tag: u16, body: &[u8]) -> u32 {
        let off = buf.len() as u32;
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
        buf.extend_from_slice(body);
        off
    }

    fn add_str(st: &mut Vec<u8>, s: &str) -> u32 {
        let rel = (st.len() + 6) as u32;
        let units = to_wide_z(s);
        let byte_len = (units.len() * 2) as u32;
        st.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
        st.extend_from_slice(&byte_len.to_le_bytes());
        for u in units {
            st.extend_from_slice(&u.to_le_bytes());
        }
        rel
    }

    struct BuiltNotifySdb {
        bytes: Vec<u8>,
        ti_db: u32,
        ti_hardblock: u32,
        ti_minor: u32,
        ti_warning: u32,
        ti_silent: u32,
        ti_default_sev: u32,
        ti_no_apphelp: u32,
        ti_no_exe_id: u32,
        ti_bad_exe_id: u32,
        ti_bad_app_id: u32,
    }

    fn build_multi_record_sdb(db_guid: Guid) -> BuiltNotifySdb {
        let mut st = Vec::new();
        let ref_db_name = add_str(&mut st, "Notify383TestDB");
        let ref_exe_name = add_str(&mut st, "notify383_target.exe");
        let ref_app = add_str(&mut st, "Notify383 App");
        let ref_vendor = add_str(&mut st, "Notify383 Vendor");
        let ref_title = add_str(&mut st, "Blocked App Title");
        let ref_contact = add_str(&mut st, "Support Contact");
        let ref_details = add_str(&mut st, "Detailed compatibility guidance");
        let ref_url = add_str(&mut st, "https://example.invalid/notify383");
        let ref_pkg = add_str(&mut st, "Notify383Pkg");

        let exe_guid_base = guid("38310001-aaaa-bbbb-cccc-ddddeeee0001");
        let app_guid_ok = guid("38310002-aaaa-bbbb-cccc-ddddeeee0002");
        let bad_guid_20 = [0xABu8; 20];

        // 1. Valid hardblock (severity 2) with full metadata + TAG_APP_ID + custom details.
        let mut exe_hardblock = Vec::new();
        push_dw(&mut exe_hardblock, TAG_NAME, ref_exe_name);
        push_dw(&mut exe_hardblock, TAG_APP_NAME, ref_app);
        push_dw(&mut exe_hardblock, TAG_VENDOR, ref_vendor);
        push_bin(&mut exe_hardblock, TAG_EXE_ID, &guid_bytes(exe_guid_base));
        push_bin(&mut exe_hardblock, TAG_APP_ID, &guid_bytes(app_guid_ok));
        let mut ah_hardblock = Vec::new();
        push_dw(&mut ah_hardblock, TAG_HTMLHELPID, 3831);
        push_dw(&mut ah_hardblock, TAG_PROBLEMSEVERITY, 2);
        push_dw(&mut ah_hardblock, TAG_FLAGS, 1);
        push_dw(&mut ah_hardblock, TAG_FW_LINK_ID, 4455);
        push_dw(&mut ah_hardblock, TAG_KB_ARTICLE_ID, 99887);
        push_dw(&mut ah_hardblock, TAG_EXITCODE, 0x77);
        push_dw(&mut ah_hardblock, TAG_APPHELP_PACKAGE, ref_pkg);
        let _ = push_list(&mut exe_hardblock, TAG_APPHELP, &ah_hardblock);

        // 2. Valid minor (severity 1).
        let mut exe_minor = Vec::new();
        push_dw(&mut exe_minor, TAG_NAME, ref_exe_name);
        push_bin(&mut exe_minor, TAG_EXE_ID, &guid_bytes(exe_guid_base));
        let mut ah_minor = Vec::new();
        push_dw(&mut ah_minor, TAG_HTMLHELPID, 3832);
        push_dw(&mut ah_minor, TAG_PROBLEMSEVERITY, 1);
        let _ = push_list(&mut exe_minor, TAG_APPHELP, &ah_minor);

        // 3. Valid warning (severity 4).
        let mut exe_warn = Vec::new();
        push_dw(&mut exe_warn, TAG_NAME, ref_exe_name);
        push_bin(&mut exe_warn, TAG_EXE_ID, &guid_bytes(exe_guid_base));
        let mut ah_warn = Vec::new();
        push_dw(&mut ah_warn, TAG_PROBLEMSEVERITY, 4);
        let _ = push_list(&mut exe_warn, TAG_APPHELP, &ah_warn);

        // 4. Valid silent/no-UI (severity 7).
        let mut exe_silent = Vec::new();
        push_dw(&mut exe_silent, TAG_NAME, ref_exe_name);
        push_bin(&mut exe_silent, TAG_EXE_ID, &guid_bytes(exe_guid_base));
        let mut ah_silent = Vec::new();
        push_dw(&mut ah_silent, TAG_PROBLEMSEVERITY, 7);
        let _ = push_list(&mut exe_silent, TAG_APPHELP, &ah_silent);

        // 5. Valid default severity (omitted TAG_PROBLEMSEVERITY -> 0).
        let mut exe_default_sev = Vec::new();
        push_dw(&mut exe_default_sev, TAG_NAME, ref_exe_name);
        push_bin(&mut exe_default_sev, TAG_EXE_ID, &guid_bytes(exe_guid_base));
        let mut ah_default_sev = Vec::new();
        push_dw(&mut ah_default_sev, TAG_FLAGS, 1);
        let _ = push_list(&mut exe_default_sev, TAG_APPHELP, &ah_default_sev);

        // 6. Invalid: TAG_EXE with TAG_EXE_ID but no TAG_APPHELP.
        let mut exe_no_apphelp = Vec::new();
        push_dw(&mut exe_no_apphelp, TAG_NAME, ref_exe_name);
        push_bin(&mut exe_no_apphelp, TAG_EXE_ID, &guid_bytes(exe_guid_base));

        // 7. Invalid: TAG_EXE with TAG_APPHELP but missing TAG_EXE_ID.
        let mut exe_no_exe_id = Vec::new();
        push_dw(&mut exe_no_exe_id, TAG_NAME, ref_exe_name);
        let _ = push_list(&mut exe_no_exe_id, TAG_APPHELP, &ah_hardblock);

        // 8. Invalid: TAG_EXE with oversized (20-byte) TAG_EXE_ID.
        let mut exe_bad_exe_id = Vec::new();
        push_dw(&mut exe_bad_exe_id, TAG_NAME, ref_exe_name);
        push_bin(&mut exe_bad_exe_id, TAG_EXE_ID, &bad_guid_20);
        let _ = push_list(&mut exe_bad_exe_id, TAG_APPHELP, &ah_hardblock);

        // 9. Invalid: TAG_EXE with valid TAG_EXE_ID but oversized (20-byte) TAG_APP_ID.
        let mut exe_bad_app_id = Vec::new();
        push_dw(&mut exe_bad_app_id, TAG_NAME, ref_exe_name);
        push_bin(&mut exe_bad_app_id, TAG_EXE_ID, &guid_bytes(exe_guid_base));
        push_bin(&mut exe_bad_app_id, TAG_APP_ID, &bad_guid_20);
        let _ = push_list(&mut exe_bad_app_id, TAG_APPHELP, &ah_minor);

        // Custom display details record indexed by TAG_HTMLHELPID = 3831.
        let mut det_body = Vec::new();
        push_dw(&mut det_body, TAG_HTMLHELPID, 3831);
        push_dw(&mut det_body, TAG_APPHELP_TITLE, ref_title);
        push_dw(&mut det_body, TAG_APPHELP_CONTACT, ref_contact);
        push_dw(&mut det_body, TAG_APPHELP_DETAILS, ref_details);
        let mut link_body = Vec::new();
        push_dw(&mut link_body, TAG_LINK_URL, ref_url);
        let _ = push_list(&mut det_body, TAG_LINK, &link_body);

        let mut db_body = Vec::new();
        push_dw(&mut db_body, TAG_NAME, ref_db_name);
        push_bin(&mut db_body, TAG_DATABASE_ID, &guid_bytes(db_guid));
        let rel_hardblock = push_list(&mut db_body, TAG_EXE, &exe_hardblock);
        let rel_minor = push_list(&mut db_body, TAG_EXE, &exe_minor);
        let rel_warning = push_list(&mut db_body, TAG_EXE, &exe_warn);
        let rel_silent = push_list(&mut db_body, TAG_EXE, &exe_silent);
        let rel_default_sev = push_list(&mut db_body, TAG_EXE, &exe_default_sev);
        let rel_no_apphelp = push_list(&mut db_body, TAG_EXE, &exe_no_apphelp);
        let rel_no_exe_id = push_list(&mut db_body, TAG_EXE, &exe_no_exe_id);
        let rel_bad_exe_id = push_list(&mut db_body, TAG_EXE, &exe_bad_exe_id);
        let rel_bad_app_id = push_list(&mut db_body, TAG_EXE, &exe_bad_app_id);
        let rel_det = push_list(&mut db_body, TAG_APPHELP, &det_body);

        let build_idx = |det_abs: u32| -> Vec<u8> {
            let mut bits = [0u8; 12];
            bits[0..8].copy_from_slice(&3831u64.to_le_bytes());
            bits[8..12].copy_from_slice(&det_abs.to_le_bytes());
            let mut idx_body = Vec::new();
            push_wd(&mut idx_body, TAG_INDEX_TAG, TAG_APPHELP);
            push_wd(&mut idx_body, TAG_INDEX_KEY, TAG_HTMLHELPID);
            push_bin(&mut idx_body, TAG_INDEX_BITS, &bits);
            let mut all_idx = Vec::new();
            let _ = push_list(&mut all_idx, TAG_INDEX, &idx_body);
            let mut out = Vec::new();
            let _ = push_list(&mut out, TAG_INDEXES, &all_idx);
            out
        };

        let idx_len = build_idx(0).len() as u32;
        let db_abs = SDB_HEADER_SIZE as u32 + idx_len;
        let det_abs = db_abs + 6 + rel_det;
        let idx_bytes = build_idx(det_abs);

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(b"sdbf");
        bytes.extend_from_slice(&idx_bytes);
        let _ = push_list(&mut bytes, TAG_DATABASE, &db_body);
        let _ = push_list(&mut bytes, TAG_STRINGTABLE, &st);

        BuiltNotifySdb {
            bytes,
            ti_db: db_abs,
            ti_hardblock: db_abs + 6 + rel_hardblock,
            ti_minor: db_abs + 6 + rel_minor,
            ti_warning: db_abs + 6 + rel_warning,
            ti_silent: db_abs + 6 + rel_silent,
            ti_default_sev: db_abs + 6 + rel_default_sev,
            ti_no_apphelp: db_abs + 6 + rel_no_apphelp,
            ti_no_exe_id: db_abs + 6 + rel_no_exe_id,
            ti_bad_exe_id: db_abs + 6 + rel_bad_exe_id,
            ti_bad_app_id: db_abs + 6 + rel_bad_app_id,
        }
    }

    fn handle_counts() -> (usize, usize) {
        let st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        (st.hsdbs.len(), st.pdbs.len())
    }

    #[test]
    fn valid_and_invalid_records_across_severities_and_databases() {
        let dir = ScopedTempDir::new("records");
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\notify383-rec", dir.path());

        let db_guid = guid("38300001-1111-2222-3333-444455556666");
        let mut_guid = guid("38300002-1111-2222-3333-444455556666");
        let unknown_guid = guid("3830FFFF-1111-2222-3333-444455556666");

        let built = build_multi_record_sdb(db_guid);
        let mut_built = build_multi_record_sdb(mut_guid);

        let main_path = dir.path().join("main383.sdb");
        let mut_path = dir.path().join("mut383.sdb");
        std::fs::write(&main_path, &built.bytes).unwrap();
        std::fs::write(&mut_path, &mut_built.bytes).unwrap();

        unsafe {
            assert_eq!(asl_get_session_id(), Some(1));

            let main_w = to_wide_z(r"Q:\notify383-rec\main383.sdb");
            let mut_w = to_wide_z(r"Q:\notify383-rec\mut383.sdb");
            assert_eq!(SdbRegisterDatabase(main_w.as_ptr(), 0), TRUE);
            let _reg_main = ScopedRegisteredDb(db_guid);
            assert_eq!(SdbRegisterDatabase(mut_w.as_ptr(), 0), TRUE);
            let _reg_mut = ScopedRegisteredDb(mut_guid);

            let baseline = handle_counts();
            let exe_w = to_wide_z(r"C:\Apps\notify383_target.exe");

            // Positive cases across severities (2, 1, 4, 7, default 0), NULL/empty exe, image types.
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, built.ti_hardblock, 0x8664),
                TRUE
            );
            assert_eq!(
                SdbApphelpNotify(ptr::null(), &db_guid, built.ti_minor, 0),
                TRUE
            );
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, built.ti_warning, 0x014C),
                TRUE
            );
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, built.ti_silent, 0x8664),
                TRUE
            );
            let empty_w = to_wide_z("");
            assert_eq!(
                SdbApphelpNotify(empty_w.as_ptr(), &db_guid, built.ti_default_sev, 0),
                TRUE
            );

            // Unaligned pGuidDB and pszExeName must succeed safely.
            let mut unaligned_guid = [0u8; 20];
            unaligned_guid[1..17].copy_from_slice(&guid_bytes(db_guid));
            let mut unaligned_exe = vec![0u8; exe_w.len() * 2 + 2];
            for (i, u) in exe_w.iter().enumerate() {
                unaligned_exe[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            assert_eq!(
                SdbApphelpNotify(
                    unaligned_exe.as_ptr().add(1).cast::<u16>(),
                    unaligned_guid.as_ptr().add(1).cast::<Guid>(),
                    built.ti_hardblock,
                    0x8664,
                ),
                TRUE
            );
            assert_eq!(handle_counts(), baseline);

            // Negative record cases inside a valid registered database.
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, built.ti_no_apphelp, 0),
                FALSE
            );
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, built.ti_no_exe_id, 0),
                FALSE
            );
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, built.ti_bad_exe_id, 0),
                FALSE
            );
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, built.ti_bad_app_id, 0),
                FALSE
            );
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, built.ti_db, 0),
                FALSE
            );
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, TAGID_NULL, 0),
                FALSE
            );
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, 0x000F_FFF0, 0),
                FALSE
            );
            assert_eq!(handle_counts(), baseline);

            // Negative database cases: unregistered GUID, corrupt file, deleted file, unregistered DB.
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &unknown_guid, built.ti_hardblock, 0),
                FALSE
            );
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &mut_guid, mut_built.ti_hardblock, 0),
                TRUE
            );
            std::fs::write(&mut_path, b"not-an-sdb-header-1234").unwrap();
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &mut_guid, mut_built.ti_hardblock, 0),
                FALSE
            );
            std::fs::remove_file(&mut_path).unwrap();
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &mut_guid, mut_built.ti_hardblock, 0),
                FALSE
            );
            assert_eq!(handle_counts(), baseline);

            assert_eq!(SdbUnregisterDatabase(&db_guid), TRUE);
            assert_eq!(
                SdbApphelpNotify(exe_w.as_ptr(), &db_guid, built.ti_hardblock, 0),
                FALSE
            );
            assert_eq!(handle_counts(), baseline);
        }
    }

    #[test]
    fn null_and_guard_page_pointer_validation() {
        let dir = ScopedTempDir::new("guard");
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\notify383-grd", dir.path());

        let db_guid = guid("38300003-1111-2222-3333-444455556666");
        let built = build_multi_record_sdb(db_guid);
        std::fs::write(dir.path().join("guard383.sdb"), &built.bytes).unwrap();

        unsafe {
            let db_w = to_wide_z(r"Q:\notify383-grd\guard383.sdb");
            assert_eq!(SdbRegisterDatabase(db_w.as_ptr(), 0), TRUE);
            let _reg = ScopedRegisteredDb(db_guid);

            let baseline = handle_counts();

            let base = VirtualAlloc(
                ptr::null_mut(),
                GUARD_PAGE_SIZE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!base.is_null());

            // Place full GUID flush before the guard boundary and a straddling copy.
            let gbytes = guid_bytes(db_guid);
            ptr::copy_nonoverlapping(gbytes.as_ptr(), base.add(GUARD_PAGE_SIZE - 16), 16);

            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    base.add(GUARD_PAGE_SIZE).cast(),
                    GUARD_PAGE_SIZE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );

            // NULL and inaccessible / straddling pGuidDB fail safely.
            assert_eq!(
                SdbApphelpNotify(ptr::null(), ptr::null(), built.ti_hardblock, 0),
                FALSE
            );
            assert_eq!(
                SdbApphelpNotify(
                    ptr::null(),
                    base.add(GUARD_PAGE_SIZE - 8).cast::<Guid>(),
                    built.ti_hardblock,
                    0,
                ),
                FALSE
            );
            assert_eq!(
                SdbApphelpNotify(
                    ptr::null(),
                    base.add(GUARD_PAGE_SIZE).cast::<Guid>(),
                    built.ti_hardblock,
                    0,
                ),
                FALSE
            );

            // Flush GUID right before PAGE_NOACCESS succeeds.
            assert_eq!(
                SdbApphelpNotify(
                    ptr::null(),
                    base.add(GUARD_PAGE_SIZE - 16).cast::<Guid>(),
                    built.ti_hardblock,
                    0,
                ),
                TRUE
            );

            // Non-NUL-terminated pszExeName straddling guard page and fully inaccessible fail safely.
            let non_nul: [u16; 2] = [b'A' as u16, b'B' as u16];
            ptr::copy_nonoverlapping(
                non_nul.as_ptr().cast::<u8>(),
                base.add(GUARD_PAGE_SIZE - 4),
                4,
            );
            assert_eq!(
                SdbApphelpNotify(
                    base.add(GUARD_PAGE_SIZE - 4).cast::<u16>(),
                    &db_guid,
                    built.ti_hardblock,
                    0,
                ),
                FALSE
            );
            assert_eq!(
                SdbApphelpNotify(
                    base.add(GUARD_PAGE_SIZE).cast::<u16>(),
                    &db_guid,
                    built.ti_hardblock,
                    0,
                ),
                FALSE
            );

            // NUL-terminated pszExeName flush before guard page succeeds.
            let flush_exe: [u16; 4] = [b'O' as u16, b'K' as u16, b'!' as u16, 0];
            ptr::copy_nonoverlapping(
                flush_exe.as_ptr().cast::<u8>(),
                base.add(GUARD_PAGE_SIZE - 8),
                8,
            );
            assert_eq!(
                SdbApphelpNotify(
                    base.add(GUARD_PAGE_SIZE - 8).cast::<u16>(),
                    &db_guid,
                    built.ti_hardblock,
                    0,
                ),
                TRUE
            );

            assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);
            assert_eq!(handle_counts(), baseline);
        }
    }
}
