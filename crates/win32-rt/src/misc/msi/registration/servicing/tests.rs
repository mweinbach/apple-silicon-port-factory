// Synthetic compound documents only. The patch summary and paired transform
// helpers are shared with file-list and applicability tests.
use super::super::tests::Fixture;
use super::*;
use crate::kernel32::threads::CloseHandle;
use std::io::{Cursor, Write};
use std::ptr::null;

const PRODUCT: &str = "{4E1732B2-AC34-4D23-8A4E-97A9A9FC854A}";
const FIRST: &str = "{AA715F39-B131-481D-81BE-4832082FCEA2}";
const SECOND: &str = "{295161F9-908C-4336-844B-EE771A87450F}";
const UPGRADE: &str = "{334930AC-68CB-4BC4-B8F1-8BE7604A9C33}";
const PATH: &str = r"Q:\client.msi";
const ONE: &str = r"Q:\one.msp";
const TWO: &str = r"Q:\two.msp";

fn base() -> MsiDatabase {
    let mut db = MsiDatabase::new(None, false);
    db.codepage = 1252;
    for (key, value) in [
        ("ProductCode", PRODUCT),
        ("ProductVersion", "1.0.0"),
        ("ProductLanguage", "1033"),
        ("UpgradeCode", UPGRADE),
    ] {
        assert_eq!(db.set_property(key, Some(value)), 0);
    }
    db
}

// An actual MsiPatchMetadata table in the MSP itself. The Company key is
// nullable and each physical table is stored column by column.
fn metadata(bytes: Vec<u8>) -> Vec<u8> {
    let mut file = ms_cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
    let mut pool = vec![0; 4];
    let mut data = Vec::new();
    for text in [
        "MsiPatchMetadata",
        "Company",
        "Property",
        "Value",
        "AllowRemoval",
        "1",
        "DisplayName",
        "Test update",
    ] {
        pool.extend_from_slice(&(text.len() as u16).to_le_bytes());
        pool.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(text.as_bytes());
    }
    let words = |values: &[u16]| {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    };
    let columns = words(&[
        1, 1, 1, 0x8001, 0x8002, 0x8003, 2, 3, 4, 0xbd00, 0xad00, 0x8d00,
    ]);
    for (table, content) in [
        ("_StringPool", pool),
        ("_StringData", data),
        ("_Tables", words(&[1])),
        ("_Columns", columns),
        ("MsiPatchMetadata", words(&[0, 0, 5, 7, 6, 8])),
    ] {
        file.create_stream(compound::encode(table, true).unwrap())
            .unwrap()
            .write_all(&content)
            .unwrap();
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}

fn update(base: &MsiDatabase, id: &str, version: &str, bad: bool) -> (MsiDatabase, Vec<u8>) {
    let mut changed = base.clone();
    changed.set_property("ProductVersion", Some(version));
    if bad {
        changed.set_property("ALLUSERS", Some("1"));
    }
    let primary = interchange::test_mst(base, &changed);
    let mut companion = changed.clone();
    companion.set_property("PATCHNEWPACKAGECODE", Some(id));
    let secondary = interchange::test_mst(&changed, &companion);
    let msp = interchange::test_msp(id, PRODUCT, "Update", &primary, &secondary);
    (companion, msp)
}

unsafe fn open_version() -> String {
    let mut h = 0;
    assert_eq!(MsiOpenProductW(to_wide_z(PRODUCT).as_ptr(), &mut h), 0);
    let mut buf = [0u16; 64];
    let mut count = 64;
    assert_eq!(
        MsiGetPropertyW(
            h,
            to_wide_z("ProductVersion").as_ptr(),
            buf.as_mut_ptr(),
            &mut count
        ),
        0
    );
    assert_eq!(MsiCloseHandle(h), 0);
    String::from_utf16(&buf[..count as usize]).unwrap()
}

unsafe fn begin() -> MSIHANDLE {
    let (mut tx, mut event) = (0, null_mut());
    assert_eq!(
        MsiBeginTransactionA(b"patch\0".as_ptr(), 0, &mut tx, &mut event),
        0
    );
    assert_eq!(CloseHandle(event), TRUE);
    tx
}

unsafe fn attribute(patch: &str, key: &str) -> String {
    let mut buf = [0u16; 128];
    let mut size = 128;
    assert_eq!(
        MsiGetPatchInfoExW(
            to_wide_z(patch).as_ptr(),
            to_wide_z(PRODUCT).as_ptr(),
            null(),
            4,
            to_wide_z(key).as_ptr(),
            buf.as_mut_ptr(),
            &mut size
        ),
        0
    );
    String::from_utf16(&buf[..size as usize]).unwrap()
}

#[test]
fn publication_uninstall_and_rollback_change_only_guest_registration_and_product_sessions() {
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let db = base();
    let original = compound::write::package(&db).unwrap();
    let (_, delta) = update(&db, FIRST, "1.0.1", false);
    let patch = metadata(delta);
    std::fs::write(root.0.join("client.msi"), &original).unwrap();
    std::fs::write(root.0.join("one.msp"), &patch).unwrap();
    let product = to_wide_z(PRODUCT);
    let file = to_wide_z(ONE);
    let code = to_wide_z(FIRST);
    unsafe {
        let _keys = Fixture::machine_product(PRODUCT, PATH);
        assert_eq!(open_version(), "1.0.0");
        assert_eq!(
            MsiRemovePatchesW(code.as_ptr(), product.as_ptr(), 2, null()),
            ERROR_UNKNOWN_PATCH
        );
        assert_eq!(
            MsiApplyPatchW(file.as_ptr(), product.as_ptr(), 2, null()),
            0
        );
        assert_eq!(open_version(), "1.0.1");
        assert_eq!(attribute(FIRST, "State"), "1");
        assert_eq!(attribute(FIRST, "Uninstallable"), "1");
        assert_eq!(attribute(FIRST, "DisplayName"), "Test update");
        assert_eq!(attribute(FIRST, "LocalPackage"), ONE);
        assert_eq!(attribute(FIRST, "Transforms"), ":Update;:#Update");
        assert_eq!(attribute(FIRST, "InstallDate").len(), 8);
        assert_eq!(
            product::property(PRODUCT, None, None, "VersionString").as_deref(),
            Ok("1.0.1")
        );
        assert_eq!(
            patch::applied_for(PRODUCT, None, 4).unwrap(),
            [(FIRST.to_owned(), ONE.to_owned())]
        );
        let tx = begin();
        assert_eq!(
            MsiRemovePatchesW(file.as_ptr(), product.as_ptr(), 2, null()),
            0
        );
        assert_eq!(open_version(), "1.0.0");
        assert!(patch::applied_for(PRODUCT, None, 4).unwrap().is_empty());
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(open_version(), "1.0.1");
        assert_eq!(attribute(FIRST, "State"), "1");
        assert_eq!(
            MsiRemovePatchesA(
                format!("{FIRST}\0").as_ptr(),
                format!("{PRODUCT}\0").as_ptr(),
                2,
                null()
            ),
            0
        );
        assert_eq!(open_version(), "1.0.0");
        assert_eq!(
            product::property(PRODUCT, None, None, "VersionString").as_deref(),
            Ok("")
        );
        assert!(patch::applied_for(PRODUCT, None, 4).unwrap().is_empty());
        let tx = begin();
        assert_eq!(
            MsiApplyPatchA(
                format!("{ONE}\0").as_ptr(),
                null(),
                0,
                b"REINSTALL=ALL\0".as_ptr()
            ),
            0
        );
        assert_eq!(open_version(), "1.0.1");
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(open_version(), "1.0.0");
    }
    assert_eq!(std::fs::read(root.0.join("client.msi")).unwrap(), original);
    assert_eq!(std::fs::read(root.0.join("one.msp")).unwrap(), patch);
}

#[test]
fn paired_transform_order_dependencies_no_op_and_nonremovable_patch() {
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let db = base();
    let (one, delta1) = update(&db, FIRST, "1.1.0", false);
    let (_, delta2) = update(&one, SECOND, "1.2.0", false);
    std::fs::write(
        root.0.join("client.msi"),
        compound::write::package(&db).unwrap(),
    )
    .unwrap();
    std::fs::write(root.0.join("one.msp"), metadata(delta1)).unwrap();
    std::fs::write(root.0.join("two.msp"), delta2).unwrap();
    let paths = to_wide_z(&format!("{ONE}; {TWO}"));
    let product = to_wide_z(PRODUCT);
    unsafe {
        let _keys = Fixture::machine_product(PRODUCT, PATH);
        let tx = begin();
        // The second transform alone is valid but needs a different baseline.
        assert_eq!(
            MsiApplyMultiplePatchesA(format!("{TWO}\0").as_ptr(), null(), null()),
            0
        );
        assert_eq!(
            MsiApplyPatchW(to_wide_z(TWO).as_ptr(), null(), 0, null()),
            ERROR_PATCH_TARGET_NOT_FOUND
        );
        assert_eq!(open_version(), "1.0.0");
        assert_eq!(
            MsiApplyMultiplePatchesW(paths.as_ptr(), product.as_ptr(), null()),
            0
        );
        assert_eq!(open_version(), "1.2.0");
        assert_eq!(attribute(SECOND, "Uninstallable"), "0");
        assert_eq!(
            MsiRemovePatchesW(to_wide_z(SECOND).as_ptr(), product.as_ptr(), 2, null()),
            ERROR_PATCH_REMOVAL_UNSUPPORTED
        );
        assert_eq!(
            MsiRemovePatchesW(to_wide_z(FIRST).as_ptr(), product.as_ptr(), 2, null()),
            ERROR_PATCH_NO_SEQUENCE
        );
        assert_eq!(open_version(), "1.2.0");
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(open_version(), "1.0.0");
    }
}

#[test]
fn invalid_inputs_and_unsupported_transforms_preserve_the_baseline() {
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let db = base();
    let (changed, first) = update(&db, FIRST, "1.1.0", false);
    let (_, second) = update(&changed, SECOND, "1.2.0", true);
    std::fs::write(
        root.0.join("client.msi"),
        compound::write::package(&db).unwrap(),
    )
    .unwrap();
    std::fs::write(root.0.join("one.msp"), first).unwrap();
    std::fs::write(root.0.join("two.msp"), second).unwrap();
    let product = to_wide_z(PRODUCT);
    let file = to_wide_z(ONE);
    unsafe {
        assert_eq!(
            MsiApplyPatchA(null(), null(), 0, null()),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiApplyPatchW(file.as_ptr(), product.as_ptr(), 0, null()),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiApplyMultiplePatchesA(b"x\0".as_ptr(), null(), b"\0".as_ptr()),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiApplyPatchW(file.as_ptr(), product.as_ptr(), 2, null()),
            ERROR_UNKNOWN_PRODUCT
        );
        let _keys = Fixture::machine_product(PRODUCT, PATH);
        let paths = to_wide_z(&format!("{ONE};{TWO}"));
        assert_eq!(
            MsiApplyMultiplePatchesW(paths.as_ptr(), product.as_ptr(), null()),
            ERROR_PATCH_PACKAGE_UNSUPPORTED
        );
        assert!(patch::applied_for(PRODUCT, None, 4).unwrap().is_empty());
        assert_eq!(open_version(), "1.0.0");
        std::fs::write(root.0.join("two.msp"), b"not an MSP").unwrap();
        assert_eq!(
            MsiApplyMultiplePatchesW(paths.as_ptr(), product.as_ptr(), null()),
            ERROR_PATCH_PACKAGE_INVALID
        );
        assert_eq!(open_version(), "1.0.0");
    }
}

#[test]
fn conflicting_cache_policy_or_replaced_package_preserves_registration() {
    const POLICY: &str = r"Software\Policies\Microsoft\Windows\Installer";
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let db = base();
    let client = root.0.join("client.msi");
    let file = root.0.join("one.msp");
    let original = compound::write::package(&db).unwrap();
    let (updated, delta) = update(&db, FIRST, "1.2.0", false);
    let msp = metadata(delta);
    std::fs::write(&client, &original).unwrap();
    std::fs::write(&file, &msp).unwrap();
    let package = to_wide_z(ONE);
    let product = to_wide_z(PRODUCT);
    let patch = to_wide_z(FIRST);
    let apply_one = || unsafe { MsiApplyPatchW(package.as_ptr(), product.as_ptr(), 2, null()) };
    let remove_one = || unsafe { MsiRemovePatchesW(patch.as_ptr(), product.as_ptr(), 2, null()) };
    let policy = |name| {
        transaction::snapshot()
            .publish(|journal| journal.dword(HKLM, POLICY, name, 1))
            .unwrap();
    };
    unsafe {
        let _registration = Fixture::machine_product(PRODUCT, PATH);
        let cache = format!(
            r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Patches\{}",
            packed(FIRST).unwrap()
        );
        // Even the exact same path in an unrelated cache must survive.
        {
            let _external = Fixture::with_value(cache.clone(), "LocalPackage", ONE);
            assert_eq!(apply_one(), ERROR_PATCH_PACKAGE_UNSUPPORTED);
            assert_eq!(open_version(), "1.0.0");
            assert!(patch::applied_for(PRODUCT, None, 4).unwrap().is_empty());
            assert_eq!(
                Key::open(HKLM, &cache)
                    .unwrap()
                    .text("LocalPackage")
                    .unwrap()
                    .as_deref(),
                Some(ONE)
            );
        }
        let tx = begin();
        policy("DisablePatch");
        assert_eq!(apply_one(), ERROR_PATCH_PACKAGE_REJECTED);
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(open_version(), "1.0.0");
        let tx = begin();
        assert_eq!(apply_one(), 0);
        assert_eq!(MsiEndTransaction(1), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(open_version(), "1.2.0");
        let tx = begin();
        policy("DisablePatchUninstall");
        assert_eq!(remove_one(), ERROR_PATCH_REMOVAL_DISALLOWED);
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(open_version(), "1.2.0");
        std::fs::write(&client, compound::write::package(&updated).unwrap()).unwrap();
        let mut package_handle = u32::MAX;
        assert_eq!(
            MsiOpenProductW(product.as_ptr(), &mut package_handle),
            ERROR_BAD_CONFIGURATION
        );
        assert_eq!(package_handle, 0);
        assert_eq!(remove_one(), ERROR_BAD_CONFIGURATION);
        assert_eq!(attribute(FIRST, "State"), "1");
        std::fs::write(&client, original).unwrap();
        let (_, different) = update(&db, FIRST, "2.0.0", false);
        std::fs::write(&file, metadata(different)).unwrap();
        assert_eq!(
            MsiRemovePatchesW(package.as_ptr(), product.as_ptr(), 2, null()),
            ERROR_PATCH_PACKAGE_INVALID
        );
        assert_eq!(open_version(), "1.2.0");
        std::fs::write(&file, msp).unwrap();
        assert_eq!(remove_one(), 0);
        assert_eq!(open_version(), "1.0.0");
    }
}

#[test]
fn registered_transform_precedes_patches_and_its_content_is_part_of_the_baseline() {
    use std::fs;
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let db = base();
    let mut changed = db.clone();
    changed.set_property("ProductVersion", Some("1.0.5"));
    let transform = interchange::test_mst(&db, &changed);
    let (_, delta) = update(&changed, FIRST, "1.3.0", false);
    fs::write(
        root.0.join("client.msi"),
        compound::write::package(&db).unwrap(),
    )
    .unwrap();
    fs::write(root.0.join("one.msp"), metadata(delta)).unwrap();
    let product = to_wide_z(PRODUCT);
    let file = to_wide_z(ONE);
    let code = to_wide_z(FIRST);
    unsafe {
        let keys = Fixture::machine_product(PRODUCT, PATH);
        keys[2].set("Transforms", 1, r"|Q:\config.mst");
        let tx = begin();
        assert_eq!(
            MsiApplyPatchW(file.as_ptr(), product.as_ptr(), 2, null()),
            1624
        );
        fs::write(root.0.join("config.mst"), &transform).unwrap();
        assert_eq!(open_version(), "1.0.5");
        assert_eq!(
            MsiApplyPatchW(file.as_ptr(), product.as_ptr(), 2, null()),
            0
        );
        assert_eq!(open_version(), "1.3.0");
        changed.set_property("ProductVersion", Some("1.0.6"));
        fs::write(
            root.0.join("config.mst"),
            interchange::test_mst(&db, &changed),
        )
        .unwrap();
        assert_eq!(
            MsiRemovePatchesW(code.as_ptr(), product.as_ptr(), 2, null()),
            ERROR_BAD_CONFIGURATION
        );
        assert_eq!(attribute(FIRST, "State"), "1");
        fs::write(root.0.join("config.mst"), &transform).unwrap();
        assert_eq!(
            MsiRemovePatchesW(code.as_ptr(), product.as_ptr(), 2, null()),
            0
        );
        assert_eq!(open_version(), "1.0.5");
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(open_version(), "1.0.5");
    }
}

#[test]
fn servicing_honors_ordered_launch_conditions_and_patch_removal_properties() {
    use feature::insert_test_rows as table;
    use FieldVal::{Int, Null, Str};
    let s = |text: &str| Str(text.to_string());
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let mut db = base();
    db.set_property("ALLOWUPDATE", Some("0"));
    db.set_property("ALLOWREMOVE", Some("0"));
    db.set_property("EXECUTEEXTRA", Some("0"));
    table(
        &mut db,
        "LaunchCondition",
        &["Condition", "Description"],
        vec![
            vec![s("NOT PATCH OR ALLOWUPDATE = 1"), s("Update blocked")],
            vec![
                s("NOT MSIPATCHREMOVE OR (MsiPatchRemovalList AND ALLOWREMOVE = 1)"),
                s("Removal blocked"),
            ],
        ],
    );
    table(
        &mut db,
        "InstallExecuteSequence",
        &["Action", "Condition", "Sequence"],
        vec![
            vec![s("InstallFinalize"), Null, Int(6600)],
            vec![s("PublishProduct"), s("Installed"), Int(6400)],
            vec![s("InstallInitialize"), Null, Int(1500)],
            vec![s("ExtraAction"), s("EXECUTEEXTRA = 1"), Int(1200)],
            vec![s("LaunchConditions"), Null, Int(100)],
        ],
    );
    let (_, delta) = update(&db, FIRST, "1.1.0", false);
    let original = compound::write::package(&db).unwrap();
    let file = root.0.join("client.msi");
    std::fs::write(&file, &original).unwrap();
    std::fs::write(root.0.join("one.msp"), metadata(delta)).unwrap();
    let product = to_wide_z(PRODUCT);
    let msp = to_wide_z(ONE);
    let patch = to_wide_z(FIRST);
    unsafe {
        let _registration = Fixture::machine_product(PRODUCT, PATH);
        let tx = begin();
        let apply = |line: &str| {
            MsiApplyMultiplePatchesW(msp.as_ptr(), product.as_ptr(), to_wide_z(line).as_ptr())
        };
        let remove = |line: &str| {
            MsiRemovePatchesW(
                patch.as_ptr(),
                product.as_ptr(),
                2,
                to_wide_z(line).as_ptr(),
            )
        };
        assert_eq!(apply("ALLOWUPDATE=0"), ERROR_INSTALL_FAILURE);
        assert_eq!(
            apply("ALLOWUPDATE=1 EXECUTEEXTRA=1"),
            ERROR_PATCH_PACKAGE_UNSUPPORTED
        );
        assert_eq!(
            apply("ALLOWUPDATE=1 ALLUSERS=1"),
            ERROR_PATCH_PACKAGE_UNSUPPORTED
        );
        assert_eq!(open_version(), "1.0.0");
        assert!(patch::applied_for(PRODUCT, None, 4).unwrap().is_empty());
        assert_eq!(apply("ALLOWUPDATE=1 PATCH=ignored"), 0);
        assert_eq!(open_version(), "1.1.0");
        assert_eq!(remove("ALLOWREMOVE=0"), ERROR_INSTALL_FAILURE);
        assert_eq!(
            remove("ALLOWREMOVE=1 EXECUTEEXTRA=1"),
            ERROR_PATCH_REMOVAL_UNSUPPORTED
        );
        assert_eq!(open_version(), "1.1.0");
        assert_eq!(remove("ALLOWREMOVE=1"), 0);
        assert_eq!(open_version(), "1.0.0");
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(open_version(), "1.0.0");
    }
    assert_eq!(std::fs::read(file).unwrap(), original);
}
