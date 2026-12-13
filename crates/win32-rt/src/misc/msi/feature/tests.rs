//! MSI session, disk-space and ABI regression tests. Cost and state cases follow
//! Wine 12.0-rc2 dlls/msi/tests/package.c (LGPL-2.1-or-later).
//! Copyright 2005 Mike McCormack and Aric Stewart for CodeWeavers.
use super::cost::cost_units;
use super::*;
use std::fs;
use FieldVal::{Int, Null};

pub(in crate::misc::msi) struct Root(pub(in crate::misc::msi) PathBuf);
impl Root {
    pub(in crate::misc::msi) fn new() -> Self {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("msi-search-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    pub(super) fn drives(&self) -> Drives {
        Drives(vec![("Q:".into(), self.0.clone())])
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn property(h: MSIHANDLE, name: &str) -> String {
    let mut data = [0u16; 120];
    let mut len = data.len() as u32;
    assert_eq!(
        unsafe { MsiGetPropertyW(h, to_wide_z(name).as_ptr(), data.as_mut_ptr(), &mut len) },
        ERROR_SUCCESS
    );
    String::from_utf16_lossy(&data[..len as usize])
}

pub(super) fn s(value: &str) -> FieldVal {
    FieldVal::Str(value.into())
}

pub(in crate::misc::msi) fn insert(
    db: &mut MsiDatabase,
    table: &str,
    columns: &[&str],
    rows: Vec<Vec<FieldVal>>,
) {
    let columns = columns
        .iter()
        .enumerate()
        .map(|(i, name)| MsiColumn {
            name: (*name).into(),
            col_type: if rows.iter().any(|row| matches!(row.get(i), Some(Int(_)))) {
                "i4".into()
            } else {
                "s72".into()
            },
            is_key: i == 0,
        })
        .collect();
    db.tables.insert(
        table.into(),
        MsiTable {
            name: table.into(),
            columns,
            rows,
            persistent: true,
        },
    );
}

pub(super) fn package() -> MsiDatabase {
    let mut db = MsiDatabase::new(None, false);
    db.set_property("TARGETDIR", Some(r"Q:\MsiFeatureTest"));
    insert(
        &mut db,
        "Directory",
        &["Directory", "Directory_Parent", "DefaultDir"],
        vec![
            vec![s("TARGETDIR"), Null, s("SourceDir")],
            vec![s("Bin"), s("TARGETDIR"), s("bin")],
        ],
    );
    // Deliberately put the child before its parent.
    insert(
        &mut db,
        "Feature",
        &["Feature", "Feature_Parent", "Level", "Attributes"],
        vec![
            vec![s("Child"), s("Core"), Int(2), Int(0)],
            vec![s("Core"), Null, Int(1), Int(0)],
            vec![s("Follow"), s("Core"), Int(2), Int(2)],
            vec![s("Disc"), Null, Int(1), Int(1)],
            vec![s("Packed"), Null, Int(1), Int(1 | 8 | 16)],
            vec![s("Extra"), Null, Int(3), Int(0)],
            vec![s("Empty"), Null, Int(1), Int(0)],
        ],
    );
    insert(
        &mut db,
        "Component",
        &[
            "Component",
            "ComponentId",
            "Directory_",
            "Attributes",
            "Condition",
            "KeyPath",
        ],
        vec![
            vec![
                s("Main"),
                s("{E4B81BC9-DFE6-4D2B-95C0-F697AB74C811}"),
                s("Bin"),
                Int(0),
                Null,
                s("a"),
            ],
            vec![s("Addon"), Null, s("Bin"), Int(2), Null, s("b")],
            vec![s("Source"), Null, s("Bin"), Int(1), Null, Null],
            vec![s("Shared"), Null, s("Bin"), Int(2), Null, Null],
            vec![s("Archive"), Null, s("Bin"), Int(2), Null, s("packed")],
            vec![s("Disabled"), Null, s("Bin"), Int(0), s("ENABLE = 1"), Null],
        ],
    );
    insert(
        &mut db,
        "FeatureComponents",
        &["Feature_", "Component_"],
        vec![
            vec![s("Core"), s("Main")],
            vec![s("Child"), s("Addon")],
            vec![s("Disc"), s("Source")],
            vec![s("Disc"), s("Shared")],
            vec![s("Extra"), s("Shared")],
            vec![s("Extra"), s("Disabled")],
            vec![s("Packed"), s("Archive")],
        ],
    );
    insert(
        &mut db,
        "File",
        &["File", "Component_", "FileName", "FileSize", "Attributes"],
        vec![
            vec![
                s("a"),
                s("Main"),
                s("A.TXT|alpha.txt"),
                Int(2_048_000_000),
                Int(8192),
            ],
            vec![
                s("a2"),
                s("Main"),
                s("beta.txt"),
                Int(2_048_000_000),
                Int(8192),
            ],
            vec![
                s("a3"),
                s("Main"),
                s("gamma.txt"),
                Int(2_048_000_000),
                Int(8192),
            ],
            vec![s("a4"), s("Main"), s("delta.txt"), Int(4097), Int(8192)],
            vec![s("a5"), s("Main"), s("epsilon.txt"), Int(1), Int(8192)],
            vec![s("b"), s("Addon"), s("addon.txt"), Int(4096), Int(8192)],
            vec![
                s("packed"),
                s("Archive"),
                s("packed.txt"),
                Int(1),
                Int(16384),
            ],
        ],
    );
    insert(
        &mut db,
        "Condition",
        &["Feature_", "Level", "Condition"],
        vec![vec![s("Child"), Int(1), s("SELECTCHILD = 1")]],
    );
    insert(
        &mut db,
        "LaunchCondition",
        &["Condition", "Description"],
        vec![vec![
            s("&Core = 3 AND $Main = 3 AND !Core = 2 AND ?Main = 2"),
            s("Select Core"),
        ]],
    );
    db
}

pub(super) struct Session(pub(super) MSIHANDLE);
impl Session {
    pub(super) fn open(db: MsiDatabase) -> Self {
        let handle = msi_state()
            .lock()
            .unwrap()
            .alloc(MsiObject::Database(Arc::new(Mutex::new(db))));
        let mut h = 0;
        unsafe {
            assert_eq!(
                MsiOpenPackageW(to_wide_z(&format!("#{handle}")).as_ptr(), &mut h),
                ERROR_SUCCESS
            );
            assert_eq!(MsiCloseHandle(handle), ERROR_SUCCESS);
        }
        Self(h)
    }
    pub(super) fn finalize(&self) {
        unsafe {
            assert_eq!(
                MsiDoActionA(self.0, b"CostInitialize\0".as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiDoActionW(self.0, to_wide_z("FileCost").as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiDoActionA(self.0, b"CostFinalize\0".as_ptr()),
                ERROR_SUCCESS
            );
        }
    }
    pub(super) fn state(&self, feature: bool, name: &str) -> (i32, i32) {
        let mut installed = 99;
        let mut action = 99;
        let wide = to_wide_z(name);
        let get = if feature {
            MsiGetFeatureStateW
        } else {
            MsiGetComponentStateW
        };
        unsafe {
            assert_eq!(
                get(self.0, wide.as_ptr(), &mut installed, &mut action),
                ERROR_SUCCESS
            );
        }
        (installed, action)
    }
    fn mask(&self, name: &str) -> u32 {
        let mut mask = 0xdead;
        unsafe {
            assert_eq!(
                MsiGetFeatureValidStatesW(self.0, to_wide_z(name).as_ptr(), &mut mask),
                ERROR_SUCCESS
            );
        }
        mask
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            MsiCloseHandle(self.0);
        }
    }
}

#[test]
fn session_states_change_only_after_costing_and_stay_handle_local() {
    let a = Session::open(package());
    let b = Session::open(package());
    let mut bytes = [0xceu8; 11];
    unsafe {
        let installed = bytes.as_mut_ptr().add(1).cast::<i32>();
        let action = bytes.as_mut_ptr().add(6).cast::<i32>();
        let core = b"Core\0".as_ptr();
        assert_eq!(MsiDoActionW(0, null()), ERROR_INVALID_PARAMETER);
        assert_eq!(
            MsiDoActionA(0, b"CostInitialize\0".as_ptr()),
            ERROR_INVALID_HANDLE
        );
        assert_eq!(
            MsiDoActionA(a.0, b"FileCost\0".as_ptr()),
            ERROR_FUNCTION_NOT_CALLED
        );
        assert_eq!(
            MsiDoActionA(a.0, b"UnknownAction\0".as_ptr()),
            ERROR_FUNCTION_NOT_CALLED
        );
        assert_eq!(
            MsiGetFeatureStateA(0, null(), installed, action),
            ERROR_UNKNOWN_FEATURE
        );
        assert_eq!(
            MsiGetComponentStateA(0, null(), installed, action),
            ERROR_UNKNOWN_COMPONENT
        );
        assert_eq!(
            MsiGetFeatureStateA(0, core, installed, action),
            ERROR_INVALID_HANDLE
        );
        assert_eq!(
            MsiGetFeatureStateA(a.0, core, installed, action),
            ERROR_UNKNOWN_FEATURE
        );
        assert_eq!(
            MsiGetComponentStateA(a.0, b"Main\0".as_ptr(), installed, action),
            ERROR_UNKNOWN_COMPONENT
        );
        assert_eq!(bytes, [0xce; 11]);
        assert_eq!(
            MsiDoActionA(a.0, b"CostInitialize\0".as_ptr()),
            ERROR_SUCCESS
        );
        assert_eq!(
            MsiGetFeatureStateA(a.0, core, installed, null_mut()),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiGetFeatureStateA(a.0, b"core\0".as_ptr(), installed, action),
            ERROR_UNKNOWN_FEATURE
        );
        assert_eq!(bytes, [0xce; 11]);
        assert_eq!(
            MsiGetFeatureStateA(a.0, core, installed, action),
            ERROR_SUCCESS
        );
        assert_eq!(
            (installed.read_unaligned(), action.read_unaligned()),
            (-1, -1)
        );
        assert_eq!(MsiDoActionA(a.0, b"FileCost\0".as_ptr()), ERROR_SUCCESS);
        assert_eq!(a.state(false, "Main"), (-1, -1));
        assert_eq!(MsiDoActionA(a.0, b"CostFinalize\0".as_ptr()), ERROR_SUCCESS);
        assert_eq!(
            MsiGetComponentStateA(a.0, b"Main\0".as_ptr(), installed, action),
            ERROR_SUCCESS
        );
        assert_eq!(
            (installed.read_unaligned(), action.read_unaligned()),
            (INSTALLSTATE_ABSENT, INSTALLSTATE_LOCAL)
        );
        assert_eq!([bytes[0], bytes[5], bytes[10]], [0xce; 3]);
        assert_eq!(
            MsiDoActionA(a.0, b"LaunchConditions\0".as_ptr()),
            ERROR_SUCCESS
        );
        assert_eq!(
            MsiGetFeatureStateA(b.0, core, installed, action),
            ERROR_UNKNOWN_FEATURE
        );
        b.finalize();
        assert_eq!(
            MsiSetFeatureStateA(a.0, core, INSTALLSTATE_ABSENT),
            ERROR_SUCCESS
        );
        assert_eq!(
            a.state(true, "Child"),
            (INSTALLSTATE_ABSENT, INSTALLSTATE_ABSENT)
        );
        assert_eq!(
            a.state(false, "Addon"),
            (INSTALLSTATE_UNKNOWN, INSTALLSTATE_UNKNOWN)
        );
        assert_eq!(
            MsiDoActionA(a.0, b"LaunchConditions\0".as_ptr()),
            ERROR_INSTALL_FAILURE
        );
        assert_eq!(
            b.state(true, "Core"),
            (INSTALLSTATE_ABSENT, INSTALLSTATE_LOCAL)
        );
    }
}

#[test]
fn install_levels_parent_selection_and_shared_component_precedence() {
    let session = Session::open(package());
    session.finalize();
    let h = session.0;
    assert_eq!(session.state(true, "Child"), (2, -1));
    assert_eq!(session.state(true, "Follow"), (2, 3));
    assert_eq!(session.state(true, "Disc"), (2, 4));
    assert_eq!(session.state(false, "Shared"), (-1, 4));
    assert_eq!(session.state(true, "Packed"), (2, 3));
    assert_eq!(session.state(false, "Archive"), (-1, 3));
    unsafe {
        assert_eq!(MsiSetInstallLevel(h, 32768), ERROR_INVALID_PARAMETER);
        assert_eq!(MsiSetInstallLevel(h, 3), ERROR_SUCCESS);
        assert_eq!(session.state(false, "Shared"), (-1, 3));
        assert_eq!(session.state(false, "Disabled"), (-1, -1));
        assert_eq!(
            MsiSetComponentStateA(h, b"Disabled\0".as_ptr(), INSTALLSTATE_LOCAL),
            ERROR_SUCCESS
        );
        assert_eq!(session.state(false, "Disabled"), (-1, -1));
        assert_eq!(session.state(true, "Extra"), (2, 3));
        assert_eq!(MsiSetInstallLevel(h, -1), ERROR_SUCCESS);
        assert_eq!(session.state(true, "Extra"), (2, 3));
        assert_eq!(MsiSetInstallLevel(h, 1), ERROR_SUCCESS);
        assert_eq!(session.state(false, "Shared"), (-1, 4));
        assert_eq!(
            MsiSetFeatureStateW(h, to_wide_z("Extra").as_ptr(), INSTALLSTATE_LOCAL),
            ERROR_SUCCESS
        );
        assert_eq!(session.state(false, "Shared"), (-1, 3));
        assert_eq!(
            MsiSetComponentStateW(h, to_wide_z("Main").as_ptr(), INSTALLSTATE_SOURCE),
            ERROR_SUCCESS
        );
        assert_eq!(session.state(false, "Main"), (2, 4));
        assert_eq!(
            MsiSetFeatureStateA(h, b"Disc\0".as_ptr(), INSTALLSTATE_ABSENT),
            ERROR_SUCCESS
        );
        assert_eq!(session.state(false, "Shared"), (-1, 3));
        assert_eq!(session.state(false, "Main"), (2, 4));
        assert_eq!(
            MsiSetFeatureStateW(h, to_wide_z("Packed").as_ptr(), INSTALLSTATE_ADVERTISED),
            ERROR_SUCCESS
        );
        assert_eq!(session.state(true, "Packed"), (2, 2));
        assert_eq!(
            MsiSetFeatureStateA(h, b"Core\0".as_ptr(), 99),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiSetComponentStateA(h, b"NoMatch\0".as_ptr(), 3),
            ERROR_UNKNOWN_COMPONENT
        );
        assert_eq!(
            MsiSetComponentStateA(h, b"Main\0".as_ptr(), 1),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(session.state(false, "Main"), (2, 4));
    }
}

#[test]
fn valid_states_consider_attributes_compression_and_parent_action() {
    let session = Session::open(package());
    let h = session.0;
    unsafe {
        assert_eq!(MsiDoActionA(h, b"CostInitialize\0".as_ptr()), ERROR_SUCCESS);
        assert_eq!(session.mask("Core"), 14);
        assert_eq!(session.mask("Empty"), 30);
        assert_eq!(session.mask("Disc"), 30);
        assert_eq!(session.mask("Packed"), 8);
        assert_eq!(
            MsiSetFeatureAttributesA(h, b"Empty\0".as_ptr(), 0x10),
            ERROR_SUCCESS
        );
        assert_eq!(session.mask("Empty"), 28);
        assert_eq!(
            MsiGetFeatureValidStatesA(h, b"Disc\0".as_ptr(), null_mut()),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(MsiDoActionA(h, b"CostFinalize\0".as_ptr()), ERROR_SUCCESS);
        assert_eq!(session.mask("Follow"), 8);
        assert_eq!(
            MsiSetFeatureStateW(h, to_wide_z("Core").as_ptr(), INSTALLSTATE_ABSENT),
            ERROR_SUCCESS
        );
        assert_eq!(session.mask("Follow"), 4);
    }
}

#[test]
fn feature_conditions_and_ordered_property_overrides() {
    let a = Session::open(package());
    unsafe {
        assert_eq!(
            MsiSetPropertyA(a.0, b"SELECTCHILD\0".as_ptr(), b"1\0".as_ptr()),
            ERROR_SUCCESS
        );
    }
    a.finalize();
    assert_eq!(a.state(true, "Child"), (2, 3));
    let mut db = package();
    db.set_property("ADDLOCAL", Some("Core,Disc"));
    db.set_property("ADDSOURCE", Some("Disc"));
    let b = Session::open(db);
    b.finalize();
    assert_eq!(b.state(true, "Disc"), (2, 4));
    assert_eq!(b.state(true, "Core"), (2, 3));
    assert_eq!(b.state(true, "Packed"), (2, -1));
}

#[test]
fn costs_round_each_file_and_cover_ancestors_children_and_output_bounds() {
    let session = Session::open(package());
    let h = session.0;
    let mut bytes = [0xbdu8; 24];
    unsafe {
        let drive = bytes.as_mut_ptr().add(1).cast::<u16>();
        let len = bytes.as_mut_ptr().add(8).cast::<u32>();
        let cost = bytes.as_mut_ptr().add(13).cast::<i32>();
        let temp = bytes.as_mut_ptr().add(19).cast::<i32>();
        let name = to_wide_z("Main");
        let query =
            |index| MsiEnumComponentCostsW(h, name.as_ptr(), index, 3, drive, len, cost, temp);
        len.write_unaligned(3);
        assert_eq!(query(0), ERROR_INVALID_HANDLE_STATE);
        assert_eq!(MsiDoActionA(h, b"CostInitialize\0".as_ptr()), ERROR_SUCCESS);
        assert_eq!(query(0), ERROR_FUNCTION_NOT_CALLED);
        assert_eq!(MsiDoActionA(h, b"FileCost\0".as_ptr()), ERROR_SUCCESS);
        assert_eq!(MsiDoActionA(h, b"CostFinalize\0".as_ptr()), ERROR_SUCCESS);
        len.write_unaligned(2);
        assert_eq!(query(0), ERROR_MORE_DATA);
        assert_eq!(len.read_unaligned(), 2);
        assert_eq!(drive.read_unaligned(), 0);
        assert_eq!(bytes[5], 0xbd);
        len.write_unaligned(3);
        assert_eq!(query(0), ERROR_SUCCESS);
        assert_eq!(len.read_unaligned(), 2);
        assert_eq!(read_wide_z(drive, 3), "Q:");
        assert_eq!(cost.read_unaligned(), 12_000_024);
        assert_eq!(temp.read_unaligned(), 0);
        assert_eq!(
            [bytes[0], bytes[7], bytes[12], bytes[17], bytes[18], bytes[23]],
            [0xbd; 6]
        );
        len.write_unaligned(3);
        assert_eq!(query(1), ERROR_NO_MORE_ITEMS);
        let mut ansi = [0xcc; 4];
        assert_eq!(
            MsiEnumComponentCostsA(h, null(), 0, -1, ansi.as_mut_ptr(), len, cost, temp),
            ERROR_SUCCESS
        );
        assert_eq!(ansi, [b'C', b':', 0, 0xcc]);
        assert_eq!(cost.read_unaligned(), 0);
        assert!(temp.read_unaligned() > 0);
        len.write_unaligned(0);
        assert_eq!(
            MsiEnumComponentCostsA(
                h,
                b"Bad\0".as_ptr(),
                0,
                3,
                ansi.as_mut_ptr(),
                len,
                cost,
                temp
            ),
            ERROR_UNKNOWN_COMPONENT
        );
        assert_eq!(
            MsiEnumComponentCostsA(h, null(), 0, 3, null_mut(), len, cost, temp),
            ERROR_INVALID_PARAMETER
        );
        cost.write_unaligned(12345);
        assert_eq!(
            MsiGetFeatureCostW(h, null(), 0, 3, cost),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiGetFeatureCostA(h, b"Core\0".as_ptr(), 3, 3, cost),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(cost.read_unaligned(), 12345);
        assert_eq!(
            MsiGetFeatureCostA(h, b"Core\0".as_ptr(), 0, 3, cost),
            ERROR_SUCCESS
        );
        assert_eq!(cost.read_unaligned(), 12_000_024);
        assert_eq!(MsiSetInstallLevel(h, 2), ERROR_SUCCESS);
        assert_eq!(
            MsiGetFeatureCostA(h, b"Core\0".as_ptr(), 1, 3, cost),
            ERROR_SUCCESS
        );
        assert_eq!(cost.read_unaligned(), 12_000_032);
        assert_eq!(
            MsiGetFeatureCostW(h, to_wide_z("Child").as_ptr(), 2, 3, cost),
            ERROR_SUCCESS
        );
        assert_eq!(cost.read_unaligned(), 12_000_032);
        assert_eq!(
            MsiGetFeatureCostW(h, to_wide_z("Child").as_ptr(), 0, 4, cost),
            ERROR_SUCCESS
        );
        assert_eq!(cost.read_unaligned(), 0);
    }
    assert_eq!(cost_units(i64::MAX), Err(ERROR_FUNCTION_FAILED));
    assert_eq!(cost_units(4095), Ok(8));
    assert_eq!(cost_units(-4097), Ok(-8));
}

#[test]
fn cycle_rejected_without_loading_a_partial_plan() {
    let mut db = package();
    db.tables.get_mut("Feature").unwrap().rows[1][1] = s("Child");
    let session = Session::open(db);
    unsafe {
        assert_eq!(
            MsiDoActionW(session.0, to_wide_z("CostInitialize").as_ptr()),
            ERROR_INSTALL_PACKAGE_INVALID
        );
        assert_eq!(
            MsiSetFeatureStateA(session.0, b"Core\0".as_ptr(), 3),
            ERROR_UNKNOWN_FEATURE
        );
    }
}

#[test]
fn feature_export_ordinals_and_names_agree() {
    macro_rules! check {
        ($ordinal:literal, $name:ident, $sig:ty) => {{
            let binding: $sig = $name;
            assert_eq!(
                crate::lookup("msi.dll", stringify!($name)),
                Some(binding as *const ())
            );
            assert_eq!(
                crate::lookup_ordinal("msi.dll", $ordinal),
                Some(binding as *const ())
            );
        }};
    }
    type Get<T> = unsafe extern "win64" fn(u32, *const T, *mut i32, *mut i32) -> u32;
    type Set<T> = unsafe extern "win64" fn(u32, *const T, i32) -> u32;
    type Cost<T> = unsafe extern "win64" fn(u32, *const T, i32, i32, *mut i32) -> u32;
    type Enum<T> = unsafe extern "win64" fn(
        u32,
        *const T,
        u32,
        i32,
        *mut T,
        *mut u32,
        *mut i32,
        *mut i32,
    ) -> u32;
    type Script<T> = unsafe extern "win64" fn(
        *const T,
        *mut T,
        *mut u16,
        *mut u32,
        *mut T,
        *mut u32,
        *mut T,
        *mut u32,
    ) -> u32;
    type Valid<T> = unsafe extern "win64" fn(u32, *const T, *mut u32) -> u32;
    check!(
        33,
        MsiDoActionA,
        unsafe extern "win64" fn(u32, LPCSTR) -> u32
    );
    check!(
        34,
        MsiDoActionW,
        unsafe extern "win64" fn(u32, LPCWSTR) -> u32
    );
    check!(50, MsiGetComponentStateA, Get<u8>);
    check!(51, MsiGetComponentStateW, Get<u16>);
    check!(53, MsiGetFeatureCostA, Cost<u8>);
    check!(54, MsiGetFeatureCostW, Cost<u16>);
    check!(57, MsiGetFeatureStateA, Get<u8>);
    check!(58, MsiGetFeatureStateW, Get<u16>);
    check!(61, MsiGetFeatureValidStatesA, Valid<u8>);
    check!(62, MsiGetFeatureValidStatesW, Valid<u16>);
    check!(68, MsiGetProductInfoFromScriptA, Script<u8>);
    check!(69, MsiGetProductInfoFromScriptW, Script<u16>);
    check!(134, MsiSetComponentStateA, Set<u8>);
    check!(135, MsiSetComponentStateW, Set<u16>);
    check!(138, MsiSetFeatureStateA, Set<u8>);
    check!(139, MsiSetFeatureStateW, Set<u16>);
    check!(
        140,
        MsiSetInstallLevel,
        unsafe extern "win64" fn(u32, i32) -> u32
    );
    check!(
        142,
        MsiVerifyDiskSpace,
        unsafe extern "win64" fn(u32) -> u32
    );
    check!(220, MsiEnumComponentCostsA, Enum<u8>);
    check!(221, MsiEnumComponentCostsW, Enum<u16>);
}

#[test]
fn target_changes_refresh_derived_paths_costs_and_volume_properties() {
    let mut db = package();
    db.set_property("PRIMARYFOLDER", Some("Bin"));
    let folders = &mut db.tables.get_mut("Directory").unwrap().rows;
    folders.insert(0, vec![s("Data"), s("Bin"), s("DATA~1|Long Data:Source")]);
    let session = Session::open(db);
    session.finalize();
    assert_eq!(
        with_install(session.0, |inst| {
            assert_eq!(inst.properties["Data"], r"Q:\MsiFeatureTest\bin\Long Data\");
            assert_eq!(inst.properties["PrimaryVolumePath"], "Q:");
            assert_eq!(inst.properties["PrimaryVolumeSpaceRequired"], "12000032");
            Ok(())
        }),
        ERROR_SUCCESS
    );
    assert_eq!(
        unsafe {
            MsiSetTargetPathW(
                session.0,
                to_wide_z("TARGETDIR").as_ptr(),
                to_wide_z(r"R:\Moved").as_ptr(),
            )
        },
        ERROR_SUCCESS
    );
    assert_eq!(
        with_install(session.0, |inst| {
            assert_eq!(inst.properties["Bin"], r"R:\Moved\bin\");
            assert_eq!(inst.properties["Data"], r"R:\Moved\bin\Long Data\");
            assert_eq!(inst.properties["PrimaryVolumePath"], "R:");
            assert_eq!(
                cost::component_cost(inst.feature_plan.component("Main")?, INSTALLSTATE_LOCAL, 0)?,
                (b'R', 12_000_024, 0)
            );

            assert_eq!(
                set_target_path(inst, "Bin".into(), r"S:\Pinned\".into()),
                ERROR_SUCCESS
            );
            assert_eq!(
                set_target_path(inst, "TARGETDIR".into(), r"R:\Again\".into()),
                ERROR_SUCCESS
            );
            assert_eq!(inst.properties["Bin"], r"S:\Pinned\");
            assert_eq!(inst.properties["Data"], r"S:\Pinned\Long Data\");
            assert_eq!(inst.properties["PrimaryVolumePath"], "S:");
            assert_eq!(
                set_target_path(inst, "Bin".into(), "relative".into()),
                ERROR_FUNCTION_FAILED
            );
            assert_eq!(inst.properties["Bin"], r"S:\Pinned\");
            assert_eq!(
                cost::component_cost(inst.feature_plan.component("Main")?, INSTALLSTATE_LOCAL, 0)?,
                (b'S', 12_000_024, 0)
            );
            Ok(())
        }),
        ERROR_SUCCESS
    );

    assert_eq!(unsafe { MsiSetInstallLevel(session.0, 2) }, ERROR_SUCCESS);
    assert_eq!(
        with_install(session.0, |inst| {
            assert_eq!(inst.properties["PrimaryVolumeSpaceRequired"], "12000040");
            Ok(())
        }),
        ERROR_SUCCESS
    );
    session.finalize();
    assert_eq!(
        with_install(session.0, |inst| {
            assert_eq!(inst.properties["Data"], r"S:\Pinned\Long Data\");
            Ok(())
        }),
        ERROR_SUCCESS
    );
}

#[test]
fn disk_space_uses_per_volume_measurements_and_distinguishes_rollback() {
    let mut db = package();
    db.set_property("PRIMARYFOLDER", Some("TARGETDIR"));
    let session = Session::open(db);
    assert_eq!(
        do_action(session.0, "InstallValidate"),
        ERROR_FUNCTION_NOT_CALLED
    );
    session.finalize();
    assert_eq!(
        with_install(session.0, |inst| {
            let enough = |drive| (drive == b'Q').then_some(12_000_032 * 512u64 + 511);
            assert_eq!(cost::check_space(inst, enough), Ok(()));
            assert_eq!(inst.properties["PrimaryVolumeSpaceAvailable"], "12000032");
            assert_eq!(inst.properties["PrimaryVolumeSpaceRemaining"], "0");
            assert_eq!(inst.properties["OutOfDiskSpace"], "0");
            let main = inst.feature_plan.component_ids["Main"];
            inst.feature_plan.components[main].rollback = 8;
            assert_eq!(cost::check_space(inst, enough), Err(ERROR_INSTALL_FAILURE));
            assert_eq!(inst.properties["OutOfDiskSpace"], "1");
            assert_eq!(inst.properties["OutOfNoRbDiskSpace"], "0");
            inst.properties
                .insert("RollbackDisabled".into(), "1".into());
            assert_eq!(cost::check_space(inst, enough), Ok(()));
            assert_eq!(
                cost::check_space(inst, |_| Some(511)),
                Err(ERROR_INSTALL_FAILURE)
            );
            assert_eq!(inst.properties["OutOfNoRbDiskSpace"], "1");
            assert_eq!(inst.properties["PrimaryVolumeSpaceRemaining"], "-12000032");
            assert_eq!(
                cost::check_space(inst, |_| None),
                Err(ERROR_FUNCTION_FAILED)
            );
            assert!(!inst.properties.contains_key("OutOfDiskSpace"));
            assert!(!inst.properties.contains_key("PrimaryVolumeSpaceRemaining"));
            inst.feature_plan.components[main].drive = Some(b'R');
            assert_eq!(cost::check_space(inst, enough), Err(ERROR_FUNCTION_FAILED));
            assert_eq!(inst.properties["PrimaryVolumeSpaceRequired"], "8");
            assert_eq!(
                cost::check_space(inst, |d| if d == b'R' { Some(0) } else { enough(d) }),
                Err(ERROR_INSTALL_FAILURE)
            );
            Ok(())
        }),
        ERROR_SUCCESS
    );
}

#[test]
fn target_directory_cycle_fails_before_publishing_paths() {
    let mut db = package();
    let dirs = &mut db.tables.get_mut("Directory").unwrap().rows;
    dirs[1][1] = s("Data");
    dirs.push(vec![s("Data"), s("Bin"), s("data")]);
    let session = Session::open(db);
    assert_eq!(do_action(session.0, "CostInitialize"), ERROR_SUCCESS);
    assert_eq!(do_action(session.0, "CostFinalize"), 267);
    assert_eq!(
        with_install(session.0, |inst| {
            assert_eq!(inst.properties["CostingComplete"], "0");
            assert!(!inst.properties.contains_key("Data"));
            Ok(())
        }),
        ERROR_SUCCESS
    );
}

#[test]
fn reserve_costs_added_after_initialization_are_state_and_volume_specific() {
    let mut db = package();
    db.set_property("PRIMARYFOLDER", Some("Bin"));
    db.set_property("STORAGE", Some(r"R:\Data"));
    let session = Session::open(db);
    let h = session.0;
    assert_eq!(do_action(h, "CostInitialize"), ERROR_SUCCESS);
    assert_eq!(
        with_install(h, |inst| {
            let mut db = inst.db.lock().unwrap();
            insert(
                &mut db,
                "ReserveCost",
                &[
                    "ReserveKey",
                    "Component_",
                    "ReserveFolder",
                    "ReserveLocal",
                    "ReserveSource",
                ],
                vec![
                    vec![s("A"), s("Main"), s("Bin"), Int(4096), Int(512)],
                    vec![s("B"), s("Main"), s("STORAGE"), Int(513), Int(1536)],
                    vec![s("C"), s("Main"), s("STORAGE"), Int(1024), Int(0)],
                    vec![s("D"), s("Source"), s("Bin"), Int(4096), Int(1024)],
                ],
            );
            Ok(())
        }),
        ERROR_SUCCESS
    );
    assert_eq!(do_action(h, "FileCost"), ERROR_SUCCESS);
    assert_eq!(do_action(h, "CostFinalize"), ERROR_SUCCESS);
    let query = |index, state| {
        let mut drive = [0xcc; 4];
        let mut len = 3;
        let (mut cost, mut temp) = (-1, -1);
        let rc = unsafe {
            MsiEnumComponentCostsA(
                h,
                b"Main\0".as_ptr(),
                index,
                state,
                drive.as_mut_ptr(),
                &mut len,
                &mut cost,
                &mut temp,
            )
        };
        assert_eq!(temp, 0);
        assert_eq!(drive[3], 0xcc);
        if rc == ERROR_SUCCESS {
            assert_eq!(len, 2);
            assert_eq!(&drive[1..3], &[b':', 0]);
        }
        (rc, drive[0], cost)
    };
    assert_eq!(
        query(0, INSTALLSTATE_LOCAL),
        (ERROR_SUCCESS, b'Q', 12_000_032)
    );
    assert_eq!(query(1, INSTALLSTATE_LOCAL), (ERROR_SUCCESS, b'R', 4));
    assert_eq!(query(2, INSTALLSTATE_LOCAL), (ERROR_NO_MORE_ITEMS, 0, 0));
    assert_eq!(query(0, INSTALLSTATE_SOURCE), (ERROR_SUCCESS, b'Q', 1));
    assert_eq!(query(1, INSTALLSTATE_SOURCE), (ERROR_SUCCESS, b'R', 3));
    assert_eq!(query(1, INSTALLSTATE_ABSENT), (ERROR_NO_MORE_ITEMS, 0, 0));
    assert_eq!(query(0, 123), (ERROR_INVALID_PARAMETER, 0, 0));
    let mut cost = -1;
    assert_eq!(
        unsafe { MsiGetFeatureCostA(h, b"Core\0".as_ptr(), 0, INSTALLSTATE_LOCAL, &mut cost) },
        ERROR_SUCCESS
    );
    assert_eq!(cost, 12_000_036);
    assert_eq!(
        unsafe { MsiGetFeatureCostA(h, b"Disc\0".as_ptr(), 0, INSTALLSTATE_SOURCE, &mut cost) },
        ERROR_SUCCESS
    );
    assert_eq!(cost, 2);
    let space = |drive| Some(if drive == b'R' { 3 * 512 } else { u64::MAX });
    assert_eq!(
        with_install(h, |inst| {
            assert_eq!(inst.properties["PrimaryVolumeSpaceRequired"], "12000042");
            cost::check_space(inst, space)
        }),
        ERROR_INSTALL_FAILURE
    );
    assert_eq!(
        unsafe { MsiSetFeatureStateA(h, b"Core\0".as_ptr(), INSTALLSTATE_ABSENT) },
        ERROR_SUCCESS
    );
    assert_eq!(
        with_install(h, |inst| cost::check_space(inst, space)),
        ERROR_SUCCESS
    );
}

#[test]
fn recosting_discards_stale_volume_and_completion_properties() {
    let mut db = package();
    db.set_property("PRIMARYFOLDER", Some("Bin"));
    let session = Session::open(db);
    let h = session.0;
    session.finalize();
    let assert_pending = || {
        assert_eq!(
            with_install(h, |inst| {
                assert_eq!(inst.properties["CostingComplete"], "0");
                assert!(!inst.properties.contains_key("PrimaryVolumeSpaceRequired"));
                assert!(!inst.properties.contains_key("OutOfDiskSpace"));
                Ok(())
            }),
            ERROR_SUCCESS
        );
        assert_eq!(do_action(h, "InstallValidate"), ERROR_FUNCTION_NOT_CALLED);
    };
    let fail = |table: &str| {
        assert_eq!(
            with_install(h, |inst| {
                assert_eq!(inst.properties["CostingComplete"], "1");
                assert!(inst.properties.contains_key("PrimaryVolumeSpaceRequired"));
                // A malformed row causes the next costing pass to fail.
                insert(&mut inst.db.lock().unwrap(), table, &[], vec![vec![]]);
                Ok(())
            }),
            ERROR_SUCCESS
        );
    };
    assert_eq!(do_action(h, "FileCost"), ERROR_SUCCESS);
    assert_pending();
    assert_eq!(do_action(h, "CostFinalize"), ERROR_SUCCESS);
    fail("ReserveCost");
    assert_eq!(do_action(h, "CostFinalize"), ERROR_INSTALL_PACKAGE_INVALID);
    assert_pending();
    with_install(h, |inst| {
        inst.db.lock().unwrap().tables.remove("ReserveCost");
        Ok(())
    });
    assert_eq!(do_action(h, "CostFinalize"), ERROR_SUCCESS);
    fail("Feature");
    assert_eq!(
        do_action(h, "CostInitialize"),
        ERROR_INSTALL_PACKAGE_INVALID
    );
    assert_pending();
    assert_eq!(
        unsafe { MsiSetFeatureStateA(h, b"Core\0".as_ptr(), INSTALLSTATE_LOCAL) },
        ERROR_UNKNOWN_FEATURE
    );
}

#[test]
fn enumeration_measures_the_package_image_without_following_replaced_media() {
    let query = |h| {
        let mut drive = [0u8; 3];
        let mut len = 3;
        let (mut cost, mut temp) = (-1, -1);
        let status = unsafe {
            MsiEnumComponentCostsA(
                h,
                null(),
                0,
                INSTALLSTATE_UNKNOWN,
                drive.as_mut_ptr(),
                &mut len,
                &mut cost,
                &mut temp,
            )
        };
        assert_eq!(cost, 0);
        if status == ERROR_SUCCESS {
            assert_eq!(&drive, b"C:\0");
            assert_eq!(len, 2);
            Ok(temp)
        } else {
            assert_eq!(temp, 0);
            Err(status)
        }
    };

    let db = package();
    let image = compound::write::package(&db).unwrap();
    let expected = cost_units(image.len() as i64);
    let memory = Session::open(db);
    memory.finalize();
    assert_eq!(query(memory.0), expected);

    let mut db = MsiDatabase::new(None, true);
    db.image = Some(compound::write::Image::read_only(image.clone()));
    let loaded = Session::open(db);
    loaded.finalize();
    assert_eq!(query(loaded.0), expected);

    let root = Root::new();
    let _mount = crate::path::tests::scoped_mount_for_test("T:", &root.0);
    let file = root.0.join("sample.msi");
    fs::write(&file, image).unwrap();
    let location = storage::Location::open(r"T:\sample.msi", false).unwrap();
    let physical = Session::open(MsiDatabase::new(Some(location.host), false));
    physical.finalize();
    assert_eq!(query(physical.0), expected);
    let other = root.0.join("other.msi");
    fs::rename(&file, &other).unwrap();
    std::os::unix::fs::symlink(other, &file).unwrap();
    assert_eq!(query(physical.0), Err(ERROR_FUNCTION_FAILED));
}

#[test]
fn file_only_fast_install_skips_reservations_until_recosting() {
    let mut db = package();
    db.set_property("MSIFASTINSTALL", Some("2"));
    insert(
        &mut db,
        "ReserveCost",
        &[
            "ReserveKey",
            "Component_",
            "ReserveFolder",
            "ReserveLocal",
            "ReserveSource",
        ],
        vec![vec![s("A"), s("Main"), s("Bin"), Int(1024), Int(0)]],
    );
    let session = Session::open(db);
    let h = session.0;
    session.finalize();
    let cost = || {
        let mut units = -1;
        assert_eq!(
            unsafe { MsiGetFeatureCostA(h, b"Core\0".as_ptr(), 0, INSTALLSTATE_LOCAL, &mut units) },
            ERROR_SUCCESS
        );
        units
    };
    assert_eq!(cost(), 12_000_024);
    assert_eq!(
        unsafe { MsiSetPropertyA(h, b"MSIFASTINSTALL\0".as_ptr(), b"0\0".as_ptr()) },
        ERROR_SUCCESS
    );
    assert_eq!(do_action(h, "CostFinalize"), ERROR_SUCCESS);
    assert_eq!(cost(), 12_000_026);
}

#[test]
fn invalid_reservations_do_not_publish_a_partial_cost() {
    for (folder, bytes) in [(s("Missing"), 1), (s("Bin"), -1)] {
        let mut db = package();
        insert(
            &mut db,
            "ReserveCost",
            &[
                "ReserveKey",
                "Component_",
                "ReserveFolder",
                "ReserveLocal",
                "ReserveSource",
            ],
            vec![
                vec![s("Ok"), s("Main"), Null, Int(512), Int(0)],
                vec![s("Bad"), s("Main"), folder, Int(bytes), Int(0)],
            ],
        );
        let session = Session::open(db);
        assert_eq!(do_action(session.0, "CostInitialize"), ERROR_SUCCESS);
        assert_eq!(
            do_action(session.0, "FileCost"),
            ERROR_INSTALL_PACKAGE_INVALID
        );
        assert_eq!(
            with_install(session.0, |inst| {
                assert!(inst.feature_plan.component("Main")?.reserves.is_empty());
                assert_eq!(inst.feature_plan.component("Main")?.cost, 0);
                assert_eq!(inst.properties["CostingComplete"], "0");
                Ok(())
            }),
            ERROR_SUCCESS
        );
    }
}

#[test]
fn formatted_file_and_component_paths_follow_live_actions_and_media_names() {
    for short in [false, true] {
        let mut db = package();
        db.tables.get_mut("Directory").unwrap().rows[1][2] = s("BIN|Long Bin:SRC|Long Source");
        db.tables.get_mut("Component").unwrap().rows[0][3] = Int(2);
        db.summary.insert(15, SummaryProp::Int(i32::from(short)));
        db.set_property("SourceDir", Some(r"R:\Media"));
        let session = Session::open(db);
        let h = session.0;
        let token = |prefix, name: &str| {
            let mut value = None;
            assert_eq!(
                with_install(h, |inst| {
                    value = format_path(inst, prefix, name);
                    Ok(())
                }),
                ERROR_SUCCESS
            );
            value
        };
        assert_eq!(token('#', "a"), None);
        assert_eq!(do_action(h, "CostInitialize"), ERROR_SUCCESS);
        assert_eq!(do_action(h, "FileCost"), ERROR_SUCCESS);
        assert_eq!(token('$', "Main"), None);
        assert_eq!(do_action(h, "CostFinalize"), ERROR_SUCCESS);
        assert_eq!(
            token('#', "a").as_deref(),
            Some(r"Q:\MsiFeatureTest\Long Bin\alpha.txt")
        );
        assert_eq!(token('!', "a"), token('#', "a"));
        assert_eq!(
            token('$', "Main").as_deref(),
            Some(r"Q:\MsiFeatureTest\Long Bin\")
        );
        assert_eq!(token('#', "missing"), None);
        assert_eq!(token('$', "missing"), None);
        assert_eq!(token('?', "Main"), None);
        assert_eq!(token('#', "b"), None);
        assert_eq!(
            unsafe { MsiSetComponentStateA(h, b"Main\0".as_ptr(), INSTALLSTATE_SOURCE) },
            ERROR_SUCCESS
        );
        let directory = if short {
            r"R:\Media\SRC\"
        } else {
            r"R:\Media\Long Source\"
        };
        let leaf = if short { "A.TXT" } else { "alpha.txt" };
        assert_eq!(token('$', "Main").as_deref(), Some(directory));
        assert_eq!(token('#', "a"), Some(format!("{directory}{leaf}")));
        assert_eq!(
            unsafe { MsiSetFeatureStateA(h, b"Core\0".as_ptr(), INSTALLSTATE_ABSENT) },
            ERROR_SUCCESS
        );
        assert_eq!(token('$', "Main"), None);
        assert_eq!(token('#', "a"), None);
    }
}

#[test]
fn resolve_source_checks_the_package_and_maps_only_guest_source_paths() {
    const MISSING: u32 = 1612;
    let memory = Session::open(package());
    assert_eq!(
        do_action(memory.0, "ResolveSource"),
        ERROR_FUNCTION_NOT_CALLED
    );
    assert_eq!(do_action(memory.0, "CostInitialize"), ERROR_SUCCESS);
    assert_eq!(do_action(memory.0, "ResolveSource"), MISSING);
    assert_eq!(property(memory.0, "SourceDir"), "");

    let root = Root::new();
    let _mount = crate::path::tests::scoped_mount_for_test("R:", &root.0);
    let source = root.0.join("Source");
    fs::create_dir(&source).unwrap();
    let mut db = package();
    let file = source.join("Test.msi");
    db.path = Some(file.clone());
    fs::write(&file, db.serialize()).unwrap();
    let session = Session::open(db);
    let h = session.0;
    assert_eq!(do_action(h, "CostInitialize"), ERROR_SUCCESS);
    assert_eq!(
        unsafe { MsiDoActionW(h, to_wide_z("ResolveSource").as_ptr()) },
        ERROR_SUCCESS
    );
    for name in ["SourceDir", "SOURCEDIR"] {
        assert_eq!(property(h, name), r"R:\Source\");
    }
    let set_source = |dir: &str| {
        assert_eq!(
            unsafe { MsiSetPropertyW(h, to_wide_z("SourceDir").as_ptr(), to_wide_z(dir).as_ptr()) },
            ERROR_SUCCESS
        );
    };
    set_source(r"R:\Other");
    fs::create_dir(root.0.join("Other")).unwrap();
    assert_eq!(do_action(h, "ResolveSource"), MISSING);
    assert_eq!(property(h, "SOURCEDIR"), r"R:\Source\");
    fs::copy(&file, root.0.join("Other").join("Test.msi")).unwrap();
    assert_eq!(do_action(h, "ResolveSource"), ERROR_SUCCESS);
    assert_eq!(property(h, "SourceDir"), r"R:\Other\");
    assert_eq!(property(h, "SOURCEDIR"), r"R:\Other\");
    std::os::unix::fs::symlink(&source, root.0.join("Alias")).unwrap();
    set_source(r"R:\Alias");
    assert_eq!(do_action(h, "ResolveSource"), MISSING);
    set_source(r"\\server\media");
    assert_eq!(do_action(h, "ResolveSource"), MISSING);
    set_source(r"R:\Source");
    fs::remove_file(file).unwrap();
    assert_eq!(do_action(h, "ResolveSource"), MISSING);
}

#[test]
fn registry_backed_source_uses_original_package_name_and_registered_install_source() {
    use registration::tests::Fixture;
    const CODE: &str = "{87FAD192-8931-482A-B14C-ABAF02050978}";
    const KEY: &str = "291DAF781398A2841BC4BAFA20509087";
    let root = Root::new();
    let _mount = crate::path::tests::scoped_mount_for_test("V:", &root.0);
    let cache = root.0.join("Cache");
    let media = root.0.join("Media");
    fs::create_dir(&cache).unwrap();
    fs::create_dir(&media).unwrap();
    let mut db = package();
    db.set_property("ProductCode", Some(CODE));
    let file = cache.join("temporary.msi");
    db.path = Some(file.clone());
    fs::write(&file, db.serialize()).unwrap();

    unsafe {
        let registered = format!(r"Software\Classes\Installer\Products\{KEY}");
        let _registration = Fixture::with_value(registered.clone(), "ProductName", "Sample");
        let _list = Fixture::with_value(
            format!(r"{registered}\SourceList"),
            "PackageName",
            "Original.msi",
        );
        let data = r"Software\Microsoft\Windows\CurrentVersion\Installer\UserData\S-1-5-18";
        let props = Fixture::with_value(
            format!(r"{data}\Products\{KEY}\InstallProperties"),
            "LocalPackage",
            r"V:\Cache\temporary.msi",
        );
        props.set("InstallSource", 1, r"V:\Media");
        let session = Session::open(db);
        let h = session.0;
        assert_eq!(do_action(h, "CostInitialize"), ERROR_SUCCESS);
        assert_eq!(do_action(h, "ResolveSource"), 1612);
        fs::copy(&file, media.join("Original.msi")).unwrap();
        assert_eq!(do_action(h, "ResolveSource"), ERROR_SUCCESS);
        assert_eq!(property(h, "SourceDir"), r"V:\Media\");
    }
}

#[test]
fn record_formatting_and_immediate_actions_resolve_live_file_paths() {
    let mut db = package();
    db.set_property("SourceDir", Some(r"R:\Disc"));
    let template = "[#a]|[$Main]|[!a]";
    insert(
        &mut db,
        "CustomAction",
        &["Action", "Type", "Source", "Target"],
        vec![vec![s("NameFiles"), Int(51), s("PATHS"), s(template)]],
    );
    let session = Session::open(db);
    let h = session.0;
    unsafe {
        let record = MsiCreateRecord(0);
        assert_ne!(record, 0);
        assert_eq!(
            MsiRecordSetStringW(record, 0, to_wide_z(template).as_ptr()),
            ERROR_SUCCESS
        );
        let check = |dir: &str| {
            let expected = if dir.is_empty() {
                "||".into()
            } else {
                format!("{dir}alpha.txt|{dir}|{dir}alpha.txt")
            };
            let mut bytes = [0xceu8; 256];
            let output = bytes.as_mut_ptr().add(1).cast::<u16>();
            let length = bytes.as_mut_ptr().add(251).cast::<u32>();
            length.write_unaligned(125);
            assert_eq!(MsiFormatRecordW(h, record, output, length), ERROR_SUCCESS);
            assert_eq!(
                length.read_unaligned() as usize,
                expected.encode_utf16().count()
            );
            assert_eq!(read_wide_z(output, 125), expected);
            assert_eq!([bytes[0], bytes[250], bytes[255]], [0xce; 3]);
            assert_eq!(do_action(h, "NameFiles"), ERROR_SUCCESS);
            assert_eq!(property(h, "PATHS"), expected);
        };
        check("");
        session.finalize();
        check(r"Q:\MsiFeatureTest\bin\");
        assert_eq!(
            MsiSetComponentStateA(h, b"Main\0".as_ptr(), INSTALLSTATE_SOURCE),
            ERROR_SUCCESS
        );
        check(r"R:\Disc\bin\");
        assert_eq!(
            MsiSetComponentStateA(h, b"Main\0".as_ptr(), INSTALLSTATE_ABSENT),
            ERROR_SUCCESS
        );
        check("");
        assert_eq!(MsiCloseHandle(record), ERROR_SUCCESS);
    }
}

#[test]
fn state_and_cost_queries_clear_stale_installer_records() {
    let session = Session::open(package());
    session.finalize();
    let h = session.0;
    unsafe {
        let core = to_wide_z("Core");
        let main = to_wide_z("Main");
        let mut installed = 0;
        let mut action = 0;
        let mut valid = 0;
        let mut cost = 0;
        macro_rules! check {
            ($call:expr, $expected:expr) => {{
                set_error_record(Some(MsiRecord::new(1)));
                assert_eq!($call, $expected);
                assert_eq!(MsiGetLastErrorRecord(), 0);
            }};
        }
        check!(
            MsiGetComponentStateW(h, main.as_ptr(), &mut installed, &mut action),
            ERROR_SUCCESS
        );
        check!(
            MsiSetComponentStateW(h, main.as_ptr(), INSTALLSTATE_LOCAL),
            ERROR_SUCCESS
        );
        check!(
            MsiGetFeatureStateW(h, core.as_ptr(), &mut installed, &mut action),
            ERROR_SUCCESS
        );
        check!(
            MsiSetFeatureStateW(h, core.as_ptr(), INSTALLSTATE_LOCAL),
            ERROR_SUCCESS
        );
        check!(
            MsiGetFeatureCostW(h, core.as_ptr(), 0, INSTALLSTATE_LOCAL, &mut cost),
            ERROR_SUCCESS
        );
        check!(
            MsiGetFeatureValidStatesW(h, core.as_ptr(), &mut valid),
            ERROR_SUCCESS
        );
        check!(MsiSetInstallLevel(h, 2), ERROR_SUCCESS);
        check!(
            MsiGetComponentStateA(0, b"Main\0".as_ptr(), &mut installed, &mut action),
            ERROR_INVALID_HANDLE
        );
    }
}

// This fixture is constructed in memory and contains only a resource section.
// It has no executable code, imports or dependency on the host's system DLLs.
pub(super) fn version_pe(plus: bool, languages: &[u16]) -> Vec<u8> {
    fn u16_at(data: &mut [u8], pos: usize, n: u16) {
        data[pos..pos + 2].copy_from_slice(&n.to_le_bytes());
    }
    fn u32_at(data: &mut [u8], pos: usize, n: u32) {
        data[pos..pos + 4].copy_from_slice(&n.to_le_bytes());
    }
    fn node(name: &str, value: &[u8], child: &[u8]) -> Vec<u8> {
        let mut data = vec![0; 6];
        u16_at(&mut data, 2, value.len() as u16);
        data.extend(to_wide_z(name).into_iter().flat_map(u16::to_le_bytes));
        data.resize(data.len().next_multiple_of(4), 0);
        data.extend(value);
        data.resize(data.len().next_multiple_of(4), 0);
        data.extend(child);
        let size = data.len() as u16;
        u16_at(&mut data, 0, size);
        data
    }
    let mut fixed = [0; 52];
    u32_at(&mut fixed, 0, 0xfeef_04bd);
    u32_at(&mut fixed, 4, 0x0001_0000);
    u32_at(&mut fixed, 8, 0x0002_000f);
    u32_at(&mut fixed, 12, 0x0001_0064);
    let mut translations = Vec::new();
    for lang in languages {
        translations.extend(lang.to_le_bytes());
        translations.extend(1200u16.to_le_bytes());
    }
    let variable = if translations.is_empty() {
        vec![]
    } else {
        node("VarFileInfo", &[], &node("Translation", &translations, &[]))
    };
    let block = node("VS_VERSION_INFO", &fixed, &variable);
    let mut data = vec![0; 0x600];
    data[0..2].copy_from_slice(b"MZ");
    u32_at(&mut data, 60, 0x80);
    data[0x80..0x84].copy_from_slice(b"PE\0\0");
    u16_at(&mut data, 0x84, if plus { 0x8664 } else { 0x014c });
    u16_at(&mut data, 0x86, 1);
    let optional = if plus { 240 } else { 224 };
    u16_at(&mut data, 0x94, optional as u16);
    u16_at(&mut data, 0x98, if plus { 0x20b } else { 0x10b });
    let directories = 0x98 + optional - 128;
    u32_at(&mut data, directories - 4, 16);
    u32_at(&mut data, directories + 16, 0x2000);
    u32_at(&mut data, directories + 20, 0x400);
    let section = 0x98 + optional;
    data[section..section + 5].copy_from_slice(b".rsrc");
    for (n, value) in [0x400, 0x2000, 0x400, 0x200].into_iter().enumerate() {
        u32_at(&mut data, section + 8 + 4 * n, value);
    }
    for (pos, id, offset) in [
        (0x200, 16, 0x8000_0020),
        (0x220, 1, 0x8000_0040),
        (0x240, 0x0411, 0x60),
    ] {
        u16_at(&mut data, pos + 14, 1);
        u32_at(&mut data, pos + 16, id);
        u32_at(&mut data, pos + 20, offset);
    }
    u32_at(&mut data, 0x260, 0x2100);
    u32_at(&mut data, 0x264, block.len() as u32);
    data[0x300..0x300 + block.len()].copy_from_slice(&block);
    data
}

#[test]
fn file_versions_use_the_real_translation_and_independent_output_capacities() {
    use std::io::{Seek, SeekFrom};
    let root = Root::new();
    let _mount = crate::path::tests::scoped_mount_for_test("T:", &root.0);
    let file = root.0.join("sample.dll");
    for plus in [false, true] {
        fs::write(&file, version_pe(plus, &[1041, 1036])).unwrap();
        let mut handle = fs::File::open(&file).unwrap();
        handle.seek(SeekFrom::Start(37)).unwrap();
        assert_eq!(drive::version(&handle).unwrap().languages, [1041, 1036]);
        assert_eq!(
            file_version(&handle).unwrap(),
            ("2.15.1.100".into(), "1041".into())
        );
        assert_eq!(handle.stream_position().unwrap(), 37);
        unsafe {
            let path = to_wide_z(r"T:\sample.dll");
            let mut buf = [0xce; 55];
            let version = buf.as_mut_ptr().add(1).cast::<u16>();
            let lang = buf.as_mut_ptr().add(31).cast::<u16>();
            let vlen = buf.as_mut_ptr().add(43).cast::<u32>();
            let llen = buf.as_mut_ptr().add(49).cast::<u32>();
            vlen.write_unaligned(11);
            llen.write_unaligned(4);
            assert_eq!(
                MsiGetFileVersionW(path.as_ptr(), version, vlen, lang, llen),
                ERROR_MORE_DATA
            );
            assert_eq!(vlen.read_unaligned(), 10);
            assert_eq!(llen.read_unaligned(), 4);
            assert_eq!(read_wide_z(version, 11), "2.15.1.100");
            assert_eq!(lang.add(3).read_unaligned(), 0);
            assert_eq!(
                [buf[0], buf[23], buf[30], buf[39], buf[47], buf[53]],
                [0xce; 6]
            );
            vlen.write_unaligned(2);
            llen.write_unaligned(5);
            assert_eq!(
                MsiGetFileVersionW(path.as_ptr(), version, vlen, lang, llen),
                ERROR_MORE_DATA
            );
            assert_eq!(read_wide_z(lang, 5), "1041");
            assert_eq!(vlen.read_unaligned(), 10);
            assert_eq!(llen.read_unaligned(), 4);
        }
    }
    fs::write(&file, version_pe(true, &[])).unwrap();
    let mut lang = [0xa5; 6];
    let mut len = 5;
    assert_eq!(
        unsafe {
            MsiGetFileVersionA(
                b"T:\\sample.dll\0".as_ptr(),
                null_mut(),
                null_mut(),
                lang.as_mut_ptr(),
                &mut len,
            )
        },
        ERROR_SUCCESS
    );
    assert_eq!(lang, [0, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5]);
    assert_eq!(len, 0);
    fs::write(&file, b"no version data").unwrap();
    len = 4;
    assert_eq!(
        unsafe {
            MsiGetFileVersionA(
                b"T:\\sample.dll\0".as_ptr(),
                null_mut(),
                null_mut(),
                lang.as_mut_ptr(),
                &mut len,
            )
        },
        ERROR_FILE_INVALID
    );
    assert_eq!(len, 4);
}

#[test]
fn version_resource_preference_and_reported_translation_are_independent() {
    let root = Root::new();
    let file = root.0.join("localized.dll");
    let mut pe = version_pe(true, &[1041]);
    let other = version_pe(true, &[1036]);
    // Place a second RT_VERSION leaf at RVA 0x2200. The LANGID of the
    // resource directory need not match its VarFileInfo translation.
    pe[0x24e..0x250].copy_from_slice(&2u16.to_le_bytes());
    pe[0x25c..0x260].copy_from_slice(&0x70u32.to_le_bytes());
    pe[0x270..0x274].copy_from_slice(&0x2200u32.to_le_bytes());
    pe[0x274..0x278].copy_from_slice(&other[0x264..0x268]);
    pe[0x400..0x500].copy_from_slice(&other[0x300..0x400]);
    for (first, second, language) in [
        (0x0407u32, 0x0409u32, "1036"),
        (0, 0x0409, "1036"),
        (0, 0x0411, "1041"),
        (0x0407, 0x0411, "1041"),
    ] {
        pe[0x250..0x254].copy_from_slice(&first.to_le_bytes());
        pe[0x258..0x25c].copy_from_slice(&second.to_le_bytes());
        fs::write(&file, &pe).unwrap();
        let (_, found) = file_version(&fs::File::open(&file).unwrap()).unwrap();
        assert_eq!(found, language);
    }
}

#[test]
fn version_reader_bounds_check_headers_resources_and_nested_lengths() {
    let root = Root::new();
    let file = root.0.join("probe");
    let pe = version_pe(true, &[0]);
    for (at, value) in [
        (0x3c, u32::MAX),
        (0x86, 97),
        (0x94, 104),
        (0x104, 2),
        (0x118, u32::MAX - 1),
        (0x11c, u32::MAX),
        (0x19c, u32::MAX),
        (0x20c, u32::MAX),
        (0x214, 0x7fff_ffff),
        (0x234, 0x8000_03ff),
        (0x254, 0x8000_0060),
        (0x260, 0x23fe),
        (0x264, u32::MAX),
        (0x300, 0x0034_ffff),
        (0x302, 16),
        (0x306, 0),
        (0x328, 0),
    ] {
        let mut malformed = pe.clone();
        malformed[at..at + 4].copy_from_slice(&value.to_le_bytes());
        fs::write(&file, malformed).unwrap();
        assert_eq!(
            file_version(&fs::File::open(&file).unwrap()),
            Err(ERROR_FILE_INVALID),
            "offset {at:#x}"
        );
    }
    for n in [0, 63, 0x84, 0x110, 0x188, 0x200, 0x226, 0x301, 0x323] {
        fs::write(&file, &pe[..n]).unwrap();
        assert_eq!(
            file_version(&fs::File::open(&file).unwrap()),
            Err(ERROR_FILE_INVALID),
            "length {n}"
        );
    }
}

#[test]
fn verify_disk_space_requires_a_completed_costing_pass() {
    let session = Session::open(MsiDatabase::new(None, false));
    let h = session.0;
    unsafe {
        assert_eq!(MsiVerifyDiskSpace(0), ERROR_INVALID_HANDLE);
        let record = MsiCreateRecord(0);
        assert_eq!(MsiVerifyDiskSpace(record), ERROR_INVALID_HANDLE);
        assert_eq!(MsiCloseHandle(record), ERROR_SUCCESS);
        assert_eq!(MsiVerifyDiskSpace(h), ERROR_INVALID_HANDLE_STATE);
        assert_eq!(do_action(h, "CostInitialize"), ERROR_SUCCESS);
        assert_eq!(MsiVerifyDiskSpace(h), ERROR_INVALID_HANDLE_STATE);
        assert_eq!(do_action(h, "FileCost"), ERROR_SUCCESS);
        assert_eq!(MsiVerifyDiskSpace(h), ERROR_INVALID_HANDLE_STATE);
        assert_eq!(do_action(h, "CostFinalize"), ERROR_SUCCESS);
        assert_eq!(MsiVerifyDiskSpace(h), ERROR_SUCCESS);
        assert_eq!(
            MsiSetPropertyA(h, b"CostingComplete\0".as_ptr(), b"0\0".as_ptr()),
            ERROR_SUCCESS
        );
        assert_eq!(MsiVerifyDiskSpace(h), ERROR_INVALID_HANDLE_STATE);
    }
}

#[test]
fn verify_disk_space_remeasures_a_mapped_drive_and_reports_disk_full() {
    let root = Root::new();
    let _mount = crate::path::tests::scoped_mount_for_test("T:", &root.0);
    let mut db = package();
    db.set_property("TARGETDIR", Some(r"T:\"));
    db.set_property("PRIMARYFOLDER", Some("Bin"));
    let session = Session::open(db);
    session.finalize();
    let h = session.0;
    // Model a large backup without allocating files or exhausting the host.
    assert_eq!(
        with_install(h, |inst| {
            for c in &mut inst.feature_plan.components {
                c.cost = 0;
                c.rollback = 0;
            }
            let id = inst.feature_plan.component_ids["Main"];
            inst.feature_plan.components[id].rollback = i64::MAX;
            Ok(())
        }),
        ERROR_SUCCESS
    );
    unsafe {
        assert_eq!(MsiVerifyDiskSpace(h), 112);
        assert_eq!(property(h, "OutOfDiskSpace"), "1");
        assert_eq!(property(h, "OutOfNoRbDiskSpace"), "0");
        assert_eq!(do_action(h, "InstallValidate"), ERROR_INSTALL_FAILURE);
        assert_eq!(
            MsiSetPropertyA(h, b"RollbackDisabled\0".as_ptr(), b"1\0".as_ptr()),
            ERROR_SUCCESS
        );
        assert_eq!(MsiVerifyDiskSpace(h), ERROR_SUCCESS);
        assert_eq!(property(h, "OutOfDiskSpace"), "0");
    }
}
