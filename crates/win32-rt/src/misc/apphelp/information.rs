//! Metadata for open databases. Microsoft Learn SdbIsStandardDatabase
//! describes four standard identities. The identifiers are tabulated in
//! TZWorks Shim Database Parser Users Guide, "Database Identifier".
//! The Win64 DB_INFORMATION common prefix follows the public AppHelp
//! header and tests in ReactOS modules/rostests/apitests/apphelp/db.cpp.
//! Size differs by OS generation, so preserve fields after the GUID.

use super::*;
use crate::com::guid;
use crate::kernel32::memory::inaccessible;

const MAIN: Guid = guid("11111111-1111-1111-1111-111111111111");
const MESSAGES: Guid = guid("22222222-2222-2222-2222-222222222222");
const MSI: Guid = guid("d8ff6d16-6a3a-468a-8b44-01714ddc49ea");
const DRIVERS: Guid = guid("f9ab2228-3312-4a73-b6f9-936d70e112ef");

// A GUID argument by value is passed indirectly by the Win64 ABI.
pub unsafe extern "win64" fn SdbIsStandardDatabase(id: *const Guid) -> BOOL {
    if inaccessible(id as usize, 16, false).is_some() {
        return FALSE;
    }
    BOOL::from([MAIN, MESSAGES, MSI, DRIVERS].contains(&id.read_unaligned()))
}

pub unsafe extern "win64" fn SdbGetStandardDatabaseGUID(flags: u32, out: *mut Guid) -> BOOL {
    let id = match flags {
        SDB_DATABASE_MAIN_SHIM => MAIN,
        SDB_DATABASE_MAIN_MSI => MSI,
        SDB_DATABASE_MAIN_DRIVERS => DRIVERS,
        _ => return FALSE,
    };
    if !out.is_null() {
        if inaccessible(out as usize, 16, true).is_some() {
            return FALSE;
        }
        out.write_unaligned(id);
    }
    TRUE
}

fn descriptions() -> &'static Mutex<HashMap<usize, Box<[u16]>>> {
    static STRINGS: OnceLock<Mutex<HashMap<usize, Box<[u16]>>>> = OnceLock::new();
    STRINGS.get_or_init(Default::default)
}

impl PdbData {
    fn metadata(&self) -> Option<([u8; 40], Option<Box<[u16]>>)> {
        let mut prefix = [0u8; 40];
        prefix[4..8].copy_from_slice(&self.major_version.to_le_bytes());
        prefix[8..12].copy_from_slice(&self.minor_version.to_le_bytes());
        let Some(root) = self.find_child(TAGID_ROOT, TAG_DATABASE) else {
            return Some((prefix, None));
        };
        if let Some(id) = self.find_child(root, TAG_DATABASE_ID) {
            let (offset, len, _) = self.record_bounds(id)?;
            if len != 16 {
                return None;
            }
            prefix[24..].copy_from_slice(self.bytes.get(offset..offset + 16)?);
            prefix[0] = 1; // DB_INFO_FLAGS_VALID_GUID
        }
        let description = if let Some(name) = self.find_child(root, TAG_NAME) {
            let string = to_wide_z(&self.read_string(name)?).into_boxed_slice();
            prefix[16..24].copy_from_slice(&(string.as_ptr() as usize).to_le_bytes());
            Some(string)
        } else {
            None
        };
        Some((prefix, description))
    }
}

pub unsafe extern "win64" fn SdbGetDatabaseInformation(pdb: HANDLE, info: *mut u8) -> BOOL {
    if inaccessible(info as usize, 40, true).is_some() {
        return FALSE;
    }
    let meta = apphelp_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pdbs
        .get(&(pdb as usize))
        .and_then(PdbData::metadata);
    let Some((prefix, description)) = meta else {
        return FALSE;
    };
    if let Some(text) = description {
        descriptions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(text.as_ptr() as usize, text);
    }
    std::ptr::copy_nonoverlapping(prefix.as_ptr(), info, prefix.len());
    TRUE
}

pub unsafe extern "win64" fn SdbGetDatabaseInformationByName(
    path: LPCWSTR,
    info: *mut u8,
) -> BOOL {
    if inaccessible(info as usize, 40, true).is_some() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Ok(win_path) = crate::kernel32::memory::read_terminated_text(path as usize, true, 32768)
    else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let pdb = match read_sdb(&win_path, 0) {
        Ok(db) => db,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let Some((prefix, description)) = pdb.metadata() else {
        set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    };
    if let Some(text) = description {
        descriptions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(text.as_ptr() as usize, text);
    }
    std::ptr::copy_nonoverlapping(prefix.as_ptr(), info, prefix.len());
    TRUE
}

pub unsafe extern "win64" fn SdbFreeDatabaseInformation(info: *mut u8) {
    if inaccessible(info as usize, 40, true).is_some() {
        return;
    }
    let string = info.add(16).cast::<usize>();
    if descriptions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&string.read_unaligned())
        .is_some()
    {
        string.write_unaligned(0);
    }
}

// Win64 APPHELP_DATA layout per Microsoft Learn (tagAPPHELP_DATA / SdbReadApphelpDetailsData).
#[allow(dead_code)]
#[repr(C)]
struct ApphelpData {
    dw_flags: u32,
    dw_severity: u32,
    dw_html_help_id: u32,
    sz_app_name: *const u16,
    tr_exe: u32,
    sz_url: *const u16,
    sz_link: *const u16,
    sz_app_title: *const u16,
    sz_contact: *const u16,
    sz_details: *const u16,
    dw_data: u32,
    b_sp_entry: BOOL,
}
const _: () = assert!(std::mem::size_of::<ApphelpData>() == 80);
const _: () = assert!(std::mem::offset_of!(ApphelpData, dw_html_help_id) == 8);
const _: () = assert!(std::mem::offset_of!(ApphelpData, sz_app_name) == 16);
const _: () = assert!(std::mem::offset_of!(ApphelpData, tr_exe) == 24);
const _: () = assert!(std::mem::offset_of!(ApphelpData, sz_url) == 32);
const _: () = assert!(std::mem::offset_of!(ApphelpData, sz_details) == 64);
const _: () = assert!(std::mem::offset_of!(ApphelpData, b_sp_entry) == 76);

impl PdbData {
    fn find_apphelp_entry(&self, html_help_id: u32) -> Option<u32> {
        let root = self.find_child(TAGID_ROOT, TAG_DATABASE)?;
        let scan = |parent: u32| -> Option<u32> {
            let mut cur = self.first_child(parent);
            while cur != TAGID_NULL {
                if self.tag_at(cur) == TAG_APPHELP
                    && self
                        .find_child(cur, TAG_HTMLHELPID)
                        .is_some_and(|id| self.read_dword(id, !html_help_id) == html_help_id)
                {
                    return Some(cur);
                }
                cur = self.next_child(parent, cur);
            }
            None
        };
        if let Some(found) = scan(root) {
            return Some(found);
        }
        let lib = self.find_child(root, TAG_LIBRARY)?;
        scan(lib)
    }
}

// Microsoft Learn SdbReadApphelpDetailsData: looks up the TAG_APPHELP record
// matching pData->dwHTMLHelpID in an open Apphelp details PDB. Returned wide
// string pointers borrow from the open PDB cache until SdbCloseDatabase.
pub unsafe extern "win64" fn SdbReadApphelpDetailsData(pdb: HANDLE, data: *mut u8) -> BOOL {
    if pdb.is_null()
        || inaccessible(data as usize, 80, false).is_some()
        || inaccessible(data as usize, 80, true).is_some()
    {
        return FALSE;
    }
    let mut raw = [0u8; 80];
    std::ptr::copy_nonoverlapping(data, raw.as_mut_ptr(), 80);
    let html_help_id = le_u32(&raw, 8).unwrap();
    if html_help_id == 0 {
        return FALSE;
    }
    let mut state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(db) = state.pdbs.get_mut(&(pdb as usize)) else {
        return FALSE;
    };
    let Some(entry) = db.find_apphelp_entry(html_help_id) else {
        return FALSE;
    };
    if let Some(tag) = db.find_child(entry, TAG_FLAGS) {
        let flags = db.read_dword(tag, 0);
        raw[0..4].copy_from_slice(&flags.to_le_bytes());
    }
    if let Some(tag) = db.find_child(entry, TAG_PROBLEMSEVERITY) {
        let severity = db.read_dword(tag, 0);
        raw[4..8].copy_from_slice(&severity.to_le_bytes());
    }
    if let Some(tag) = db.find_child(entry, TAG_APP_NAME) {
        let ptr = db.get_string_ptr(tag) as usize;
        raw[16..24].copy_from_slice(&ptr.to_le_bytes());
    }
    let link_node = db.find_child(entry, TAG_LINK);
    let url_tag = link_node
        .and_then(|l| db.find_child(l, TAG_LINK_URL))
        .or_else(|| db.find_child(entry, TAG_LINK_URL));
    let link_tag = link_node
        .and_then(|l| db.find_child(l, TAG_LINK_TEXT))
        .or_else(|| db.find_child(entry, TAG_LINK_TEXT));
    let title_tag = db.find_child(entry, TAG_APPHELP_TITLE);
    let contact_tag = db.find_child(entry, TAG_APPHELP_CONTACT);
    let details_tag = db.find_child(entry, TAG_APPHELP_DETAILS);
    for (slot, tag) in [
        (32usize, url_tag),
        (40, link_tag),
        (48, title_tag),
        (56, contact_tag),
        (64, details_tag),
    ] {
        let ptr = tag.map_or(0usize, |t| db.get_string_ptr(t) as usize);
        raw[slot..slot + 8].copy_from_slice(&ptr.to_le_bytes());
    }
    std::ptr::copy_nonoverlapping(raw.as_ptr(), data, 80);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standard_guids_and_odd_address_metadata_have_distinct_ownership() {
        unsafe {
            let mut g = Guid::ZERO;
            assert_eq!(SdbIsStandardDatabase(&g), FALSE);
            for (class, id) in [
                (SDB_DATABASE_MAIN_SHIM, MAIN),
                (SDB_DATABASE_MAIN_MSI, MSI),
                (SDB_DATABASE_MAIN_DRIVERS, DRIVERS),
            ] {
                assert_eq!(SdbGetStandardDatabaseGUID(class, &mut g), TRUE);
                assert_eq!(g, id);
                assert_eq!(SdbIsStandardDatabase(&g), TRUE);
            }
            assert_eq!(SdbGetStandardDatabaseGUID(0, &mut g), FALSE);
            assert_eq!(g, DRIVERS);
            assert_eq!(SdbIsStandardDatabase(&MESSAGES), TRUE);
            assert_eq!(
                SdbGetStandardDatabaseGUID(SDB_DATABASE_MAIN_MSI, std::ptr::null_mut()),
                TRUE
            );

            // One DATABASE wrapping a NAME and an ID, followed by a
            // two-code-unit string-table entry at relative offset six.
            let mut b = PdbData::empty().bytes;
            b.extend_from_slice(&TAG_DATABASE.to_le_bytes());
            b.extend_from_slice(&28u32.to_le_bytes());
            b.extend_from_slice(&TAG_NAME.to_le_bytes());
            b.extend_from_slice(&6u32.to_le_bytes());
            b.extend_from_slice(&TAG_DATABASE_ID.to_le_bytes());
            b.extend_from_slice(&16u32.to_le_bytes());
            b.extend_from_slice(&[0x11; 16]);
            b.extend_from_slice(&TAG_STRINGTABLE.to_le_bytes());
            b.extend_from_slice(&10u32.to_le_bytes());
            b.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
            b.extend_from_slice(&4u32.to_le_bytes());
            b.extend_from_slice(&[b'X', 0, 0, 0]);
            let h = alloc_handle();
            apphelp_state()
                .lock()
                .unwrap()
                .pdbs
                .insert(h, PdbData::from_bytes(b).unwrap());
            let mut buf = [0x33; 50];
            let out = buf.as_mut_ptr().add(1);
            assert_eq!(SdbGetDatabaseInformation(NULL, out), FALSE);
            assert_eq!(buf, [0x33; 50]);
            assert_eq!(SdbGetDatabaseInformation(h as HANDLE, out), TRUE);
            SdbCloseDatabase(h as HANDLE);
            assert_eq!(le_u32(&buf, 1), Some(1));
            assert_eq!(le_u32(&buf, 5), Some(2));
            assert_eq!(le_u32(&buf, 9), Some(1));
            assert_eq!(&buf[25..41], &[0x11; 16]);
            assert_eq!(&buf[41..], &[0x33; 9]);
            let text = le_u64(&buf, 17).unwrap() as LPCWSTR;
            assert_eq!(crate::strings::read_wide_z(text, 2), "X");
            SdbFreeDatabaseInformation(out);
            assert_eq!(le_u64(&buf, 17), Some(0));
            SdbFreeDatabaseInformation(out);
        }
    }

    #[test]
    fn database_info_by_name_and_apphelp_details_validate_and_read() {
        let dir = std::env::temp_dir().join(format!("apphelp_info_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\apphelp-info", &dir);

        // Build an Apphelp details SDB with TAG_DATABASE -> TAG_NAME, TAG_DATABASE_ID,
        // and TAG_APPHELP (HTMLHELPID=77, FLAGS=3, PROBLEMSEVERITY=5, APP_NAME,
        // APPHELP_TITLE, APPHELP_CONTACT, APPHELP_DETAILS, TAG_LINK(URL, TEXT)).
        let mut st_items = Vec::new();
        let mut add_str = |s: &str| -> u32 {
            let rel = (st_items.len() as u32) + 6;
            let mut raw = Vec::new();
            for u in to_wide_z(s) {
                raw.extend_from_slice(&u.to_le_bytes());
            }
            st_items.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
            st_items.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            st_items.extend_from_slice(&raw);
            rel
        };
        let s_db = add_str("ApphelpDetailsDB");
        let s_app = add_str("OldApp");
        let s_title = add_str("Known Compatibility Issue");
        let s_contact = add_str("Vendor Support");
        let s_details = add_str("Please update to version 2.");
        let s_url = add_str("https://example.invalid/help");
        let s_link = add_str("More information");

        let mut link_body = Vec::new();
        link_body.extend_from_slice(&TAG_LINK_URL.to_le_bytes());
        link_body.extend_from_slice(&s_url.to_le_bytes());
        link_body.extend_from_slice(&TAG_LINK_TEXT.to_le_bytes());
        link_body.extend_from_slice(&s_link.to_le_bytes());

        let mut ah_body = Vec::new();
        ah_body.extend_from_slice(&TAG_HTMLHELPID.to_le_bytes());
        ah_body.extend_from_slice(&77u32.to_le_bytes());
        ah_body.extend_from_slice(&TAG_FLAGS.to_le_bytes());
        ah_body.extend_from_slice(&3u32.to_le_bytes());
        ah_body.extend_from_slice(&TAG_PROBLEMSEVERITY.to_le_bytes());
        ah_body.extend_from_slice(&5u32.to_le_bytes());
        ah_body.extend_from_slice(&TAG_APP_NAME.to_le_bytes());
        ah_body.extend_from_slice(&s_app.to_le_bytes());
        ah_body.extend_from_slice(&TAG_APPHELP_TITLE.to_le_bytes());
        ah_body.extend_from_slice(&s_title.to_le_bytes());
        ah_body.extend_from_slice(&TAG_APPHELP_CONTACT.to_le_bytes());
        ah_body.extend_from_slice(&s_contact.to_le_bytes());
        ah_body.extend_from_slice(&TAG_APPHELP_DETAILS.to_le_bytes());
        ah_body.extend_from_slice(&s_details.to_le_bytes());
        ah_body.extend_from_slice(&TAG_LINK.to_le_bytes());
        ah_body.extend_from_slice(&(link_body.len() as u32).to_le_bytes());
        ah_body.extend_from_slice(&link_body);

        let mut db_body = Vec::new();
        db_body.extend_from_slice(&TAG_NAME.to_le_bytes());
        db_body.extend_from_slice(&s_db.to_le_bytes());
        db_body.extend_from_slice(&TAG_DATABASE_ID.to_le_bytes());
        db_body.extend_from_slice(&16u32.to_le_bytes());
        db_body.extend_from_slice(&[0x42; 16]);
        db_body.extend_from_slice(&TAG_APPHELP.to_le_bytes());
        db_body.extend_from_slice(&(ah_body.len() as u32).to_le_bytes());
        db_body.extend_from_slice(&ah_body);

        let mut bytes = PdbData::empty().bytes;
        bytes.extend_from_slice(&TAG_DATABASE.to_le_bytes());
        bytes.extend_from_slice(&(db_body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&db_body);
        bytes.extend_from_slice(&TAG_STRINGTABLE.to_le_bytes());
        bytes.extend_from_slice(&(st_items.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&st_items);

        let file = dir.join("details.sdb");
        std::fs::write(&file, &bytes).unwrap();
        let wpath = to_wide_z(r"Q:\apphelp-info\details.sdb");
        let missing = to_wide_z(r"Q:\apphelp-info\missing.sdb");

        unsafe {
            let mut meta = [0x66u8; 46];
            let out = meta.as_mut_ptr().add(1);
            assert_eq!(SdbGetDatabaseInformationByName(missing.as_ptr(), out), FALSE);
            assert_eq!(meta, [0x66; 46]);
            assert_eq!(SdbGetDatabaseInformationByName(wpath.as_ptr(), out), TRUE);
            assert_eq!(le_u32(&meta, 1), Some(1));
            assert_eq!(le_u32(&meta, 5), Some(2));
            assert_eq!(le_u32(&meta, 9), Some(1));
            assert_eq!(&meta[25..41], &[0x42; 16]);
            assert_eq!((meta[0], meta[41]), (0x66, 0x66));
            let name_ptr = le_u64(&meta, 17).unwrap() as LPCWSTR;
            assert_eq!(crate::strings::read_wide_z(name_ptr, 32), "ApphelpDetailsDB");
            SdbFreeDatabaseInformation(out);
            assert_eq!(le_u64(&meta, 17), Some(0));

            let pdb = SdbOpenApphelpDetailsDatabase(wpath.as_ptr());
            assert!(!pdb.is_null());
            let mut detail_buf = [0u8; 82];
            detail_buf[0] = 0xAA;
            detail_buf[81] = 0xBB;
            let data = detail_buf.as_mut_ptr().add(1);
            // Missing id (0 or 99) leaves buffer untouched.
            assert_eq!(SdbReadApphelpDetailsData(pdb, data), FALSE);
            detail_buf[9..13].copy_from_slice(&99u32.to_le_bytes());
            assert_eq!(SdbReadApphelpDetailsData(pdb, data), FALSE);
            // Matching id (77) populates pointers.
            detail_buf[9..13].copy_from_slice(&77u32.to_le_bytes());
            assert_eq!(SdbReadApphelpDetailsData(pdb, data), TRUE);
            assert_eq!(le_u32(&detail_buf, 1), Some(3));
            assert_eq!(le_u32(&detail_buf, 5), Some(5));
            assert_eq!(
                crate::strings::read_wide_z(le_u64(&detail_buf, 17).unwrap() as LPCWSTR, 32),
                "OldApp"
            );
            assert_eq!(
                crate::strings::read_wide_z(le_u64(&detail_buf, 33).unwrap() as LPCWSTR, 64),
                "https://example.invalid/help"
            );
            assert_eq!(
                crate::strings::read_wide_z(le_u64(&detail_buf, 41).unwrap() as LPCWSTR, 32),
                "More information"
            );
            assert_eq!(
                crate::strings::read_wide_z(le_u64(&detail_buf, 49).unwrap() as LPCWSTR, 64),
                "Known Compatibility Issue"
            );
            assert_eq!(
                crate::strings::read_wide_z(le_u64(&detail_buf, 57).unwrap() as LPCWSTR, 32),
                "Vendor Support"
            );
            assert_eq!(
                crate::strings::read_wide_z(le_u64(&detail_buf, 65).unwrap() as LPCWSTR, 64),
                "Please update to version 2."
            );
            assert_eq!((detail_buf[0], detail_buf[81]), (0xAA, 0xBB));
            assert_eq!(SdbReadApphelpDetailsData(NULL, data), FALSE);
            SdbCloseDatabase(pdb);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
