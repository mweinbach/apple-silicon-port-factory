// SPDX-License-Identifier: LGPL-2.1-or-later
// Patch and transform descriptors adapted from Wine 12.0-rc2
// dlls/msi/{patch.c,tests/patch.c}. Copyright 2004-2005 Aric Stewart,
// 2010-2011 Hans Leidekker for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Decode a patch database, its MsiPatchSequence rows and the summary
//! streams of its primary embedded transforms. Never extract or run a CAB.

use super::*;
use std::io::Cursor;

const SUMMARY_STREAM: &str = "\u{5}SummaryInformation";
const MST: [u8; 16] = guid("000c1082-0000-0000-c000-000000000046").to_bytes();
type Props = BTreeMap<u32, SummaryProp>;

fn text(props: &Props, id: u32) -> Option<&str> {
    match props.get(&id)? {
        SummaryProp::Str(s) => Some(s),
        _ => None,
    }
}

fn number(props: &Props, id: u32) -> Option<u32> {
    match props.get(&id) {
        Some(SummaryProp::Int(n)) => u32::try_from(*n).ok(),
        None => Some(0),
        _ => None,
    }
}

fn identity(s: &str) -> Option<(String, Version)> {
    let (id, version) = s.trim().split_at_checked(38)?;
    Some((code(id)?, Version::parse(version.trim())?))
}

fn target(props: &Props) -> Option<Target> {
    let mut revisions = text(props, 9)?.split(';');
    let (original, version) = identity(revisions.next()?)?;
    let (updated, new_version) = identity(revisions.next()?)?;
    let upgrade = code(revisions.next()?.trim())?;
    if revisions.next().is_some() {
        return None;
    }
    // Windows omits platform validation during patch applicability (see
    // Wine patch.c). The published applicability schema has no platform bit.
    let validation = (number(props, 16)? >> 16) as i32 & !validation::PLATFORM;
    if validation & !validation::VALIDATION != 0
        || (validation & validation::RELATIONS).count_ones() > 1
        || (validation & validation::VERSION).count_ones() > 1
    {
        return None;
    }
    let language = text(props, 7)?.split_once(';').map_or("", |(_, lang)| lang);
    let language = if language.is_empty() {
        0
    } else {
        language.parse().ok()?
    };
    let updated_languages = match text(props, 8).and_then(|s| s.split_once(';')) {
        Some((_, langs)) if !langs.is_empty() => langs
            .split(',')
            .map(|s| s.trim().parse().ok())
            .collect::<Option<Vec<u16>>>()?,
        _ => Vec::new(),
    };
    Some(Target {
        updated_code: (original != updated).then_some(updated),
        updated_version: (version.product() != new_version.product()).then_some(new_version),
        code: original,
        version,
        language,
        upgrade,
        updated_languages,
        updated_upgrade: None,
        validation,
        engine: number(props, 14)?,
    })
}

fn at<'a>(table: &MsiTable, row: &'a [FieldVal], column: &str) -> Option<&'a FieldVal> {
    row.get(table.col_index(column)?)
}

fn column<'a>(table: &MsiTable, row: &'a [FieldVal], name: &str) -> Option<&'a str> {
    match at(table, row, name)? {
        FieldVal::Str(s) => Some(s),
        _ => None,
    }
}

fn sequence(db: &MsiDatabase) -> Option<Vec<Family>> {
    let Some(table) = db.tables.get("MsiPatchSequence") else {
        return Some(Vec::new());
    };
    if table.rows.len() > MAX_ENTRIES {
        return None;
    }
    let mut families = Vec::new();
    for row in &table.rows {
        let product = match at(table, row, "ProductCode")? {
            FieldVal::Str(s) => Some(s.as_str()),
            FieldVal::Null => None,
            _ => return None,
        };
        let attributes = match at(table, row, "Attributes")? {
            FieldVal::Null => 0,
            FieldVal::Int(n) => u32::try_from(*n).ok()?,
            _ => return None,
        };
        families.push(Family::new(
            column(table, row, "PatchFamily")?,
            product,
            column(table, row, "Sequence")?,
            attributes,
        )?);
    }
    Some(families)
}

fn targets_rtm(db: &MsiDatabase) -> Option<bool> {
    let Some(table) = db.tables.get("MsiPatchMetadata") else {
        return Some(false);
    };
    for row in &table.rows {
        if matches!(at(table, row, "Company")?, FieldVal::Null)
            && column(table, row, "Property")? == "MinorUpdateTargetRTM"
        {
            return match column(table, row, "Value")? {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            };
        }
    }
    Some(false)
}

type PatchFile<'a> = ms_cfb::CompoundFile<Cursor<&'a [u8]>>;

fn child_stream(file: &mut PatchFile<'_>, key: &str, budget: &mut usize) -> Option<Vec<u8>> {
    let mut stream = file.open_stream(key).ok()?;
    let len = usize::try_from(stream.len()).ok()?;
    *budget = budget.checked_sub(len)?;
    let mut data = vec![0; len];
    stream.read_exact(&mut data).ok()?;
    Some(data)
}

// PID_REVNUMBER gives the original upgrade code only. Inspect the Property
// delta to recover a changed UpgradeCode and disambiguate ProductLanguage
// when PID_LASTAUTHOR lists multiple language IDs.
fn update_identity(
    file: &mut PatchFile<'_>,
    name: &str,
    target: &mut Target,
    budget: &mut usize,
) -> Option<()> {
    let key = |table| Some(format!("{name}/{}", compound::encode(table, true)?));
    let property = key("Property")?;
    match file.entry(&property) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(()),
        Ok(entry) if entry.is_stream() => {}
        _ => return None,
    }
    let rows = child_stream(file, &property, budget)?;
    let pool = child_stream(file, &key("_StringPool")?, budget)?;
    let data = child_stream(file, &key("_StringData")?, budget)?;
    let strings = compound::Strings::from_streams(&pool, &data)?;
    let edits = transform::identity_edits(&strings, &rows).ok()?;
    if let Some(&value) = edits.get("ProductCode") {
        let expected = target.updated_code.as_ref().unwrap_or(&target.code);
        if !expected.eq_ignore_ascii_case(value?) {
            return None;
        }
    }
    if let Some(&value) = edits.get("ProductVersion") {
        let expected = target.updated_version.as_ref().unwrap_or(&target.version);
        if Version::parse(value?)?.product() != expected.product() {
            return None;
        }
    }
    if let Some(&value) = edits.get("UpgradeCode") {
        let updated = code(value?)?;
        target.updated_upgrade = (updated != target.upgrade).then_some(updated);
    }
    if let Some(&value) = edits.get("ProductLanguage") {
        let lang = value?.parse::<u16>().ok()?;
        if !target.updated_languages.is_empty()
            && !target.updated_languages.contains(&0)
            && !target.updated_languages.contains(&lang)
        {
            return None;
        }
        target.updated_languages = vec![lang];
    }
    Some(())
}

// A transform path in PID_LASTAUTHOR names a direct child storage. A paired
// child prefixed with '#' adds patch-specific rows, not a second target.
fn transforms(bytes: &[u8], list: &str) -> Option<(Vec<Target>, Vec<String>)> {
    let mut file = ms_cfb::CompoundFile::open(Cursor::new(bytes)).ok()?;
    let mut targets = Vec::new();
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    let mut budget = MAX_XML;
    let mut identities = (32 * 1024 * 1024).min(bytes.len());
    for item in list.split(';') {
        let name = item.strip_prefix(':')?;
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains(['/', '\\', ':', '\0'])
            || name.encode_utf16().count() > 31
            || !seen.insert(name.to_ascii_uppercase())
        {
            return None;
        }
        let child = file.entry(name).ok()?;
        if !child.is_storage() || child.clsid().to_bytes_le() != MST {
            return None;
        }
        if let Some(original) = name.strip_prefix('#') {
            if !seen.contains(&original.to_ascii_uppercase()) {
                return None;
            }
            continue;
        }
        let key = format!("{name}/{SUMMARY_STREAM}");
        let data = child_stream(&mut file, &key, &mut budget)?;
        let mut info = target(&compound::summary(&data)?)?;
        update_identity(&mut file, name, &mut info, &mut identities)?;
        targets.push(info);
        names.push(name.to_owned());
    }
    if names
        .iter()
        .any(|name| !seen.contains(&format!("#{name}").to_ascii_uppercase()))
    {
        return None;
    }
    Some((targets, names))
}

pub(super) fn decode(bytes: &[u8]) -> Option<(Patch, Vec<String>)> {
    let storage = compound::Storage::open(bytes)?;
    if storage.clsid() != compound::PATCH {
        return None;
    }
    let summary = storage.stream(SUMMARY_STREAM, false)?;
    if summary.len() > MAX_XML {
        return None;
    }
    let props = compound::summary(&summary)?;
    let revision = text(&props, 9)?;
    if !revision.is_ascii() || revision.len() % 38 != 0 {
        return None;
    }
    let mut ids = revision
        .as_bytes()
        .chunks_exact(38)
        .map(|b| code(std::str::from_utf8(b).ok()?));
    let id = ids.next()??;
    let obsolete = ids.collect::<Option<Vec<_>>>()?;
    let products = text(&props, 7)?
        .split(';')
        .map(code)
        .collect::<Option<Vec<_>>>()?;
    let (targets, names) = transforms(bytes, text(&props, 8)?)?;
    let (families, targets_rtm) = if storage.has_stream("_Tables", true) {
        let db = compound::patch_database(bytes)?;
        (sequence(&db)?, targets_rtm(&db)?)
    } else {
        if storage
            .tables()
            .any(|s| !matches!(s, "_StringPool" | "_StringData"))
        {
            return None;
        }
        (Vec::new(), false)
    };
    let patch = Patch {
        id,
        engine: number(&props, 15)?,
        targets_rtm,
        products,
        targets,
        obsolete,
        families,
    };
    Some((patch.checked()?, names))
}

pub(super) fn read(filename: &str, budget: &mut usize) -> MsiResult<Patch> {
    let bytes = source(filename, budget, MAX_SOURCES).map_err(|e| match e {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => ERROR_PATCH_PACKAGE_OPEN_FAILED,
        _ => e,
    })?;
    decode(&bytes).map(|(p, _)| p).ok_or(ERROR_PATCH_PACKAGE_INVALID)
}

#[cfg(test)]
pub(in crate::misc::msi) fn test_msp(
    patch: &str,
    product: &str,
    name: &str,
    primary: &[u8],
    companion: &[u8],
) -> Vec<u8> {
    let mut file = compound::create(compound::PATCH).unwrap();
    let props = BTreeMap::from([
        (1, SummaryProp::Int(1252)),
        (7, SummaryProp::Str(product.to_owned())),
        (8, SummaryProp::Str(format!(":{name};:#{name}"))),
        (9, SummaryProp::Str(patch.to_owned())),
        (15, SummaryProp::Int(1)),
    ]);
    file.create_new_stream(SUMMARY_STREAM)
        .unwrap()
        .write_all(&encode_summary(&props).unwrap())
        .unwrap();
    for (table, data) in [
        ("_StringPool", vec![0; 4]),
        ("_StringData", Vec::new()),
        ("_Tables", Vec::new()),
        ("_Columns", Vec::new()),
    ] {
        file.create_new_stream(compound::encode(table, true).unwrap())
            .unwrap()
            .write_all(&data)
            .unwrap();
    }
    for (name, input) in [(name.to_owned(), primary), (format!("#{name}"), companion)] {
        let mut transform = ms_cfb::CompoundFile::open(Cursor::new(input)).unwrap();
        file.create_storage(&name).unwrap();
        file.set_storage_clsid(&name, *transform.root_entry().clsid())
            .unwrap();
        let entries = transform
            .read_root_storage()
            .filter(ms_cfb::Entry::is_stream)
            .map(|e| e.name().to_owned())
            .collect::<Vec<_>>();
        for entry in entries {
            let mut data = Vec::new();
            transform
                .open_stream(&entry)
                .unwrap()
                .read_to_end(&mut data)
                .unwrap();
            file.create_new_stream(format!("{name}/{entry}"))
                .unwrap()
                .write_all(&data)
                .unwrap();
        }
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}
