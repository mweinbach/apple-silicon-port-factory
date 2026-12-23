use super::*;
use std::io::Write;

#[test]
fn file_records_live_through_out_of_order_closes_and_thread_cleanup() {
    // Avoid draining any MSIHANDLEs owned by other tests.
    std::thread::spawn(|| unsafe {
        assert!(publish(vec![]).unwrap().is_null());
        let paths = [r"M:\Data\a.dll", r"M:\Data\b.dll", r"M:\Data\c.dll"];
        let records = publish(paths.map(str::to_owned).to_vec()).unwrap();
        let [a, b, c] = [0, 1, 2].map(|i| records.add(i).read_unaligned());
        let array = {
            let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            let array = &state.file_record_arrays[&a];
            assert!(Arc::ptr_eq(array, &state.file_record_arrays[&b]));
            assert!(Arc::ptr_eq(array, &state.file_record_arrays[&c]));
            Arc::downgrade(array)
        };
        assert_eq!(MsiCloseHandle(b), ERROR_SUCCESS);
        assert_eq!(MsiCloseHandle(b), ERROR_INVALID_HANDLE);
        assert_eq!(MsiCloseHandle(a), ERROR_SUCCESS);
        assert_eq!(records.add(2).read_unaligned(), c);
        let mut data = [0u16; 64];
        let mut n = data.len() as u32;
        assert_eq!(
            MsiRecordGetStringW(c, 0, data.as_mut_ptr(), &mut n),
            ERROR_SUCCESS
        );
        assert_eq!(String::from_utf16(&data[..n as usize]).unwrap(), paths[2]);
        assert_eq!(MsiCloseAllHandles(), 1);
        assert!(array.upgrade().is_none());
        assert_eq!(MsiCloseHandle(c), ERROR_INVALID_HANDLE);
    })
    .join()
    .unwrap();
}

#[test]
fn transform_extraction_checks_storage_kind_and_copies_only_direct_streams() {
    let mut patch = compound::create(compound::PATCH).unwrap();
    let mst = compound::create(TRANSFORM).unwrap();
    patch.create_storage("invalid").unwrap();
    patch.create_storage("nested").unwrap();
    patch
        .set_storage_clsid("nested", *mst.root_entry().clsid())
        .unwrap();
    patch
        .create_new_stream("nested/row")
        .unwrap()
        .write_all(b"data")
        .unwrap();
    patch.create_storage("nested/child").unwrap();
    for name in ["update", "#update"] {
        patch.create_storage(name).unwrap();
        patch
            .set_storage_clsid(name, *mst.root_entry().clsid())
            .unwrap();
        let mut stream = patch.create_new_stream(format!("{name}/data")).unwrap();
        stream.write_all(name.as_bytes()).unwrap();
    }
    patch.flush().unwrap();
    let mut bytes = patch.into_inner().into_inner();
    for name in ["update", "#update"] {
        let data = embedded_transform(&bytes, name).unwrap();
        let mut image = ms_cfb::CompoundFile::open(Cursor::new(data)).unwrap();
        assert_eq!(image.root_entry().clsid().to_bytes_le(), TRANSFORM);
        assert_eq!(image.read_root_storage().count(), 1);
        let mut data = String::new();
        image
            .open_stream("data")
            .unwrap()
            .read_to_string(&mut data)
            .unwrap();
        assert_eq!(data, name);
    }
    for name in [
        "/update",
        "../update",
        "update/data",
        "invalid",
        "nested",
        "absent",
        "",
    ] {
        assert_eq!(
            embedded_transform(&bytes, name),
            Err(ERROR_PATCH_PACKAGE_INVALID)
        );
    }
    assert!(stored_transform(&bytes, "update", TRANSFORM).is_err());
    bytes.truncate(400);
    assert_eq!(
        embedded_transform(&bytes, "update"),
        Err(ERROR_PATCH_PACKAGE_INVALID)
    );
}

use super::super::tests::Fixture;
use std::fs;

const PRODUCT: &str = "{B5B79475-A414-47E9-BF29-8D31FC3BB4FD}";
const UPGRADE: &str = "{AE6C332E-383A-4C1B-A74A-83C87586CE9A}";
const COMPONENT: &str = "{F4DF2225-9F11-410C-8661-D48CC4D29A9C}";
const PATCH: &str = "{C070E7B1-5357-45CB-A1EC-4A223E634750}";
const CACHE: &str = r"P:\PatchList\cached.msi";
const PACKAGE: &str = r"P:\PatchList\fix.msp";
const KEY_PATH: &str = r"P:\Installed\App.exe";
const SIBLING: &str = r"P:\Installed\Sample Data.dat";

struct Folder {
    root: PathBuf,
    _mount: crate::path::tests::ScopedMountGuard,
}

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("pf-msi-file-list-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let mount = crate::path::tests::scoped_mount_for_test(r"P:\PatchList", &root);
        Self {
            root,
            _mount: mount,
        }
    }

    fn save(&self, name: &str, data: &[u8]) {
        fs::write(self.root.join(name), data).unwrap();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn string(value: &str) -> FieldVal {
    FieldVal::Str(value.into())
}

fn table(
    db: &mut MsiDatabase,
    name: &str,
    nkeys: usize,
    columns: &[(&str, &str)],
    rows: Vec<Vec<FieldVal>>,
) {
    let columns = columns
        .iter()
        .enumerate()
        .map(|(i, &(field, ty))| MsiColumn {
            name: field.to_owned(),
            col_type: ty.to_owned(),
            is_key: i < nkeys,
        })
        .collect();
    db.tables.insert(
        name.to_owned(),
        MsiTable {
            name: name.to_owned(),
            columns,
            rows,
            persistent: true,
        },
    );
}

fn database() -> MsiDatabase {
    use FieldVal::{Int, Null};
    let mut db = MsiDatabase::new(None, false);
    db.codepage = 1252;
    for (key, value) in [
        ("ProductCode", PRODUCT),
        ("UpgradeCode", UPGRADE),
        ("ProductVersion", "1.0.0"),
        ("ProductLanguage", "1033"),
        ("Installed", "spoofed"),
    ] {
        db.set_property(key, Some(value));
    }
    table(
        &mut db,
        "Component",
        1,
        &[
            ("Component", "s72"),
            ("ComponentId", "S38"),
            ("Directory_", "s72"),
            ("Attributes", "i2"),
            ("Condition", "S255"),
            ("KeyPath", "S72"),
        ],
        vec![vec![
            string("Main"),
            string(COMPONENT),
            string("APPDIR"),
            Int(0),
            Null,
            string("App"),
        ]],
    );
    let rows = [
        ("App", "app.exe"),
        ("Data", "DATA~1.DAT|Sample Data.dat"),
        ("Unchanged", "keep.txt"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (key, name))| {
        vec![
            string(key),
            string("Main"),
            string(name),
            Int(100),
            Null,
            Null,
            Int(0),
            Int(1 + i as i32),
        ]
    })
    .collect();
    table(
        &mut db,
        "File",
        1,
        &[
            ("File", "s72"),
            ("Component_", "s72"),
            ("FileName", "l255"),
            ("FileSize", "i4"),
            ("Version", "S72"),
            ("Language", "S20"),
            ("Attributes", "I2"),
            ("Sequence", "i2"),
        ],
        rows,
    );
    db
}

// A replacement file in the main transform, and a binary delta for a
// second file in the Patch table of its companion. Leave a third file alone.
fn msp(db: &MsiDatabase) -> Vec<u8> {
    use FieldVal::{Int, Null};
    let mut updated = db.clone();
    updated.tables.get_mut("File").unwrap().rows[0][3] = Int(105);
    let primary = interchange::test_mst(db, &updated);
    let mut paired = updated.clone();
    paired.tables.get_mut("File").unwrap().rows[0][7] = Int(1000);
    table(
        &mut paired,
        "Patch",
        2,
        &[
            ("File_", "s72"),
            ("Sequence", "i2"),
            ("PatchSize", "i4"),
            ("Attributes", "i2"),
            ("Header", "V0"),
            ("StreamRef_", "S72"),
        ],
        vec![vec![string("Data"), Int(1001), Int(25), Int(0), Null, Null]],
    );
    table(
        &mut paired,
        "PatchPackage",
        1,
        &[("PatchId", "s38"), ("Media_", "i2")],
        vec![vec![string(PATCH), Int(2)]],
    );
    let companion = interchange::test_mst(&updated, &paired);
    interchange::test_msp(PATCH, PRODUCT, "TargetToUpgrade", &primary, &companion)
}

unsafe fn registered_component() -> Fixture {
    let id = packed(COMPONENT).unwrap();
    Fixture::with_value(
        format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Components\{id}"),
        &packed(PRODUCT).unwrap(),
        KEY_PATH,
    )
}

unsafe fn installed_value(handle: MSIHANDLE) -> String {
    assert_ne!(handle, 0);
    let mut buf = [0u16; 16];
    let mut len = buf.len() as u32;
    assert_eq!(
        MsiGetPropertyW(
            handle,
            to_wide_z("Installed").as_ptr(),
            buf.as_mut_ptr(),
            &mut len
        ),
        ERROR_SUCCESS
    );
    assert_eq!(MsiCloseHandle(handle), ERROR_SUCCESS);
    String::from_utf16(&buf[..len as usize]).unwrap()
}

#[test]
fn cached_product_checks_identity_and_machine_state() {
    unsafe {
        let dir = Folder::new();
        let db = database();
        dir.save("cached.msi", &compound::write::package(&db).unwrap());
        let mut handle = u32::MAX;
        let package = to_wide_z(CACHE);
        let product = to_wide_z(PRODUCT);
        // A property row alone cannot assert installation.
        assert_eq!(
            MsiOpenPackageExW(package.as_ptr(), 0, &mut handle),
            ERROR_SUCCESS
        );
        assert_eq!(installed_value(handle), "");
        let registration = Fixture::machine_product(PRODUCT, CACHE);
        for invalid in [
            "cached.msi",
            r"P:cached.msi",
            "#1",
            r"P:\PatchList\other\..\cached.msi",
            r"P:\PatchList\.\cached.msi",
            r"P:\PatchList\AUX.msi",
        ] {
            registration[0].set("LocalPackage", 1, invalid);
            handle = u32::MAX;
            assert_eq!(
                MsiOpenProductW(product.as_ptr(), &mut handle),
                ERROR_INSTALL_PACKAGE_OPEN_FAILED,
                "{invalid}",
            );
            assert_eq!(handle, 0);
        }
        // A malformed single-string registry value must not select the
        // perfectly valid package named by just its first substring.
        registration[0].set("LocalPackage", 1, &format!("{CACHE}\0other.msi"));
        handle = u32::MAX;
        assert_eq!(
            MsiOpenProductW(product.as_ptr(), &mut handle),
            ERROR_BAD_CONFIGURATION
        );
        assert_eq!(handle, 0);
        assert_eq!(paths(PRODUCT, &[PACKAGE]), Err(ERROR_BAD_CONFIGURATION));
        registration[0].set("LocalPackage", 1, CACHE);
        assert_eq!(
            MsiOpenProductW(product.as_ptr(), &mut handle),
            ERROR_SUCCESS
        );
        assert_eq!(installed_value(handle), "1");
        assert_eq!(
            MsiOpenPackageExW(package.as_ptr(), 0, &mut handle),
            ERROR_SUCCESS
        );
        assert_eq!(installed_value(handle), "1");
        let ansi = format!("{CACHE}\0");
        assert_eq!(
            MsiOpenPackageExA(ansi.as_ptr(), 1, &mut handle),
            ERROR_SUCCESS
        );
        assert_eq!(installed_value(handle), "");
        assert_eq!(
            MsiOpenPackageExW(package.as_ptr(), 2, &mut handle),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(handle, 0);
        let mut different = db;
        different.set_property("ProductCode", Some(UPGRADE));
        dir.save("cached.msi", &compound::write::package(&different).unwrap());
        handle = u32::MAX;
        assert_eq!(
            MsiOpenProductA(format!("{PRODUCT}\0").as_ptr(), &mut handle),
            ERROR_BAD_CONFIGURATION
        );
        assert_eq!(handle, 0);
    }
}

#[test]
fn cached_product_uses_literal_names_without_guest_environment_expansion() {
    const VARIABLE: &str = "MSI_REGISTERED_CACHE_NAME";
    const VARIABLE_PATH: &str = r"P:\PatchList\%MSI_REGISTERED_CACHE_NAME%.msi";
    const LITERAL: &str = r"P:\PatchList\50%.msi";
    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            crate::process::set_env(VARIABLE, self.0.as_deref());
        }
    }

    let _restore = Restore(crate::process::get_env(VARIABLE));
    let dir = Folder::new();
    let db = database();
    let data = compound::write::package(&db).unwrap();
    dir.save("cached.msi", &data);
    dir.save("50%.msi", &data);
    dir.save("fix.msp", &msp(&db));
    let product = to_wide_z(PRODUCT);
    unsafe {
        let registration = Fixture::machine_product(PRODUCT, VARIABLE_PATH);
        let _component = registered_component();
        let mut count = u32::MAX;
        let mut records = null_mut();
        let query = |count: &mut u32, records: &mut *mut MSIHANDLE| {
            MsiGetPatchFileListW(
                product.as_ptr(),
                to_wide_z(PACKAGE).as_ptr(),
                count,
                records,
            )
        };
        for (value, expanded) in [("cached", CACHE), ("50%", LITERAL)] {
            crate::process::set_env(VARIABLE, Some(value));
            assert_eq!(crate::path::absolute(VARIABLE_PATH), expanded);
            let mut handle = u32::MAX;
            assert_eq!(
                MsiOpenProductW(product.as_ptr(), &mut handle),
                ERROR_INSTALL_PACKAGE_OPEN_FAILED
            );
            assert_eq!(handle, 0);
            assert_eq!(query(&mut count, &mut records), ERROR_FUNCTION_FAILED);
            expect_error(ERROR_INSTALL_PACKAGE_OPEN_FAILED);
            assert_eq!(count, u32::MAX);
            assert!(records.is_null());
        }
        registration[0].set("LocalPackage", 1, LITERAL);
        let mut handle = 0;
        assert_eq!(
            MsiOpenProductW(product.as_ptr(), &mut handle),
            ERROR_SUCCESS
        );
        assert_eq!(installed_value(handle), "1");
        assert_eq!(query(&mut count, &mut records), ERROR_SUCCESS);
        assert_eq!(count, 2);
        assert_eq!(result_paths(records, count), [KEY_PATH, SIBLING]);
    }
}

unsafe fn result_paths(records: *mut MSIHANDLE, n: u32) -> Vec<String> {
    let mut data = Vec::new();
    for i in 0..n {
        let handle = records.add(i as usize).read_unaligned();
        assert_eq!(MsiRecordGetFieldCount(handle), 0);
        let mut length = 0;
        assert_eq!(
            MsiRecordGetStringW(handle, 0, null_mut(), &mut length),
            ERROR_SUCCESS
        );
        let mut wide = vec![0u16; length as usize + 1];
        length += 1;
        assert_eq!(
            MsiRecordGetStringW(handle, 0, wide.as_mut_ptr(), &mut length),
            ERROR_SUCCESS
        );
        data.push(String::from_utf16(&wide[..length as usize]).unwrap());
        assert_eq!(MsiCloseHandle(handle), ERROR_SUCCESS);
    }
    data
}

#[test]
fn both_encodings_read_paired_transforms_and_publish_only_affected_files() {
    unsafe {
        let dir = Folder::new();
        let db = database();
        let package = compound::write::package(&db).unwrap();
        let patch = msp(&db);
        dir.save("cached.msi", &package);
        dir.save("fix.msp", &patch);
        let _registration = Fixture::machine_product(PRODUCT, CACHE);
        let _component = registered_component();
        let mut storage = [0x5au8; 18];
        let count = storage.as_mut_ptr().add(1).cast::<u32>();
        let records = storage.as_mut_ptr().add(7).cast::<*mut MSIHANDLE>();
        let code = to_wide_z(PRODUCT);
        let mut unaligned = vec![0xef];
        unaligned.extend(to_wide_z(PACKAGE).into_iter().flat_map(u16::to_le_bytes));
        let status = MsiGetPatchFileListW(
            code.as_ptr(),
            unaligned.as_ptr().add(1).cast(),
            count,
            records,
        );
        assert_eq!(
            status,
            ERROR_SUCCESS,
            "direct resolution: {:?}",
            paths(PRODUCT, &[PACKAGE])
        );
        assert_eq!(count.read_unaligned(), 2);
        assert_eq!(
            result_paths(records.read_unaligned(), 2),
            [KEY_PATH, SIBLING]
        );
        assert_eq!(storage[0], 0x5a);
        assert_eq!(storage[5..7], [0x5a; 2]);
        assert_eq!(storage[15..], [0x5a; 3]);
        assert_eq!(
            MsiGetPatchFileListA(
                format!("{PRODUCT}\0").as_ptr(),
                format!("{PACKAGE}\0").as_ptr(),
                count,
                records
            ),
            ERROR_SUCCESS
        );
        assert_eq!(count.read_unaligned(), 2);
        assert_eq!(
            result_paths(records.read_unaligned(), 2),
            [KEY_PATH, SIBLING]
        );
        assert_eq!(MsiGetLastErrorRecord(), 0);
        assert_eq!(fs::read(dir.root.join("cached.msi")).unwrap(), package);
        assert_eq!(fs::read(dir.root.join("fix.msp")).unwrap(), patch);
        assert_eq!(fs::read_dir(&dir.root).unwrap().count(), 2);
    }
}

unsafe fn expect_error(code: u32) {
    let record = MsiGetLastErrorRecord();
    assert_ne!(record, 0);
    assert_eq!(MsiRecordGetInteger(record, 1), code as i32);
    assert_eq!(MsiCloseHandle(record), ERROR_SUCCESS);
    assert_eq!(MsiGetLastErrorRecord(), 0);
}

#[test]
fn invalid_inputs_and_unresolved_packages_never_publish_partial_answers() {
    unsafe {
        let mut outputs = [0x4bu8; 18];
        let count = outputs.as_mut_ptr().add(1).cast::<u32>();
        let records = outputs.as_mut_ptr().add(7).cast::<*mut MSIHANDLE>();
        let code = to_wide_z(PRODUCT);
        let file = to_wide_z(PACKAGE);
        let query = |name: &str| {
            MsiGetPatchFileListW(code.as_ptr(), to_wide_z(name).as_ptr(), count, records)
        };
        for (product, list, n, data) in [
            (std::ptr::null(), file.as_ptr(), count, records),
            (code.as_ptr(), std::ptr::null(), count, records),
            (code.as_ptr(), file.as_ptr(), null_mut(), records),
            (code.as_ptr(), file.as_ptr(), count, null_mut()),
            (code.as_ptr(), file.as_ptr(), count, count.cast()),
        ] {
            assert_eq!(
                MsiGetPatchFileListW(product, list, n, data),
                ERROR_INVALID_PARAMETER
            );
            expect_error(ERROR_INVALID_PARAMETER);
        }
        for bad in [
            "",
            " ",
            ";",
            "file.msp",
            "X:relative.msp",
            r"P:\..\fix.msp",
            r"P:\NUL.msp",
            r"P:\fix.msp;",
        ] {
            assert_eq!(query(bad), ERROR_INVALID_PARAMETER, "{bad}");
            expect_error(ERROR_INVALID_PARAMETER);
        }
        assert_eq!(query(PACKAGE), ERROR_FUNCTION_FAILED);
        expect_error(ERROR_UNKNOWN_PRODUCT);
        let dir = Folder::new();
        let registered = Fixture::machine_product(PRODUCT, CACHE);
        let db = database();
        dir.save("cached.msi", &compound::write::package(&db).unwrap());
        dir.save("fix.msp", b"invalid");
        assert_eq!(query(PACKAGE), ERROR_FUNCTION_FAILED);
        expect_error(ERROR_PATCH_PACKAGE_INVALID);
        let patch = msp(&db);
        dir.save("fix.msp", &patch);
        assert_eq!(query(PACKAGE), ERROR_FUNCTION_FAILED);
        expect_error(ERROR_UNKNOWN_COMPONENT);
        let component = registered_component();
        assert_eq!(
            query(&format!(r"{PACKAGE}; P:\PatchList\missing.msp")),
            ERROR_FUNCTION_FAILED
        );
        expect_error(ERROR_PATCH_PACKAGE_OPEN_FAILED);
        // The component value must identify the actual registered key file.
        component.set(&packed(PRODUCT).unwrap(), 1, r"P:\Installed\unrelated.exe");
        assert_eq!(query(PACKAGE), ERROR_FUNCTION_FAILED);
        expect_error(ERROR_BAD_CONFIGURATION);
        registered[2].set("Transforms", 1, r"P:\PatchList\external.mst");
        assert_eq!(query(PACKAGE), ERROR_FUNCTION_FAILED);
        expect_error(ERROR_FUNCTION_FAILED);
        assert_eq!(outputs, [0x4b; 18]);
    }
}

fn update(
    db: &MsiDatabase,
    patch: &str,
    version: &str,
    file: Option<usize>,
) -> (MsiDatabase, Vec<u8>) {
    let mut changed = db.clone();
    changed.set_property("ProductVersion", Some(version));
    if let Some(index) = file {
        changed.tables.get_mut("File").unwrap().rows[index][3] = FieldVal::Int(110);
    }
    updated_package(db, patch, changed)
}

fn updated_package(db: &MsiDatabase, patch: &str, changed: MsiDatabase) -> (MsiDatabase, Vec<u8>) {
    let primary = interchange::test_mst(db, &changed);
    let mut companion = changed.clone();
    companion.set_property("PATCHNEWPACKAGECODE", Some(patch));
    let secondary = interchange::test_mst(&changed, &companion);
    let bytes = interchange::test_msp(patch, PRODUCT, "Update", &primary, &secondary);
    (companion, bytes)
}

#[test]
fn patch_order_and_installed_baseline_determine_which_files_are_newly_affected() {
    const NEXT: &str = "{CF6AC054-E372-46DF-B25E-9982B6A0BBDF}";
    const FOLLOWUP: &str = r"P:\PatchList\second.msp";
    unsafe {
        let dir = Folder::new();
        let db = database();
        let (after_first, first) = update(&db, PATCH, "1.0.1", Some(0));
        let (_, second) = update(&after_first, NEXT, "1.0.2", Some(1));
        dir.save("cached.msi", &compound::write::package(&db).unwrap());
        dir.save("fix.msp", &first);
        dir.save("second.msp", &second);
        let _registration = Fixture::machine_product(PRODUCT, CACHE);
        let _component = registered_component();
        let mut count = u32::MAX;
        let mut records = null_mut();
        let query = |list: &str, count: &mut u32, records: &mut *mut MSIHANDLE| {
            MsiGetPatchFileListW(
                to_wide_z(PRODUCT).as_ptr(),
                to_wide_z(list).as_ptr(),
                count,
                records,
            )
        };
        assert_eq!(
            query(&format!("{FOLLOWUP}; {PACKAGE}"), &mut count, &mut records),
            ERROR_FUNCTION_FAILED
        );
        expect_error(ERROR_PATCH_NO_SEQUENCE);
        assert_eq!(count, u32::MAX);
        assert!(records.is_null());
        assert_eq!(
            query(&format!("{PACKAGE}; {FOLLOWUP}"), &mut count, &mut records),
            ERROR_SUCCESS
        );
        assert_eq!(count, 2);
        assert_eq!(result_paths(records, count), [KEY_PATH, SIBLING]);
        let _cached = Fixture::machine_patch(PRODUCT, PATCH, PACKAGE);
        assert_eq!(query(FOLLOWUP, &mut count, &mut records), ERROR_SUCCESS);
        assert_eq!(count, 1);
        assert_eq!(result_paths(records, count), [SIBLING]);
        // A cached patch must match the applied patch code in UserData.
        let (_, wrong) = update(&db, UPGRADE, "1.0.1", Some(0));
        dir.save("fix.msp", &wrong);
        assert_eq!(
            query(FOLLOWUP, &mut count, &mut records),
            ERROR_FUNCTION_FAILED
        );
        expect_error(ERROR_BAD_CONFIGURATION);
        assert_eq!(fs::read(dir.root.join("second.msp")).unwrap(), second);
    }
}

#[test]
fn applicable_metadata_only_patch_returns_an_empty_file_list() {
    let dir = Folder::new();
    let db = database();
    let (_, patch) = update(&db, PATCH, "1.0.1", None);
    dir.save("cached.msi", &compound::write::package(&db).unwrap());
    dir.save("fix.msp", &patch);
    unsafe {
        let _registration = Fixture::machine_product(PRODUCT, CACHE);
        let mut count = u32::MAX;
        let mut records = std::ptr::dangling_mut();
        assert_eq!(
            MsiGetPatchFileListA(
                format!("{PRODUCT}\0").as_ptr(),
                format!("{PACKAGE}\0").as_ptr(),
                &mut count,
                &mut records
            ),
            ERROR_SUCCESS
        );
        assert_eq!(count, 0);
        assert!(records.is_null());
        assert_eq!(MsiGetLastErrorRecord(), 0);
    }
}

#[test]
fn embedded_product_transform_establishes_the_registered_patch_baseline() {
    let dir = Folder::new();
    let base = database();
    let mut changed = base.clone();
    changed.set_property("ProductVersion", Some("1.0.1"));
    let image = interchange::test_mst(&base, &changed);
    let mut transform = ms_cfb::CompoundFile::open(Cursor::new(image)).unwrap();
    let mut package =
        ms_cfb::CompoundFile::open(Cursor::new(compound::write::package(&base).unwrap())).unwrap();
    package.create_storage("Baseline").unwrap();
    package
        .set_storage_clsid("Baseline", *transform.root_entry().clsid())
        .unwrap();
    let entries = transform.read_root_storage().collect::<Vec<_>>();
    for entry in entries {
        let mut src = transform.open_stream(entry.path()).unwrap();
        let mut out = package
            .create_new_stream(format!("Baseline/{}", entry.name()))
            .unwrap();
        std::io::copy(&mut src, &mut out).unwrap();
    }
    package.flush().unwrap();
    let bytes = package.into_inner().into_inner();
    dir.save("cached.msi", &bytes);
    let (_, patch) = update(&changed, PATCH, "1.0.2", Some(1));
    dir.save("fix.msp", &patch);
    unsafe {
        let registration = Fixture::machine_product(PRODUCT, CACHE);
        let _component = registered_component();
        assert_eq!(paths(PRODUCT, &[PACKAGE]), Err(ERROR_PATCH_NO_SEQUENCE));
        registration[2].set("Transforms", 1, ":Missing");
        assert_eq!(paths(PRODUCT, &[PACKAGE]), Err(1624));
        registration[2].set("Transforms", 1, ":Baseline");
        assert_eq!(paths(PRODUCT, &[PACKAGE]), Ok(vec![SIBLING.to_owned()]));
        assert_eq!(fs::read(dir.root.join("cached.msi")).unwrap(), bytes);
    }
}

#[test]
fn hash_changes_resolve_directory_keys_and_short_names_without_file_size_changes() {
    use FieldVal::{Int, Null};
    unsafe {
        let dir = Folder::new();
        let mut base = database();
        base.tables.get_mut("Component").unwrap().rows[0][5] = Null;
        table(
            &mut base,
            "MsiFileHash",
            1,
            &[
                ("File_", "s72"),
                ("Options", "i2"),
                ("HashPart1", "i4"),
                ("HashPart2", "i4"),
                ("HashPart3", "i4"),
                ("HashPart4", "i4"),
            ],
            vec![vec![string("Data"), Int(0), Int(1), Int(2), Int(3), Int(4)]],
        );
        let _registration = Fixture::machine_product(PRODUCT, CACHE);
        let component = registered_component();
        let key = packed(PRODUCT).unwrap();
        for (short, expected) in [(None, "Sample Data.dat"), (Some("1"), "DATA~1.DAT")] {
            base.set_property("SHORTFILENAMES", short);
            let mut changed = base.clone();
            changed.tables.get_mut("MsiFileHash").unwrap().rows[0][5] = Int(5);
            let (_, patch) = updated_package(&base, PATCH, changed);
            dir.save("cached.msi", &compound::write::package(&base).unwrap());
            dir.save("fix.msp", &patch);
            for folder in [r"P:\", r"P:\Installed\"] {
                component.set(&key, 1, folder);
                assert_eq!(
                    paths(PRODUCT, &[PACKAGE]).unwrap(),
                    [format!("{folder}{expected}")]
                );
            }
            for bad in [r"P:\Installed", r"P:\..\Invalid\", r"relative\", r"P:\\"] {
                component.set(&key, 1, bad);
                assert_eq!(
                    paths(PRODUCT, &[PACKAGE]),
                    Err(ERROR_BAD_CONFIGURATION),
                    "{bad}"
                );
            }
        }
    }
}

#[test]
fn rejected_file_moves_and_deletions_do_not_publish_the_remaining_changes() {
    unsafe {
        let dir = Folder::new();
        let base = database();
        let _registration = Fixture::machine_product(PRODUCT, CACHE);
        let _component = registered_component();
        dir.save("cached.msi", &compound::write::package(&base).unwrap());
        for delete in [false, true] {
            let mut changed = base.clone();
            let rows = &mut changed.tables.get_mut("File").unwrap().rows;
            rows[0][3] = FieldVal::Int(123);
            if delete {
                rows.remove(1);
            } else {
                rows[1][2] = string("Other.dat");
            }
            let (_, patch) = updated_package(&base, PATCH, changed);
            dir.save("fix.msp", &patch);
            let mut count = u32::MAX;
            let mut records = null_mut();
            assert_eq!(
                MsiGetPatchFileListW(
                    to_wide_z(PRODUCT).as_ptr(),
                    to_wide_z(PACKAGE).as_ptr(),
                    &mut count,
                    &mut records,
                ),
                ERROR_FUNCTION_FAILED
            );
            expect_error(ERROR_FUNCTION_FAILED);
            assert_eq!(count, u32::MAX);
            assert!(records.is_null());
        }
    }
}

#[test]
fn package_inputs_reject_aliases_before_reading_or_charging_a_budget() {
    use std::os::unix::fs::symlink;
    let dir = Folder::new();
    dir.save("fix.msp", b"contents");
    symlink("fix.msp", dir.root.join("alias.msp")).unwrap();
    symlink(".", dir.root.join("redirect")).unwrap();
    let _root =
        crate::path::tests::scoped_mount_for_test(r"T:\RootAlias", std::path::Path::new("/"));
    let error = ERROR_PATCH_PACKAGE_OPEN_FAILED;
    let mut budget = 8;
    for invalid in [
        r"T:\RootAlias\fix.msp",
        r"P:\PatchList\alias.msp",
        r"P:\PatchList\redirect\fix.msp",
        r"P:\PatchList\..\fix.msp",
        r"P:\PatchList\unavailable.msp",
    ] {
        assert_eq!(
            package_bytes(invalid, &mut budget, error),
            Err(error),
            "{invalid}"
        );
        assert_eq!(budget, 8);
    }
    assert_eq!(
        package_bytes(PACKAGE, &mut budget, error).unwrap(),
        b"contents"
    );
    assert_eq!(budget, 0);
    assert_eq!(
        package_bytes(PACKAGE, &mut budget, error),
        Err(ERROR_OUTOFMEMORY)
    );
}

#[test]
fn new_components_require_one_consistent_installed_directory() {
    use FieldVal::{Int, Null};
    const EXTRA: &str = "{EB2D2E33-95FC-4962-9D51-70FD989FF604}";
    const OTHER: &str = "{38F58D84-D12E-4D03-BBF0-E8FC3AB2F782}";

    fn add_component(db: &mut MsiDatabase, id: &str, code: &str, filename: &str) {
        let file = format!("{id}File");
        db.tables.get_mut("Component").unwrap().rows.push(vec![
            string(id),
            string(code),
            string("APPDIR"),
            Int(0),
            Null,
            string(&file),
        ]);
        let rows = &mut db.tables.get_mut("File").unwrap().rows;
        rows.push(vec![
            string(&file),
            string(id),
            string(filename),
            Int(100),
            Null,
            Null,
            Int(0),
            Int(rows.len() as i32 + 1),
        ]);
    }

    unsafe {
        let dir = Folder::new();
        let mut base = database();
        add_component(&mut base, "Alternate", OTHER, "Other.exe");
        table(
            &mut base,
            "Directory",
            1,
            &[
                ("Directory", "s72"),
                ("Directory_Parent", "S72"),
                ("DefaultDir", "l255"),
            ],
            vec![
                vec![string("TARGETDIR"), Null, string("SourceDir")],
                vec![string("APPDIR"), string("TARGETDIR"), string("Default")],
                vec![string("OTHERDIR"), string("TARGETDIR"), string("Default")],
            ],
        );
        dir.save("cached.msi", &compound::write::package(&base).unwrap());
        let _product = Fixture::machine_product(PRODUCT, CACHE);
        let mut added = base.clone();
        add_component(&mut added, "Additional", EXTRA, "ITEM~1.TXT|New Item.txt");
        let probe = |updated: &MsiDatabase| {
            let (_, patch) = updated_package(&base, PATCH, updated.clone());
            dir.save("fix.msp", &patch);
            paths(PRODUCT, &[PACKAGE])
        };
        assert_eq!(probe(&added), Err(ERROR_UNKNOWN_COMPONENT));
        let _installed = registered_component();
        let expected = [r"P:\Installed\New Item.txt"];
        assert_eq!(probe(&added).unwrap(), expected);
        // An unregistered baseline component is different from an insertion.
        let mut unregistered = base.clone();
        unregistered.tables.get_mut("File").unwrap().rows[3][3] = Int(104);
        assert_eq!(probe(&unregistered), Err(ERROR_UNKNOWN_COMPONENT));
        // Identical authored defaults cannot establish installed identity.
        let mut elsewhere = added.clone();
        elsewhere.tables.get_mut("Component").unwrap().rows[2][2] = string("OTHERDIR");
        assert_eq!(probe(&elsewhere), Err(ERROR_UNKNOWN_COMPONENT));
        // A NULL Current value in the transform preview can also mean
        // that an existing component had no condition before the change.
        let mut changed = added.clone();
        changed.tables.get_mut("Component").unwrap().rows[0][4] = string("NEW_CONDITION");
        assert_eq!(probe(&changed), Err(ERROR_FUNCTION_FAILED));
        let mut changed = added.clone();
        changed.tables.get_mut("Directory").unwrap().rows[0][1] = string("OTHERDIR");
        assert_eq!(probe(&changed), Err(ERROR_FUNCTION_FAILED));
        let mut conditional = added.clone();
        conditional.tables.get_mut("Component").unwrap().rows[2][4] = string("ENABLE_EXTRA");
        assert_eq!(probe(&conditional), Err(ERROR_FUNCTION_FAILED));
        let mut optional = added.clone();
        optional.tables.get_mut("Component").unwrap().rows[2][3] = Int(2);
        assert_eq!(probe(&optional), Err(ERROR_FUNCTION_FAILED));
        let mut reused = added.clone();
        reused.tables.get_mut("Component").unwrap().rows[2][1] = string(COMPONENT);
        assert_eq!(probe(&reused), Err(ERROR_BAD_CONFIGURATION));
        let key = packed(PRODUCT).unwrap();
        let alternate = Fixture::with_value(
            format!(
                r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Components\{}",
                packed(OTHER).unwrap()
            ),
            &key,
            r"P:\Conflicting\Other.exe",
        );
        assert_eq!(probe(&added), Err(ERROR_FUNCTION_FAILED));
        alternate.set(&key, 1, r"P:\Installed\Other.exe");
        assert_eq!(probe(&added).unwrap(), expected);
    }
}
