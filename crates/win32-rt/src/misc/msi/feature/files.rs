//! Existing-file decisions for FileCost. Follow the File table,
//! File Versioning Rules and REINSTALLMODE documentation on Microsoft Learn.
//! The session prices an overwrite without modifying any file.
use super::*;
use cost::cost_units;
use std::fs::{File, Metadata};

pub(super) enum Rule {
    Plain(Option<[u32; 4]>),
    Version([u16; 4], Vec<u16>),
    Companion(String),
}

impl Rule {
    pub(super) fn load(row: &Row<'_>) -> Result<Self, u32> {
        let Some(value) = row.text("Version") else {
            return Ok(Self::Plain(None));
        };
        let Some(version) = version_tuple(value) else {
            return Ok(Self::Companion(value.into()));
        };
        let mut languages = Vec::new();
        if let Some(list) = row.text("Language") {
            for item in list.split(',') {
                let value = item
                    .trim()
                    .parse()
                    .map_err(|_| ERROR_INSTALL_PACKAGE_INVALID)?;
                languages.push(value);
            }
            languages.sort_unstable();
            languages.dedup();
        }
        Ok(Self::Version(version, languages))
    }
}

// Resolve file references after reading all rows so that a companion may
// precede its parent. Its parent must carry version information directly.
pub(super) fn link(plan: &mut Plan, db: &MsiDatabase) -> Result<(), u32> {
    for component in &plan.components {
        for file in &component.files {
            if let Rule::Companion(name) = &file.rule {
                let &(id, index) = plan
                    .file_ids
                    .get(name)
                    .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
                let parent = &plan.components[id].files[index];
                if !matches!(parent.rule, Rule::Version(..))
                    || component.key.as_ref() == Some(&file.id)
                        && component.attrs & (REGISTRY_KEY_PATH | ODBC_KEY_PATH) == 0
                {
                    return Err(ERROR_INSTALL_PACKAGE_INVALID);
                }
            }
        }
    }
    for row in rows(db, "MsiFileHash") {
        let Some(&(id, index)) = plan.file_ids.get(row.required("File_")?) else {
            continue;
        };
        let rule = &mut plan.components[id].files[index].rule;
        if row.number("Options") != Some(0) || !matches!(rule, Rule::Plain(None)) {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        let mut hash = [0; 4];
        for (part, name) in
            hash.iter_mut()
                .zip(["HashPart1", "HashPart2", "HashPart3", "HashPart4"])
        {
            *part = row.number(name).ok_or(ERROR_INSTALL_PACKAGE_INVALID)? as u32;
        }
        *rule = Rule::Plain(Some(hash));
    }
    Ok(())
}

struct Policy {
    force: bool,
    older: bool,
    equal: bool,
    different: bool,
    verify: bool,
    language: Option<u16>,
}

impl Policy {
    fn new(inst: &MsiInstall) -> Self {
        let flags = inst
            .properties
            .get("REINSTALLMODE")
            .map(String::as_str)
            .unwrap_or("omus")
            .to_ascii_lowercase();
        Self {
            force: flags.contains('a'),
            older: flags.contains(['o', 'e']),
            equal: flags.contains('e'),
            different: flags.contains('d'),
            verify: flags.contains('c'),
            language: inst
                .properties
                .get("ProductLanguage")
                .and_then(|s| s.parse().ok()),
        }
    }

    fn prefer_languages(&self, source: &[u16], target: &[u16]) -> bool {
        if let Some(lang) = self.language {
            let new = source.contains(&lang);
            let old = target.contains(&lang);
            if new != old {
                return new;
            }
        }
        // Keep a strict superset. A neutral, unlisted language does not
        // supersede a file with a specific language.
        target.iter().all(|n| source.binary_search(n).is_ok())
            && source.iter().any(|n| !target.contains(n))
    }

    fn decision(&self, file: &PackageFile, target: &Target) -> Result<Decision, u32> {
        if self.force {
            return Ok(Decision::Copy);
        }
        if self.verify && file.checksum {
            let sums = crate::misc::imagehlp::file_checksums(&target.file);
            if !sums.is_some_and(|(expected, actual)| expected != 0 && expected == actual) {
                return Ok(Decision::Copy);
            }
        }
        if !self.older && !self.different {
            // A missing-only reinstall skips the existing target but
            // still prices any missing companion.
            return Ok(Decision::Equal);
        }
        let existing = match drive::version(&target.file) {
            Ok(version) => Some(version),
            Err(ERROR_FILE_INVALID) => None,
            Err(e) => return Err(e),
        };
        match &file.rule {
            Rule::Companion(_) => Err(ERROR_INSTALL_PACKAGE_INVALID),
            Rule::Version(version, languages) => {
                let Some(current) = existing else {
                    return Ok(Decision::Copy);
                };
                if *version == current.numbers {
                    if self.equal
                        || self.older && self.prefer_languages(languages, &current.languages)
                    {
                        Ok(Decision::Copy)
                    } else {
                        Ok(Decision::Equal)
                    }
                } else if self.different || *version > current.numbers {
                    Ok(Decision::Copy)
                } else {
                    Ok(Decision::Keep)
                }
            }
            Rule::Plain(hash) => {
                if existing.is_some() {
                    return Ok(if self.different {
                        Decision::Copy
                    } else {
                        Decision::Keep
                    });
                }
                if target.modified() {
                    return Ok(Decision::Keep);
                }
                if let Some(expected) = hash {
                    if target.metadata.len() == file.size as u64 {
                        let handle = target.file.try_clone().map_err(|_| ERROR_FUNCTION_FAILED)?;
                        let actual =
                            installer_file_hash(handle).map_err(|_| ERROR_FUNCTION_FAILED)?;
                        if actual == *expected {
                            return Ok(Decision::Keep);
                        }
                    }
                }
                Ok(Decision::Copy)
            }
        }
    }
}

struct Target {
    file: File,
    metadata: Metadata,
}

impl Target {
    fn lookup(drives: &Drives, directory: &str, file: &PackageFile) -> Result<Option<Self>, u32> {
        let guest = format!("{directory}{}", file.name);
        let Some(host) = drives.lookup(&guest)? else {
            return Ok(None);
        };
        let file = drive::open(&guest, &host).ok_or(ERROR_FUNCTION_FAILED)?;
        let metadata = file.metadata().map_err(|_| ERROR_FUNCTION_FAILED)?;
        Ok(Some(Self { file, metadata }))
    }

    fn modified(&self) -> bool {
        self.metadata
            .created()
            .ok()
            .zip(self.metadata.modified().ok())
            .is_some_and(|(created, modified)| modified > created)
    }
}

#[derive(Clone, Copy)]
enum Decision {
    Copy,
    Equal,
    Keep,
}

#[derive(Default)]
pub(super) struct Charges {
    // Zero-byte copies and equal-size replacements both have zero size
    // delta. Maintenance must still know a file operation is outstanding.
    pub(super) pending_copy: bool,
    pub(super) cost: i32,
    pub(super) rollback: i64,
    pub(super) drive: Option<u8>,
}

impl Charges {
    fn add(&mut self, file: &PackageFile, target: Option<&Target>) -> Result<(), u32> {
        self.pending_copy = true;
        let existing = target.map_or(0, |t| t.metadata.len());
        let existing = i64::try_from(existing).map_err(|_| ERROR_FUNCTION_FAILED)?;
        let delta = cost_units(i64::from(file.size) - existing)?;
        self.cost = self.cost.checked_add(delta).ok_or(ERROR_FUNCTION_FAILED)?;
        self.rollback = self
            .rollback
            .checked_add(i64::from(cost_units(existing)?))
            .ok_or(ERROR_FUNCTION_FAILED)?;
        Ok(())
    }
}

const REGISTRY_KEY_PATH: u32 = 4;
const ODBC_KEY_PATH: u32 = 0x20;
const NEVER_OVERWRITE: u32 = 0x80;
const COMPONENT_64_BIT: u32 = 0x100;

struct RegistryPath {
    root: i32,
    key: String,
    name: String,
}

// A NeverOverwrite component can use its Registry table entry instead of
// a file as its key path. Re-read the table for each costing pass. Release
// the database lock before expanding formatted fields or reading the hive.
fn registry_paths(inst: &MsiInstall) -> Result<HashMap<usize, RegistryPath>, u32> {
    let plan = &inst.feature_plan;
    let bits = NEVER_OVERWRITE | REGISTRY_KEY_PATH;
    let mut wanted = HashMap::new();
    for (id, c) in plan.components.iter().enumerate() {
        if c.enabled && !c.files.is_empty() && c.attrs & bits == bits {
            let key = c.key.as_deref().ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
            if wanted.insert(key, id).is_some() {
                return Err(ERROR_INSTALL_PACKAGE_INVALID);
            }
        }
    }
    let mut found = HashMap::new();
    if wanted.is_empty() {
        return Ok(found);
    }
    let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
    for row in rows(&db, "Registry") {
        let Some(&id) = row.text("Registry").and_then(|name| wanted.get(name)) else {
            continue;
        };
        let name = row.text("Name").unwrap_or_default();
        if plan.component_ids.get(row.required("Component_")?) != Some(&id)
            || found.contains_key(&id)
            || row.text("Value").is_none() && matches!(name, "+" | "-" | "*")
        {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        found.insert(
            id,
            RegistryPath {
                root: row.number("Root").ok_or(ERROR_INSTALL_PACKAGE_INVALID)?,
                key: row.required("Key")?.to_owned(),
                name: name.to_owned(),
            },
        );
    }
    if found.len() != wanted.len() {
        return Err(ERROR_INSTALL_PACKAGE_INVALID);
    }
    Ok(found)
}

impl RegistryPath {
    fn resolve(&self, inst: &MsiInstall) -> Result<(i32, String, String), u32> {
        let expand = |s: &str| {
            let record = MsiRecord {
                fields: vec![FieldVal::Str(s.into())],
            };
            format_msi_record_text(Some(inst), &record)
        };
        let mut key = expand(&self.key)?;
        let name = expand(&self.name)?;
        // Registry.Root -1 is context-specific. Root 0 writes Classes
        // under that same context's hive, not the merged classes view.
        let root = match self.root {
            -1 | 0 => {
                if self.root == 0 {
                    key = format!(r"Software\Classes\{key}");
                }
                if targets::per_machine(&inst.properties) {
                    2
                } else {
                    1
                }
            }
            1..=3 => self.root,
            _ => return Err(ERROR_INSTALL_PACKAGE_INVALID),
        };
        Ok((root, key, name))
    }

    fn exists(&self, inst: &MsiInstall, component: &Component) -> Result<bool, u32> {
        let (root, key, name) = self.resolve(inst)?;
        let view64 = component.attrs & COMPONENT_64_BIT != 0;
        search::RegistryValue::new(root, &key, &name, view64)?.exists()
    }
}

pub(super) fn calculate(inst: &MsiInstall, paths: &Targets) -> Result<Vec<Charges>, u32> {
    let drives = Drives(crate::path::list_mounts());
    let policy = Policy::new(inst);
    let registry = registry_paths(inst)?;
    let mut charges = Vec::with_capacity(inst.feature_plan.components.len());
    let mut decisions = HashMap::new();
    let mut companions = Vec::new();
    for (id, c) in inst.feature_plan.components.iter().enumerate() {
        let mut total = Charges::default();
        if c.enabled && !c.files.is_empty() {
            let directory = paths.directory(&c.directory)?;
            total.drive = Some(drive_letter(directory).ok_or(ERROR_FUNCTION_FAILED)?);
            // NeverOverwrite protects all files when the key path exists.
            if let Some(entry) = registry.get(&id) {
                if entry.exists(inst, c)? {
                    charges.push(total);
                    continue;
                }
            } else if c.attrs & NEVER_OVERWRITE != 0
                && c.attrs & (REGISTRY_KEY_PATH | ODBC_KEY_PATH) == 0
            {
                if let Some(key) = c.files.iter().find(|f| c.key.as_ref() == Some(&f.id)) {
                    if Target::lookup(&drives, directory, key)?.is_some() {
                        charges.push(total);
                        continue;
                    }
                }
            }
            for file in &c.files {
                if let Rule::Companion(key) = &file.rule {
                    companions.push((id, directory, file, key.as_str()));
                    continue;
                }
                let target = Target::lookup(&drives, directory, file)?;
                let choice = match &target {
                    None => Decision::Copy,
                    Some(found) => policy.decision(file, found)?,
                };
                if matches!(file.rule, Rule::Version(..)) {
                    decisions.insert(file.id.as_str(), choice);
                }
                if matches!(choice, Decision::Copy) {
                    total.add(file, target.as_ref())?;
                }
            }
        }
        charges.push(total);
    }
    for (id, directory, file, key) in companions {
        let Some(&choice) = decisions.get(key) else {
            continue;
        };
        if matches!(choice, Decision::Keep) {
            continue;
        }
        let target = Target::lookup(&drives, directory, file)?;
        if matches!(choice, Decision::Copy) || policy.older || target.is_none() {
            charges[id].add(file, target.as_ref())?;
        }
    }
    Ok(charges)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{insert, package, s, version_pe, Root, Session};
    use super::*;
    use std::fs;
    use FieldVal::{Int, Null};

    fn database(rows: Vec<Vec<FieldVal>>) -> MsiDatabase {
        let mut db = package();
        db.set_property("TARGETDIR", Some(r"T:\"));
        insert(
            &mut db,
            "File",
            &[
                "File",
                "Component_",
                "FileName",
                "FileSize",
                "Version",
                "Language",
                "Attributes",
            ],
            rows,
        );
        db
    }

    fn image(version: &str, language: &str, attrs: i32) -> Vec<FieldVal> {
        vec![
            s("a"),
            s("Main"),
            s("Sample.dll"),
            Int(8192),
            s(version),
            s(language),
            Int(attrs),
        ]
    }

    fn together(version: &str, language: &str) -> MsiDatabase {
        database(vec![
            vec![
                s("part"),
                s("Main"),
                s("part.txt"),
                Int(4097),
                s("a"),
                Null,
                Int(0),
            ],
            image(version, language, 0),
        ])
    }

    fn cost(db: MsiDatabase, mode: &str) -> (i32, i64) {
        let session = Session::open(db);
        let h = session.0;
        if !mode.is_empty() {
            assert_eq!(
                unsafe {
                    MsiSetPropertyW(
                        h,
                        to_wide_z("REINSTALLMODE").as_ptr(),
                        to_wide_z(mode).as_ptr(),
                    )
                },
                ERROR_SUCCESS
            );
        }
        assert_eq!(do_action(h, "CostInitialize"), ERROR_SUCCESS);
        assert_eq!(do_action(h, "FileCost"), ERROR_SUCCESS);
        let mut result = None;
        assert_eq!(
            with_install(h, |inst| {
                let component = inst.feature_plan.component("Main")?;
                result = Some((component.cost, component.rollback));
                Ok(())
            }),
            ERROR_SUCCESS
        );
        result.unwrap()
    }

    fn protected_registry(root: i32, name: &str) -> MsiDatabase {
        let mut db = database(vec![image("1.0", "1033", 0)]);
        db.set_property("SUBKEY", Some("TestMsiFileCost_518FA13E"));
        db.set_property("ENTRY", Some("Zero"));
        let main = &mut db.tables.get_mut("Component").unwrap().rows[0];
        main[3] = Int(0x100 | 0x80 | 4);
        main[5] = s("Protection");
        insert(
            &mut db,
            "Registry",
            &["Registry", "Root", "Key", "Name", "Value", "Component_"],
            vec![vec![
                s("Protection"),
                Int(root),
                s(r"Software\[SUBKEY]"),
                s(name),
                s("new"),
                s("Main"),
            ]],
        );
        db
    }

    #[test]
    fn registry_key_paths_expand_fields_and_validate_ownership() {
        let session = Session::open(protected_registry(-1, "[ENTRY]"));
        assert_eq!(do_action(session.0, "CostInitialize"), ERROR_SUCCESS);
        assert_eq!(
            with_install(session.0, |inst| {
                let mut paths = registry_paths(inst)?;
                let id = inst.feature_plan.component_ids["Main"];
                let mut entry = paths.remove(&id).unwrap();
                assert_eq!(
                    entry.resolve(inst)?,
                    (
                        1,
                        r"Software\TestMsiFileCost_518FA13E".into(),
                        "Zero".into()
                    )
                );
                inst.properties.insert("ALLUSERS".into(), "2".into());
                assert_eq!(entry.resolve(inst)?.0, 2);
                inst.properties
                    .insert("MSIINSTALLPERUSER".into(), "1".into());
                assert_eq!(entry.resolve(inst)?.0, 1);
                entry.root = 0;
                assert_eq!(
                    entry.resolve(inst)?.1,
                    r"Software\Classes\Software\TestMsiFileCost_518FA13E"
                );
                entry.root = 4;
                assert_eq!(entry.resolve(inst), Err(ERROR_INSTALL_PACKAGE_INVALID));
                Ok(())
            }),
            ERROR_SUCCESS
        );

        for column in [0, 3, 5] {
            let mut db = protected_registry(2, "[ENTRY]");
            let row = &mut db.tables.get_mut("Registry").unwrap().rows[0];
            row[column] = s(if column == 3 { "*" } else { "Unrelated" });
            row[4] = Null;
            let session = Session::open(db);
            assert_eq!(do_action(session.0, "CostInitialize"), ERROR_SUCCESS);
            assert_eq!(
                do_action(session.0, "FileCost"),
                ERROR_INSTALL_PACKAGE_INVALID
            );
        }
    }

    #[test]
    fn registry_backed_never_overwrite_preserves_zero_and_default_values() {
        use registration::tests::Fixture;
        let root = Root::new();
        let _mount = crate::path::tests::scoped_mount_for_test("T:", &root.0);
        let db = protected_registry(-1, "[ENTRY]");
        let mut machine = db.clone();
        machine.set_property("ALLUSERS", Some("1"));
        let fixture = unsafe {
            let key = Fixture::with_value(r"Software\TestMsiFileCost_518FA13E".into(), "", "");
            key.dword("Zero", 0);
            key
        };
        assert_eq!(cost(machine.clone(), "a"), (0, 0));
        assert_eq!(cost(protected_registry(2, ""), "a"), (0, 0));
        assert_eq!(cost(protected_registry(2, "Missing"), "a"), (16, 0));
        assert_eq!(cost(db, "a"), (16, 0));
        drop(fixture);
        assert_eq!(cost(machine, "a"), (16, 0));
    }

    #[test]
    fn companion_cost_tracks_parent_version_languages_and_missing_files() {
        let root = Root::new();
        let _mount = crate::path::tests::scoped_mount_for_test("T:", &root.0);
        let folder = root.0.join("bin");
        fs::create_dir(&folder).unwrap();
        let current = version_pe(true, &[1041]);
        let parent = folder.join("Sample.dll");
        fs::write(&parent, &current).unwrap();
        fs::write(folder.join("part.txt"), b"a").unwrap();

        let same = || together("2.15.1.100", "1041");
        assert_eq!(cost(same(), ""), (8, 8));
        assert_eq!(cost(same(), "Emus"), (24, 16));
        assert_eq!(cost(same(), "P"), (0, 0));
        assert_eq!(cost(together("1.0", "1041"), "o"), (0, 0));
        assert_eq!(cost(together("1.0", "1041"), "d"), (24, 16));
        assert_eq!(cost(together("3.0", "1041"), "o"), (24, 16));
        assert_eq!(cost(together("2.15.1.100", "1041,1033"), "o"), (24, 16));
        let mut localized = together("2.15.1.100", "1033");
        localized.set_property("ProductLanguage", Some("1033"));
        assert_eq!(cost(localized, "o"), (24, 16));
        let mut protected = same();
        protected.tables.get_mut("Component").unwrap().rows[0][3] = Int(0x80);
        assert_eq!(cost(protected, "a"), (0, 0));
        fs::remove_file(folder.join("part.txt")).unwrap();
        assert_eq!(cost(same(), "p"), (16, 0));
        assert_eq!(cost(together("1.0", "1041"), "o"), (0, 0));
        assert_eq!(fs::read(parent).unwrap(), current);
    }

    #[test]
    fn version_rules_reject_invalid_companions_hashes_and_language_lists() {
        for db in [
            together("missing", "1041"),
            together("part", "1041"),
            together("1.0", "1033,xx"),
            together("1.0", "65536"),
            {
                let mut db = together("1", "1033");
                db.tables.get_mut("Component").unwrap().rows[0][5] = s("part");
                db
            },
            {
                let mut db = together("1", "1033");
                insert(
                    &mut db,
                    "MsiFileHash",
                    &["File_", "Options"],
                    vec![vec![s("a"), Int(0)]],
                );
                db
            },
        ] {
            assert!(matches!(
                Plan::load(&db),
                Err(ERROR_INSTALL_PACKAGE_INVALID)
            ));
        }
    }

    #[test]
    fn pe_checksum_reinstall_requires_the_checksum_attribute() {
        let root = Root::new();
        let _mount = crate::path::tests::scoped_mount_for_test("T:", &root.0);
        let folder = root.0.join("bin");
        fs::create_dir(&folder).unwrap();
        let mut data = version_pe(false, &[1033]);
        let target = folder.join("Sample.dll");
        fs::write(&target, &data).unwrap();
        let sums = || crate::misc::imagehlp::file_checksums(&File::open(&target).unwrap()).unwrap();
        let (stored, calculated) = sums();
        assert_eq!(stored, 0);
        assert_ne!(calculated, 0);
        data[0xd8..0xdc].copy_from_slice(&calculated.to_le_bytes());
        fs::write(&target, &data).unwrap();
        assert_eq!(sums(), (calculated, calculated));
        let price = |attrs| cost(database(vec![image("2.15.1.100", "1033", attrs)]), "C");
        assert_eq!(price(0x400), (0, 0));
        data.push(0x35);
        fs::write(&target, &data).unwrap();
        assert_ne!(sums().0, sums().1);
        assert_eq!(price(0), (0, 0));
        assert_eq!(price(0x400), (16, 8));
        assert_eq!(fs::read(target).unwrap(), data);
    }

    #[test]
    fn unversioned_target_hash_and_edit_time_affect_rollback_reservation() {
        let root = Root::new();
        let _mount = crate::path::tests::scoped_mount_for_test("T:", &root.0);
        let folder = root.0.join("bin");
        fs::create_dir(&folder).unwrap();
        let target = folder.join("data.txt");
        let priced = |mode| {
            let mut db = database(vec![vec![
                s("a"),
                s("Main"),
                s("data.txt"),
                Int(3),
                Null,
                Null,
                Int(0),
            ]]);
            // MsiGetFileHash("abc"), as four little-endian DWORDs.
            insert(
                &mut db,
                "MsiFileHash",
                &[
                    "File_",
                    "Options",
                    "HashPart1",
                    "HashPart2",
                    "HashPart3",
                    "HashPart4",
                ],
                vec![vec![
                    s("a"),
                    Int(0),
                    Int(0x9850_0190u32 as i32),
                    Int(0xb04f_d23cu32 as i32),
                    Int(0x7d3f_96d6),
                    Int(0x727f_e128),
                ]],
            );
            cost(db, mode)
        };
        let write = |value: &[u8], edited: bool| {
            fs::write(&target, value).unwrap();
            let file = File::options().write(true).open(&target).unwrap();
            let created = file.metadata().unwrap().created().unwrap();
            let offset = if edited { 3600 } else { 0 };
            file.set_modified(created + std::time::Duration::from_secs(offset))
                .unwrap();
        };
        assert_eq!(priced("o"), (8, 0));
        write(b"abc", false);
        assert_eq!(priced("o"), (0, 0));
        write(b"abd", false);
        assert_eq!(priced("o"), (0, 8));
        write(b"xyz", true);
        assert_eq!(priced("o"), (0, 0));
        assert_eq!(priced("a"), (0, 8));
        assert_eq!(fs::read(target).unwrap(), b"xyz");
    }
}
