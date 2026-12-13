//! Read-only AppSearch, CCPSearch and RMCCPSearch for the guest's mounted drives and
//! registry. Adapted from Wine 12.0-rc2 dlls/msi/appsearch.c.
//! Copyright 2005 Juan Lang. LGPL-2.1-or-later.
use super::*;
use crate::kernel32::{profile, sysinfo};
use std::fmt::Write;

impl Drives {
    fn candidate_dirs(&self, path: &str) -> Vec<String> {
        if drive_letter(path).is_some() {
            return vec![crate::path::normalize(path)];
        }
        if path.starts_with(['\\', '/']) || path.contains(':') {
            return Vec::new();
        }
        let mut drives: Vec<u8> = self
            .0
            .iter()
            .filter_map(|(guest, root)| {
                root.parent()?;
                drive_letter(&format!("{guest}\\"))
            })
            .collect();
        drives.sort_unstable();
        drives.dedup();
        drives
            .into_iter()
            .map(|c| crate::path::normalize(&format!("{}:\\{path}", c as char)))
            .collect()
    }

    fn find(&self, directory: &str, signature: Option<&Signature>, depth: u32) -> Option<String> {
        for candidate in self.candidate_dirs(directory) {
            let mut pending = vec![(candidate, depth)];
            while let Some((mut dir, left)) = pending.pop() {
                let Some(host) = self.existing(&dir).filter(|p| p.is_dir()) else {
                    continue;
                };
                if !dir.ends_with('\\') {
                    dir.push('\\');
                }
                let Some(sig) = signature else {
                    return Some(dir);
                };
                let file = format!("{dir}{}", sig.name);
                if self
                    .existing(&file)
                    .is_some_and(|host| sig.matches(&file, &host))
                {
                    return Some(file);
                }
                if left == 0 {
                    continue;
                }
                let mut children = BTreeMap::new();
                if let Ok(entries) = std::fs::read_dir(host) {
                    for entry in entries.flatten() {
                        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                            continue;
                        }
                        if let Some(name) = entry.file_name().to_str().filter(|s| valid_leaf(s)) {
                            children
                                .entry(name.to_ascii_uppercase())
                                .or_insert_with(|| format!("{dir}{name}"));
                        }
                    }
                }
                // Guest directories such as Program Files can be mounted
                // independently. A host directory listing may omit them or
                // contain an underlying folder hidden by the guest mount.
                for (mount, _) in &self.0 {
                    if mount
                        .get(..dir.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(&dir))
                    {
                        let name = &mount[dir.len()..];
                        if valid_leaf(name) {
                            children.insert(name.to_ascii_uppercase(), format!("{dir}{name}"));
                        }
                    }
                }
                pending.extend(children.into_values().rev().map(|child| (child, left - 1)));
            }
        }
        None
    }

    fn candidate(&self, value: &str, kind: i32, sig: Option<&Signature>) -> Option<String> {
        let path = value
            .split_once('"')
            .and_then(|(_, rest)| rest.split_once('"'))
            .map_or(value, |(p, _)| p);
        match kind {
            0 => self.find(path, sig, 0),
            1 => {
                let host = self.existing(path)?;
                if let Some(sig) = sig {
                    if host.is_dir() {
                        return self.find(path, Some(sig), 0);
                    }
                    return sig.matches(path, &host).then(|| path.to_string());
                }
                if host.is_dir() {
                    return self.find(path, None, 0);
                }
                let (folder, _) = path.rsplit_once(['\\', '/'])?;
                Some(format!("{folder}\\"))
            }
            _ => None,
        }
    }
}

struct Signature {
    name: String,
    min_size: Option<u64>,
    max_size: Option<u64>,
    min_date: Option<u64>,
    max_date: Option<u64>,
    min_version: Option<[u16; 4]>,
    max_version: Option<[u16; 4]>,
    languages: Vec<u16>,
}

fn nonnegative(row: &Row<'_>, key: &str) -> Result<Option<u32>, u32> {
    match row.field(key) {
        None | Some(FieldVal::Null) => Ok(None),
        _ => row
            .number(key)
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID),
    }
}

impl Signature {
    fn read(row: &Row<'_>) -> Result<Self, u32> {
        let name = row.required("FileName")?;
        let name = name.split_once('|').map_or(name, |(_, long)| long);
        if !valid_leaf(name) {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        let date = |key| {
            nonnegative(row, key)?
                .filter(|&n| n != 0)
                .map(|n| drive::dos_timestamp(n).ok_or(ERROR_INSTALL_PACKAGE_INVALID))
                .transpose()
        };
        let version = |key| {
            row.text(key)
                .map(|s| version_tuple(s).ok_or(ERROR_INSTALL_PACKAGE_INVALID))
                .transpose()
        };
        let mut languages = Vec::new();
        if let Some(list) = row.text("Languages") {
            for item in list.split(',') {
                languages.push(
                    item.trim()
                        .parse()
                        .map_err(|_| ERROR_INSTALL_PACKAGE_INVALID)?,
                );
            }
        }
        Ok(Self {
            name: name.into(),
            min_size: nonnegative(row, "MinSize")?.map(u64::from),
            max_size: nonnegative(row, "MaxSize")?.map(u64::from),
            min_date: date("MinDate")?,
            max_date: date("MaxDate")?,
            min_version: version("MinVersion")?,
            max_version: version("MaxVersion")?,
            languages,
        })
    }

    fn matches(&self, guest: &str, host: &std::path::Path) -> bool {
        let Ok(meta) = host.metadata() else {
            return false;
        };
        if !meta.is_file()
            || self.min_size.is_some_and(|n| meta.len() < n)
            || self.max_size.is_some_and(|n| meta.len() > n)
        {
            return false;
        }
        let timestamp = |t: std::io::Result<std::time::SystemTime>| {
            let unix = t.ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(unix_to_filetime(
                i64::try_from(unix.as_secs()).ok()?,
                unix.subsec_nanos() as i64,
            ))
        };
        if self
            .min_date
            .is_some_and(|n| timestamp(meta.modified()).is_none_or(|ft| ft < n))
            || self
                .max_date
                .is_some_and(|n| timestamp(meta.created()).is_none_or(|ft| ft > n))
        {
            return false;
        }
        if self.min_version.is_none() && self.max_version.is_none() {
            return true;
        }
        let Some(version) = existing_version(guest, host) else {
            return false;
        };
        self.version_matches(&version)
    }

    fn version_matches(&self, version: &drive::FileVersion) -> bool {
        let v = version.numbers;
        if self.min_version.is_some_and(|min| v < min)
            || self.max_version.is_some_and(|max| v > max)
        {
            return false;
        }
        // The Signature table compares languages only when the minimum
        // version matches exactly. Language 0 denotes a neutral translation.
        if self.min_version != Some(v) {
            return true;
        }
        if self.languages.is_empty() {
            return version.languages.is_empty();
        }
        self.languages
            .iter()
            .all(|lang| version.languages.contains(lang))
    }
}

fn decode_registry(ty: u32, bytes: &[u8], raw: bool) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    match ty {
        1 | 2 | 7 if bytes.len().is_multiple_of(2) => {
            let units: Vec<_> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let text = String::from_utf16_lossy(&units);
            let value = text.trim_end_matches('\0');
            if value.is_empty() {
                return None;
            }
            match (ty, raw) {
                (1, true) if value.starts_with('#') => Some(format!("#{value}")),
                (2, true) => Some(format!("#%{value}")),
                (2, false) => Some(crate::kernel32::process::expand_env(value)),
                (7, true) => Some(format!("\0{value}\0")),
                (7, false) => None,
                _ => Some(value.to_owned()),
            }
        }
        3 if raw => {
            let mut value = String::from("#x");
            for b in bytes {
                write!(value, "{b:02X}").ok()?;
            }
            Some(value)
        }
        4 if raw => Some(format!("#{}", i32::from_le_bytes(bytes.try_into().ok()?))),
        _ => None,
    }
}

// Both RegLocator and RegistryKeyPath inspect the actual guest registry.
// Existence is independent of the type or length of the stored value.
pub(super) struct RegistryValue {
    hive: HANDLE,
    key: Vec<u16>,
    name: Vec<u16>,
    flags: u32,
}

impl RegistryValue {
    pub(super) fn new(root: i32, key: &str, name: &str, view64: bool) -> Result<Self, u32> {
        if !(0..=3).contains(&root) || key.contains('\0') || name.contains('\0') {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        Ok(Self {
            hive: (0x8000_0000usize + root as usize) as HANDLE,
            key: to_wide_z(key),
            name: to_wide_z(name),
            // Query unexpanded data so RAW can retain its registry type.
            flags: 0x1000_ffff | if view64 { 0x10000 } else { 0x20000 },
        })
    }

    fn query(&self, data: Option<&mut [u8]>) -> Result<Option<(u32, usize)>, u32> {
        let mut kind = 0;
        let mut len = data.as_ref().map_or(0, |buf| buf.len() as u32);
        let result = unsafe {
            crate::advapi32::RegGetValueW(
                self.hive,
                self.key.as_ptr(),
                self.name.as_ptr(),
                self.flags,
                &mut kind,
                data.map_or(null_mut(), |buf| buf.as_mut_ptr().cast()),
                &mut len,
            )
        };
        match result {
            ERROR_SUCCESS => Ok(Some((kind, len as usize))),
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            e => Err(e),
        }
    }

    pub(super) fn exists(&self) -> Result<bool, u32> {
        Ok(self.query(None)?.is_some())
    }
}

fn registry(root: i32, key: &str, name: &str, ty: i32) -> Result<Option<String>, u32> {
    let value = RegistryValue::new(root, key, name, ty & 16 != 0)?;
    let Some((_, len)) = value.query(None)? else {
        return Ok(None);
    };
    let mut data = Vec::<u8>::new();
    data.try_reserve_exact(len).map_err(|_| ERROR_OUTOFMEMORY)?;
    data.resize(len, 0);
    let Some((kind, len)) = value.query(Some(&mut data))? else {
        return Ok(None);
    };
    let bytes = data.get(..len).ok_or(ERROR_MORE_DATA)?;
    Ok(decode_registry(kind, bytes, ty & 15 == 2))
}

fn ini(drives: &Drives, row: &Row<'_>) -> Result<Option<String>, u32> {
    let file = row.required("FileName")?;
    let file = file.split_once('|').map_or(file, |(_, long)| long);
    if !valid_leaf(file) {
        return Err(ERROR_INSTALL_PACKAGE_INVALID);
    }
    let field = nonnegative(row, "Field")?.unwrap_or_default() as usize;
    let section = row.required("Section")?;
    let key = row.required("Key")?;
    let path = format!("{}\\{file}", sysinfo::WINDOWS_DIR);
    if !drives
        .existing(&path)
        .is_some_and(|p| p.is_file() && drive::maps_to(&path, &p))
    {
        return Ok(None);
    }
    let mut data = vec![0u16; 32768];
    let n = unsafe {
        profile::GetPrivateProfileStringW(
            to_wide_z(section).as_ptr(),
            to_wide_z(key).as_ptr(),
            null(),
            data.as_mut_ptr(),
            data.len() as u32,
            to_wide_z(&path).as_ptr(),
        )
    } as usize;
    if n == 0 {
        return Ok(None);
    }
    if n >= data.len() - 1 {
        return Err(ERROR_MORE_DATA);
    }
    let value = String::from_utf16_lossy(&data[..n]);
    if field == 0 {
        return Ok(Some(value));
    }
    Ok(value
        .split(',')
        .nth(field - 1)
        .map(|s| s.trim_start().to_owned()))
}

fn component(guid: &str) -> Option<String> {
    // MsiLocateComponent checks existence while resolving its key path.
    // Query just the registration so even metadata access goes through
    // the same mount checks as every other AppSearch candidate.
    let product = registration::component_product(guid).ok()?;
    let (installed, path) =
        registration::state::component_registration(&product, guid, None, 7).ok()?;
    (installed && drive_letter(&path).is_some()).then_some(path)
}

const LOCATORS: [&str; 4] = ["CompLocator", "RegLocator", "IniLocator", "DrLocator"];

struct Search<'a> {
    session: MSIHANDLE,
    drives: Drives,
    signatures: HashMap<&'a str, Row<'a>>,
    locators: HashMap<&'a str, Vec<(&'static str, Row<'a>)>>,
}

impl<'a> Search<'a> {
    fn new(h: MSIHANDLE, db: &'a MsiDatabase, drives: Drives) -> Result<Self, u32> {
        let mut signatures = HashMap::new();
        let mut locators = HashMap::<_, Vec<_>>::new();
        for row in rows(db, "Signature") {
            signatures.insert(row.required("Signature")?, row);
        }
        for table in LOCATORS {
            for row in rows(db, table) {
                locators
                    .entry(row.required("Signature_")?)
                    .or_default()
                    .push((table, row));
            }
        }
        Ok(Self {
            session: h,
            drives,
            signatures,
            locators,
        })
    }

    fn expand(&self, value: &str) -> Result<String, u32> {
        if !value.contains('[') {
            return Ok(value.to_owned());
        }
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(MsiObject::Install(inst)) = state.handles.get(&self.session) else {
            return Err(ERROR_INVALID_HANDLE);
        };
        let record = MsiRecord {
            fields: vec![FieldVal::Str(value.into())],
        };
        format_msi_record_text(Some(inst), &record)
    }

    fn try_locator(
        &self,
        table: &str,
        row: &Row<'_>,
        parent: Option<&str>,
        sig: Option<&Signature>,
    ) -> Result<Option<String>, u32> {
        let ty = match row.field("Type") {
            None | Some(FieldVal::Null) => 1,
            _ => row.number("Type").ok_or(ERROR_INSTALL_PACKAGE_INVALID)?,
        };
        // Validate the locator kind before touching its registry key or file.
        let valid = match table {
            "CompLocator" => matches!(ty, 0 | 1),
            "RegLocator" => matches!(ty, 0..=2 | 16..=18),
            "IniLocator" => matches!(ty, 0..=2),
            _ => true,
        };
        if !valid {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        let value = match table {
            "CompLocator" => component(row.required("ComponentId")?),
            "RegLocator" => registry(
                row.number("Root").ok_or(ERROR_INSTALL_PACKAGE_INVALID)?,
                &self.expand(row.required("Key")?)?,
                &self.expand(row.text("Name").unwrap_or_default())?,
                ty,
            )?,
            "IniLocator" => ini(&self.drives, row)?,
            "DrLocator" => {
                let depth = nonnegative(row, "Depth")?.unwrap_or_default();
                let path = row.text("Path").unwrap_or_default();
                let mut path = self.expand(path.split_once('|').map_or(path, |(_, long)| long))?;
                if let Some(base) = parent {
                    let Some(host) = self.drives.existing(base) else {
                        return Ok(None);
                    };
                    let dir = if host.is_file() {
                        base.rsplit_once(['\\', '/']).map_or("", |(dir, _)| dir)
                    } else {
                        base.trim_end_matches(['\\', '/'])
                    };
                    if dir.is_empty() || path.contains(':') || path.starts_with(['/', '\\']) {
                        return Ok(None);
                    }
                    path = format!("{dir}\\{path}");
                }
                return Ok(self.drives.find(&path, sig, depth));
            }
            _ => return Err(ERROR_INVALID_TABLE),
        };
        let Some(value) = value.filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        match ty & 15 {
            0 | 1 => Ok(self.drives.candidate(&value, ty & 15, sig)),
            2 if table != "CompLocator" => Ok(Some(value)),
            _ => Err(ERROR_INSTALL_PACKAGE_INVALID),
        }
    }

    // Resolve DrLocator parent signatures without recursing on a
    // package-controlled graph. Cache misses only within the current row,
    // since an earlier AppSearch result can change a later formatted path.
    fn find(&self, name: &str) -> Result<Option<String>, u32> {
        let mut stack = vec![(name, 0usize)];
        let mut visiting = HashSet::from([name]);
        let mut values = HashMap::<&str, Option<String>>::new();
        while let Some(&(current, index)) = stack.last() {
            if let Some((table, row)) = self.locators.get(current).and_then(|v| v.get(index)) {
                let mut base = None;
                if *table == "DrLocator" {
                    if let Some(parent) = row.text("Parent") {
                        match values.get(parent) {
                            Some(Some(path)) => base = Some(path.as_str()),
                            Some(None) => {
                                stack.last_mut().unwrap().1 += 1;
                                continue;
                            }
                            None => {
                                if !visiting.insert(parent) {
                                    return Err(ERROR_INSTALL_PACKAGE_INVALID);
                                }
                                stack.push((parent, 0));
                                continue;
                            }
                        }
                    }
                }
                let sig = self
                    .signatures
                    .get(current)
                    .map(Signature::read)
                    .transpose()?;
                let found = self.try_locator(table, row, base, sig.as_ref())?;
                if found.is_none() {
                    stack.last_mut().unwrap().1 += 1;
                    continue;
                }
                values.insert(current, found);
            } else {
                values.insert(current, None);
            }
            stack.pop();
            visiting.remove(current);
        }
        Ok(values.remove(name).flatten())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    App,
    Qualifying,
    Removable,
}

fn execute(h: MSIHANDLE, mode: Action, mut drives: Drives) -> Result<(), u32> {
    let ccp = mode != Action::App;
    let action = if ccp { "CCPSearch" } else { "AppSearch" };
    let mut media = None;
    // Snapshot the relevant tables. Release both locks before formatting
    // expressions or traversing the guest filesystem and registry.
    let mut snapshot = MsiDatabase::new(None, true);
    {
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(MsiObject::Install(inst)) = state.handles.get(&h) else {
            return Err(ERROR_INVALID_HANDLE);
        };
        if mode == Action::Removable {
            media = Some(
                inst.properties
                    .get("CCP_DRIVE")
                    .cloned()
                    .ok_or(ERROR_FUNCTION_FAILED)?,
            );
        }
        let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
        for name in LOCATORS.into_iter().chain([action, "Signature"]) {
            if mode == Action::Removable && !matches!(name, "DrLocator" | "CCPSearch" | "Signature")
            {
                continue;
            }
            if let Some(key) = db.find_table_key(name) {
                snapshot.tables.insert(key.clone(), db.tables[&key].clone());
            }
        }
    }
    if let Some(root) = media {
        // The guest supplies a removable root. Restrict all parent,
        // relative and absolute searches to that one mapped volume.
        if root.len() != 3 || drive_letter(&root).is_none() {
            return Err(ERROR_FUNCTION_FAILED);
        }
        drives.0.retain(|(key, _)| {
            key.get(..2)
                .is_some_and(|drive| drive.eq_ignore_ascii_case(&root[..2]))
        });
        if !drives.existing(&root).is_some_and(|p| p.is_dir()) {
            return Err(ERROR_FUNCTION_FAILED);
        }
    }
    let search = Search::new(h, &snapshot, drives)?;
    for row in rows(&snapshot, action) {
        let property = if ccp {
            "CCP_Success"
        } else {
            row.required("Property")?
        };
        let Some(value) = search.find(row.required("Signature_")?)? else {
            continue;
        };
        let rc = with_install(h, |inst| {
            inst.properties
                .insert(property.to_owned(), if ccp { "1".into() } else { value });
            Ok(())
        });
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        if ccp {
            break;
        }
    }
    Ok(())
}

pub(super) fn run(h: MSIHANDLE, mode: Action) -> u32 {
    execute(h, mode, Drives(crate::path::list_mounts()))
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{insert, property, s, Root, Session};
    use super::*;
    use std::fs;
    use FieldVal::{Int, Null};

    #[test]
    fn raw_registry_types_keep_their_msi_prefixes() {
        let wide = |s: &str| {
            s.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            decode_registry(1, &wide("#é\0"), true).as_deref(),
            Some("##é")
        );
        assert_eq!(
            decode_registry(2, &wide("%TEMP%\0"), true).as_deref(),
            Some("#%%TEMP%")
        );
        assert_eq!(
            decode_registry(3, &[0, 9, 154, 255], true).as_deref(),
            Some("#x00099AFF")
        );
        assert_eq!(
            decode_registry(4, &(-1i32).to_le_bytes(), true).as_deref(),
            Some("#-1")
        );
        assert_eq!(
            decode_registry(7, &wide("a\0b\0\0"), true).as_deref(),
            Some("\0a\0b\0")
        );
        assert_eq!(decode_registry(1, &[0], true), None);
        assert_eq!(decode_registry(4, &[0, 0], true), None);
        assert_eq!(decode_registry(3, &[0], false), None);
    }

    #[test]
    fn appsearch_resolves_parent_depth_size_and_prior_properties() {
        let root = Root::new();
        let folder = root.0.join("Base").join("Tools").join("Sub");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Long Name.dat"), b"data").unwrap();

        let mut db = MsiDatabase::new(None, false);
        db.set_property("SOURCE", Some(r"Q:\Base"));
        db.set_property("TOOSMALL", Some("unchanged"));
        insert(
            &mut db,
            "AppSearch",
            &["Property", "Signature_"],
            vec![
                vec![s("TOOLS"), s("tools")],
                vec![s("PROGRAM"), s("file")],
                vec![s("TOOSMALL"), s("mismatch")],
                vec![s("SHALLOW"), s("shallow")],
            ],
        );
        insert(
            &mut db,
            "CCPSearch",
            &["Signature_"],
            vec![vec![s("shallow")], vec![s("file")]],
        );
        insert(
            &mut db,
            "DrLocator",
            &["Signature_", "Parent", "Path", "Depth"],
            vec![
                vec![s("base"), Null, s("[SOURCE]"), Int(0)],
                vec![s("tools"), s("base"), s("TOOLS|Tools"), Int(0)],
                vec![s("file"), Null, s("[TOOLS]"), Int(1)],
                vec![s("mismatch"), s("tools"), Null, Int(1)],
                vec![s("shallow"), s("tools"), Null, Int(0)],
            ],
        );
        let file = s("LONGNA~1.DAT|Long Name.dat");
        insert(
            &mut db,
            "Signature",
            &["Signature", "FileName", "MinSize", "MaxSize"],
            vec![
                vec![s("file"), file.clone(), Int(4), Int(4)],
                vec![s("mismatch"), file.clone(), Null, Int(3)],
                vec![s("shallow"), file, Int(4), Null],
            ],
        );
        let session = Session::open(db);
        assert_eq!(execute(session.0, Action::App, root.drives()), Ok(()));
        assert_eq!(property(session.0, "TOOLS"), r"Q:\Base\Tools\");
        assert_eq!(
            property(session.0, "PROGRAM"),
            r"Q:\Base\Tools\Sub\Long Name.dat"
        );
        assert_eq!(property(session.0, "TOOSMALL"), "unchanged");
        assert_eq!(property(session.0, "SHALLOW"), "");
        assert_eq!(property(session.0, "CCP_Success"), "");
        assert_eq!(
            execute(session.0, Action::Qualifying, root.drives()),
            Ok(())
        );
        assert_eq!(property(session.0, "CCP_Success"), "1");
    }

    #[test]
    fn directory_lookup_ignores_unmapped_roots_and_symlinks() {
        let root = Root::new();
        let sibling = Root::new();
        fs::write(sibling.0.join("external"), b"data").unwrap();
        std::os::unix::fs::symlink(&sibling.0, root.0.join("alias")).unwrap();
        fs::create_dir(root.0.join("Folder")).unwrap();
        fs::write(root.0.join("Folder").join("file"), b"data").unwrap();
        let drives = root.drives();
        assert!(drives.existing(r"Q:\alias\external").is_none());
        assert!(drives.existing(r"Q:\alias").is_none());
        assert!(drives.existing(r"Q:\folder\FILE").is_some());
        assert_eq!(
            drives
                .candidate(r#""Q:\Folder\file" /arg"#, 1, None)
                .as_deref(),
            Some(r"Q:\Folder\")
        );
        assert!(drives.find(r"X:\", None, 0).is_none());
        assert!(drives.find(r"\\host\share", None, 0).is_none());
        assert!(drives.find("/var", None, 0).is_none());
        assert!(Drives(vec![("Z:".into(), PathBuf::from("/"))])
            .existing(r"Z:\")
            .is_none());
    }

    #[test]
    fn appsearch_rejects_a_locator_cycle_without_setting_the_property() {
        let mut db = MsiDatabase::new(None, false);
        insert(
            &mut db,
            "AppSearch",
            &["Property", "Signature_"],
            vec![vec![s("FOUND"), s("A")]],
        );
        insert(
            &mut db,
            "DrLocator",
            &["Signature_", "Parent"],
            vec![vec![s("A"), s("B")], vec![s("B"), s("A")]],
        );
        let session = Session::open(db);
        unsafe {
            assert_eq!(
                MsiDoActionW(0, to_wide_z("CCPSearch").as_ptr()),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                MsiDoActionA(session.0, b"AppSearch\0".as_ptr()),
                ERROR_INSTALL_PACKAGE_INVALID
            );
        }
        assert_eq!(property(session.0, "FOUND"), "");
    }

    #[test]
    fn signatures_match_modification_and_creation_dates_independently() {
        let root = Root::new();
        let file = root.0.join("test.txt");
        let instant = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_577_836_800);
        fs::File::create(&file)
            .unwrap()
            .set_modified(instant)
            .unwrap();
        let midnight = (40 << 25) | (1 << 21) | (1 << 16); // 2020-01-01
        let mut db = MsiDatabase::new(None, false);
        insert(
            &mut db,
            "Signature",
            &["FileName", "MinDate", "MaxDate", "MaxSize"],
            vec![
                vec![s("test.txt"), Int(midnight), Null, Int(0)],
                vec![s("test.txt"), Int(midnight + 1), Null, Null],
                vec![s("test.txt"), Null, Int((1 << 21) | (1 << 16)), Null],
                vec![s("test.txt"), Int(midnight - (1 << 16)), Null, Null],
                vec![s("test.txt"), Int(0x8021_0000_u32 as i32), Null, Null],
                vec![
                    s("test.txt"),
                    Null,
                    Int((21 << 25) | (2 << 21) | (29 << 16)),
                    Null,
                ],
                vec![s("test.txt"), Null, Null, Int(-1)],
                vec![s("test.txt"), Null, Null, s("size")],
            ],
        );
        let mut signatures = rows(&db, "Signature").map(|row| Signature::read(&row));
        for wanted in [true, false, false] {
            let sig = signatures.next().unwrap().unwrap();
            assert_eq!(sig.matches(r"Q:\test.txt", &file), wanted);
        }
        for invalid in signatures {
            assert!(matches!(invalid, Err(ERROR_INSTALL_PACKAGE_INVALID)));
        }
    }

    #[test]
    fn malformed_locator_fields_fail_before_file_lookup() {
        let drives = Drives(vec![]);
        let mut db = MsiDatabase::new(None, false);
        insert(
            &mut db,
            "IniLocator",
            &["FileName", "Section", "Key", "Field"],
            vec![
                vec![s("settings.ini"), s("Install"), s("File"), Int(-1)],
                vec![s("settings.ini"), s("Install"), s("File"), s("bad")],
                vec![s("settings.ini"), Null, s("File"), Int(0)],
                vec![s("settings.ini"), s("Install"), Null, Null],
            ],
        );
        for row in rows(&db, "IniLocator") {
            assert_eq!(ini(&drives, &row), Err(ERROR_INSTALL_PACKAGE_INVALID));
        }
    }

    #[test]
    fn appsearch_reads_file_versions_and_all_translation_pairs() {
        let root = Root::new();
        let _mount = crate::path::tests::scoped_mount_for_test("T:", &root.0);
        let file = root.0.join("sample.dll");
        fs::write(&file, super::super::tests::version_pe(true, &[1041, 1036])).unwrap();
        let mut db = MsiDatabase::new(None, false);
        let mut actions = Vec::new();
        let mut locators = Vec::new();
        let mut signatures = Vec::new();
        for (key, min, max, langs) in [
            ("MATCH", "2.15.1.100", "2.15.1.100", "1036,1041"),
            ("LANGUAGE", "2.15.1.100", "3", "1033"),
            ("NEWER", "2.15.1.99", "3", "1033"),
            ("OLDER", "2.15.1.101", "3", "1036"),
            ("MAXIMUM", "1", "2.15.1.99", "1036"),
        ] {
            actions.push(vec![s(key), s(key)]);
            locators.push(vec![s(key), s(r"T:\")]);
            signatures.push(vec![s(key), s("sample.dll"), s(min), s(max), s(langs)]);
        }
        insert(&mut db, "AppSearch", &["Property", "Signature_"], actions);
        insert(&mut db, "DrLocator", &["Signature_", "Path"], locators);
        insert(
            &mut db,
            "Signature",
            &[
                "Signature",
                "FileName",
                "MinVersion",
                "MaxVersion",
                "Languages",
            ],
            signatures,
        );
        let session = Session::open(db);
        assert_eq!(do_action(session.0, "AppSearch"), ERROR_SUCCESS);
        for key in ["MATCH", "NEWER"] {
            assert_eq!(property(session.0, key), r"T:\sample.dll");
        }
        for key in ["LANGUAGE", "OLDER", "MAXIMUM"] {
            assert_eq!(property(session.0, key), "");
        }
    }

    #[test]
    fn ini_locator_reads_the_mapped_windows_directory_and_selects_fields() {
        let root = Root::new();
        let _mount = crate::path::tests::scoped_mount_for_test(sysinfo::WINDOWS_DIR, &root.0);
        let file = root.0.join("setup.ini");
        let folder = format!(r"{}\Media", sysinfo::WINDOWS_DIR);
        let path = format!(r"{folder}\sample.dat");
        fs::create_dir(root.0.join("Media")).unwrap();
        fs::write(root.0.join("Media").join("sample.dat"), b"data").unwrap();
        fs::write(
            &file,
            format!("[Install]\r\nFields=one,  two,three\r\nFolder={folder}\r\nFile={path}\r\n"),
        )
        .unwrap();
        let mut db = MsiDatabase::new(None, false);
        let mut actions = Vec::new();
        let mut locators = Vec::new();
        for (name, key, field, kind) in [
            ("ALL", "Fields", Null, Int(2)),
            ("SECOND", "Fields", Int(2), Int(2)),
            ("MISSING", "Fields", Int(4), Int(2)),
            ("FILE", "Folder", Int(0), Int(0)),
            ("PARENT", "File", Int(0), Null),
        ] {
            actions.push(vec![s(name), s(name)]);
            locators.push(vec![
                s(name),
                s("SETUP.INI|setup.ini"),
                s("Install"),
                s(key),
                field,
                kind,
            ]);
        }
        insert(&mut db, "AppSearch", &["Property", "Signature_"], actions);
        insert(
            &mut db,
            "IniLocator",
            &["Signature_", "FileName", "Section", "Key", "Field", "Type"],
            locators,
        );
        insert(
            &mut db,
            "Signature",
            &["Signature", "FileName", "MinSize"],
            vec![vec![s("FILE"), s("sample.dat"), Int(4)]],
        );
        let session = Session::open(db);
        assert_eq!(do_action(session.0, "AppSearch"), ERROR_SUCCESS);
        assert_eq!(property(session.0, "ALL"), "one,  two,three");
        assert_eq!(property(session.0, "SECOND"), "two");
        assert_eq!(property(session.0, "MISSING"), "");
        assert_eq!(property(session.0, "FILE"), path);
        assert_eq!(property(session.0, "PARENT"), format!(r"{folder}\"));
        assert_eq!(
            fs::read_to_string(file).unwrap(),
            format!("[Install]\r\nFields=one,  two,three\r\nFolder={folder}\r\nFile={path}\r\n")
        );
    }

    #[test]
    fn signature_languages_are_checked_only_at_equal_minimum_version() {
        let mut db = MsiDatabase::new(None, true);
        insert(
            &mut db,
            "Signature",
            &["FileName", "MinVersion", "MaxVersion", "Languages"],
            vec![vec![
                s("x.exe"),
                s("1.2.3.4"),
                s("1.2.3.6"),
                s("1033, 1036"),
            ]],
        );
        let row = rows(&db, "Signature").next().unwrap();
        let mut sig = Signature::read(&row).unwrap();
        let mut v = drive::FileVersion {
            numbers: [1, 2, 3, 4],
            languages: vec![1033],
        };
        assert!(!sig.version_matches(&v));
        v.languages.push(1036);
        assert!(sig.version_matches(&v));
        v.languages.clear();
        v.numbers[3] = 5;
        assert!(sig.version_matches(&v));
        v.numbers[3] = 7;
        assert!(!sig.version_matches(&v));
        v.numbers[3] = 3;
        assert!(!sig.version_matches(&v));
        v.numbers[3] = 4;
        sig.languages.clear();
        assert!(sig.version_matches(&v));
        v.languages.push(0);
        assert!(!sig.version_matches(&v));
        sig.languages.push(0);
        assert!(sig.version_matches(&v));
    }

    #[test]
    fn removable_search_uses_only_the_selected_drive_and_directory_locators() {
        let q = Root::new();
        let r = Root::new();
        let _q = crate::path::tests::scoped_mount_for_test("Q:", &q.0);
        let _r = crate::path::tests::scoped_mount_for_test("R:", &r.0);
        fs::create_dir(r.0.join("Setup")).unwrap();
        fs::write(r.0.join("Setup").join("Media.txt"), b"1234").unwrap();
        let mut db = MsiDatabase::new(None, false);
        insert(
            &mut db,
            "CCPSearch",
            &["Signature_"],
            vec![vec![s("target")]],
        );
        insert(
            &mut db,
            "Signature",
            &["Signature", "FileName", "MinSize"],
            vec![vec![s("target"), s("Media.txt"), Int(4)]],
        );
        insert(
            &mut db,
            "DrLocator",
            &["Signature_", "Parent", "Path", "Depth"],
            vec![
                vec![s("setup"), Null, s("Setup"), Int(0)],
                vec![s("target"), Null, s(r"R:\Setup"), Int(0)],
                vec![s("target"), s("setup"), Null, Int(0)],
            ],
        );
        // An invalid registry locator must never participate in RMCCPSearch.
        insert(
            &mut db,
            "RegLocator",
            &["Signature_", "Key", "Type"],
            vec![vec![s("target"), s("Missing"), Int(-1)]],
        );
        let session = Session::open(db);
        let h = session.0;
        let set = |value: &str| {
            assert_eq!(
                unsafe {
                    MsiSetPropertyW(
                        h,
                        to_wide_z("CCP_DRIVE").as_ptr(),
                        to_wide_z(value).as_ptr(),
                    )
                },
                ERROR_SUCCESS
            )
        };
        assert_eq!(do_action(h, "RMCCPSearch"), ERROR_FUNCTION_FAILED);
        set(r"Q:\Setup");
        assert_eq!(do_action(h, "RMCCPSearch"), ERROR_FUNCTION_FAILED);
        set(r"q:\");
        assert_eq!(do_action(h, "RMCCPSearch"), ERROR_SUCCESS);
        assert_eq!(property(h, "CCP_Success"), "");
        fs::create_dir(q.0.join("Setup")).unwrap();
        fs::write(q.0.join("Setup").join("Media.txt"), b"123").unwrap();
        assert_eq!(do_action(h, "RMCCPSearch"), ERROR_SUCCESS);
        assert_eq!(property(h, "CCP_Success"), "");
        fs::write(q.0.join("Setup").join("Media.txt"), b"1234").unwrap();
        assert_eq!(do_action(h, "RMCCPSearch"), ERROR_SUCCESS);
        assert_eq!(property(h, "CCP_Success"), "1");
        assert_eq!(do_action(h, "CCPSearch"), ERROR_INSTALL_PACKAGE_INVALID);
    }

    #[test]
    fn recursive_and_removable_search_respect_nested_guest_mounts() {
        let root = Root::new();
        let sub = Root::new();
        let _drive = crate::path::tests::scoped_mount_for_test("T:", &root.0);
        let _nested = crate::path::tests::scoped_mount_for_test(r"T:\Tools", &sub.0);
        let file = sub.0.join("readme.dat");
        fs::write(&file, b"visible").unwrap();
        let mut db = MsiDatabase::new(None, false);
        db.set_property("CCP_DRIVE", Some(r"T:\"));
        insert(
            &mut db,
            "AppSearch",
            &["Property", "Signature_"],
            vec![vec![s("FOUND"), s("Readme")]],
        );
        insert(
            &mut db,
            "DrLocator",
            &["Signature_", "Path", "Depth"],
            vec![vec![s("Readme"), s(r"T:\"), Int(1)]],
        );
        insert(
            &mut db,
            "Signature",
            &["Signature", "FileName"],
            vec![vec![s("Readme"), s("readme.dat")]],
        );
        insert(
            &mut db,
            "CCPSearch",
            &["Signature_"],
            vec![vec![s("Readme")]],
        );
        let session = Session::open(db);
        let h = session.0;
        assert_eq!(do_action(h, "AppSearch"), ERROR_SUCCESS);
        assert_eq!(property(h, "FOUND"), r"T:\Tools\readme.dat");

        fs::remove_file(&file).unwrap();
        let hidden = root.0.join("Tools");
        fs::create_dir(&hidden).unwrap();
        fs::write(hidden.join("readme.dat"), b"hidden").unwrap();
        assert_eq!(do_action(h, "RMCCPSearch"), ERROR_SUCCESS);
        assert_eq!(property(h, "CCP_Success"), "");
        fs::write(file, b"visible").unwrap();
        assert_eq!(do_action(h, "RMCCPSearch"), ERROR_SUCCESS);
        assert_eq!(property(h, "CCP_Success"), "1");
    }

    #[test]
    fn invalid_locator_flags_fail_before_querying_a_missing_value() {
        for (table, ty) in [
            ("CompLocator", 2),
            ("IniLocator", 16),
            ("RegLocator", 3),
            ("RegLocator", 32),
        ] {
            let mut db = MsiDatabase::new(None, false);
            insert(
                &mut db,
                "AppSearch",
                &["Property", "Signature_"],
                vec![vec![s("RESULT"), s("lookup")]],
            );
            insert(
                &mut db,
                table,
                &["Signature_", "Type"],
                vec![vec![s("lookup"), Int(ty)]],
            );
            let session = Session::open(db);
            assert_eq!(
                do_action(session.0, "AppSearch"),
                ERROR_INSTALL_PACKAGE_INVALID
            );
            assert_eq!(property(session.0, "RESULT"), "");
        }
    }
}
