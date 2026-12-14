//! Shim database registration, layer lookup, and AppCompat data packing.
//!
//! Primary references:
//! - Microsoft Learn devnotes: `SdbRegisterDatabaseEx`, `SdbUnregisterDatabase`, `SDBQUERYRESULT`
//! - ReactOS `dll/appcompat/apphelp/{apphelp.c,sdbapi.c,hsdb.c}` and
//!   `modules/rostests/apitests/apphelp/{register.cpp,db.cpp,env.c}`

use super::*;
use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegOpenKeyExW, RegSetValueExW,
};
use crate::kernel32::memory::{inaccessible, read_terminated_text, GetProcessHeap, HeapAlloc};
use crate::kernel32::time::GetSystemTimeAsFileTime;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_ENUMERATE_SUB_KEYS: u32 = 0x0008;
const KEY_WRITE: u32 = 0x0002_0006;
const DELETE: u32 = 0x0001_0000;
const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;
const REG_QWORD: u32 = 11;
const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;

const INSTALLED_SDB_KEY: &str =
    r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\InstalledSDB";

const SHIMDATA_MAGIC: u32 = 0xAC0D_EDAB;
const SDB_MAX_EXES: usize = 16;
const SDB_MAX_LAYERS: usize = 8;
const SDB_MAX_SDBS: usize = 16;
const MAX_LAYER_LENGTH: usize = 256;

#[allow(dead_code)]
#[repr(C)]
struct SdbQueryResult {
    atr_exes: [u32; SDB_MAX_EXES],
    adw_exe_flags: [u32; SDB_MAX_EXES],
    atr_layers: [u32; SDB_MAX_LAYERS],
    dw_layer_flags: u32,
    tr_apphelp: u32,
    dw_exe_count: u32,
    dw_layer_count: u32,
    guid_id: Guid,
    dw_flags: u32,
    dw_custom_sdb_map: u32,
    rg_guid_db: [Guid; SDB_MAX_SDBS],
}

#[allow(dead_code)]
#[repr(C)]
struct ShimDataWin7 {
    sz_module: [u16; 260],
    dw_size: u32,
    dw_magic: u32,
    query: SdbQueryResult,
    sz_layer: [u16; MAX_LAYER_LENGTH],
    unknown: u32,
}

const SDBQUERYRESULT_SIZE: usize = std::mem::size_of::<SdbQueryResult>();
const SHIMDATA_WIN7_SIZE: usize = std::mem::size_of::<ShimDataWin7>();

const _: () = assert!(SDBQUERYRESULT_SIZE == 456);
const _: () = assert!(std::mem::offset_of!(SdbQueryResult, atr_layers) == 128);
const _: () = assert!(std::mem::offset_of!(SdbQueryResult, dw_layer_count) == 172);
const _: () = assert!(SHIMDATA_WIN7_SIZE == 1500);
const _: () = assert!(std::mem::offset_of!(ShimDataWin7, dw_size) == 520);
const _: () = assert!(std::mem::offset_of!(ShimDataWin7, dw_magic) == 524);
const _: () = assert!(std::mem::offset_of!(ShimDataWin7, query) == 528);
const _: () = assert!(std::mem::offset_of!(ShimDataWin7, sz_layer) == 984);

fn format_guid_braced(g: Guid) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    )
}

fn wide_z_bytes(text: &str) -> Vec<u8> {
    let units = to_wide_z(text);
    let mut out = Vec::with_capacity(units.len() * 2);
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

fn read_db_guid_and_name(pdb: &PdbData) -> Option<(Guid, Option<String>)> {
    let root = pdb.find_child(TAGID_ROOT, TAG_DATABASE)?;
    let id_tag = pdb.find_child(root, TAG_DATABASE_ID)?;
    let (offset, 16, _) = pdb.record_bounds(id_tag)? else {
        return None;
    };
    let raw = pdb.bytes.get(offset..offset + 16)?;
    let guid = Guid::new(
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
        u16::from_le_bytes([raw[4], raw[5]]),
        u16::from_le_bytes([raw[6], raw[7]]),
        [
            raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
        ],
    );
    if guid == Guid::ZERO {
        return None;
    }
    let name = pdb
        .find_child(root, TAG_NAME)
        .and_then(|t| pdb.read_string(t));
    Some((guid, name))
}

/// Resolves a named compatibility layer (`TAG_LAYER`) in an open `HSDB` to its `TAGREF`.
///
/// ReactOS `dll/appcompat/apphelp/sdbapi.c`: `TAGREF WINAPI SdbGetLayerTagRef(HSDB, LPCWSTR)`.
pub unsafe extern "win64" fn SdbGetLayerTagRef(hsdb: HANDLE, layer_name: LPCWSTR) -> u32 {
    if hsdb.is_null() {
        return TAGID_NULL;
    }
    let Ok(name) = read_terminated_text(layer_name as usize, true, 32768) else {
        return TAGID_NULL;
    };
    if name.is_empty() {
        return TAGID_NULL;
    }
    let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = state.hsdbs.get(&(hsdb as usize)) else {
        return TAGID_NULL;
    };
    let Some(db) = state.pdbs.get(&ctx.main_pdb) else {
        return TAGID_NULL;
    };
    let Some(database) = db.find_child(TAGID_ROOT, TAG_DATABASE) else {
        return TAGID_NULL;
    };
    let layer = db.named_tag(database, TAG_LAYER, TAG_NAME, &name);
    if layer == TAGID_NULL || (layer & 0xF000_0000) != 0 || !db.contains_record(layer) {
        return TAGID_NULL;
    }
    layer
}

/// Registers an `.sdb` database in the guest-local `HKLM\...\AppCompatFlags\InstalledSDB` key.
///
/// Microsoft Learn `SdbRegisterDatabaseEx` / ReactOS `dll/appcompat/apphelp/apphelp.c`:
/// `BOOL WINAPI SdbRegisterDatabase(LPCWSTR pszDatabasePath, DWORD dwDatabaseType)`.
pub unsafe extern "win64" fn SdbRegisterDatabase(path: LPCWSTR, db_type: u32) -> BOOL {
    let Ok(win_path) = read_terminated_text(path as usize, true, 32768) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if win_path.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let pdb = match read_sdb(&win_path, 0) {
        Ok(db) => db,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let Some((guid, description)) = read_db_guid_and_name(&pdb) else {
        set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    };

    let guid_str = format_guid_braced(guid);
    let subkey = to_wide_z(&format!(r"{INSTALLED_SDB_KEY}\{guid_str}"));
    let mut key: HANDLE = NULL;
    let rc = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        KEY_WRITE | KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS,
        std::ptr::null_mut(),
        &mut key,
        std::ptr::null_mut(),
    );
    if rc != ERROR_SUCCESS {
        set_last_error(rc);
        return FALSE;
    }

    let mut ft = FILETIME::default();
    GetSystemTimeAsFileTime(&mut ft);
    let timestamp = ft.to_u64().to_le_bytes();
    let db_type_bytes = db_type.to_le_bytes();
    let path_bytes = wide_z_bytes(&win_path);

    let set_status = (|| -> u32 {
        let rc = RegSetValueExW(
            key,
            to_wide_z("DatabasePath").as_ptr(),
            0,
            REG_SZ,
            path_bytes.as_ptr(),
            path_bytes.len() as u32,
        );
        if rc != ERROR_SUCCESS {
            return rc;
        }
        let rc = RegSetValueExW(
            key,
            to_wide_z("DatabaseInstallTimeStamp").as_ptr(),
            0,
            REG_QWORD,
            timestamp.as_ptr(),
            timestamp.len() as u32,
        );
        if rc != ERROR_SUCCESS {
            return rc;
        }
        let rc = RegSetValueExW(
            key,
            to_wide_z("DatabaseType").as_ptr(),
            0,
            REG_DWORD,
            db_type_bytes.as_ptr(),
            db_type_bytes.len() as u32,
        );
        if rc != ERROR_SUCCESS {
            return rc;
        }
        if let Some(desc) = description {
            let desc_bytes = wide_z_bytes(&desc);
            let rc = RegSetValueExW(
                key,
                to_wide_z("DatabaseDescription").as_ptr(),
                0,
                REG_SZ,
                desc_bytes.as_ptr(),
                desc_bytes.len() as u32,
            );
            if rc != ERROR_SUCCESS {
                return rc;
            }
        }
        ERROR_SUCCESS
    })();

    RegCloseKey(key);
    if set_status != ERROR_SUCCESS {
        set_last_error(set_status);
        return FALSE;
    }
    crate::kernel32::legacy::BaseFlushAppcompatCache();
    TRUE
}

/// Unregisters a previously registered `.sdb` database by GUID from the guest-local registry.
///
/// Microsoft Learn `SdbUnregisterDatabase` / ReactOS `dll/appcompat/apphelp/apphelp.c`:
/// `BOOL WINAPI SdbUnregisterDatabase(const GUID *pguidDB)`.
pub unsafe extern "win64" fn SdbUnregisterDatabase(guid: *const Guid) -> BOOL {
    if inaccessible(guid as usize, 16, false).is_some() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let guid_val = guid.read_unaligned();
    let guid_str = format_guid_braced(guid_val);
    let parent_name = to_wide_z(INSTALLED_SDB_KEY);
    let mut parent: HANDLE = NULL;
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        parent_name.as_ptr(),
        0,
        DELETE | KEY_QUERY_VALUE,
        &mut parent,
    );
    if rc != ERROR_SUCCESS {
        set_last_error(rc);
        return FALSE;
    }
    let del_rc = RegDeleteKeyW(parent, to_wide_z(&guid_str).as_ptr());
    RegCloseKey(parent);
    if del_rc != ERROR_SUCCESS {
        set_last_error(del_rc);
        return FALSE;
    }
    crate::kernel32::legacy::BaseFlushAppcompatCache();
    TRUE
}

/// Packs an `SDBQUERYRESULT` into a heap-allocated `ShimData` block (`HeapFree(GetProcessHeap(), ...)`).
///
/// ReactOS `dll/appcompat/apphelp/hsdb.c` & `modules/rostests/apitests/apphelp/env.c`:
/// `BOOL WINAPI SdbPackAppCompatData(HSDB hsdb, PSDBQUERYRESULT pQueryResult, PVOID *ppData, DWORD *pdwSize)`.
pub unsafe extern "win64" fn SdbPackAppCompatData(
    hsdb: HANDLE,
    query_result: *const u8,
    out_data: *mut *mut c_void,
    out_size: *mut u32,
) -> BOOL {
    if query_result.is_null()
        || out_data.is_null()
        || out_size.is_null()
        || inaccessible(query_result as usize, SDBQUERYRESULT_SIZE, false).is_some()
        || inaccessible(out_data as usize, 8, true).is_some()
        || inaccessible(out_size as usize, 4, true).is_some()
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let mut query_bytes = [0u8; SDBQUERYRESULT_SIZE];
    std::ptr::copy_nonoverlapping(query_result, query_bytes.as_mut_ptr(), SDBQUERYRESULT_SIZE);

    let layer_count = (le_u32(&query_bytes, 172).unwrap_or(0) as usize).min(SDB_MAX_LAYERS);
    let mut layer_names = Vec::new();
    if !hsdb.is_null() && layer_count > 0 {
        let state = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..layer_count {
            let tr = le_u32(&query_bytes, 128 + i * 4).unwrap_or(TAGID_NULL);
            if tr == TAGID_NULL {
                continue;
            }
            if let Some(db) = resolve_tagref(&state, hsdb, tr) {
                if let Some(name) = db
                    .find_child(tr & 0x0fff_ffff, TAG_NAME)
                    .and_then(|t| db.read_string(t))
                {
                    if !name.is_empty() {
                        layer_names.push(name);
                    }
                }
            }
        }
    }
    let layer_str = layer_names.join(" ");

    let heap = GetProcessHeap();
    let raw_ptr = HeapAlloc(heap, HEAP_ZERO_MEMORY, SHIMDATA_WIN7_SIZE).cast::<u8>();
    if raw_ptr.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }

    let mut blob = [0u8; SHIMDATA_WIN7_SIZE];
    let module_bytes = wide_z_bytes(r"C:\Windows\system32\apphelp.dll");
    let module_copy = module_bytes.len().min(520);
    blob[0..module_copy].copy_from_slice(&module_bytes[..module_copy]);
    blob[520..524].copy_from_slice(&(SHIMDATA_WIN7_SIZE as u32).to_le_bytes());
    blob[524..528].copy_from_slice(&SHIMDATA_MAGIC.to_le_bytes());
    blob[528..528 + SDBQUERYRESULT_SIZE].copy_from_slice(&query_bytes);

    if !layer_str.is_empty() {
        let mut units: Vec<u16> = layer_str.encode_utf16().take(MAX_LAYER_LENGTH - 1).collect();
        units.push(0);
        for (idx, u) in units.into_iter().enumerate() {
            let off = 984 + idx * 2;
            blob[off..off + 2].copy_from_slice(&u.to_le_bytes());
        }
    }

    std::ptr::copy_nonoverlapping(blob.as_ptr(), raw_ptr, SHIMDATA_WIN7_SIZE);
    out_data.write_unaligned(raw_ptr.cast());
    out_size.write_unaligned(SHIMDATA_WIN7_SIZE as u32);
    TRUE
}

/// Returns the total byte size of a packed `ShimData` buffer if its magic matches `0xAC0DEDAB`.
///
/// ReactOS `dll/appcompat/apphelp/hsdb.c` & `modules/rostests/apitests/apphelp/env.c`:
/// `DWORD WINAPI SdbGetAppCompatDataSize(PVOID pData)`.
pub unsafe extern "win64" fn SdbGetAppCompatDataSize(data: *const u8) -> u32 {
    if data.is_null() {
        return 0;
    }
    let base = data as usize;
    // Check documented Windows Vista/7/8/10v1/ReactOS (520/524), Win2k3 (68/72), and Win10v2 (0/4) headers.
    for size_off in [520usize, 68, 0] {
        let Some(addr) = base.checked_add(size_off) else {
            continue;
        };
        if inaccessible(addr, 8, false).is_some() {
            continue;
        }
        let mut header = [0u8; 8];
        std::ptr::copy_nonoverlapping(addr as *const u8, header.as_mut_ptr(), 8);
        let dw_size = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let dw_magic = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        if dw_magic == SHIMDATA_MAGIC {
            return dw_size;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::RegQueryValueExW;
    use crate::com::guid;
    use crate::kernel32::memory::HeapFree;
    use crate::strings::read_wide_z;

    fn build_layer_and_id_sdb(db_name: &str, db_guid: Guid, layers: &[&str]) -> Vec<u8> {
        let mut st_items = Vec::new();
        let mut add_str = |s: &str| -> u32 {
            let rel = (st_items.len() as u32) + 6;
            let raw = wide_z_bytes(s);
            st_items.extend_from_slice(&TAG_STRINGTABLE_ITEM.to_le_bytes());
            st_items.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            st_items.extend_from_slice(&raw);
            rel
        };

        let s_db = add_str(db_name);
        let layer_refs: Vec<u32> = layers.iter().map(|l| add_str(l)).collect();

        let mut db_body = Vec::new();
        db_body.extend_from_slice(&TAG_NAME.to_le_bytes());
        db_body.extend_from_slice(&s_db.to_le_bytes());
        db_body.extend_from_slice(&TAG_DATABASE_ID.to_le_bytes());
        db_body.extend_from_slice(&16u32.to_le_bytes());
        db_body.extend_from_slice(&db_guid.d1.to_le_bytes());
        db_body.extend_from_slice(&db_guid.d2.to_le_bytes());
        db_body.extend_from_slice(&db_guid.d3.to_le_bytes());
        db_body.extend_from_slice(&db_guid.d4);

        for lref in layer_refs {
            let mut layer_body = Vec::new();
            layer_body.extend_from_slice(&TAG_NAME.to_le_bytes());
            layer_body.extend_from_slice(&lref.to_le_bytes());
            db_body.extend_from_slice(&TAG_LAYER.to_le_bytes());
            db_body.extend_from_slice(&(layer_body.len() as u32).to_le_bytes());
            db_body.extend_from_slice(&layer_body);
        }

        let mut bytes = PdbData::empty().bytes;
        bytes.extend_from_slice(&TAG_DATABASE.to_le_bytes());
        bytes.extend_from_slice(&(db_body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&db_body);
        bytes.extend_from_slice(&TAG_STRINGTABLE.to_le_bytes());
        bytes.extend_from_slice(&(st_items.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&st_items);
        bytes
    }

    #[test]
    fn layer_lookup_pack_and_size_roundtrip() {
        let g = guid("79dd75eb-c098-4757-9965-9e83c4ca9da4");
        let bytes = build_layer_and_id_sdb("LayerTestDB", g, &["WINXPSP3", "RUNASADMIN"]);

        let pdb_h = alloc_handle();
        let hsdb_h = alloc_handle();
        {
            let mut st = apphelp_state().lock().unwrap_or_else(|e| e.into_inner());
            st.pdbs.insert(pdb_h, PdbData::from_bytes(bytes).unwrap());
            st.hsdbs.insert(hsdb_h, HsdbContext { main_pdb: pdb_h, ..Default::default() });
        }
        let hsdb = hsdb_h as HANDLE;

        unsafe {
            // Case-insensitive lookup including unaligned wide string.
            let mut raw_name = vec![0x5Au8];
            raw_name.extend_from_slice(&wide_z_bytes("winxpsp3"));
            let tr_xp = SdbGetLayerTagRef(hsdb, raw_name.as_ptr().add(1).cast::<u16>());
            let tr_admin = SdbGetLayerTagRef(hsdb, to_wide_z("RUNASADMIN").as_ptr());
            assert_ne!(tr_xp, TAGID_NULL);
            assert_ne!(tr_admin, TAGID_NULL);
            assert_ne!(tr_xp, tr_admin);

            // Negative lookups.
            assert_eq!(SdbGetLayerTagRef(NULL, to_wide_z("WINXPSP3").as_ptr()), TAGID_NULL);
            assert_eq!(SdbGetLayerTagRef(hsdb, std::ptr::null()), TAGID_NULL);
            assert_eq!(SdbGetLayerTagRef(hsdb, to_wide_z("NoSuchLayer").as_ptr()), TAGID_NULL);

            // Pack query result from an unaligned input buffer into unaligned out pointers.
            let mut query_raw = [0u8; SDBQUERYRESULT_SIZE + 2];
            query_raw[0] = 0xAA;
            query_raw[SDBQUERYRESULT_SIZE + 1] = 0xBB;
            query_raw[1 + 128..1 + 132].copy_from_slice(&tr_xp.to_le_bytes());
            query_raw[1 + 132..1 + 136].copy_from_slice(&tr_admin.to_le_bytes());
            query_raw[1 + 172..1 + 176].copy_from_slice(&2u32.to_le_bytes());
            query_raw[1 + 196..1 + 200].copy_from_slice(&1u32.to_le_bytes());

            let mut out_ptr_raw = [0x33u8; 10];
            let mut out_sz_raw = [0x44u8; 6];
            let out_ptr = out_ptr_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            let out_sz = out_sz_raw.as_mut_ptr().add(1).cast::<u32>();

            assert_eq!(SdbPackAppCompatData(hsdb, std::ptr::null(), out_ptr, out_sz), FALSE);
            assert_eq!(out_ptr_raw, [0x33; 10]);
            assert_eq!(out_sz_raw, [0x44; 6]);

            assert_eq!(
                SdbPackAppCompatData(hsdb, query_raw.as_ptr().add(1), out_ptr, out_sz),
                TRUE
            );
            let packed = out_ptr.read_unaligned().cast::<u8>();
            let packed_sz = out_sz.read_unaligned();
            assert!(!packed.is_null());
            assert_eq!(packed_sz, SHIMDATA_WIN7_SIZE as u32);
            assert_eq!(SdbGetAppCompatDataSize(packed), packed_sz);
            assert_eq!(SdbGetAppCompatDataSize(std::ptr::null()), 0);

            // Verify embedded module name, magic, Query copy, and resolved szLayer.
            assert_eq!(read_wide_z(packed.cast::<u16>(), 260), r"C:\Windows\system32\apphelp.dll");
            let mut unpacked_query = [0u8; SDBQUERYRESULT_SIZE];
            std::ptr::copy_nonoverlapping(packed.add(528), unpacked_query.as_mut_ptr(), SDBQUERYRESULT_SIZE);
            assert_eq!(&unpacked_query[..], &query_raw[1..1 + SDBQUERYRESULT_SIZE]);
            assert_eq!(read_wide_z(packed.add(984).cast::<u16>(), MAX_LAYER_LENGTH), "WINXPSP3 RUNASADMIN");
            assert_eq!(HeapFree(GetProcessHeap(), 0, packed.cast()), TRUE);

            // Verify bad magic returns 0, and unaligned alternate header offsets work.
            let mut fake = [0u8; 536];
            assert_eq!(SdbGetAppCompatDataSize(fake.as_ptr().add(1)), 0);
            fake[1..5].copy_from_slice(&3976u32.to_le_bytes());
            fake[5..9].copy_from_slice(&SHIMDATA_MAGIC.to_le_bytes());
            assert_eq!(SdbGetAppCompatDataSize(fake.as_ptr().add(1)), 3976);

            SdbReleaseDatabase(hsdb);
            assert_eq!(SdbGetLayerTagRef(hsdb, to_wide_z("WINXPSP3").as_ptr()), TAGID_NULL);
        }
    }

    #[test]
    fn register_and_unregister_database_in_guest_registry() {
        let dir = std::env::temp_dir().join(format!("apphelp_reg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\apphelp-reg", &dir);

        let g = guid("8a112233-4455-6677-8899-aabbccddeeff");
        let sdb_path = dir.join("custom.sdb");
        std::fs::write(&sdb_path, build_layer_and_id_sdb("CustomRegDB", g, &[])).unwrap();
        let wpath = to_wide_z(r"Q:\apphelp-reg\custom.sdb");

        // Also create an SDB without DATABASE_ID to verify rejection.
        let no_id_path = dir.join("noid.sdb");
        std::fs::write(&no_id_path, PdbData::empty().bytes).unwrap();
        let w_no_id = to_wide_z(r"Q:\apphelp-reg\noid.sdb");

        unsafe {
            // Unregistered GUID fails.
            assert_eq!(SdbUnregisterDatabase(&g), FALSE);
            assert_eq!(SdbUnregisterDatabase(std::ptr::null()), FALSE);
            assert_eq!(SdbRegisterDatabase(std::ptr::null(), 0), FALSE);
            assert_eq!(SdbRegisterDatabase(w_no_id.as_ptr(), 0), FALSE);

            // Register and verify registry values.
            assert_eq!(SdbRegisterDatabase(wpath.as_ptr(), 0x0001_0000), TRUE);

            let subkey = to_wide_z(&format!(r"{INSTALLED_SDB_KEY}\{}", format_guid_braced(g)));
            let mut key: HANDLE = NULL;
            assert_eq!(
                RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut key),
                ERROR_SUCCESS
            );
            let mut ty = 0u32;
            let mut buf = [0u8; 256];
            let mut len = buf.len() as u32;
            assert_eq!(
                RegQueryValueExW(
                    key,
                    to_wide_z("DatabaseDescription").as_ptr(),
                    std::ptr::null_mut(),
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ty, REG_SZ);
            assert_eq!(read_wide_z(buf.as_ptr().cast::<u16>(), 64), "CustomRegDB");

            let mut db_ty_val = 0u32;
            let mut db_ty_len = 4u32;
            assert_eq!(
                RegQueryValueExW(
                    key,
                    to_wide_z("DatabaseType").as_ptr(),
                    std::ptr::null_mut(),
                    &mut ty,
                    (&mut db_ty_val as *mut u32).cast::<u8>(),
                    &mut db_ty_len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ty, REG_DWORD);
            assert_eq!(db_ty_val, 0x0001_0000);
            RegCloseKey(key);

            // Unregister via unaligned GUID pointer; second call returns FALSE.
            let mut raw_g = [0u8; 18];
            std::ptr::copy_nonoverlapping((&g as *const Guid).cast::<u8>(), raw_g.as_mut_ptr().add(1), 16);
            assert_eq!(SdbUnregisterDatabase(raw_g.as_ptr().add(1).cast::<Guid>()), TRUE);
            assert_eq!(SdbUnregisterDatabase(&g), FALSE);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
