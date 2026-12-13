//! Read-only driver candidates from a caller-selected guest INF or directory.
//! INF parsing is shared with SetupOpenInfFile. No install directives execute.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/devinst.c and include/setupapi.h,
//! Copyright (C) 2000 Andreas Mohr for CodeWeavers. LGPL-2.1-or-later.

use super::*;
use crate::teb::{OS_BUILD, OS_MAJOR, OS_MINOR};
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;

const ERROR_DI_BAD_PATH: u32 = 0xe000_0214;
pub(in super::super) const ERROR_CANCELLED: u32 = 1223;

#[derive(Debug)]
pub(in super::super) struct Source {
    pub path: String,
    pub modified: u64,
    pub provider: String,
}

#[derive(Debug)]
pub(in super::super) struct Model {
    pub source: Arc<Source>,
    pub manufacturer: String,
    pub description: String,
    pub section: String,
    pub date: u64,
    pub version: u64,
    pub feature: u8,
    pub ids: Vec<String>,
    pub excluded: bool,
}

type Models = Vec<Arc<Model>>;

// Apply the parser's object and byte bounds to the entire scan too. One
// [Models] section can be referenced by many manufacturers, and a recursive
// search can encounter many independently valid files.
struct Scan {
    models: Models,
    entries: usize,
    bytes: usize,
    input_left: u64,
    published: Option<store::Catalog>,
}

impl Scan {
    fn new() -> Self {
        Self {
            models: Vec::new(),
            entries: parse::MAX_ENTRIES,
            bytes: MAX_INF_BYTES as usize * 4,
            input_left: MAX_INF_BYTES * 8,
            published: None,
        }
    }

    fn reserve(&mut self, entries: usize, bytes: usize) -> Api<()> {
        self.entries = self
            .entries
            .checked_sub(entries)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        self.bytes = self
            .bytes
            .checked_sub(bytes)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        Ok(())
    }
}

fn lines<'a>(file: &'a InfFile, section: &str) -> &'a [Line] {
    file.section_index(section)
        .map_or(&[], |i| &file.sections[i].lines)
}

fn field(file: &InfFile, line: &Line, n: u32) -> Option<String> {
    Some(file.expand(&line.field(n)?.text))
}

fn driver_version(file: &InfFile, section: usize) -> Option<(u64, u64)> {
    let line = file.sections[section]
        .lines
        .iter()
        .find(|line| file.matches(line, "DriverVer"))?;
    let date = field(file, line, 1).and_then(|text| {
        let bytes = text.as_bytes();
        if bytes.len() != 10
            || !matches!(bytes[2], b'/' | b'-')
            || bytes[5] != bytes[2]
            || !bytes
                .iter()
                .enumerate()
                .all(|(i, b)| i == 2 || i == 5 || b.is_ascii_digit())
        {
            return None;
        }
        let month = text[..2].parse().ok()?;
        let day = text[3..5].parse().ok()?;
        let year = text[6..].parse().ok()?;
        crate::kernel32::time::systemtime_to_filetime(&SYSTEMTIME {
            wMonth: month,
            wDay: day,
            wYear: year,
            ..Default::default()
        })
    });
    let version = field(file, line, 2).and_then(|text| {
        let mut fields = text.split('.');
        let mut version = 0u64;
        for _ in 0..4 {
            let text = fields.next()?;
            if !text.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let component = text.parse::<u16>().ok()?;
            if component == u16::MAX {
                return None;
            }
            version = (version << 16) | component as u64;
        }
        fields.next().is_none().then_some(version)
    });
    Some((date.unwrap_or(0), version.unwrap_or(0)))
}

// https://learn.microsoft.com/windows-hardware/drivers/install/inf-featurescore-directive
// Only a directly specified DDInstall FeatureScore contributes to ranking.
// Do not inherit one from [Version], Include/Needs or another architecture.
fn feature_score(file: &InfFile, section: usize) -> Option<u8> {
    let line = file.sections[section]
        .lines
        .iter()
        .find(|line| file.matches(line, "FeatureScore"))?;
    if line.values.len() != 1 {
        return None;
    }
    let text = field(file, line, 1)?;
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(&text);
    if !(1..=2).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u8::from_str_radix(digits, 16).ok()
}

fn matches_class(file: &InfFile, class: [u8; 16]) -> bool {
    if let Some(guid) = file.value("Version", "ClassGUID") {
        return guid.is_ascii() && crate::misc::ole32::parse_guid_str(&guid) == Some(class);
    }
    file.value("Version", "Class")
        .is_some_and(|name| match class {
            GUID_DEVCLASS_DISPLAY => name.eq_ignore_ascii_case("Display"),
            GUID_HIDCLASS => name.eq_ignore_ascii_case("HIDClass"),
            _ => false,
        })
}

// Select a Models section for the x64 Windows guest, never the host's CPU.
// Version decorations use the same version as GetVersionEx. The runtime
// advertises an NT workstation. Skip unsupported suite-specific packages.
fn decoration(text: &str) -> Option<(bool, u32, u32, u32)> {
    let mut parts = text.split('.');
    let arch = parts.next()?;
    let x64 = arch.eq_ignore_ascii_case("NTamd64");
    if !x64 && !arch.eq_ignore_ascii_case("NT") {
        return None;
    }
    let mut number = || match parts.next() {
        Some("") | None => Some(0),
        Some(text) => text.parse::<u32>().ok(),
    };
    let (major, minor, product, suite, build) =
        (number()?, number()?, number()?, number()?, number()?);
    if parts.next().is_some()
        || product > 1
        || suite != 0
        || (major, minor, build) > (OS_MAJOR, OS_MINOR, OS_BUILD)
    {
        return None;
    }
    Some((x64, major, minor, build))
}

fn models_section(file: &InfFile, line: &Line, name: &str) -> Option<usize> {
    let mut best = None;
    let mut compatible = line.values.len() < 2;
    for field in line.values.iter().skip(1) {
        let suffix = file.expand(&field.text);
        let Some(rank) = decoration(&suffix) else {
            continue;
        };
        compatible = true;
        if let Some(index) = file.section_index(&format!("{name}.{suffix}")) {
            if best.is_none_or(|(old, _)| rank > old) {
                best = Some((rank, index));
            }
        }
    }
    if !compatible {
        return None;
    }
    best.map(|(_, index)| index)
        .or_else(|| file.section_index(&format!("{name}.NTamd64")))
        .or_else(|| file.section_index(&format!("{name}.NT")))
        .or_else(|| file.section_index(name))
}

fn collect(
    file: &InfFile,
    modified: u64,
    class: [u8; 16],
    stop: &impl Fn() -> bool,
    out: &mut Scan,
) -> Api<()> {
    if !matches_class(file, class) {
        return Ok(());
    }
    // A DDInstall DriverVer overrides the package default for just that
    // model. Cache by actual section so files sharing one large DDInstall
    // section do not require a second scan for each matching hardware ID.
    let default_version = file
        .section_index("Version")
        .and_then(|section| driver_version(file, section))
        .unwrap_or_default();
    let mut sections = std::collections::HashMap::new();
    let source = Arc::new(Source {
        path: file.filename.clone(),
        modified,
        provider: file.value("Version", "Provider").unwrap_or_default(),
    });
    out.reserve(1, source.path.len() + source.provider.len())?;
    let mut excluded = HashSet::new();
    for line in lines(file, "ControlFlags") {
        if [
            "ExcludeFromSelect",
            "ExcludeFromSelect.NT",
            "ExcludeFromSelect.NTamd64",
        ]
        .iter()
        .any(|name| file.matches(line, name))
        {
            for field in &line.values {
                let id = file.expand(&field.text);
                if id.encode_utf16().count() < 200 {
                    out.reserve(1, id.len())?;
                    excluded.insert(id.to_ascii_lowercase());
                }
            }
        }
    }
    let mut seen = HashSet::new();
    for line in lines(file, "Manufacturer") {
        if stop() {
            return Err(ERROR_CANCELLED);
        }
        let Some(manufacturer) = field(file, line, 0) else {
            continue;
        };
        let key = field(file, line, 1)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| manufacturer.clone());
        let Some(index) = models_section(file, line, &key) else {
            continue;
        };
        out.reserve(1, manufacturer.len())?;
        if !seen.insert((index, manufacturer.to_ascii_lowercase())) {
            continue;
        }
        'models: for model in &file.sections[index].lines {
            if stop() {
                return Err(ERROR_CANCELLED);
            }
            out.reserve(model.values.len() + 1, manufacturer.len())?;
            let Some(description) = field(file, model, 0) else {
                continue;
            };
            let Some(section) = field(file, model, 1) else {
                continue;
            };
            if description.is_empty() || section.is_empty() {
                continue;
            }
            out.reserve(0, description.len() + section.len())?;
            let mut ids = Vec::new();
            for field in model.values.iter().skip(1) {
                let id = file.expand(&field.text);
                if id.is_empty() || id.encode_utf16().count() >= 200 {
                    continue 'models;
                }
                out.reserve(0, id.len())?;
                ids.push(id);
            }
            let hidden = excluded.contains("*")
                || ids
                    .iter()
                    .any(|id| excluded.contains(&id.to_ascii_lowercase()));
            let ((date, version), feature) = file
                .section_index(&format!("{section}.NTamd64"))
                .or_else(|| file.section_index(&format!("{section}.NT")))
                .or_else(|| file.section_index(&section))
                .map(|index| {
                    *sections.entry(index).or_insert_with(|| {
                        (
                            driver_version(file, index).unwrap_or(default_version),
                            feature_score(file, index).unwrap_or(0xff),
                        )
                    })
                })
                .unwrap_or((default_version, 0xff));
            out.models.push(Arc::new(Model {
                source: Arc::clone(&source),
                manufacturer: manufacturer.clone(),
                description,
                section,
                date,
                version,
                feature,
                ids,
                excluded: hidden,
            }));
        }
    }
    Ok(())
}

// Match SetupOpenInfFile's search order for a bare name, but require
// the same guest-only mapping and regular file checks as a store lookup.
// Charge even invalid and non-matching files to the cumulative read budget.
fn local_inf(name: &str, out: &mut Scan) -> Api<InfFile> {
    let candidates = if name.contains(['\\', '/']) || name.as_bytes().get(1) == Some(&b':') {
        vec![crate::path::absolute(name)]
    } else {
        vec![
            format!(r"{WINDOWS_DIR}\inf\{name}"),
            format!(r"{SYSTEM_DIR}\{name}"),
        ]
    };
    for filename in candidates {
        let host = match store::mapped(&filename) {
            Ok(host) => host,
            Err(2) => continue,
            Err(error) => return Err(error),
        };
        let data = store::read_file(&host, out.input_left.min(MAX_INF_BYTES))?;
        out.input_left -= data.len() as u64;
        return InfFile::parse(filename, &data, None, 2).map_err(|(error, _)| error);
    }
    Err(2)
}

// Re-open the exact source selected by enumeration. Build an HINF from
// this snapshot rather than reopening a path after validation.
pub(in super::super) fn open_selected(model: &Model) -> Api<actions::OpenInf> {
    let source = &model.source;
    let host = store::mapped(&source.path)?;
    let metadata = std::fs::symlink_metadata(&host).map_err(|_| ERROR_DI_BAD_PATH)?;
    if !metadata.is_file()
        || unix_to_filetime(metadata.mtime(), metadata.mtime_nsec()) != source.modified
    {
        return Err(ERROR_DI_BAD_PATH);
    }
    let bytes = store::read_file(&host, MAX_INF_BYTES)?;
    let file = InfFile::parse(source.path.clone(), &bytes, None, 2).map_err(|(error, _)| error)?;
    let id = file.id;
    table().lock().unwrap().insert(id, vec![Arc::new(file)]);
    Ok(actions::OpenInf(id as HANDLE))
}

fn scan_file(name: &str, class: [u8; 16], stop: &impl Fn() -> bool, out: &mut Scan) -> Api<()> {
    let file = match &mut out.published {
        Some(catalog) => match catalog.published_inf(name, stop)? {
            Some(file) => file,
            None => return Ok(()),
        },
        None => local_inf(name, out)?,
    };
    let host = store::mapped(&file.filename)?;
    let attrs = std::fs::symlink_metadata(host).map_err(|_| ERROR_DI_BAD_PATH)?;
    if !attrs.is_file() {
        return Err(ERROR_DI_BAD_PATH);
    }
    let modified = unix_to_filetime(attrs.mtime(), attrs.mtime_nsec());
    collect(&file, modified, class, stop, out)
}

// Read directory entries through the guest mount again before following
// them. A host filename containing Windows separators or an expansion, a
// symlink or an overlapping mount must not redirect the recursive walk.
fn search_directory(
    initial: &str,
    recursive: bool,
    class: [u8; 16],
    stop: &impl Fn() -> bool,
    out: &mut Scan,
) -> Api<()> {
    let dir = if initial.is_empty() {
        format!(r"{WINDOWS_DIR}\inf")
    } else {
        crate::path::absolute(initial)
    };
    let mut pending = vec![dir];
    let mut names = Vec::new();
    while let Some(dir) = pending.pop() {
        if stop() {
            return Err(ERROR_CANCELLED);
        }
        let host = match store::mapped(&dir) {
            Ok(host) => host,
            Err(2) if initial.is_empty() => continue,
            Err(_) => return Err(ERROR_DI_BAD_PATH),
        };
        let entries = match std::fs::read_dir(host) {
            Ok(entries) => entries,
            // An empty guest installation may have no default INF directory.
            Err(e) if initial.is_empty() && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(ERROR_DI_BAD_PATH),
        };
        for entry in entries {
            if stop() {
                return Err(ERROR_CANCELLED);
            }
            out.reserve(1, 0)?;
            let entry = entry.map_err(|_| 30u32)?;
            let kind = entry.file_type().map_err(|_| 30u32)?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let file = kind.is_file() && name.to_ascii_lowercase().ends_with(".inf");
            if !(file || recursive && kind.is_dir()) || name.contains(['\\', '/', ':', '%']) {
                continue;
            }
            let child = format!(r"{}\{name}", dir.trim_end_matches(['\\', '/']));
            if crate::path::to_host(&child).as_deref() != Some(entry.path().as_path()) {
                continue;
            }
            out.reserve(0, child.len())?;
            if file {
                names.push(child);
            } else {
                pending.push(child);
            }
        }
    }
    names.sort_by_cached_key(|s| s.to_lowercase());
    for filename in names {
        if stop() {
            return Err(ERROR_CANCELLED);
        }
        if let Err(error) = scan_file(&filename, class, stop, out) {
            // One invalid/legacy INF must not hide the other candidates.
            if error == ERROR_CANCELLED || error == ERROR_NOT_ENOUGH_MEMORY {
                return Err(error);
            }
        }
    }
    Ok(())
}

pub(in super::super) fn search(
    path: &str,
    single: bool,
    recursive: bool,
    published: bool,
    class: [u8; 16],
    stop: impl Fn() -> bool,
) -> Api<Models> {
    let mut found = Scan::new();
    if published {
        found.published = Some(store::Catalog::open(None, &stop)?);
    }
    if single {
        if path.is_empty() {
            return Err(ERROR_DI_BAD_PATH);
        }
        scan_file(path, class, &stop, &mut found)?;
    } else {
        search_directory(path, recursive, class, &stop, &mut found)?;
    }
    Ok(found.models)
}

#[cfg(test)]
pub(in super::super) fn fixture(text: &str, class: [u8; 16]) -> Vec<Arc<Model>> {
    let file = InfFile::parse(r"P:\Inf\display.inf".to_owned(), text.as_bytes(), None, 2).unwrap();
    let mut scan = Scan::new();
    collect(&file, 123456789, class, &|| false, &mut scan).unwrap();
    scan.models
}
