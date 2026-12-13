//! Session-only product detection and feature migration. Adapted from
//! Wine 12.0-rc2 dlls/msi/{upgrade.c,action.c}, LGPL-2.1-or-later.
//! Copyright 2005 Aric Stewart and 2002-2005 Mike McCormack for CodeWeavers.
//! Migration precedence and language lists follow Microsoft Learn's
//! MigrateFeatureStates action and Upgrade table documentation.
use super::*;

const MIGRATE: i32 = 1;
const INCLUDE_MINIMUM: i32 = 0x100;
const INCLUDE_MAXIMUM: i32 = 0x200;
const EXCLUDE_LANGUAGES: i32 = 0x400;

struct Rule {
    code: String,
    min: Option<u32>,
    max: Option<u32>,
    languages: Vec<u16>,
    flags: i32,
    property: String,
}

struct Product {
    code: String,
    version: u32,
    language: u16,
}

// Installer compares only major.minor.build. Its registry representation
// uses eight bits each for major and minor and sixteen bits for build.
fn product_version(value: &str) -> Option<u32> {
    if value.is_empty() {
        return Some(0);
    }
    let mut fields = value.split('.');
    let major = fields.next()?.parse::<u8>().ok()?;
    let minor = fields.next().unwrap_or("0").parse::<u8>().ok()?;
    let build = fields.next().unwrap_or("0").parse::<u16>().ok()?;
    if fields.nth(1).is_some() {
        return None;
    }
    Some((u32::from(major) << 24) | (u32::from(minor) << 16) | u32::from(build))
}

impl Rule {
    fn read(row: Row<'_>) -> Result<Self, u32> {
        let code = row.required("UpgradeCode")?;
        if !is_valid_guid_braced(code) {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        // A null bound is unbounded. An empty string is version zero.
        let bound = |name| match row.field(name) {
            None | Some(FieldVal::Null) => Ok(None),
            Some(FieldVal::Str(value)) => product_version(value)
                .map(Some)
                .ok_or(ERROR_INSTALL_PACKAGE_INVALID),
            _ => Err(ERROR_INSTALL_PACKAGE_INVALID),
        };
        let min = bound("VersionMin")?;
        let max = bound("VersionMax")?;
        if min.is_none() && max.is_none() {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        let mut languages = Vec::new();
        if let Some(values) = row.text("Language") {
            for token in values.split(',') {
                languages.push(
                    token
                        .trim()
                        .parse()
                        .map_err(|_| ERROR_INSTALL_PACKAGE_INVALID)?,
                );
            }
        }
        Ok(Self {
            code: code.to_ascii_uppercase(),
            min,
            max,
            languages,
            flags: row
                .number("Attributes")
                .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?,
            property: row.required("ActionProperty")?.to_owned(),
        })
    }

    fn matches(&self, product: &Product) -> bool {
        let version = product.version;
        if self
            .min
            .is_some_and(|n| version < n || (version == n && self.flags & INCLUDE_MINIMUM == 0))
            || self
                .max
                .is_some_and(|n| version > n || (version == n && self.flags & INCLUDE_MAXIMUM == 0))
        {
            return false;
        }
        self.languages.is_empty()
            || self.languages.contains(&product.language) != (self.flags & EXCLUDE_LANGUAGES != 0)
    }
}

fn registered(code: &str) -> Result<Vec<Product>, u32> {
    use registration::product::{property, related_products};
    let mut result = Vec::new();
    for product in related_products(code)? {
        let read = |name| match property(&product, None, None, name) {
            Ok(value) => Ok(Some(value)),
            Err(ERROR_UNKNOWN_PRODUCT | ERROR_UNKNOWN_PROPERTY) => Ok(None),
            Err(error) => Err(error),
        };
        // A dangling UpgradeCodes value is not proof of a registered
        // product. Require both of the published MSI product properties.
        let Some(version) = read("Version")?.and_then(|s| s.parse().ok()) else {
            continue;
        };
        let Some(language) = read("Language")?.and_then(|s| s.parse().ok()) else {
            continue;
        };
        result.push(Product {
            code: product,
            version,
            language,
        });
    }
    Ok(result)
}

fn related(
    inst: &MsiInstall,
    migrate: bool,
    mut enumerate: impl FnMut(&str) -> Result<Vec<Product>, u32>,
) -> Result<Vec<(String, String)>, u32> {
    let rules = {
        let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
        rows(&db, "Upgrade")
            .map(Rule::read)
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut cache = HashMap::new();
    let mut result = Vec::new();
    for rule in rules {
        if migrate && rule.flags & MIGRATE == 0 {
            continue;
        }
        let listed = inst.properties.get(&rule.property);
        if migrate && listed.is_none() {
            continue;
        }
        if !cache.contains_key(&rule.code) {
            cache.insert(rule.code.clone(), enumerate(&rule.code)?);
        }
        for product in &cache[&rule.code] {
            if !rule.matches(product) {
                continue;
            }
            if migrate && !listed.is_some_and(|values| contains(values, &product.code)) {
                continue;
            }
            result.push((rule.property.clone(), product.code.clone()));
        }
    }
    Ok(result)
}

fn contains(codes: &str, product: &str) -> bool {
    codes
        .split(';')
        .any(|s| s.trim().eq_ignore_ascii_case(product))
}

fn find(
    inst: &mut MsiInstall,
    enumerate: impl FnMut(&str) -> Result<Vec<Product>, u32>,
) -> Result<(), u32> {
    if number(inst, "Installed", 0) != 0 || inst.feature_plan.found_related {
        return Ok(());
    }
    for (property, product) in related(inst, false, enumerate)? {
        let value = inst.properties.entry(property).or_default();
        if contains(value, &product) {
            continue;
        }
        if !value.is_empty() && !value.ends_with(';') {
            value.push(';');
        }
        value.push_str(&product);
    }
    inst.feature_plan.found_related = true;
    Ok(())
}

fn migrate(
    inst: &mut MsiInstall,
    enumerate: impl FnMut(&str) -> Result<Vec<Product>, u32>,
    mut state: impl FnMut(&str, &str) -> INSTALLSTATE,
) -> Result<(), u32> {
    if number(inst, "Installed", 0) != 0
        || number(inst, "Preselected", 0) != 0
        || inst.feature_plan.migrated
    {
        return Ok(());
    }
    if !inst.feature_plan.finalized {
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    let mut products = HashSet::new();
    for (_, code) in related(inst, true, enumerate)? {
        products.insert(code);
    }
    // The numeric INSTALLSTATE constants do not order by preference.
    let rank = |action| match action {
        INSTALLSTATE_LOCAL => 4,
        INSTALLSTATE_SOURCE => 3,
        INSTALLSTATE_ADVERTISED => 2,
        INSTALLSTATE_ABSENT => 1,
        _ => 0,
    };
    let mut changed = false;
    for f in &mut inst.feature_plan.features {
        if f.level <= 0 {
            continue;
        }
        let mut best = INSTALLSTATE_UNKNOWN;
        for code in &products {
            let candidate = state(code, &f.name);
            if rank(candidate) > rank(best) {
                best = candidate;
            }
            if best == INSTALLSTATE_LOCAL {
                break;
            }
        }
        if best != INSTALLSTATE_UNKNOWN {
            if best == INSTALLSTATE_ADVERTISED && f.attrs & DISALLOW_ADVERTISE != 0 {
                best = INSTALLSTATE_ABSENT;
            }
            f.request = Some(best);
            changed = true;
        }
    }
    if changed {
        // Reapply FollowParent, compressed-file rules, linked components
        // and disk-space costs in this session only.
        select_features(inst);
        cost::refresh_space(inst);
    }
    inst.feature_plan.migrated = true;
    Ok(())
}

pub(super) fn find_related(inst: &mut MsiInstall) -> Result<(), u32> {
    find(inst, registered)
}

pub(super) fn migrate_states(inst: &mut MsiInstall) -> Result<(), u32> {
    migrate(inst, registered, |code, feature| unsafe {
        MsiQueryFeatureStateW(to_wide_z(code).as_ptr(), to_wide_z(feature).as_ptr())
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{insert, package, s, Session};
    use super::*;
    use FieldVal::{Int, Null};

    const UPGRADE: &str = "{A134950B-10B7-49B9-81DF-5210E9A7040D}";
    const A: &str = "{EB44D6B4-2664-4D12-8597-F07F3939A0DE}";
    const B: &str = "{03EE2F44-E5CF-4E1E-A698-ED020974F384}";
    const C: &str = "{4EFDB797-723C-4073-BD7F-621DE7B953AB}";
    const D: &str = "{084D09E8-820C-4F38-AA78-84E29B6BE4DD}";

    fn db() -> MsiDatabase {
        let mut db = package();
        insert(
            &mut db,
            "Upgrade",
            &[
                "UpgradeCode",
                "VersionMin",
                "VersionMax",
                "Language",
                "Attributes",
                "ActionProperty",
            ],
            vec![
                vec![
                    s(UPGRADE),
                    s("1.2.3.4"),
                    s("2.0.0"),
                    s("1033, 1036"),
                    Int(MIGRATE | INCLUDE_MINIMUM),
                    s("OLDER"),
                ],
                vec![
                    s(UPGRADE),
                    Null,
                    s("2.0.0"),
                    s("1033,1036"),
                    Int(EXCLUDE_LANGUAGES | INCLUDE_MAXIMUM),
                    s("OTHERLANG"),
                ],
                vec![
                    s(UPGRADE),
                    s("2.0"),
                    Null,
                    Null,
                    Int(INCLUDE_MINIMUM),
                    s("NEWER"),
                ],
            ],
        );
        db
    }

    fn products(code: &str) -> Result<Vec<Product>, u32> {
        assert_eq!(code, UPGRADE);
        Ok([
            (A, "1.2.3", 1033),
            (B, "1.2.4", 1036),
            (C, "2.0", 1036),
            (D, "2.0", 1041),
        ]
        .into_iter()
        .map(|(p, v, lang)| Product {
            code: p.into(),
            version: product_version(v).unwrap(),
            language: lang,
        })
        .collect())
    }

    #[test]
    fn product_version_is_packed_and_fourth_field_is_ignored() {
        assert_eq!(product_version("255.255.65535"), Some(u32::MAX));
        assert_eq!(product_version("1.2.345.1"), Some(0x0102_0159));
        assert_eq!(product_version("256.0.0"), None);
        assert_eq!(product_version("1.256.0"), None);
        assert_eq!(product_version("1.0.65536"), None);
        assert_eq!(product_version(""), Some(0));
    }

    #[test]
    fn find_then_migrate_uses_lists_and_precedence_only_once() {
        let mut db = db();
        db.set_property("OLDER", Some(&A.to_ascii_lowercase()));
        let session = Session::open(db);
        assert_eq!(
            with_install(session.0, |inst| {
                let mut queries = 0;
                find(inst, |code| {
                    queries += 1;
                    products(code)
                })?;
                assert_eq!(queries, 1);
                assert_eq!(
                    inst.properties["OLDER"],
                    format!("{};{B}", A.to_ascii_lowercase())
                );
                assert_eq!(inst.properties["OLDER"].split(';').count(), 2);
                assert_eq!(inst.properties["OTHERLANG"], D);
                assert_eq!(inst.properties["NEWER"], format!("{C};{D}"));
                Ok(())
            }),
            ERROR_SUCCESS
        );
        session.finalize();
        assert_eq!(
            with_install(session.0, |inst| {
                find(inst, |_| panic!("detection was already completed"))?;
                migrate(inst, products, |code, feature| {
                    assert!(matches!(code, A | B));
                    match (code, feature) {
                        (A, "Core") => INSTALLSTATE_ABSENT,
                        (B, "Core") => INSTALLSTATE_LOCAL,
                        (A, "Child") => INSTALLSTATE_ADVERTISED,
                        (B, "Child") => INSTALLSTATE_SOURCE,
                        (A, "Empty") => INSTALLSTATE_ABSENT,
                        (B, "Empty") => INSTALLSTATE_ADVERTISED,
                        (_, "Disc") => INSTALLSTATE_ABSENT,
                        _ => INSTALLSTATE_UNKNOWN,
                    }
                })?;
                migrate(
                    inst,
                    |_| panic!("states were already migrated"),
                    |_, _| unreachable!(),
                )?;
                Ok(())
            }),
            ERROR_SUCCESS
        );
        assert_eq!(
            session.state(true, "Core"),
            (INSTALLSTATE_ABSENT, INSTALLSTATE_LOCAL)
        );
        assert_eq!(session.state(true, "Child").1, INSTALLSTATE_SOURCE);
        assert_eq!(session.state(false, "Addon").1, INSTALLSTATE_SOURCE);
        assert_eq!(session.state(true, "Empty").1, INSTALLSTATE_ADVERTISED);
        assert_eq!(session.state(true, "Disc").1, INSTALLSTATE_ABSENT);
    }

    #[test]
    fn migration_requires_action_property_membership_and_preserves_preselection() {
        let mut db = db();
        db.set_property("OLDER", Some(B));
        let session = Session::open(db);
        assert_eq!(
            do_action(session.0, "MigrateFeatureStates"),
            ERROR_FUNCTION_NOT_CALLED
        );
        session.finalize();
        assert_eq!(
            with_install(session.0, |inst| {
                inst.properties.insert("Preselected".into(), "1".into());
                migrate(inst, |_| panic!("preselected"), |_, _| unreachable!())?;
                assert!(!inst.feature_plan.migrated);
                inst.properties.remove("Preselected");
                migrate(inst, products, |code, feature| {
                    assert_eq!(code, B);
                    if feature == "Core" {
                        INSTALLSTATE_ABSENT
                    } else {
                        INSTALLSTATE_UNKNOWN
                    }
                })
            }),
            ERROR_SUCCESS
        );
        assert_eq!(session.state(true, "Core").1, INSTALLSTATE_ABSENT);
        assert_eq!(session.state(false, "Main").1, INSTALLSTATE_ABSENT);
    }

    #[test]
    fn maintenance_skips_detection_and_bad_rules_fail_before_property_writes() {
        let mut malformed = db();
        malformed.tables.get_mut("Upgrade").unwrap().rows[2][1] = s("300.0.1");
        let session = Session::open(malformed);
        assert_eq!(
            do_action(session.0, "FindRelatedProducts"),
            ERROR_INSTALL_PACKAGE_INVALID
        );
        assert_eq!(
            with_install(session.0, |inst| {
                assert!(!inst.properties.contains_key("OLDER"));
                inst.properties.insert("Installed".into(), "1".into());
                Ok(())
            }),
            ERROR_SUCCESS
        );
        assert_eq!(do_action(session.0, "FindRelatedProducts"), ERROR_SUCCESS);
        assert_eq!(do_action(session.0, "MigrateFeatureStates"), ERROR_SUCCESS);
    }

    #[test]
    fn registry_backed_search_detection_and_migration_share_a_session() {
        use registration::tests::Fixture;
        const UPGRADE_KEY: &str = "B059431A7B019B9418FD25019E7A40D0";
        const PRODUCT_KEY: &str = "4B6D44BE466221D458790FF793930AED";
        const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
        let root = r"Software\Classes\Installer";
        let product_key = format!(r"{root}\Products\{PRODUCT_KEY}");
        let mut maintenance = package();
        maintenance.set_property("ProductCode", Some(A));
        maintenance.set_property("Installed", Some("1"));
        maintenance.set_property("REINSTALL", Some("ALL"));
        maintenance.tables.get_mut("Component").unwrap().rows[0][4] = s("MAIN_ENABLED");
        let mut transitive = maintenance.clone();
        transitive.tables.get_mut("Component").unwrap().rows[0][3] = Int(0x40);
        let mut package = db();
        let mounted = super::super::tests::Root::new();
        let _mount = crate::path::tests::scoped_mount_for_test(r"W:\Known", &mounted.0);
        std::fs::write(mounted.0.join("alpha.txt"), b"sample").unwrap();
        let guid = s("{E4B81BC9-DFE6-4D2B-95C0-F697AB74C811}");
        insert(
            &mut package,
            "CompLocator",
            &["Signature_", "ComponentId", "Type"],
            vec![
                vec![s("KnownFile"), guid.clone(), Int(1)],
                vec![s("KnownFolder"), guid.clone(), Null],
                vec![s("TooShort"), guid, Int(1)],
            ],
        );
        insert(
            &mut package,
            "Signature",
            &["Signature", "FileName", "MinSize"],
            vec![
                vec![s("KnownFile"), s("alpha.txt"), Int(6)],
                vec![s("TooShort"), s("alpha.txt"), Int(7)],
            ],
        );
        insert(
            &mut package,
            "RegLocator",
            &["Signature_", "Root", "Key", "Name", "Type"],
            vec![vec![
                s("UserLanguage"),
                Int(2),
                s(&product_key),
                s("Language"),
                Int(2 | 16),
            ]],
        );
        insert(
            &mut package,
            "AppSearch",
            &["Property", "Signature_"],
            vec![
                vec![s("FOUND_LANGUAGE"), s("UserLanguage")],
                vec![s("FOUND_FILE"), s("KnownFile")],
                vec![s("FOUND_FOLDER"), s("KnownFolder")],
                vec![s("TOO_SHORT"), s("TooShort")],
            ],
        );
        insert(
            &mut package,
            "CCPSearch",
            &["Signature_"],
            vec![vec![s("UserLanguage")]],
        );
        unsafe {
            // These fresh keys live only in the process-local test registry.
            let _link = Fixture::with_value(
                format!(r"{root}\UpgradeCodes\{UPGRADE_KEY}"),
                PRODUCT_KEY,
                "",
            );
            let product = Fixture::new(HKLM, product_key);
            product.dword("Version", product_version("1.2.3").unwrap());
            product.dword("Language", 1033);
            let _features =
                Fixture::with_value(format!(r"{root}\Features\{PRODUCT_KEY}"), "Core", "\u{6}");
            let user_data =
                r"Software\Microsoft\Windows\CurrentVersion\Installer\UserData\S-1-5-18";
            let _props = Fixture::with_value(
                format!(r"{user_data}\Products\{PRODUCT_KEY}\InstallProperties"),
                "LocalPackage",
                r"W:\Installer\sample.msi",
            );
            let _client = Fixture::with_value(
                format!(r"{user_data}\Components\9CB18B4E6EFDB2D4590C6F79BA478C11"),
                PRODUCT_KEY,
                r"W:\Known\alpha.txt",
            );
            let previous = Session::open(maintenance);
            previous.finalize();
            assert_eq!(previous.state(false, "Main").0, INSTALLSTATE_LOCAL);
            let conditional = Session::open(transitive);
            conditional.finalize();
            assert_eq!(
                conditional.state(false, "Main"),
                (INSTALLSTATE_LOCAL, INSTALLSTATE_ABSENT)
            );
            assert_eq!(
                with_install(previous.0, |inst| {
                    assert_eq!(inst.properties["Bin"], r"W:\Known\");
                    assert_eq!(inst.properties["TARGETDIR"], r"Q:\MsiFeatureTest\");
                    Ok(())
                }),
                ERROR_SUCCESS
            );
            let session = Session::open(package);
            assert_eq!(
                MsiDoActionA(session.0, b"AppSearch\0".as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiDoActionW(session.0, to_wide_z("CCPSearch").as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiDoActionA(session.0, b"FindRelatedProducts\0".as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                with_install(session.0, |inst| {
                    assert_eq!(inst.properties["FOUND_LANGUAGE"], "#1033");
                    assert_eq!(inst.properties["FOUND_FILE"], r"W:\Known\alpha.txt");
                    assert_eq!(inst.properties["FOUND_FOLDER"], r"W:\Known\");
                    assert!(!inst.properties.contains_key("TOO_SHORT"));
                    assert_eq!(inst.properties["CCP_Success"], "1");
                    assert_eq!(inst.properties["OLDER"], A);
                    assert!(!inst.properties.contains_key("NEWER"));
                    Ok(())
                }),
                ERROR_SUCCESS
            );
            session.finalize();
            assert_eq!(session.state(true, "Core").1, INSTALLSTATE_LOCAL);
            assert_eq!(
                MsiDoActionW(session.0, to_wide_z("MigrateFeatureStates").as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(session.state(true, "Core").1, INSTALLSTATE_ABSENT);
            assert_eq!(session.state(false, "Main").1, INSTALLSTATE_ABSENT);
            assert_eq!(
                MsiQueryFeatureStateW(to_wide_z(A).as_ptr(), to_wide_z("Core").as_ptr()),
                INSTALLSTATE_ABSENT
            );
        }
    }
}
