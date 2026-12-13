//! CostFinalize builds MSI Directory properties for the whole session.
//! Adapted from Wine 12.0-rc2 dlls/msi/action.c, LGPL-2.1-or-later.
//! Copyright 2004-2005 Aric Stewart and 2002-2005 Mike McCormack for CodeWeavers.
use super::*;

const ERROR_DIRECTORY: u32 = 267;
const ERROR_INSTALL_SOURCE_ABSENT: u32 = 1612;

pub(super) struct Targets {
    paths: HashMap<String, String>,
    explicit: HashSet<String>,
}

fn folder(value: &str) -> Result<String, u32> {
    let mut path = value.replace('/', "\\");
    if !path.ends_with('\\') {
        path.push('\\');
    }
    if path.encode_utf16().count() >= 32768 {
        return Err(ERROR_DIRECTORY);
    }
    Ok(path)
}

// Cached packages may have renamed files. Use their registered source
// directory and original package name when the cache identity matches.
fn source_package(inst: &MsiInstall) -> Option<(String, String)> {
    let original = {
        let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::path::to_win(db.path.as_ref()?)?
    };
    let original = crate::path::normalize(&original);
    let source = ["SourceDir", "SOURCEDIR"]
        .iter()
        .find_map(|&key| inst.properties.get(key).filter(|s| !s.is_empty()))
        .cloned();
    if let Some(code) = inst
        .properties
        .get("ProductCode")
        .filter(|p| is_valid_guid_braced(p))
    {
        let property = |key| registration::product::property(code, None, None, key).ok();
        if property("LocalPackage")
            .is_some_and(|cached| crate::path::normalize(&cached).eq_ignore_ascii_case(&original))
        {
            return Some((
                source.or_else(|| property("InstallSource"))?,
                property("PackageName")?,
            ));
        }
    }
    let (base, name) = original.rsplit_once('\\')?;
    Some((source.unwrap_or_else(|| base.to_owned()), name.to_owned()))
}

/// ResolveSource only checks the location of media. A missing or unmapped
/// package fails without prompting for media or attempting a network read.
pub(super) fn resolve_source(inst: &mut MsiInstall) -> Result<(), u32> {
    if !inst.feature_plan.initialized {
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    let (dir, name) = source_package(inst).ok_or(ERROR_INSTALL_SOURCE_ABSENT)?;
    let path = crate::path::normalize(&folder(&dir)?);
    if !valid_leaf(&name) || drive_letter(&path).is_none() {
        return Err(ERROR_INSTALL_SOURCE_ABSENT);
    }
    let dir = folder(&path)?;
    let file = format!("{dir}{name}");
    let drives = Drives(crate::path::list_mounts());
    if !drives
        .existing(&file)
        .is_some_and(|host| drive::open(&file, &host).is_some())
    {
        return Err(ERROR_INSTALL_SOURCE_ABSENT);
    }
    inst.properties.insert("SourceDir".into(), dir.clone());
    inst.properties.insert("SOURCEDIR".into(), dir);
    Ok(())
}

impl Targets {
    /// Resolve each directory once. Child rows can precede parents. Treat an
    /// existing property as an explicit override unless we generated its
    /// current value on an earlier pass.
    pub(super) fn resolve(inst: &MsiInstall, change: Option<(&str, &str)>) -> Result<Self, u32> {
        let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut entries = HashMap::new();
        for row in rows(&db, "Directory") {
            let key = row.required("Directory")?;
            if entries.insert(key, row).is_some() {
                return Err(ERROR_DIRECTORY);
            }
        }
        if change.is_some_and(|(name, _)| !entries.contains_key(name)) {
            return Err(ERROR_DIRECTORY);
        }
        let mut paths = HashMap::<String, String>::new();
        let mut explicit = HashSet::new();
        for &id in entries.keys() {
            if paths.contains_key(id) {
                continue;
            }
            let mut path = Vec::new();
            let mut seen = HashSet::new();
            let mut key = id;
            let mut base = loop {
                if let Some(resolved) = paths.get(key) {
                    break resolved.clone();
                }
                if !seen.insert(key) {
                    return Err(ERROR_DIRECTORY);
                }
                let row = entries.get(key).ok_or(ERROR_DIRECTORY)?;
                let value = change
                    .filter(|(name, _)| *name == key)
                    .map(|(_, path)| path)
                    .or_else(|| {
                        inst.properties
                            .get(key)
                            .filter(|v| {
                                !v.is_empty()
                                    && inst.feature_plan.derived_paths.get(key) != Some(*v)
                            })
                            .map(String::as_str)
                    });
                if let Some(value) = value {
                    let value = folder(value)?;
                    explicit.insert(key.to_owned());
                    paths.insert(key.to_owned(), value.clone());
                    break value;
                }
                if let Some(value) = inst.feature_plan.installed_paths.get(key) {
                    let value = folder(value)?;
                    paths.insert(key.to_owned(), value.clone());
                    break value;
                }
                if key == "TARGETDIR" {
                    let root = inst
                        .properties
                        .get("ROOTDRIVE")
                        .map(String::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&crate::kernel32::sysinfo::WINDOWS_DIR[..3]);
                    let root = folder(root)?;
                    paths.insert(key.to_owned(), root.clone());
                    break root;
                }
                let part = session::component(row.required("DefaultDir")?, false, false);
                if !part.is_empty() && !valid_leaf(part) {
                    return Err(ERROR_DIRECTORY);
                }
                path.push((key, part));
                let Some(parent) = row.text("Directory_Parent").filter(|s| *s != key) else {
                    break String::new();
                };
                key = parent;
            };
            let mut units = base.encode_utf16().count();
            for (id, part) in path.into_iter().rev() {
                if !part.is_empty() {
                    units += part.encode_utf16().count() + 1;
                    if units >= 32768 {
                        return Err(ERROR_DIRECTORY);
                    }
                    base.push_str(part);
                    base.push('\\');
                }
                if !base.is_empty() {
                    paths.insert(id.to_owned(), base.clone());
                }
            }
        }
        Ok(Self { paths, explicit })
    }

    pub(super) fn directory(&self, key: &str) -> Result<&str, u32> {
        self.paths
            .get(key)
            .map(String::as_str)
            .ok_or(ERROR_DIRECTORY)
    }

    pub(super) fn publish(&self, inst: &mut MsiInstall) {
        clear(inst);
        inst.feature_plan.primary = inst
            .properties
            .get("PRIMARYFOLDER")
            .and_then(|name| self.paths.get(name))
            .and_then(|path| drive_letter(path));
        for (key, value) in &self.paths {
            inst.properties.insert(key.clone(), value.clone());
            if !self.explicit.contains(key) {
                inst.feature_plan
                    .derived_paths
                    .insert(key.clone(), value.clone());
            }
        }
    }
}

pub(super) fn clear(inst: &mut MsiInstall) {
    for (name, prior) in inst.feature_plan.derived_paths.drain() {
        if inst.properties.get(&name) == Some(&prior) {
            inst.properties.remove(&name);
        }
    }
}

pub(super) fn per_machine(props: &HashMap<String, String>) -> bool {
    match props.get("ALLUSERS").map(String::as_str) {
        Some("1") => true,
        Some("2") => props.get("MSIINSTALLPERUSER").is_none_or(|v| v != "1"),
        _ => false,
    }
}

/// The 64-bit guest exposes both native and x86 folders. Resolve the
/// shell's guest paths without CSIDL_FLAG_CREATE or host verification.
/// Based on Wine 12.0-rc2 dlls/msi/package.c, Copyright 2004 Aric Stewart
/// for CodeWeavers (LGPL-2.1-or-later).
pub(super) fn standard_folders(props: &mut HashMap<String, String>) {
    const DONT_VERIFY: i32 = 0x4000;
    let machine = per_machine(props);
    let dual_user = !machine && props.get("ALLUSERS").is_some_and(|v| v == "2");
    let context = |user, common| if machine { common } else { user };
    let saved = crate::teb::last_error();
    for (property, csidl) in [
        ("WindowsFolder", 0x24),
        ("SystemFolder", 0x29),
        ("System64Folder", 0x25),
        ("ProgramFilesFolder", 0x2a),
        ("ProgramFiles64Folder", 0x26),
        ("CommonFilesFolder", 0x2c),
        ("CommonFiles64Folder", 0x2b),
        ("CommonAppDataFolder", 0x23),
        ("AppDataFolder", 0x1a),
        ("LocalAppDataFolder", 0x1c),
        ("PersonalFolder", 0x05),
        ("MyPicturesFolder", 0x27),
        ("FavoritesFolder", 0x06),
        ("FontsFolder", 0x14),
        ("SendToFolder", 0x09),
        ("RecentFolder", 0x08),
        ("DesktopFolder", context(0x10, 0x19)),
        ("StartMenuFolder", context(0x0b, 0x16)),
        ("ProgramMenuFolder", context(0x02, 0x17)),
        ("StartupFolder", context(0x07, 0x18)),
        ("TemplateFolder", context(0x15, 0x2d)),
        ("AdminToolsFolder", context(0x30, 0x2f)),
    ] {
        if props.contains_key(property) || dual_user && matches!(csidl, 0x26 | 0x2a..=0x2c) {
            continue;
        }
        let mut path = [0u16; 260];
        let result = unsafe {
            crate::misc::shell32::SHGetFolderPathW(
                null_mut(),
                csidl | DONT_VERIFY,
                null_mut(),
                0,
                path.as_mut_ptr(),
            )
        };
        if result == S_OK {
            if let Some(len) = path.iter().position(|&c| c == 0).filter(|&len| len != 0) {
                if let Ok(value) = folder(&String::from_utf16_lossy(&path[..len])) {
                    props.insert(property.into(), value);
                }
            }
        }
    }
    // The MSI 5.0 Single Package Authoring rules redirect both bitnesses
    // of a dual-purpose per-user package. UserProgramFiles and
    // UserProgramFilesCommon have no CSIDL. Use their documented relative
    // defaults under the guest's LocalAppData, preserving package overrides.
    if dual_user {
        if let Some(local) = props
            .get("LocalAppDataFolder")
            .filter(|s| !s.is_empty())
            .and_then(|s| folder(s).ok())
        {
            for (property, suffix) in [
                ("ProgramFilesFolder", "Programs"),
                ("ProgramFiles64Folder", "Programs"),
                ("CommonFilesFolder", r"Programs\Common"),
                ("CommonFiles64Folder", r"Programs\Common"),
            ] {
                if let Ok(value) = folder(&format!("{local}{suffix}")) {
                    props.entry(property.into()).or_insert(value);
                }
            }
        }
    }
    if let Some(volume) = props.get("WindowsFolder").and_then(|s| drive_letter(s)) {
        props
            .entry("WindowsVolume".into())
            .or_insert_with(|| format!("{}:\\", volume as char));
    }
    // kernel32::file::temp_dir also creates missing directories. Query
    // the same guest environment here without causing any filesystem writes.
    if !props.contains_key("TempFolder") {
        let temp = crate::process::get_env("TMP")
            .or_else(|| crate::process::get_env("TEMP"))
            .unwrap_or_else(|| format!(r"{}\Temp", crate::kernel32::sysinfo::WINDOWS_DIR));
        if let Ok(temp) = folder(&crate::path::absolute(&temp)) {
            props.insert("TempFolder".into(), temp);
        }
    }
    crate::teb::set_last_error(saved);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_folder_defaults_distinguish_context_and_architecture() {
        let mut all = HashMap::from([("ALLUSERS".into(), "1".into())]);
        standard_folders(&mut all);
        for (name, expected) in [
            ("WindowsVolume", r"C:\"),
            ("WindowsFolder", r"C:\Windows\"),
            ("SystemFolder", r"C:\Windows\SysWOW64\"),
            ("System64Folder", r"C:\Windows\System32\"),
            ("ProgramFilesFolder", r"C:\Program Files (x86)\"),
            ("ProgramFiles64Folder", r"C:\Program Files\"),
            ("CommonFilesFolder", r"C:\Program Files (x86)\Common Files\"),
            ("CommonFiles64Folder", r"C:\Program Files\Common Files\"),
            ("DesktopFolder", r"C:\users\Public\Desktop\"),
            (
                "ProgramMenuFolder",
                r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\",
            ),
            ("CommonAppDataFolder", r"C:\ProgramData\"),
        ] {
            assert!(all[name].eq_ignore_ascii_case(expected), "{name}");
        }
        assert!(!all.contains_key("System16Folder"));
        assert!(all["TempFolder"].ends_with('\\'));
        let mut user = HashMap::from([
            ("ALLUSERS".into(), "2".into()),
            ("MSIINSTALLPERUSER".into(), "1".into()),
        ]);
        standard_folders(&mut user);
        assert!(user["ProgramMenuFolder"].contains(r"\AppData\Roaming\"));
        assert_eq!(user["CommonAppDataFolder"], all["CommonAppDataFolder"]);
        let programs = format!(r"{}Programs\", user["LocalAppDataFolder"]);
        assert_eq!(user["ProgramFilesFolder"], programs);
        assert_eq!(user["ProgramFiles64Folder"], programs);
        assert_eq!(user["CommonFilesFolder"], format!(r"{programs}Common\"));
        assert_eq!(user["CommonFiles64Folder"], user["CommonFilesFolder"]);
    }

    #[test]
    fn dual_purpose_packages_respect_redirection_and_legacy_contexts() {
        let mut props = HashMap::from([
            ("ALLUSERS".into(), "2".into()),
            ("MSIINSTALLPERUSER".into(), "1".into()),
            ("LocalAppDataFolder".into(), r"T:\Profile\Local".into()),
            ("ProgramFilesFolder".into(), r"T:\Override\".into()),
        ]);
        standard_folders(&mut props);
        assert_eq!(props["ProgramFilesFolder"], r"T:\Override\");
        assert_eq!(props["ProgramFiles64Folder"], r"T:\Profile\Local\Programs\");
        assert_eq!(
            props["CommonFilesFolder"],
            r"T:\Profile\Local\Programs\Common\"
        );
        let mut missing = HashMap::from([
            ("ALLUSERS".into(), "2".into()),
            ("MSIINSTALLPERUSER".into(), "1".into()),
            ("LocalAppDataFolder".into(), String::new()),
        ]);
        standard_folders(&mut missing);
        assert!(!missing.contains_key("ProgramFilesFolder"));
        let mut legacy = HashMap::from([("MSIINSTALLPERUSER".into(), "1".into())]);
        standard_folders(&mut legacy);
        assert_eq!(legacy["ProgramFilesFolder"], r"C:\Program Files (x86)\");
        let mut machine = HashMap::from([("ALLUSERS".into(), "2".into())]);
        standard_folders(&mut machine);
        assert_eq!(machine["ProgramFiles64Folder"], r"C:\Program Files\");
    }

    #[test]
    fn package_folder_overrides_are_preserved() {
        let mut props = HashMap::from([
            ("WindowsFolder".into(), r"O:\Windows".into()),
            ("ProgramFilesFolder".into(), r"Q:\Applications".into()),
            ("TempFolder".into(), r"R:\Scratch\".into()),
        ]);
        standard_folders(&mut props);
        assert_eq!(props["ProgramFilesFolder"], r"Q:\Applications");
        assert_eq!(props["WindowsFolder"], r"O:\Windows");
        assert_eq!(props["WindowsVolume"], r"O:\");
        assert_eq!(props["TempFolder"], r"R:\Scratch\");
        let snapshot = props.clone();
        standard_folders(&mut props);
        assert_eq!(props, snapshot);
    }
}
