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
        .unwrap()
        .pdbs
        .get(&(pdb as usize))
        .and_then(PdbData::metadata);
    let Some((prefix, description)) = meta else {
        return FALSE;
    };
    if let Some(text) = description {
        descriptions()
            .lock()
            .unwrap()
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
        .unwrap()
        .remove(&string.read_unaligned())
        .is_some()
    {
        string.write_unaligned(0);
    }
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
}
