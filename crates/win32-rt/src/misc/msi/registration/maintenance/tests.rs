use super::super::tests::Fixture;
use super::*;
use crate::kernel32::threads::CloseHandle;
use feature::insert_test_rows as table;
use std::ptr::null;
use FieldVal::{Int, Null};

const PRODUCT: &str = "{4ABE732B-F6EE-4A5E-ADDF-E7EEB78A01BD}";
const COMPONENT: &str = "{ABD03652-54B4-4D05-8EA0-86678DDDD734}";
const CACHE: &str = r"Q:\local.msi";

fn s(name: &str) -> FieldVal {
    FieldVal::Str(name.to_owned())
}

fn package() -> MsiDatabase {
    let mut db = MsiDatabase::new(None, false);
    db.set_property("TARGETDIR", Some(r"Q:\"));
    db.set_property("ProductCode", Some(PRODUCT));
    db.set_property("ProductID", Some("Guest"));
    table(
        &mut db,
        "CustomAction",
        &["Action", "Type", "Source", "Target"],
        vec![vec![
            s("FirstRun"),
            Int(51),
            s("USERNAME"),
            s("Registered [ProductID]"),
        ]],
    );
    table(
        &mut db,
        "Feature",
        &["Feature", "Feature_Parent", "Level", "Attributes"],
        vec![
            vec![s("Tree"), Null, Int(1), Int(0)],
            vec![s("Leaf"), s("Tree"), Int(1), Int(0)],
            vec![s("FileFeature"), Null, Int(1), Int(0)],
        ],
    );
    table(
        &mut db,
        "Directory",
        &["Directory", "Directory_Parent", "DefaultDir"],
        vec![vec![s("TARGETDIR"), Null, s("SourceDir")]],
    );
    table(
        &mut db,
        "Component",
        &[
            "Component",
            "ComponentId",
            "Directory_",
            "Attributes",
            "KeyPath",
        ],
        vec![vec![
            s("Part"),
            s(COMPONENT),
            s("TARGETDIR"),
            Int(0),
            s("TestFile"),
        ]],
    );
    table(
        &mut db,
        "FeatureComponents",
        &["Feature_", "Component_"],
        vec![vec![s("FileFeature"), s("Part")]],
    );
    table(
        &mut db,
        "File",
        &["File", "Component_", "FileName", "FileSize", "Attributes"],
        vec![vec![
            s("TestFile"),
            s("Part"),
            s("key.dat"),
            Int(0),
            Int(8192),
        ]],
    );
    db
}

#[test]
fn first_run_and_feature_changes_are_visible_to_guest_queries_and_rollback() {
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let db = package();
    let original = compound::write::package(&db).unwrap();
    std::fs::write(root.0.join("local.msi"), &original).unwrap();
    let wide = to_wide_z(PRODUCT);
    let w = wide.as_ptr();
    let ansi = std::ffi::CString::new(PRODUCT).unwrap();
    let a = ansi.as_ptr().cast::<u8>();
    let (mut tx, mut event) = (0, null_mut());
    unsafe {
        let _fixtures = Fixture::machine_product(PRODUCT, CACHE);
        assert_eq!(
            MsiBeginTransactionA(b"modify\0".as_ptr(), 0, &mut tx, &mut event),
            0
        );
        assert_eq!(MsiCollectUserInfoW(w), 0);
        assert_eq!(
            product::property(PRODUCT, None, None, "RegOwner").as_deref(),
            Ok("Registered Guest")
        );
        let tree = b"Tree\0".as_ptr();
        let leaf = to_wide_z("Leaf");
        assert_eq!(MsiConfigureFeatureA(a, tree, INSTALLSTATE_DEFAULT), 0);
        assert_eq!(MsiQueryFeatureStateW(w, leaf.as_ptr()), INSTALLSTATE_LOCAL);
        assert_eq!(MsiReinstallFeatureA(a, tree, 2), 0);
        assert_eq!(
            MsiConfigureFeatureW(w, leaf.as_ptr(), INSTALLSTATE_ABSENT),
            0
        );
        assert_eq!(MsiQueryFeatureStateW(w, leaf.as_ptr()), INSTALLSTATE_ABSENT);
        assert_eq!(
            MsiReinstallFeatureW(w, leaf.as_ptr(), 2),
            ERROR_UNKNOWN_FEATURE
        );
        assert_eq!(MsiQueryFeatureStateA(a, tree), INSTALLSTATE_LOCAL);
        assert_eq!(MsiConfigureFeatureA(a, tree, INSTALLSTATE_ADVERTISED), 0);
        assert_eq!(MsiQueryFeatureStateA(a, tree), INSTALLSTATE_ADVERTISED);
        assert_eq!(
            MsiQueryFeatureStateW(w, leaf.as_ptr()),
            INSTALLSTATE_ADVERTISED
        );
        let file = b"TestFile\0".as_ptr();
        assert_eq!(MsiInstallMissingFileA(a, file), 1612);
        assert!(!root.0.join("key.dat").exists());
        std::fs::write(root.0.join("key.dat"), []).unwrap();
        let component = to_wide_z(COMPONENT);
        assert_eq!(
            MsiInstallMissingComponentW(w, component.as_ptr(), INSTALLSTATE_DEFAULT),
            0
        );
        assert_eq!(MsiInstallMissingFileA(a, file), 0);
        assert_eq!(
            MsiQueryFeatureStateA(a, b"FileFeature\0".as_ptr()),
            INSTALLSTATE_LOCAL
        );
        assert_eq!(
            state::component_path(PRODUCT, COMPONENT, None, 4),
            Ok((INSTALLSTATE_LOCAL, r"Q:\key.dat".into()))
        );
        // Forcing replacement is not a no-op, even if both sizes are zero.
        assert_eq!(
            MsiReinstallFeatureA(a, b"FileFeature\0".as_ptr(), 64),
            ERROR_INSTALL_FAILURE
        );
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(MsiQueryFeatureStateA(a, tree), INSTALLSTATE_UNKNOWN);
        assert_eq!(
            product::property(PRODUCT, None, None, "RegOwner").as_deref(),
            Ok("")
        );
        assert_eq!(
            state::component_path(PRODUCT, COMPONENT, None, 4),
            Err(INSTALLSTATE_UNKNOWN)
        );
    }
    assert_eq!(std::fs::read(root.0.join("local.msi")).unwrap(), original);
}

#[test]
fn maintenance_validates_product_feature_and_component_before_changing_state() {
    let code = to_wide_z(PRODUCT);
    let name = to_wide_z("Feature");
    let comp = std::ffi::CString::new(COMPONENT).unwrap();
    let unknown = std::ffi::CString::new(PRODUCT).unwrap();
    let a = unknown.as_ptr().cast::<u8>();
    unsafe {
        assert_eq!(MsiCollectUserInfoA(a), ERROR_INVALID_PARAMETER);
        assert_eq!(MsiCollectUserInfoW(null()), ERROR_INVALID_PARAMETER);
        assert_eq!(MsiConfigureFeatureA(a, null(), 3), ERROR_INVALID_PARAMETER);
        assert_eq!(
            MsiConfigureFeatureW(code.as_ptr(), name.as_ptr(), 0),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiConfigureFeatureW(code.as_ptr(), name.as_ptr(), 3),
            ERROR_UNKNOWN_PRODUCT
        );
        assert_eq!(
            MsiReinstallFeatureA(a, b"Feature\0".as_ptr(), 0x800),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiReinstallFeatureW(code.as_ptr(), name.as_ptr(), 2),
            ERROR_UNKNOWN_PRODUCT
        );
        assert_eq!(
            MsiInstallMissingComponentA(a, comp.as_ptr().cast(), INSTALLSTATE_ABSENT),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiInstallMissingComponentA(a, comp.as_ptr().cast(), INSTALLSTATE_LOCAL),
            ERROR_UNKNOWN_PRODUCT
        );
        assert_eq!(
            MsiInstallMissingFileW(code.as_ptr(), null()),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiInstallMissingFileW(code.as_ptr(), name.as_ptr()),
            ERROR_UNKNOWN_PRODUCT
        );
    }
}

fn media_package() -> MsiDatabase {
    let mut db = package();
    db.summary.insert(15, SummaryProp::Int(1));
    db.tables.get_mut("Feature").unwrap().rows[2][3] = Int(1);
    let part = &mut db.tables.get_mut("Component").unwrap().rows[0];
    part[2] = s("Bin");
    part[3] = Int(2);
    db.tables.get_mut("Directory").unwrap().rows.push(vec![
        s("Bin"),
        s("TARGETDIR"),
        s("Target:TOOLS|Long tools directory"),
    ]);
    table(
        &mut db,
        "File",
        &[
            "File",
            "Component_",
            "FileName",
            "FileSize",
            "Attributes",
            "Sequence",
        ],
        vec![vec![
            s("TestFile"),
            s("Part"),
            s("K.DAT|Key data.dat"),
            Int(4),
            Int(8192),
            Int(7),
        ]],
    );
    table(
        &mut db,
        "Media",
        &["DiskId", "LastSequence"],
        vec![vec![Int(3), Int(10)], vec![Int(1), Int(6)]],
    );
    db
}

#[test]
fn run_from_source_uses_registered_media_and_does_not_copy_to_the_target() {
    use std::fs;
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let db = media_package();
    fs::write(
        root.0.join("local.msi"),
        compound::write::package(&db).unwrap(),
    )
    .unwrap();
    let source = root.0.join("media/TOOLS/K.DAT");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    let product = to_wide_z(PRODUCT);
    let component = to_wide_z(COMPONENT);
    let feature = to_wide_z("FileFeature");
    let w = product.as_ptr();
    let c = component.as_ptr();
    let f = feature.as_ptr();
    let (mut tx, mut event) = (0, null_mut());
    unsafe {
        let fixtures = Fixture::machine_product(PRODUCT, CACHE);
        assert_eq!(
            MsiBeginTransactionA(b"media\0".as_ptr(), 0, &mut tx, &mut event),
            0
        );
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(MsiConfigureFeatureW(w, f, INSTALLSTATE_SOURCE), 1612);
        fixtures[0].set("InstallSource", 1, r"Q:\media");
        assert_eq!(MsiInstallMissingComponentW(w, c, INSTALLSTATE_SOURCE), 1612);
        fs::write(&source, b"wrong size").unwrap();
        assert_eq!(
            MsiInstallMissingFileW(w, to_wide_z("TestFile").as_ptr()),
            1612
        );
        assert_eq!(MsiQueryFeatureStateW(w, f), INSTALLSTATE_UNKNOWN);
        fs::write(&source, b"data").unwrap();
        assert_eq!(MsiInstallMissingComponentW(w, c, INSTALLSTATE_SOURCE), 0);
        assert_eq!(
            state::component_registration(PRODUCT, COMPONENT, None, 4),
            Ok((true, r"03\TOOLS\K.DAT".to_owned()))
        );
        assert_eq!(MsiQueryFeatureStateW(w, f), INSTALLSTATE_SOURCE);
        let mut state = INSTALLSTATE_UNKNOWN;
        assert_eq!(MsiQueryComponentStateW(w, null(), 4, c, &mut state), 0);
        assert_eq!(state, INSTALLSTATE_SOURCE);
        let mut path = [0u16; 80];
        let mut length = 80;
        assert_eq!(
            MsiGetComponentPathW(w, c, path.as_mut_ptr(), &mut length),
            INSTALLSTATE_SOURCE
        );
        assert_eq!(
            String::from_utf16(&path[..length as usize]).unwrap(),
            r"Q:\media\TOOLS\K.DAT"
        );
        assert_eq!(MsiConfigureFeatureW(w, f, INSTALLSTATE_SOURCE), 0);
        assert_eq!(MsiReinstallFeatureW(w, f, 2), 0);
        assert_eq!(MsiInstallMissingFileW(w, to_wide_z("TestFile").as_ptr()), 0);
        fs::rename(&source, root.0.join("original")).unwrap();
        length = 80;
        assert_eq!(
            MsiGetComponentPathW(w, c, path.as_mut_ptr(), &mut length),
            INSTALLSTATE_SOURCEABSENT
        );
        assert_eq!(MsiReinstallFeatureW(w, f, 2), 1612);
        assert_eq!(MsiQueryFeatureStateW(w, f), INSTALLSTATE_SOURCE);
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(MsiQueryFeatureStateW(w, f), INSTALLSTATE_UNKNOWN);
        assert_eq!(
            state::component_registration(PRODUCT, COMPONENT, None, 4),
            Err(INSTALLSTATE_UNKNOWN)
        );
    }
    assert!(!root.0.join("Target").exists());
    assert_eq!(fs::read(root.0.join("original")).unwrap(), b"data");
}

#[test]
fn first_run_and_feature_costs_use_the_registered_transform() {
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let mut db = package();
    db.set_property("ProductVersion", Some("1.0.0"));
    db.set_property("ProductLanguage", Some("1033"));
    db.set_property(
        "UpgradeCode",
        Some("{39E930AC-68CB-4BC4-B8F1-8BE7604A9C33}"),
    );
    let mut changes = db.clone();
    changes.set_property("ProductID", Some("Transformed"));
    changes.tables.get_mut("Feature").unwrap().rows[1][2] = Int(0);
    std::fs::write(
        root.0.join("local.msi"),
        compound::write::package(&db).unwrap(),
    )
    .unwrap();
    let (mut tx, mut event) = (0, null_mut());
    let name = to_wide_z(PRODUCT);
    let w = name.as_ptr();
    let tree = to_wide_z("Tree");
    unsafe {
        let keys = Fixture::machine_product(PRODUCT, CACHE);
        keys[0].set("InstallSource", 1, r"Q:\");
        keys[2].set("Transforms", 1, "change.mst");
        assert_eq!(
            MsiBeginTransactionA(b"mst\0".as_ptr(), 0, &mut tx, &mut event),
            0
        );
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(
            MsiConfigureFeatureW(w, tree.as_ptr(), INSTALLSTATE_LOCAL),
            1624
        );
        std::fs::write(
            root.0.join("change.mst"),
            interchange::test_mst(&db, &changes),
        )
        .unwrap();
        assert_eq!(MsiCollectUserInfoW(w), 0);
        assert_eq!(
            product::property(PRODUCT, None, None, "RegOwner").as_deref(),
            Ok("Registered Transformed")
        );
        assert_eq!(
            MsiConfigureFeatureW(w, tree.as_ptr(), INSTALLSTATE_LOCAL),
            0
        );
        assert_eq!(MsiQueryFeatureStateW(w, tree.as_ptr()), INSTALLSTATE_LOCAL);
        assert_eq!(
            MsiQueryFeatureStateW(w, to_wide_z("Leaf").as_ptr()),
            INSTALLSTATE_UNKNOWN
        );
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(
            MsiQueryFeatureStateW(w, tree.as_ptr()),
            INSTALLSTATE_UNKNOWN
        );
    }
}

#[test]
fn maintenance_runs_authored_conditions_in_order_before_publication() {
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let mut db = package();
    table(
        &mut db,
        "InstallExecuteSequence",
        &["Action", "Condition", "Sequence"],
        vec![
            vec![s("InstallFinalize"), Null, Int(6600)],
            vec![s("PublishFeatures"), Null, Int(6300)],
            vec![s("InstallInitialize"), Null, Int(1500)],
            vec![s("CostFinalize"), Null, Int(1000)],
            vec![s("FileCost"), Null, Int(900)],
            vec![s("CostInitialize"), Null, Int(800)],
            vec![s("FirstRun"), Null, Int(120)],
            vec![s("LaunchConditions"), Null, Int(130)],
            vec![s("DoNotLaunch"), s("NOT Installed"), Int(132)],
            vec![s("Inactive"), Null, Int(0)],
        ],
    );
    table(
        &mut db,
        "LaunchCondition",
        &["Condition", "Description"],
        vec![vec![s("0"), s("test")]],
    );
    let cache = root.0.join("local.msi");
    let save =
        |db: &MsiDatabase| std::fs::write(&cache, compound::write::package(db).unwrap()).unwrap();
    save(&db);
    let product = to_wide_z(PRODUCT);
    let feature = to_wide_z("Tree");
    let (mut tx, mut event) = (0, null_mut());
    unsafe {
        let _fixtures = Fixture::machine_product(PRODUCT, CACHE);
        assert_eq!(
            MsiBeginTransactionA(b"sequence\0".as_ptr(), 0, &mut tx, &mut event),
            0
        );
        assert_eq!(CloseHandle(event), TRUE);
        let configure =
            || MsiConfigureFeatureW(product.as_ptr(), feature.as_ptr(), INSTALLSTATE_LOCAL);
        let state = || MsiQueryFeatureStateW(product.as_ptr(), feature.as_ptr());
        assert_eq!(configure(), ERROR_INSTALL_FAILURE);
        assert_eq!(state(), INSTALLSTATE_UNKNOWN);
        db.tables.get_mut("LaunchCondition").unwrap().rows[0][0] =
            s("USERNAME = \"Registered Guest\" AND ADDLOCAL = \"Tree\"");
        let set_guard = |db: &mut MsiDatabase, guard: &str| {
            db.tables.get_mut("InstallExecuteSequence").unwrap().rows[8][1] = s(guard);
            save(db);
        };
        set_guard(&mut db, "Installed");
        assert_eq!(configure(), 1626);
        assert_eq!(state(), INSTALLSTATE_UNKNOWN);
        set_guard(&mut db, "1 AND (");
        assert_eq!(configure(), ERROR_FUNCTION_FAILED);
        assert_eq!(state(), INSTALLSTATE_UNKNOWN);
        set_guard(&mut db, "NOT Installed");
        assert_eq!(configure(), ERROR_SUCCESS);
        assert_eq!(state(), INSTALLSTATE_LOCAL);
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(state(), INSTALLSTATE_UNKNOWN);
    }
}

#[test]
fn source_deregistration_preserves_other_features_and_media() {
    use std::fs;
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let mut db = media_package();
    db.tables
        .get_mut("Feature")
        .unwrap()
        .rows
        .push(vec![s("Shared"), Null, Int(1), Int(1)]);
    db.tables
        .get_mut("FeatureComponents")
        .unwrap()
        .rows
        .push(vec![s("Shared"), s("Part")]);
    fs::write(
        root.0.join("local.msi"),
        compound::write::package(&db).unwrap(),
    )
    .unwrap();
    let source = root.0.join("media/TOOLS/K.DAT");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, b"data").unwrap();
    let name = to_wide_z(PRODUCT);
    let (mut tx, mut event) = (0, null_mut());
    unsafe {
        let fixtures = Fixture::machine_product(PRODUCT, CACHE);
        fixtures[0].set("InstallSource", 1, r"Q:\media");
        assert_eq!(
            MsiBeginTransactionA(b"detach\0".as_ptr(), 0, &mut tx, &mut event),
            0
        );
        assert_eq!(CloseHandle(event), TRUE);
        let configure = |feature: &str, request| {
            MsiConfigureFeatureW(name.as_ptr(), to_wide_z(feature).as_ptr(), request)
        };
        let state =
            |feature: &str| MsiQueryFeatureStateW(name.as_ptr(), to_wide_z(feature).as_ptr());
        assert_eq!(configure("FileFeature", INSTALLSTATE_SOURCE), 0);
        assert_eq!(configure("Shared", INSTALLSTATE_SOURCE), 0);
        assert_eq!(configure("FileFeature", INSTALLSTATE_ABSENT), 0);
        assert_eq!(state("FileFeature"), INSTALLSTATE_ABSENT);
        assert_eq!(state("Shared"), INSTALLSTATE_SOURCE);
        assert_eq!(configure("Shared", INSTALLSTATE_ADVERTISED), 0);
        assert_eq!(state("Shared"), INSTALLSTATE_ADVERTISED);
        assert_eq!(
            state::component_registration(PRODUCT, COMPONENT, None, 4),
            Err(INSTALLSTATE_UNKNOWN)
        );
        assert_eq!(fs::read(&source).unwrap(), b"data");
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(state("Shared"), INSTALLSTATE_UNKNOWN);
        assert_eq!(state("FileFeature"), INSTALLSTATE_UNKNOWN);
        assert_eq!(fs::read(&source).unwrap(), b"data");
    }
}
