use super::*;
use crate::kernel32::threads::CloseHandle;
use std::ptr::null;

const PRODUCT: &str = "{28C24086-61F9-440F-B192-BDC130BF25B1}";
const PACKAGE: &str = "{4CC11582-353B-4FA7-BE6F-FE4EB10D103E}";
const UPGRADE: &str = "{D89FD611-C99A-4FDE-AABD-E4F683263375}";

fn image() -> MsiDatabase {
    let mut db = MsiDatabase::new(None, false);
    for (key, value) in [
        ("ProductCode", PRODUCT),
        ("ProductLanguage", "1033"),
        ("ProductVersion", "1.9.17"),
        ("ProductName", "Advertised package"),
        ("UpgradeCode", UPGRADE),
    ] {
        assert_eq!(db.set_property(key, Some(value)), 0);
    }
    db.summary.insert(9, SummaryProp::Str(PACKAGE.into()));
    feature::insert_test_rows(
        &mut db,
        "Feature",
        &["Feature", "Feature_Parent", "Level", "Attributes"],
        vec![
            vec![
                FieldVal::Str("Parent".into()),
                FieldVal::Null,
                FieldVal::Int(1),
                FieldVal::Int(0),
            ],
            vec![
                FieldVal::Str("Child".into()),
                FieldVal::Str("Parent".into()),
                FieldVal::Int(1),
                FieldVal::Int(8),
            ],
        ],
    );
    db
}

#[test]
fn direct_advertisement_publishes_guest_sources_features_and_upgrade_then_rolls_back() {
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let db = image();
    std::fs::write(
        root.0.join("Source.msi"),
        compound::write::package(&db).unwrap(),
    )
    .unwrap();
    let wide = to_wide_z(r"Q:\Source.msi");
    let ansi = b"Q:\\Source.msi\0".as_ptr();
    let (mut tx, mut event) = (0, null_mut());
    unsafe {
        assert_eq!(
            MsiBeginTransactionA(b"advertise\0".as_ptr(), 0, &mut tx, &mut event),
            0
        );
        assert_eq!(
            MsiAdvertiseProductExA(ansi, 1 as LPCSTR, null(), 0, 1, 1),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiAdvertiseProductA(ansi, null(), b":Name\0".as_ptr(), 0),
            ERROR_INSTALL_TRANSFORM_FAILURE
        );
        assert_eq!(
            MsiAdvertiseProductW(wide.as_ptr(), null(), null(), 1031),
            ERROR_INSTALL_LANGUAGE_UNSUPPORTED
        );
        assert_eq!(state::product_state(PRODUCT), INSTALLSTATE_UNKNOWN);
        assert_eq!(
            MsiAdvertiseProductExW(wide.as_ptr(), 1 as LPCWSTR, null(), 1033, 4, 0),
            0
        );
        assert_eq!(state::product_state(PRODUCT), INSTALLSTATE_ADVERTISED);
        assert_eq!(
            state::feature_state(PRODUCT, None, 2, "Parent"),
            Ok(INSTALLSTATE_ADVERTISED)
        );
        assert_eq!(
            state::feature_state(PRODUCT, None, 2, "Child"),
            Ok(INSTALLSTATE_ABSENT)
        );
        let entries = Features::open(PRODUCT).unwrap();
        let mut features = [entries.entry(0).unwrap(), entries.entry(1).unwrap()];
        features.sort();
        assert_eq!(
            features,
            [
                ("Child".into(), "Parent".into()),
                ("Parent".into(), "".into())
            ]
        );
        assert_eq!(entries.entry(2), Err(ERROR_NO_MORE_ITEMS));
        for (key, expected) in [
            ("ProductName", "Advertised package"),
            ("AssignmentType", "0"),
            ("Version", "17367057"),
            ("Language", "1033"),
            ("PackageName", "Source.msi"),
            ("PackageCode", PACKAGE),
        ] {
            assert_eq!(
                product::property(PRODUCT, None, Some(2), key).as_deref(),
                Ok(expected),
                "{key}"
            );
        }
        assert_eq!(
            product::property(PRODUCT, None, Some(2), "LocalPackage"),
            Err(ERROR_UNKNOWN_PROPERTY)
        );
        assert_eq!(product::related_products(UPGRADE).unwrap(), [PRODUCT]);
        drop(entries);
        // Null is the machine assignment flag. Its platform argument is ignored.
        assert_eq!(
            MsiAdvertiseProductExA(ansi, null(), null(), 0, u32::MAX, 0),
            0
        );
        assert_eq!(
            product::property(PRODUCT, None, Some(4), "AssignmentType").as_deref(),
            Ok("1")
        );
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(CloseHandle(event), TRUE);
    }
    assert_eq!(state::product_state(PRODUCT), INSTALLSTATE_UNKNOWN);
    assert!(product::related_products(UPGRADE).unwrap().is_empty());
}

#[test]
fn rejected_package_and_script_requests_have_no_guest_side_effects() {
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let mut db = image();
    feature::insert_test_rows(
        &mut db,
        "Class",
        &["CLSID"],
        vec![vec![FieldVal::Str(PRODUCT.into())]],
    );
    std::fs::write(
        root.0.join("Class.msi"),
        compound::write::package(&db).unwrap(),
    )
    .unwrap();
    let name = b"Q:\\Class.msi\0".as_ptr();
    let file = b"Q:\\ad.aas\0".as_ptr();
    let wide = to_wide_z(r"Q:\ad.aas");
    let mut key = 0x1234usize as HANDLE;
    unsafe {
        assert_eq!(
            MsiAdvertiseProductA(null(), null(), null(), 0),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiAdvertiseProductA(name, null(), null(), 0),
            ERROR_FUNCTION_NOT_CALLED
        );
        assert_eq!(
            MsiAdvertiseProductA(name, file, null(), 0),
            ERROR_CALL_NOT_IMPLEMENTED
        );
        assert_eq!(
            MsiAdvertiseScriptA(file, 2, &mut key, TRUE),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiAdvertiseScriptW(wide.as_ptr(), 0x1ed, &mut key, FALSE),
            ERROR_ACCESS_DENIED
        );
        assert_eq!(
            MsiProcessAdvertiseScriptA(null(), null(), key, FALSE, FALSE),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiProcessAdvertiseScriptW(wide.as_ptr(), null(), key, FALSE, TRUE),
            ERROR_ACCESS_DENIED
        );
    }
    assert_eq!(key as usize, 0x1234);
    assert_eq!(state::product_state(PRODUCT), INSTALLSTATE_UNKNOWN);
    assert!(!root.0.join("ad.aas").exists());
}

#[test]
fn secure_at_source_instance_cache_replays_only_the_advertised_mst_and_rolls_back() {
    use super::super::tests::Fixture;
    use std::fs;
    const NEW: &str = "{3C841132-8620-4C10-B73D-70BB72AA3D01}";
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let db = image();
    let mut delta = db.clone();
    delta.set_property("ProductCode", Some(NEW));
    delta.set_property("ProductName", Some("Private instance"));
    let msi = compound::write::package(&db).unwrap();
    let mst = interchange::test_mst(&db, &delta);
    fs::write(root.0.join("Source.msi"), &msi).unwrap();
    fs::write(root.0.join("Instance.mst"), &mst).unwrap();
    let file = to_wide_z(r"Q:\Source.msi");
    let transforms = to_wide_z("@Instance.mst");
    let mut event = null_mut();
    let mut tx = 0;
    unsafe {
        assert_eq!(
            MsiBeginTransactionA(b"instance\0".as_ptr(), 0, &mut tx, &mut event),
            0
        );
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(
            MsiAdvertiseProductW(file.as_ptr(), null(), transforms.as_ptr(), 0),
            ERROR_INSTALL_TRANSFORM_FAILURE
        );
        assert_eq!(
            MsiAdvertiseProductExW(
                file.as_ptr(),
                null(),
                to_wide_z("@..\\Instance.mst").as_ptr(),
                0,
                0,
                INSTANCE
            ),
            ERROR_INSTALL_TRANSFORM_FAILURE
        );
        assert_eq!(
            MsiAdvertiseProductExW(file.as_ptr(), null(), transforms.as_ptr(), 0, 0, INSTANCE),
            0
        );
        assert_eq!(state::product_state(PRODUCT), INSTALLSTATE_UNKNOWN);
        assert_eq!(state::product_state(NEW), INSTALLSTATE_ADVERTISED);
        assert_eq!(
            product::property(NEW, None, None, "ProductName").as_deref(),
            Ok("Private instance")
        );
        assert_eq!(
            product::property(NEW, None, None, "Transforms").as_deref(),
            Ok("@Instance.mst")
        );
        let code = packed(NEW).unwrap();
        let key = (4, LOCAL_SYSTEM.to_string(), code.clone());
        assert!(transaction::snapshot().transforms.contains_key(&key));
        // An external change to the original transform cannot redirect
        // later installations. Re-advertisement must reject the mismatch.
        delta.set_property("ProductName", Some("Different instance"));
        fs::write(
            root.0.join("Instance.mst"),
            interchange::test_mst(&db, &delta),
        )
        .unwrap();
        assert_eq!(
            MsiAdvertiseProductExW(file.as_ptr(), null(), transforms.as_ptr(), 0, 0, INSTANCE),
            ERROR_INSTALL_TRANSFORM_FAILURE
        );
        fs::remove_file(root.0.join("Instance.mst")).unwrap();
        {
            let base = format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Products\{code}");
            let _data = Fixture::new(HKLM, base.clone());
            let props = Fixture::with_value(
                format!(r"{base}\InstallProperties"),
                "LocalPackage",
                r"Q:\Source.msi",
            );
            props.dword("WindowsInstaller", 1);
            let mut h = 0;
            assert_eq!(MsiOpenProductW(to_wide_z(NEW).as_ptr(), &mut h), 0);
            let mut text = [0u16; 40];
            let mut n = 40;
            assert_eq!(
                MsiGetPropertyW(
                    h,
                    to_wide_z("ProductName").as_ptr(),
                    text.as_mut_ptr(),
                    &mut n
                ),
                0
            );
            assert_eq!(
                String::from_utf16(&text[..n as usize]).unwrap(),
                "Private instance"
            );
            assert_eq!(MsiCloseHandle(h), 0);
        }
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert!(!transaction::snapshot().transforms.contains_key(&key));
        assert_eq!(state::product_state(NEW), INSTALLSTATE_UNKNOWN);
    }
    assert_eq!(fs::read(root.0.join("Source.msi")).unwrap(), msi);
}

#[test]
fn conditional_qualified_components_are_enumerable_and_reversible() {
    use super::super::tests::Fixture;
    use feature::insert_test_rows as table;
    use FieldVal::{Int, Null};
    const ERROR_INDEX_ABSENT: u32 = 1611;
    const GROUP: &str = "{16CA601F-7D8F-48AA-A9D3-23CFD697E893}";
    const COMPONENT: &str = "{149CDF50-C570-4312-A321-42445994FFCB}";
    const OTHER: &str = "{2D872C64-FFCC-40C3-B765-5482ABE89305}";
    let root = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("Q:", &root.0);
    let mut db = image();
    let s = |v: &str| FieldVal::Str(v.to_owned());
    table(
        &mut db,
        "Component",
        &["Component", "ComponentId", "Condition"],
        vec![vec![s("Shared"), s(COMPONENT), s("ALLUSERS = 1")]],
    );
    table(
        &mut db,
        "PublishComponent",
        &[
            "ComponentId",
            "Qualifier",
            "Component_",
            "AppData",
            "Feature_",
        ],
        vec![vec![
            s(GROUP),
            s("Language"),
            s("Shared"),
            s("English"),
            s("Parent"),
        ]],
    );
    table(
        &mut db,
        "AdvtExecuteSequence",
        &["Action", "Condition", "Sequence"],
        vec![
            vec![s("PublishProduct"), Null, Int(300)],
            vec![s("PublishFeatures"), s("ACTION = \"ADVERTISE\""), Int(200)],
            vec![s("PublishComponents"), s("NOT Installed"), Int(100)],
            vec![s("RegisterClassInfo"), s("0"), Int(90)],
        ],
    );
    table(&mut db, "Class", &["CLSID"], vec![vec![s(GROUP)]]);
    table(
        &mut db,
        "Condition",
        &["Feature_", "Level", "Condition"],
        vec![vec![s("Parent"), Int(0), s("NOT ALLUSERS")]],
    );
    std::fs::write(
        root.0.join("qualified.msi"),
        compound::write::package(&db).unwrap(),
    )
    .unwrap();
    let (hive, branch) = Context::Machine.key("", "Components", &packed(GROUP).unwrap());
    let name = to_wide_z(r"Q:\qualified.msi");
    let mut event = null_mut();
    let mut tx = 0;
    unsafe {
        let existing = Fixture::new(hive, branch);
        let first = format!("{}Legacy<German", descriptor::encode_guid(OTHER).unwrap());
        existing.set("Language", 7, &format!("{first}\0"));
        assert_eq!(
            MsiBeginTransactionA(b"qualified\0".as_ptr(), 0, &mut tx, &mut event),
            0
        );
        assert_eq!(CloseHandle(event), TRUE);
        for _ in 0..2 {
            assert_eq!(MsiAdvertiseProductW(name.as_ptr(), null(), null(), 0), 0);
        }
        let expected = format!(
            "{}Parent>{}English",
            descriptor::encode_guid(PRODUCT).unwrap(),
            descriptor::encode_guid(COMPONENT).unwrap()
        );
        assert_eq!(
            qualifier_descriptor(GROUP, "Language", Some(PRODUCT)),
            Ok(expected)
        );
        assert_eq!(
            qualifiers(GROUP),
            Ok(vec![("Language".to_owned(), "German".to_owned())])
        );
        assert_eq!(
            qualifier_descriptor(GROUP, "Language", Some(OTHER)).as_ref(),
            Ok(&first)
        );
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
        assert_eq!(
            qualifier_descriptor(GROUP, "Language", Some(PRODUCT)),
            Err(ERROR_INDEX_ABSENT)
        );
        assert_eq!(qualifier_descriptor(GROUP, "Language", None), Ok(first));
        assert_eq!(
            MsiBeginTransactionA(b"per-user\0".as_ptr(), 0, &mut tx, &mut event),
            0
        );
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(
            MsiAdvertiseProductW(name.as_ptr(), 1 as LPCWSTR, null(), 0),
            0
        );
        assert_eq!(
            MsiQueryFeatureStateW(to_wide_z(PRODUCT).as_ptr(), to_wide_z("Parent").as_ptr()),
            INSTALLSTATE_ABSENT
        );
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(tx), 0);
    }
}
