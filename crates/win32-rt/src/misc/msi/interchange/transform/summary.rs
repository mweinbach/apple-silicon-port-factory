// SPDX-License-Identifier: LGPL-2.1-or-later
// Summary layout and transform descriptor interpretation adapted from Wine
// 12.0-rc2 dlls/msi/{suminfo.c,patch.c} and include/msiquery.h.
// Copyright 2002, 2005 Mike McCormack, 2004-2005 Aric Stewart and
// 2011 Hans Leidekker for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Transform Summary Information properties and applicability checks.

use super::super::validation::*;
use super::*;
use std::io::Cursor;

const STREAM: &str = "\u{5}SummaryInformation";
fn text(props: &BTreeMap<u32, SummaryProp>, id: u32) -> Option<&str> {
    match props.get(&id)? {
        SummaryProp::Str(s) => Some(s),
        _ => None,
    }
}

fn number(props: &BTreeMap<u32, SummaryProp>, id: u32) -> Option<i32> {
    match props.get(&id)? {
        SummaryProp::Int(n) => Some(*n),
        _ => None,
    }
}

struct Identity {
    code: String,
    version: String,
    upgrade: Option<String>,
    template: String,
    language: String,
    summary: BTreeMap<u32, SummaryProp>,
    path: Option<PathBuf>,
}

impl Identity {
    fn read(handle: &Mutex<MsiDatabase>, validation: i32) -> MsiResult<Self> {
        let db = handle.lock().unwrap_or_else(|e| e.into_inner());
        let code = db
            .get_property("ProductCode")
            .filter(|s| is_valid_guid_braced(s))
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let version = db
            .get_property("ProductVersion")
            .filter(|s| version(s).is_some())
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let upgrade = db.get_property("UpgradeCode").filter(|s| is_valid_guid_braced(s));
        if validation & UPGRADE != 0 && upgrade.is_none() {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
        let language = db.get_property("ProductLanguage").unwrap_or_default();
        let template = text(&db.summary, 7)
            .map(str::to_owned)
            .unwrap_or_else(|| format!(";{language}"));
        Ok(Self {
            code,
            version,
            upgrade,
            template,
            language,
            summary: db.summary.clone(),
            path: db.path.clone(),
        })
    }

    fn base_template(&self) -> String {
        let (platform, languages) = self.template.split_once(';').unwrap_or((&self.template, ""));
        let lang = if !self.language.is_empty()
            && (languages.is_empty() || languages.split(',').any(|s| s == self.language))
        {
            self.language.as_str()
        } else {
            languages.split(',').next().unwrap_or_default()
        };
        format!("{platform};{lang}")
    }
}

fn properties(
    base: &Identity,
    changed: &Identity,
    errors: i32,
    validation: i32,
) -> BTreeMap<u32, SummaryProp> {
    let cp = number(&changed.summary, 1)
        .or_else(|| number(&base.summary, 1))
        .unwrap_or(crate::strings::ACP as i32);
    let engine = number(&base.summary, 14)
        .unwrap_or(0)
        .max(number(&changed.summary, 14).unwrap_or(0));
    let revision = format!(
        "{}{};{}{};{}",
        base.code,
        base.version,
        changed.code,
        changed.version,
        base.upgrade.as_deref().unwrap_or_default()
    );
    let mut props = BTreeMap::from([
        (1, SummaryProp::Int(cp)),
        (2, SummaryProp::Str("Transform".into())),
        (7, SummaryProp::Str(base.base_template())),
        (8, SummaryProp::Str(changed.template.clone())),
        (9, SummaryProp::Str(revision)),
        (12, SummaryProp::FileTime(FILETIME::from_u64(now_filetime()))),
        (14, SummaryProp::Int(engine)),
        (16, SummaryProp::Int((validation << 16) | errors)),
        (19, SummaryProp::Int(4)),
    ]);
    if let Some(subject) = text(&base.summary, 3) {
        props.insert(3, SummaryProp::Str(subject.to_owned()));
    }
    if let Some(author) = text(&changed.summary, 4) {
        props.insert(4, SummaryProp::Str(author.to_owned()));
    }
    props
}

fn add_summary(bytes: Vec<u8>, props: &BTreeMap<u32, SummaryProp>) -> MsiResult<Vec<u8>> {
    {
        let storage = Storage::open(&bytes).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
        if storage.clsid() != TRANSFORM || Strings::load(&storage).is_none() {
            return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
        }
    }
    // Edit a private copy. Keep every other stream and substorage intact.
    let data = encode_summary(props).ok_or(ERROR_FUNCTION_FAILED)?;
    let mut file =
        ms_cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|_| ERROR_INSTALL_TRANSFORM_FAILURE)?;
    if file.read_root_storage().any(|e| {
        e.name().eq_ignore_ascii_case("\u{5}DigitalSignature")
            || e.name().eq_ignore_ascii_case("\u{5}MsiDigitalSignatureEx")
    }) {
        log::warn!("MsiCreateTransformSummaryInfo refused to invalidate a signed transform");
        return Err(ERROR_ACCESS_DENIED);
    }
    file.create_stream(STREAM)
        .and_then(|mut stream| stream.write_all(&data))
        .map_err(|_| ERROR_FUNCTION_FAILED)?;
    file.flush().map_err(|_| ERROR_FUNCTION_FAILED)?;
    Ok(file.into_inner().into_inner())
}

fn create(
    changed: MSIHANDLE,
    reference: MSIHANDLE,
    filename: Option<String>,
    errors: i32,
    validation: i32,
) -> ApiResult {
    let db = database(changed)?;
    let reference = database(reference)?;
    let filename = filename.ok_or(ERROR_INVALID_PARAMETER)?;
    if errors & !SUPPRESS != 0 || validation & !VALIDATION != 0 || filename.is_empty() {
        return Err(ERROR_INVALID_PARAMETER.into());
    }
    let failed = |code| InstallerError::message(code, 2757, [FieldVal::Str(filename.clone())]);
    let changed = Identity::read(&db, validation).map_err(failed)?;
    let base = Identity::read(&reference, validation).map_err(failed)?;
    let dest = location(&filename, true).map_err(failed)?;
    let input = dest.bytes().map_err(failed)?;
    let props = properties(&base, &changed, errors, validation);
    let bytes = add_summary(input, &props).map_err(failed)?;
    publish(&dest, &bytes, [&changed.path, &base.path])
        .map_err(|code| InstallerError::message(code, 2271, []))
}

pub unsafe extern "win64" fn MsiCreateTransformSummaryInfoA(
    db: MSIHANDLE,
    reference: MSIHANDLE,
    file: LPCSTR,
    errors: i32,
    validation: i32,
) -> u32 {
    status(|| create(db, reference, input_a(file)?, errors, validation))
}

pub unsafe extern "win64" fn MsiCreateTransformSummaryInfoW(
    db: MSIHANDLE,
    reference: MSIHANDLE,
    file: LPCWSTR,
    errors: i32,
    validation: i32,
) -> u32 {
    status(|| create(db, reference, input_w(file)?, errors, validation))
}

pub(super) fn validate(db: &MsiDatabase, storage: &Storage<'_>, filename: Option<&str>) -> ApiResult {
    if !storage.has_stream(STREAM, false) {
        // MsiDatabaseGenerateTransform creates an MST without a summary.
        return Ok(());
    }
    let props = storage
        .stream(STREAM, false)
        .and_then(|s| compound::summary(&s))
        .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
    // Explicit ApplyTransform arguments override the low error-condition word.
    let mut flags = number(&props, 16).unwrap_or(0) >> 16;
    if filename.is_none() {
        // A preselected MSP transform follows patch.c's applicability rules.
        // As in the extracted XML, the platform bit is not validated here.
        flags &= !PLATFORM;
    }
    if flags == 0 {
        return Ok(());
    }
    if flags & !VALIDATION != 0 {
        return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
    }
    let mismatch = |number, wanted: &str, actual: &str| {
        let package = db.path.as_ref().and_then(|p| path::to_win(p));
        InstallerError::message(
            ERROR_INSTALL_TRANSFORM_FAILURE,
            number,
            [
                filename.map_or(FieldVal::Null, |name| FieldVal::Str(name.to_owned())),
                package.map_or(FieldVal::Null, FieldVal::Str),
                FieldVal::Str(wanted.to_owned()),
                FieldVal::Str(actual.to_owned()),
            ],
        )
    };
    if flags & (LANGUAGE | PLATFORM) != 0 {
        let desired = text(&props, 7).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
        let (platform, language) = desired.split_once(';').unwrap_or((desired, ""));
        let template = text(&db.summary, 7).unwrap_or_default();
        let (current, available) = template.split_once(';').unwrap_or((template, ""));
        if flags & PLATFORM != 0 && !platform.is_empty() && !platform.eq_ignore_ascii_case(current) {
            return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
        }
        if flags & LANGUAGE != 0 && !matches!(language, "" | "0") {
            let actual = db
                .get_property("ProductLanguage")
                .unwrap_or_else(|| available.to_owned());
            if !actual.split(',').any(|value| value == language) {
                return Err(mismatch(2745, language, &actual));
            }
        }
    }
    if flags & (PRODUCT | VERSION | RELATIONS | UPGRADE) == 0 {
        return Ok(());
    }
    let revision = text(&props, 9).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
    let mut parts = revision.split(';');
    let base = parts.next().ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
    let (code, base_version) = base.split_at_checked(38).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
    if !is_valid_guid_braced(code) || parts.next().is_none() {
        return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
    }
    if flags & PRODUCT != 0 {
        let actual = db.get_property("ProductCode").unwrap_or_default();
        if !actual.eq_ignore_ascii_case(code) {
            return Err(mismatch(2746, code, &actual));
        }
    }
    if flags & (VERSION | RELATIONS) != 0 {
        let actual = db
            .get_property("ProductVersion")
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let installed = version(&actual).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let expected = version(base_version.trim()).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
        if let Some(number) = check_version(&installed, &expected, flags) {
            return Err(mismatch(number, base_version, &actual));
        }
    }
    if flags & UPGRADE != 0 {
        let upgrade = parts
            .next()
            .filter(|s| is_valid_guid_braced(s))
            .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
        let actual = db.get_property("UpgradeCode").unwrap_or_default();
        if !actual.eq_ignore_ascii_case(upgrade) {
            return Err(mismatch(2760, upgrade, &actual));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(in crate::misc::msi) fn test_mst(base: &MsiDatabase, changed: &MsiDatabase) -> Vec<u8> {
    let bytes = generate::test_delta(base, changed);
    let flags = PRODUCT | UPDATE | EQUAL;
    let original = Identity::read(&Mutex::new(base.clone()), flags).unwrap();
    let updated = Identity::read(&Mutex::new(changed.clone()), flags).unwrap();
    add_summary(bytes, &properties(&original, &updated, 0, flags)).unwrap()
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{odd_wide, Db, TestDir};
    use super::*;
    use std::fs;
    use std::ptr::{null, null_mut};

    const BASE: &str = "{46D84CA1-AC02-47F5-86F6-25DC511B4059}";
    const NEW: &str = "{8545283F-53E8-4F8F-B695-A108EBC82C11}";
    const BOTH: &str = "{11E2141B-91BC-4756-88F8-BA97FB540DD1}";

    fn identity(code: &str, version: &str, language: &str, engine: i32) -> Db {
        let db = Db::new(false);
        {
            let handle = database(db.0).unwrap();
            let mut state = handle.lock().unwrap();
            state.set_property("ProductCode", Some(code));
            state.set_property("ProductVersion", Some(version));
            state.set_property("ProductLanguage", Some(language));
            state.set_property("UpgradeCode", Some(BOTH));
            state.summary.insert(1, SummaryProp::Int(1252));
            state
                .summary
                .insert(7, SummaryProp::Str(format!("Intel;{language}")));
            state.summary.insert(14, SummaryProp::Int(engine));
        }
        db
    }

    fn last_error(expected: i32) {
        unsafe {
            let record = MsiGetLastErrorRecord();
            assert_ne!(record, 0);
            assert_eq!(MsiRecordGetInteger(record, 1), expected);
            MsiCloseHandle(record);
            assert_eq!(MsiGetLastErrorRecord(), 0);
        }
    }

    #[test]
    fn summary_persists_in_existing_mst_and_is_readable_through_summary_apis() {
        let dir = TestDir::new();
        let base = identity(BASE, "1.2.3", "1033", 300);
        let changed = identity(NEW, "1.2.4", "1036", 500);
        let name = format!("{}\\upgrade.mst", dir.folder.trim_end_matches('\0'));
        let wide = odd_wide(&name);
        let name = format!("{name}\0");
        let flags = LANGUAGE | PRODUCT | UPGRADE | UPDATE | EQUAL;
        unsafe {
            assert_eq!(
                MsiDatabaseGenerateTransformA(changed.0, base.0, name.as_ptr(), 0, 0),
                ERROR_SUCCESS
            );
            let raw = fs::read(dir.root.join("upgrade.mst")).unwrap();
            let initial = Storage::open(&raw).unwrap();
            assert!(!initial.has_stream(STREAM, false));
            assert_eq!(
                MsiCreateTransformSummaryInfoW(changed.0, base.0, wide.as_ptr().add(1).cast(), 3, flags),
                ERROR_SUCCESS
            );
            let bytes = fs::read(dir.root.join("upgrade.mst")).unwrap();
            let mst = Storage::open(&bytes).unwrap();
            for table in initial.tables() {
                assert_eq!(initial.stream(table, true), mst.stream(table, true));
            }
            let summary = compound::summary(&mst.stream(STREAM, false).unwrap()).unwrap();
            assert_eq!(text(&summary, 7), Some("Intel;1033"));
            assert_eq!(text(&summary, 8), Some("Intel;1036"));
            assert_eq!(
                text(&summary, 9),
                Some(format!("{BASE}1.2.3;{NEW}1.2.4;{BOTH}").as_str())
            );
            assert_eq!(number(&summary, 14), Some(500));
            assert_eq!(number(&summary, 16), Some((flags << 16) | 3));
            assert_eq!(number(&summary, 19), Some(4));
            let (mut info, mut ty, mut value) = (0, 0, 0);
            assert_eq!(
                MsiGetSummaryInformationA(0, name.as_ptr(), 0, &mut info),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiSummaryInfoGetPropertyA(info, 16, &mut ty, &mut value, null_mut(), null_mut(), null_mut()),
                ERROR_SUCCESS
            );
            assert_eq!((ty, value), (3, (flags << 16) | 3));
            MsiCloseHandle(info);
            for (property, different, message) in [
                ("ProductCode", NEW, 2746),
                ("ProductVersion", "1.2.4", 2749),
                ("ProductLanguage", "1036", 2745),
                ("UpgradeCode", NEW, 2760),
            ] {
                let wrong = identity(BASE, "1.2.3", "1033", 300);
                database(wrong.0)
                    .unwrap()
                    .lock()
                    .unwrap()
                    .set_property(property, Some(different));
                let before = wrong.snapshot().serialize();
                assert_eq!(
                    MsiDatabaseApplyTransformA(wrong.0, name.as_ptr(), 0),
                    ERROR_INSTALL_TRANSFORM_FAILURE
                );
                last_error(message);
                assert_eq!(wrong.snapshot().serialize(), before);
            }
            assert_eq!(
                MsiCreateTransformSummaryInfoA(changed.0, base.0, name.as_ptr(), 0, flags),
                ERROR_SUCCESS
            );
            assert_eq!(MsiGetLastErrorRecord(), 0);
            assert_eq!(
                MsiDatabaseApplyTransformW(base.0, wide.as_ptr().add(1).cast(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(base.snapshot().get_property("ProductCode").as_deref(), Some(NEW));
            assert_eq!(
                base.snapshot().get_property("ProductLanguage").as_deref(),
                Some("1036")
            );
        }
    }

    #[test]
    fn summary_rejects_missing_properties_flags_and_non_transform_files() {
        let dir = TestDir::new();
        let base = identity(BASE, "1.0.0", "1033", 200);
        let changed = Db::new(false);
        let filename = format!("{}\\invalid.mst\0", dir.folder.trim_end_matches('\0'));
        unsafe {
            let name = filename.as_ptr();
            assert_eq!(
                MsiCreateTransformSummaryInfoW(0, base.0, null(), 0, 0),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                MsiCreateTransformSummaryInfoA(changed.0, base.0, null(), 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiCreateTransformSummaryInfoA(changed.0, base.0, name, 0, 0),
                ERROR_INSTALL_PACKAGE_INVALID
            );
            last_error(2757);
            let changed = identity(NEW, "2.0.0", "1033", 500);
            database(changed.0)
                .unwrap()
                .lock()
                .unwrap()
                .set_property("UpgradeCode", None);
            assert_eq!(
                MsiCreateTransformSummaryInfoA(changed.0, base.0, name, 0, UPGRADE),
                ERROR_INSTALL_PACKAGE_INVALID
            );
            assert_eq!(
                MsiCreateTransformSummaryInfoA(changed.0, base.0, name, VIEW, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiCreateTransformSummaryInfoA(changed.0, base.0, name, 0, 0x1000),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiCreateTransformSummaryInfoA(changed.0, base.0, name, 0, 0),
                ERROR_OPEN_FAILED
            );
            assert!(!dir.root.join("invalid.mst").exists());
            fs::write(dir.root.join("invalid.mst"), b"not an MST").unwrap();
            assert_eq!(
                MsiCreateTransformSummaryInfoA(changed.0, base.0, name, 0, 0),
                ERROR_INSTALL_TRANSFORM_FAILURE
            );
            last_error(2757);
            assert_eq!(fs::read(dir.root.join("invalid.mst")).unwrap(), b"not an MST");
        }
    }

    #[test]
    fn signed_transform_metadata_changes_are_refused_without_touching_the_original() {
        let dir = TestDir::new();
        let base = identity(BASE, "1.2.3", "1033", 300);
        let changed = identity(NEW, "1.2.4", "1033", 300);
        let path = dir.root.join("signed.mst");
        let guest = format!("{}\\signed.mst\0", dir.folder.trim_end_matches('\0'));
        for name in ["\u{5}DigitalSignature", "\u{5}MsiDigitalSignatureEx"] {
            let original = test_mst(&base.snapshot(), &changed.snapshot());
            let mut file = ms_cfb::CompoundFile::open(Cursor::new(original)).unwrap();
            // The presence of a protected stream triggers the guard before
            // any modification. This test makes no signature-validity claim.
            file.create_new_stream(name)
                .unwrap()
                .write_all(b"protected")
                .unwrap();
            file.flush().unwrap();
            let bytes = file.into_inner().into_inner();
            fs::write(&path, &bytes).unwrap();
            assert_eq!(
                unsafe { MsiCreateTransformSummaryInfoA(changed.0, base.0, guest.as_ptr(), 0, 0) },
                ERROR_ACCESS_DENIED
            );
            last_error(2757);
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn version_checks_honor_requested_precision_and_ordering() {
        let old = version("1.2.3.999").unwrap();
        let new = version("1.2.4").unwrap();
        assert_eq!(version("256.0.0"), None);
        assert_eq!(version("1.256.0"), None);
        assert_eq!(version("1.0.65536"), None);
        assert_eq!(version("1..0"), None);
        assert_eq!(check_version(&old, &new, MINOR | EQUAL), None);
        assert_eq!(check_version(&old, &new, UPDATE | EQUAL), Some(2749));
        assert_eq!(check_version(&old, &new, UPDATE | LESS), None);
        assert_eq!(check_version(&old, &new, UPDATE | GREATER_EQUAL), Some(2750));
        assert_eq!(check_version(&new, &old, MAJOR | LESS_EQUAL), None);
        assert_eq!(check_version(&new, &old, UPDATE | LESS_EQUAL), Some(2748));
        assert_eq!(check_version(&new, &old, UPDATE | GREATER), None);
    }
}
