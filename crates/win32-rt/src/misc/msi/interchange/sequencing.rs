// SPDX-License-Identifier: LGPL-2.1-or-later
// Installer patch input conventions adapted from Wine 12.0-rc2
// dlls/msi/msi.c and include/msi.h. Copyright 2002-2005 Mike McCormack
// for CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Read-only patch applicability. Resolve the base package and patch metadata,
//! simulate identity transitions and write only the two output fields of each
//! caller record. No patch transforms or package actions run here.

mod msp;
mod order;
mod xml;

use super::super::{compound, registration, storage};
use super::*;
use crate::kernel32::memory;
use std::mem::{offset_of, size_of};

const ERROR_BAD_CONFIGURATION: u32 = 1610;
const ERROR_PATCH_PACKAGE_OPEN_FAILED: u32 = 1635;
const ERROR_PATCH_PACKAGE_INVALID: u32 = 1636;
const ERROR_PATCH_TARGET_NOT_FOUND: u32 = 1642;
const ERROR_UNKNOWN_PATCH: u32 = 1647;
const ERROR_PATCH_NO_SEQUENCE: u32 = 1648;
const ERROR_INVALID_PATCH_XML: u32 = 1650;
const NO_ORDER: u32 = u32::MAX;
const MAX_XML: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
const MAX_SOURCES: usize = 512 * 1024 * 1024;

// A patch call can name many files. Bound aggregate input, including cached
// packages, before allocating a file-sized buffer or decoding structured data.
fn source(filename: &str, budget: &mut usize, limit: usize) -> MsiResult<Vec<u8>> {
    if filename.is_empty() || filename.ends_with(['\\', '/']) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = path::absolute(filename);
    let (folder, leaf) = name.rsplit_once('\\').ok_or(ERROR_PATH_NOT_FOUND)?;
    let dir = ArchiveDir::open(&format!("{folder}\\")).map_err(|_| ERROR_PATH_NOT_FOUND)?;
    let mut capacity = (*budget).min(limit);
    let data = dir.read(leaf, &mut capacity).map_err(|error| {
        if error == ERROR_OUTOFMEMORY {
            error
        } else {
            ERROR_FILE_NOT_FOUND
        }
    })?;
    *budget -= data.len();
    Ok(data)
}

// The Win64 struct has four bytes of tail padding. Read the input members
// individually, since the result members and padding may be uninitialized.
#[repr(C)]
pub struct PatchInfo<T> {
    pub szPatchData: *const T,
    pub ePatchDataType: u32,
    pub dwOrder: u32,
    pub uStatus: u32,
}

pub type MSIPATCHSEQUENCEINFOA = PatchInfo<u8>;
pub type MSIPATCHSEQUENCEINFOW = PatchInfo<u16>;
const _: () = assert!(size_of::<MSIPATCHSEQUENCEINFOA>() == 24);
const _: () = assert!(size_of::<MSIPATCHSEQUENCEINFOW>() == 24);
const _: () = assert!(offset_of!(MSIPATCHSEQUENCEINFOW, ePatchDataType) == 8);
const _: () = assert!(offset_of!(MSIPATCHSEQUENCEINFOW, dwOrder) == 12);
const _: () = assert!(offset_of!(MSIPATCHSEQUENCEINFOW, uStatus) == 16);

fn code(value: &str) -> Option<String> {
    is_valid_guid_braced(value).then(|| value.to_ascii_uppercase())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Version {
    text: String,
    parts: [u16; 4],
}

impl Version {
    fn parse(value: &str) -> Option<Self> {
        let mut parts = [0; 4];
        for (i, s) in value.split('.').enumerate() {
            if s.is_empty() || s.len() > 5 || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *parts.get_mut(i)? = s.parse().ok()?;
        }
        Some(Self {
            text: value.to_owned(),
            parts,
        })
    }

    fn product(&self) -> [u16; 3] {
        [self.parts[0], self.parts[1], self.parts[2]]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Product {
    code: String,
    version: [u16; 3],
    language: Option<u16>,
    upgrade: Option<String>,
}

impl Product {
    fn load(filename: &str) -> MsiResult<Self> {
        if filename.is_empty() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let db = storage::open(filename, MSIDBOPEN_READONLY, None, false).map_err(|e| {
            if e != ERROR_OPEN_FAILED {
                return e;
            }
            match storage::Location::open(filename, false) {
                None => ERROR_PATH_NOT_FOUND,
                Some(loc)
                    if loc
                        .host
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                {
                    ERROR_FILE_NOT_FOUND
                }
                _ => ERROR_INSTALL_PACKAGE_OPEN_FAILED,
            }
        })?;
        Self::from_db(&db)
    }

    fn from_db(db: &MsiDatabase) -> MsiResult<Self> {
        let code = db
            .get_property("ProductCode")
            .and_then(|s| code(&s))
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let version = db
            .get_property("ProductVersion")
            .and_then(|s| validation::version(&s))
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let language = db
            .get_property("ProductLanguage")
            .map(|s| s.parse().map_err(|_| ERROR_INSTALL_PACKAGE_INVALID))
            .transpose()?;
        let upgrade = db
            .get_property("UpgradeCode")
            .map(|s| {
                is_valid_guid_braced(&s)
                    .then(|| s.to_ascii_uppercase())
                    .ok_or(ERROR_INSTALL_PACKAGE_INVALID)
            })
            .transpose()?;
        Ok(Self {
            code,
            version,
            language,
            upgrade,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    code: String,
    version: Version,
    language: u16,
    upgrade: String,
    updated_code: Option<String>,
    updated_version: Option<Version>,
    updated_languages: Vec<u16>,
    updated_upgrade: Option<String>,
    validation: i32,
    engine: u32,
}

impl Target {
    fn matches(&self, product: &Product) -> bool {
        let flags = self.validation;
        (flags & validation::PRODUCT == 0 || product.code == self.code)
            && (flags & validation::LANGUAGE == 0
                || self.language == 0
                || product.language == Some(self.language))
            && (flags & validation::UPGRADE == 0 || product.upgrade.as_deref() == Some(&self.upgrade))
            && (flags & (validation::VERSION | validation::RELATIONS) == 0
                || validation::check_version(&product.version, &self.version.product(), flags).is_none())
    }

    fn result(&self, product: &Product) -> MsiResult<Product> {
        let mut next = product.clone();
        if let Some(s) = &self.updated_code {
            next.code.clone_from(s);
        }
        if let Some(v) = &self.updated_version {
            next.version = v.product();
        }
        if let Some(s) = &self.updated_upgrade {
            next.upgrade = Some(s.clone());
        }
        match self.updated_languages.as_slice() {
            [] | [0] => {}
            [n] => next.language = Some(*n),
            langs if product.language.is_some_and(|n| langs.contains(&n)) => {}
            _ => {
                log::warn!("MSI patch sequencing cannot resolve the updated product language");
                return Err(ERROR_PATCH_NO_SEQUENCE);
            }
        }
        Ok(next)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Family {
    name: String,
    product: Option<String>,
    sequence: Version,
    supersede: bool,
}

impl Family {
    fn new(name: &str, product: Option<&str>, value: &str, attributes: u32) -> Option<Self> {
        // The XML type is Identifier, but actual patch tables also use
        // compact GUIDs beginning with a digit (Wine tests/patch.c p_data2).
        // Preserve those opaque family keys across XML extraction and reuse.
        let compact_guid = name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit());
        if (!compact_guid
            && !name
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_'))
            || name.len() > 72
            || attributes > 1
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_'))
        {
            return None;
        }
        let product = match product {
            None => None,
            Some(s) => Some(code(s)?),
        };
        Some(Self {
            name: name.to_owned(),
            product,
            sequence: Version::parse(value)?,
            supersede: attributes == 1,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Patch {
    id: String,
    engine: u32,
    targets_rtm: bool,
    products: Vec<String>,
    targets: Vec<Target>,
    obsolete: Vec<String>,
    families: Vec<Family>,
}

impl Patch {
    fn checked(self) -> Option<Self> {
        let mut seen = HashSet::new();
        if self.products.is_empty()
            || self.targets.is_empty()
            || self.families.iter().any(|f| !seen.insert((&f.name, &f.product)))
            || self.obsolete.iter().any(|id| id == &self.id)
        {
            return None;
        }
        Some(self)
    }

    fn effect(&self, product: &Product) -> MsiResult<Option<Product>> {
        if !self.products.contains(&product.code) {
            return Ok(None);
        }
        let mut result = None;
        for target in self.targets.iter().filter(|t| t.matches(product)) {
            let next = target.result(product)?;
            if result.as_ref().is_some_and(|other| other != &next) {
                log::warn!(
                    "MSI patch sequencing found matching transforms with inconsistent product identities"
                );
                return Err(ERROR_PATCH_NO_SEQUENCE);
            }
            result = Some(next);
        }
        Ok(result)
    }
}

// LocalPackage is a registered cache location. Do not let the current
// working directory or an environment substitution choose the package.
// Caller-supplied paths to DetermineApplicablePatches remain relative-capable.
fn check_cache_path(filename: &str) -> MsiResult<()> {
    if !registration::filelist::valid_cache_path(filename) {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    Ok(())
}

fn installed(
    product: &str,
    user: Option<&str>,
    context: u32,
    budget: &mut usize,
) -> MsiResult<(Product, Vec<Patch>)> {
    if !is_valid_guid_braced(product)
        || !matches!(context, 1 | 2 | 4)
        || (context == 4 && user.is_some())
        || user.is_some_and(|s| {
            s.is_empty() || s.eq_ignore_ascii_case("S-1-1-0") || s.eq_ignore_ascii_case("S-1-5-18")
        })
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let path =
        registration::product::property(product, user, Some(context), "LocalPackage").map_err(|e| {
            if e == ERROR_UNKNOWN_PROPERTY {
                ERROR_BAD_CONFIGURATION
            } else {
                e
            }
        })?;
    check_cache_path(&path)?;
    let base = Product::load(&path)?;
    if !base.code.eq_ignore_ascii_case(product) {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    let mut applied = Vec::new();
    for (id, filename) in registration::patch::applied_for(product, user, context)? {
        if applied.len() == MAX_ENTRIES {
            return Err(ERROR_OUTOFMEMORY);
        }
        check_cache_path(&filename)?;
        let patch = msp::read(&filename, budget).map_err(|e| {
            if e == ERROR_PATCH_PACKAGE_OPEN_FAILED {
                ERROR_UNKNOWN_PATCH
            } else {
                ERROR_BAD_CONFIGURATION
            }
        })?;
        if !id.eq_ignore_ascii_case(&patch.id) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        applied.push(patch);
    }
    Ok((base, applied))
}

type ReadText<T> = unsafe fn(*const T, usize) -> Option<String>;

pub(in crate::misc::msi) unsafe fn read_input<T: Copy + Default + PartialEq>(
    ptr: *const T,
    limit: usize,
    read: ReadText<T>,
) -> MsiResult<String> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Check one guest page at a time. A WCHAR may straddle two pages.
    let mut start = 0usize;
    while start < limit {
        let page = ptr.wrapping_add(start);
        let room = 4096 - (page as usize & 4095);
        let count = (room / size_of::<T>()).max(1).min(limit - start);
        if memory::inaccessible(page as usize, count * size_of::<T>(), false).is_some() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        for i in 0..count {
            if page.add(i).read_unaligned() == T::default() {
                return read(ptr, start + i).ok_or(ERROR_INVALID_PARAMETER);
            }
        }
        start += count;
    }
    Err(ERROR_INVALID_PARAMETER)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Position {
    order: u32,
    status: u32,
}

impl Position {
    fn excluded(status: u32) -> Self {
        Self {
            order: NO_ORDER,
            status,
        }
    }
}

unsafe fn determine<T: Copy + Default + PartialEq>(
    count: u32,
    info: *mut PatchInfo<T>,
    read: ReadText<T>,
    resolve: impl FnOnce(&mut usize) -> MsiResult<(Product, Vec<Patch>)>,
) -> u32 {
    let n = count as usize;
    if n == 0 || n > MAX_ENTRIES || info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let len = n * size_of::<PatchInfo<T>>();
    if memory::inaccessible(info as usize, len, false).is_some()
        || memory::inaccessible(info as usize, len, true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let mut positions = vec![Position::excluded(ERROR_SUCCESS); n];
    let result = (|| -> MsiResult<()> {
        let mut budget = MAX_SOURCES;
        let (base, mut patches) = resolve(&mut budget)?;
        let installed = patches.len();
        let mut error = None;
        for (i, position) in positions.iter_mut().enumerate() {
            let p = info.add(i);
            let kind = std::ptr::addr_of!((*p).ePatchDataType).read_unaligned();
            let input = std::ptr::addr_of!((*p).szPatchData).read_unaligned();
            let patch = match kind {
                0 => read_input(input, 32768, read).and_then(|s| msp::read(&s, &mut budget)),
                1 => read_input(input, 32768, read).and_then(|s| xml::from_file(&s, &mut budget)),
                2 => read_input(input, MAX_XML + 1, read).and_then(|s| {
                    budget = budget.checked_sub(s.len()).ok_or(ERROR_OUTOFMEMORY)?;
                    xml::parse(&s)
                }),
                _ => Err(ERROR_INVALID_PARAMETER),
            };
            match patch {
                Ok(patch) => patches.push(patch),
                Err(e) => {
                    position.status = e;
                    error.get_or_insert(e);
                }
            }
        }
        if let Some(e) = error {
            return Err(e);
        }
        order::sequence(&base, &patches, installed, &mut positions)
    })();
    let error = result.err().unwrap_or(ERROR_SUCCESS);
    let specific = positions.iter().any(|p| p.status != ERROR_SUCCESS);
    for (i, mut position) in positions.into_iter().enumerate() {
        if error != ERROR_SUCCESS {
            position.order = NO_ORDER;
            if !specific {
                position.status = error;
            }
        }
        let p = info.add(i);
        std::ptr::addr_of_mut!((*p).dwOrder).write_unaligned(position.order);
        std::ptr::addr_of_mut!((*p).uStatus).write_unaligned(position.status);
    }
    error
}

pub unsafe extern "win64" fn MsiDetermineApplicablePatchesA(
    package: LPCSTR,
    count: u32,
    info: *mut MSIPATCHSEQUENCEINFOA,
) -> u32 {
    determine(count, info, read_ansi_z_opt, |_| {
        let name = read_input(package, 32768, read_ansi_z_opt)?;
        Ok((Product::load(&name)?, Vec::new()))
    })
}

pub unsafe extern "win64" fn MsiDetermineApplicablePatchesW(
    package: LPCWSTR,
    count: u32,
    info: *mut MSIPATCHSEQUENCEINFOW,
) -> u32 {
    determine(count, info, read_wide_z_opt, |_| {
        let name = read_input(package, 32768, read_wide_z_opt)?;
        Ok((Product::load(&name)?, Vec::new()))
    })
}

pub unsafe extern "win64" fn MsiDeterminePatchSequenceA(
    product: LPCSTR,
    user: LPCSTR,
    context: u32,
    count: u32,
    info: *mut MSIPATCHSEQUENCEINFOA,
) -> u32 {
    determine(count, info, read_ansi_z_opt, |budget| {
        let code = read_input(product, 39, read_ansi_z_opt)?;
        let user = if user.is_null() {
            None
        } else {
            Some(read_input(user, 256, read_ansi_z_opt)?)
        };
        installed(&code, user.as_deref(), context, budget)
    })
}

pub unsafe extern "win64" fn MsiDeterminePatchSequenceW(
    product: LPCWSTR,
    user: LPCWSTR,
    context: u32,
    count: u32,
    info: *mut MSIPATCHSEQUENCEINFOW,
) -> u32 {
    determine(count, info, read_wide_z_opt, |budget| {
        let code = read_input(product, 39, read_wide_z_opt)?;
        let user = if user.is_null() {
            None
        } else {
            Some(read_input(user, 256, read_wide_z_opt)?)
        };
        installed(&code, user.as_deref(), context, budget)
    })
}

unsafe fn extract<T: Copy + Default + PartialEq>(
    path: *const T,
    reserved: u32,
    buffer: *mut T,
    size: *mut u32,
    read: ReadText<T>,
    write: unsafe fn(&str, *mut T, *mut u32) -> u32,
) -> u32 {
    if reserved != 0
        || size.is_null()
        || memory::inaccessible(size as usize, 4, true).is_some()
        || (!buffer.is_null() && memory::inaccessible(size as usize, 4, false).is_some())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let mut budget = MAX_SOURCES;
    let content = match read_input(path, 32768, read).and_then(|s| msp::read(&s, &mut budget)) {
        Ok(info) => xml::render(&info),
        Err(e) => return e,
    };
    if content.len() > MAX_XML {
        return ERROR_OUTOFMEMORY;
    }
    if !buffer.is_null() {
        let count = (size.read_unaligned() as usize).min(content.len() + 1);
        if memory::inaccessible(buffer as usize, count * size_of::<T>(), true).is_some() {
            return ERROR_INVALID_PARAMETER;
        }
    }
    write(&content, buffer, size)
}

pub unsafe extern "win64" fn MsiExtractPatchXMLDataA(
    path: LPCSTR,
    reserved: u32,
    buffer: LPSTR,
    size: *mut u32,
) -> u32 {
    extract(path, reserved, buffer, size, read_ansi_z_opt, write_msi_string_a)
}

pub unsafe extern "win64" fn MsiExtractPatchXMLDataW(
    path: LPCWSTR,
    reserved: u32,
    buffer: LPWSTR,
    size: *mut u32,
) -> u32 {
    extract(path, reserved, buffer, size, read_wide_z_opt, write_msi_string_w)
}

// Validate the complete descriptor and its companion transforms even for
// a product filter which ultimately finds no applicable installation.
pub(in crate::misc::msi) fn patch_identity(bytes: &[u8]) -> MsiResult<(String, Vec<String>)> {
    let (patch, _) = msp::decode(bytes).ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
    if patch.engine == 0 {
        return Err(ERROR_PATCH_PACKAGE_INVALID);
    }
    // The MSP Word Count encodes minimum engine levels 1 through 5.
    if patch.engine > 5 || patch.targets.iter().any(|target| target.engine > 500) {
        return Err(1637); // ERROR_PATCH_PACKAGE_UNSUPPORTED
    }
    Ok((patch.id, patch.products))
}

// Shared with the read-only file-list query. Return primary substorage names
// in patch application order. Two equally matching substorages are ambiguous
// for file inspection even when they describe the same identity transition.
pub(in crate::misc::msi) fn patch_plan(
    db: &MsiDatabase,
    inputs: &[impl AsRef<[u8]>],
) -> MsiResult<Vec<(usize, String)>> {
    if inputs.len() > MAX_ENTRIES {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut current = Product::from_db(db)?;
    let mut patches = Vec::new();
    let mut names = Vec::new();
    for input in inputs {
        let (patch, storage_names) = msp::decode(input.as_ref()).ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
        patches.push(patch);
        names.push(storage_names);
    }
    let mut positions = vec![Position::excluded(ERROR_SUCCESS); inputs.len()];
    order::sequence(&current, &patches, 0, &mut positions)?;
    let mut ordered = positions
        .iter()
        .enumerate()
        .filter(|(_, p)| p.order != NO_ORDER)
        .collect::<Vec<_>>();
    ordered.sort_unstable_by_key(|(_, p)| p.order);
    let mut plan = Vec::new();
    for (i, _) in ordered {
        let mut selected = patches[i]
            .targets
            .iter()
            .enumerate()
            .filter(|(_, t)| t.matches(&current));
        let (j, target) = selected.next().ok_or(ERROR_PATCH_TARGET_NOT_FOUND)?;
        if selected.next().is_some() {
            log::warn!("MsiGetPatchFileList cannot select a unique matching transform");
            return Err(ERROR_PATCH_NO_SEQUENCE);
        }
        current = target.result(&current)?;
        plan.push((i, names[i][j].clone()));
    }
    Ok(plan)
}

#[cfg(test)]
pub(in crate::misc::msi) use msp::test_msp;

#[cfg(test)]
mod tests {
    use super::super::tests::{odd_wide, TestDir};
    use super::*;
    use std::fs;
    use std::io::Cursor;
    use std::ptr::{null, null_mut};

    const PRODUCT: &str = "{0AE54C63-8D3E-4713-BFE5-EE08BB3FD9C6}";
    const UPGRADE: &str = "{7CABE5FE-1200-498C-A422-0CFF39DECA93}";
    const FIRST: &str = "{ACA2D6FD-2194-499A-85D2-D69988F19292}";
    const NEXT: &str = "{35CB3115-D523-484B-B6A3-69C7B312D702}";
    const THIRD: &str = "{B6293E52-0948-4610-9FF5-5BD0D056A285}";

    fn package() -> MsiDatabase {
        let mut db = MsiDatabase::new(None, false);
        for (k, v) in [
            ("ProductCode", PRODUCT),
            ("ProductVersion", "1.2.3"),
            ("UpgradeCode", UPGRADE),
            ("ProductLanguage", "1033"),
        ] {
            db.set_property(k, Some(v));
        }
        db.summary.insert(7, SummaryProp::Str("Intel;1033".into()));
        db.summary.insert(14, SummaryProp::Int(300));
        db
    }

    fn store(dir: &TestDir, leaf: &str, bytes: &[u8]) -> String {
        fs::write(dir.root.join(leaf), bytes).unwrap();
        format!("{}\\{leaf}", dir.folder.trim_end_matches('\0'))
    }

    fn info<T>(ptr: *const T, kind: u32) -> PatchInfo<T> {
        PatchInfo {
            szPatchData: ptr,
            ePatchDataType: kind,
            dwOrder: 0xcc,
            uStatus: 0xcc,
        }
    }

    fn family(name: &str, version: &str, attr: u32) -> String {
        format!(
            "<SequenceData><PatchFamily>{name}</PatchFamily><Sequence>{version}</Sequence>\
                <Attributes>{attr}</Attributes></SequenceData>"
        )
    }

    fn blob(id: &str, code: &str, version: &str, detail: &str) -> String {
        format!(
            r#"<MsiPatch xmlns="http://www.microsoft.com/msi/patch_applicability.xsd"
             SchemaVersion="1.0.0.0" PatchGUID="{id}" MinMsiVersion="1">
             <TargetProduct MinMsiVersion="200">
               <TargetProductCode Validate="true">{code}</TargetProductCode>
               <TargetVersion Validate="true" ComparisonType="Equal"
                   ComparisonFilter="MajorMinorUpdate">{version}</TargetVersion>
               <TargetLanguage Validate="true">1033</TargetLanguage>
               <UpgradeCode Validate="true">{UPGRADE}</UpgradeCode>
             </TargetProduct>
             <TargetProductCode>{code}</TargetProductCode>
             {detail}
             </MsiPatch>"#
        )
    }

    fn msp() -> Vec<u8> {
        let original = package();
        let mut target = original.clone();
        target.set_property("Fix", Some("first"));
        let primary = test_mst(&original, &target);
        let mut complete = target.clone();
        complete.set_property("Fix", Some("complete"));
        let companion = test_mst(&target, &complete);
        test_msp(FIRST, PRODUCT, "Update", &primary, &companion)
    }

    // Hand-author a physical MsiPatchSequence table. A default family row
    // uses a nullable product key and the MSI 16-bit integer bias.
    fn with_family(bytes: Vec<u8>) -> Vec<u8> {
        let mut file = ms_cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
        let mut pool = vec![0; 4];
        let mut data = Vec::new();
        for value in [
            "MsiPatchSequence",
            "PatchFamily",
            "ProductCode",
            "Sequence",
            "Attributes",
            "1.2.3.4",
            "Fixes",
        ] {
            pool.extend_from_slice(&(value.len() as u16).to_le_bytes());
            pool.extend_from_slice(&1u16.to_le_bytes());
            data.extend_from_slice(value.as_bytes());
        }
        let words = |items: &[u16]| items.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
        let columns = words(&[
            1, 1, 1, 1, 0x8001, 0x8002, 0x8003, 0x8004, 2, 3, 4, 5, 0xad00, 0xbd26, 0x8d00, 0x9502,
        ]);
        for (table, data) in [
            ("_StringPool", pool),
            ("_StringData", data),
            ("_Tables", words(&[1])),
            ("_Columns", columns),
            ("MsiPatchSequence", words(&[7, 0, 6, 0x8001])),
        ] {
            file.create_stream(compound::encode(table, true).unwrap())
                .unwrap()
                .write_all(&data)
                .unwrap();
        }
        file.flush().unwrap();
        file.into_inner().into_inner()
    }

    #[test]
    fn msp_summary_sequence_rows_and_extract_round_trip_through_both_encodings() {
        let dir = TestDir::new();
        let db = package();
        let package_bytes = compound::write::package(&db).unwrap();
        let package_path = store(&dir, "target.msi", &package_bytes);
        let patch_bytes = with_family(msp());
        let patch_path = store(&dir, "fix.msp", &patch_bytes);
        let (patch, names) = msp::decode(&patch_bytes).unwrap();
        assert_eq!(names, ["Update"]);
        assert_eq!(
            patch.families,
            [Family::new("Fixes", None, "1.2.3.4", 1).unwrap()]
        );
        assert_eq!(
            patch_plan(&db, std::slice::from_ref(&patch_bytes)),
            Ok(vec![(0, "Update".to_string())])
        );
        let ansi = format!("{patch_path}\0");
        let wide = odd_wide(&patch_path);
        let mut size_bytes = [0; 6];
        unsafe {
            let size = size_bytes.as_mut_ptr().add(1).cast::<u32>();
            let path = wide.as_ptr().add(1).cast::<u16>();
            assert_eq!(MsiExtractPatchXMLDataW(path, 0, null_mut(), size), ERROR_SUCCESS);
            let needed = size.read_unaligned() as usize;
            assert!(needed > 100);
            let mut short = [0xcc; 8];
            size.write_unaligned(7);
            assert_eq!(
                MsiExtractPatchXMLDataA(ansi.as_ptr(), 0, short.as_mut_ptr(), size),
                ERROR_MORE_DATA
            );
            assert_eq!(short, *b"<MsiPa\0\xcc");
            assert_eq!(size.read_unaligned() as usize, needed);
            let mut full = vec![0xcc; 2 * (needed + 1) + 2];
            let buf = full.as_mut_ptr().add(1).cast::<u16>();
            size.write_unaligned(needed as u32 + 1);
            assert_eq!(MsiExtractPatchXMLDataW(path, 0, buf, size), ERROR_SUCCESS);
            let xml = read_wide_z_opt(buf, needed + 1).unwrap();
            assert_eq!(xml.len(), needed);
            assert_eq!(xml::parse(&xml), Ok(patch));
            assert_eq!((full[0], full[full.len() - 1]), (0xcc, 0xcc));
            assert_eq!((size_bytes[0], size_bytes[5]), (0, 0));
            let package = odd_wide(&package_path);
            let mut input = info(path, 0);
            assert_eq!(
                MsiDetermineApplicablePatchesW(package.as_ptr().add(1).cast(), 1, &mut input),
                ERROR_SUCCESS
            );
            assert_eq!((input.dwOrder, input.uStatus), (0, ERROR_SUCCESS));
            assert_eq!(
                MsiExtractPatchXMLDataW(path, 1, buf, size),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiExtractPatchXMLDataW(path, 0, buf, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiExtractPatchXMLDataW(package.as_ptr().add(1).cast(), 0, buf, size),
                ERROR_PATCH_PACKAGE_INVALID
            );
        }
        assert_eq!(fs::read(dir.root.join("target.msi")).unwrap(), package_bytes);
        assert_eq!(fs::read(dir.root.join("fix.msp")).unwrap(), patch_bytes);
    }

    #[test]
    fn extracted_version_defaults_preserve_patch_identity_across_sources() {
        let (mut original, _) = msp::decode(&msp()).unwrap();
        for mask in [
            validation::MINOR,
            validation::EQUAL,
            validation::UPDATE | validation::GREATER_EQUAL,
        ] {
            original.targets[0].validation = validation::PRODUCT | mask;
            let extracted = xml::parse(&xml::render(&original)).unwrap();
            assert_eq!(extracted, original);
            assert_eq!(
                ordered(&[original.clone(), extracted], 0),
                Ok(vec![(0, 0), (NO_ORDER, 0)])
            );
        }
        let mut conflict = original.clone();
        conflict.targets[0].updated_version = Version::parse("2.0");
        assert_eq!(ordered(&[original, conflict], 0), Err(ERROR_PATCH_NO_SEQUENCE));
    }

    #[test]
    fn embedded_property_delta_reports_updated_upgrade_and_language_and_rejects_invalid_pairs() {
        let original = package();
        let mut updated = original.clone();
        updated.set_property("UpgradeCode", Some(NEXT));
        updated.set_property("ProductLanguage", Some("1036"));
        updated
            .summary
            .insert(7, SummaryProp::Str("Intel;1033,1036".into()));
        let mut companion = updated.clone();
        companion.set_property("Patched", Some("1"));
        let bytes = test_msp(
            FIRST,
            PRODUCT,
            "Update",
            &test_mst(&original, &updated),
            &test_mst(&updated, &companion),
        );
        let (patch, _) = msp::decode(&bytes).unwrap();
        let changed = patch
            .effect(&Product::from_db(&original).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(changed.upgrade.as_deref(), Some(NEXT));
        assert_eq!(changed.language, Some(1036));
        let xml = xml::render(&patch);
        assert!(xml.contains(&format!("<UpdatedUpgradeCode>{NEXT}</UpdatedUpgradeCode>")));
        assert!(xml.contains("<UpdatedLanguages>1036</UpdatedLanguages>"));
        assert_eq!(xml::parse(&xml), Ok(patch));

        let mut bad = ms_cfb::CompoundFile::open(Cursor::new(bytes.clone())).unwrap();
        let key = format!("Update/{}", compound::encode("Property", true).unwrap());
        bad.create_stream(key).unwrap().write_all(&[0xff]).unwrap();
        bad.flush().unwrap();
        assert!(msp::decode(&bad.into_inner().into_inner()).is_none());

        let mut incomplete = ms_cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
        let props = BTreeMap::from([
            (1, SummaryProp::Int(1252)),
            (7, SummaryProp::Str(PRODUCT.into())),
            (8, SummaryProp::Str(":Update".into())),
            (9, SummaryProp::Str(FIRST.into())),
        ]);
        incomplete
            .create_stream("\u{5}SummaryInformation")
            .unwrap()
            .write_all(&encode_summary(&props).unwrap())
            .unwrap();
        incomplete.flush().unwrap();
        assert!(msp::decode(&incomplete.into_inner().into_inner()).is_none());
    }

    #[test]
    fn order_numeric_families_from_utf16_file_and_blob_without_writing_padding() {
        let dir = TestDir::new();
        let package = store(&dir, "target.msi", &compound::write::package(&package()).unwrap());
        let package = format!("{package}\0");
        let early = blob(FIRST, PRODUCT, "1.2.3", &family("Fixes", "1.0.2", 0));
        let raw = std::iter::once(0xfeff)
            .chain(early.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let early_file = store(&dir, "early.xml", &raw);
        let late = blob(NEXT, PRODUCT, "1.2.3", &family("Fixes", "1.0.10", 0));
        let wrong = blob(THIRD, UPGRADE, "1.2.3", "");
        let inputs = [
            format!("{late}\0"),
            format!("{early_file}\0"),
            format!("{wrong}\0"),
        ];
        let mut buffer = [0xccu8; 3 * 24 + 2];
        unsafe {
            let first = buffer.as_mut_ptr().add(1).cast::<MSIPATCHSEQUENCEINFOA>();
            for (i, data) in inputs.iter().enumerate() {
                let p = first.add(i);
                std::ptr::addr_of_mut!((*p).szPatchData).write_unaligned(data.as_ptr());
                std::ptr::addr_of_mut!((*p).ePatchDataType).write_unaligned(if i == 1 { 1 } else { 2 });
            }
            let original = buffer;
            assert_eq!(
                MsiDetermineApplicablePatchesA(package.as_ptr(), 3, first),
                ERROR_SUCCESS
            );
            for (i, expected) in [(1, 0), (0, 0), (NO_ORDER, ERROR_PATCH_TARGET_NOT_FOUND)]
                .into_iter()
                .enumerate()
            {
                let start = 1 + 24 * i;
                let p = first.add(i);
                assert_eq!(
                    (
                        std::ptr::addr_of!((*p).dwOrder).read_unaligned(),
                        std::ptr::addr_of!((*p).uStatus).read_unaligned()
                    ),
                    expected
                );
                assert_eq!(buffer[start..start + 12], original[start..start + 12]);
                assert_eq!(buffer[start + 20..start + 24], [0xcc; 4]);
            }
        }
        assert_eq!((buffer[0], buffer[73]), (0xcc, 0xcc));
    }

    #[test]
    fn split_wchar_and_inaccessible_output_do_not_cross_a_host_page() {
        struct Pages(*mut libc::c_void, usize);
        impl Drop for Pages {
            fn drop(&mut self) {
                unsafe {
                    libc::munmap(self.0, self.1);
                }
            }
        }
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE);
            assert!(page >= 4096);
            let page = page as usize;
            let raw = libc::mmap(
                null_mut(),
                2 * page,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(raw, libc::MAP_FAILED);
            let pages = Pages(raw, 2 * page);
            let boundary = pages.0.cast::<u8>().add(page);
            let text = boundary.sub(3).cast::<u16>();
            text.write_unaligned(u16::from(b'X'));
            text.add(1).write_unaligned(0);
            assert_eq!(read_input(text, 8, read_wide_z_opt).as_deref(), Ok("X"));
            assert_eq!(libc::mprotect(boundary.cast(), page, libc::PROT_NONE), 0);
            assert_eq!(read_input(text, 8, read_wide_z_opt), Err(ERROR_INVALID_PARAMETER));
            assert_eq!(read_input(text.cast(), 8, read_ansi_z_opt).as_deref(), Ok("X"));
            // uStatus crosses the inaccessible boundary. The writable
            // dwOrder field must remain unchanged if preflight fails.
            let raw_record = boundary.sub(17);
            raw_record.write_bytes(0xcc, 17);
            assert_eq!(
                MsiDetermineApplicablePatchesA(null(), 1, raw_record.cast()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(std::slice::from_raw_parts(raw_record, 17), &[0xcc; 17]);
            let record = boundary.sub(63).cast::<MSIPATCHSEQUENCEINFOA>();
            record.write_unaligned(info(null(), 0));
            assert_eq!(libc::mprotect(pages.0, page, libc::PROT_READ), 0);
            assert_eq!(
                MsiDetermineApplicablePatchesA(null(), 1, record),
                ERROR_INVALID_PARAMETER
            );
            let unchanged = record.read_unaligned();
            assert_eq!((unchanged.dwOrder, unchanged.uStatus), (0xcc, 0xcc));
        }
    }

    #[test]
    fn errors_clear_all_orders_and_preserve_individual_patch_diagnostics() {
        let dir = TestDir::new();
        let package = store(&dir, "target.msi", &compound::write::package(&package()).unwrap());
        let package = format!("{package}\0");
        let first = format!(
            "{}\0",
            blob(
                FIRST,
                PRODUCT,
                "1.2.3",
                &(family("A", "1", 0) + &family("B", "2", 0))
            )
        );
        let next = format!(
            "{}\0",
            blob(
                NEXT,
                PRODUCT,
                "1.2.3",
                &(family("A", "2", 0) + &family("B", "1", 0))
            )
        );
        let mut records = [info(first.as_ptr(), 2), info(next.as_ptr(), 2)];
        unsafe {
            let at = records.as_mut_ptr();
            assert_eq!(
                MsiDetermineApplicablePatchesA(package.as_ptr(), 2, at),
                ERROR_PATCH_NO_SEQUENCE
            );
            assert!(records
                .iter()
                .all(|p| p.dwOrder == NO_ORDER && p.uStatus == ERROR_PATCH_NO_SEQUENCE));
            records[1].szPatchData = b"<!DOCTYPE a><a/>\0".as_ptr();
            assert_eq!(
                MsiDetermineApplicablePatchesA(package.as_ptr(), 2, at),
                ERROR_INVALID_PATCH_XML
            );
            assert_eq!(
                (records[0].dwOrder, records[0].uStatus),
                (NO_ORDER, ERROR_SUCCESS)
            );
            assert_eq!(
                (records[1].dwOrder, records[1].uStatus),
                (NO_ORDER, ERROR_INVALID_PATCH_XML)
            );
            records[1].ePatchDataType = 3;
            assert_eq!(
                MsiDetermineApplicablePatchesA(package.as_ptr(), 2, at),
                ERROR_INVALID_PARAMETER
            );
            records[1].ePatchDataType = 0;
            records[1].szPatchData = null();
            let at = records.as_mut_ptr();
            assert_eq!(
                MsiDetermineApplicablePatchesA(package.as_ptr(), 2, at),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDetermineApplicablePatchesA(null(), 1, at),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDetermineApplicablePatchesA(package.as_ptr(), 1, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDetermineApplicablePatchesA(package.as_ptr(), 0, at),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDetermineApplicablePatchesA(package.as_ptr(), u32::MAX, at),
                ERROR_INVALID_PARAMETER
            );
            let product = format!("{PRODUCT}\0");
            assert_eq!(
                MsiDeterminePatchSequenceA(product.as_ptr(), null(), 7, 1, at),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDeterminePatchSequenceA(product.as_ptr(), b"S-1-1-0\0".as_ptr(), 2, 1, at),
                ERROR_INVALID_PARAMETER
            );
            let product = odd_wide(PRODUCT);
            let mut w = info(null::<u16>(), 2);
            let product = product.as_ptr().add(1).cast::<u16>();
            assert_eq!(
                MsiDeterminePatchSequenceW(product, product, 4, 1, &mut w),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!((w.dwOrder, w.uStatus), (NO_ORDER, ERROR_INVALID_PARAMETER));
        }
    }

    fn ordered(patches: &[Patch], installed: usize) -> MsiResult<Vec<(u32, u32)>> {
        let mut positions = vec![Position::excluded(ERROR_SUCCESS); patches.len() - installed];
        order::sequence(&Product::from_db(&package())?, patches, installed, &mut positions)?;
        Ok(positions.into_iter().map(|p| (p.order, p.status)).collect())
    }

    #[test]
    fn installed_obsolete_and_superseded_patches_do_not_consume_output_slots() {
        let mut first = xml::parse(&blob(FIRST, PRODUCT, "1.2.3", "")).unwrap();
        let mut next = xml::parse(&blob(NEXT, PRODUCT, "1.2.3", "")).unwrap();
        let mut third = xml::parse(&blob(THIRD, PRODUCT, "1.2.3", "")).unwrap();
        next.obsolete.push(FIRST.into());
        assert_eq!(
            ordered(&[first.clone(), next.clone(), third.clone()], 0),
            Ok(vec![(NO_ORDER, 0), (0, 0), (1, 0)])
        );
        // The obsolete list is ignored when either patch is sequenced.
        first.families.push(Family::new("A", None, "2", 0).unwrap());
        first.families.push(Family::new("B", None, "2", 0).unwrap());
        assert_eq!(
            ordered(&[first.clone(), next.clone()], 0),
            Ok(vec![(1, 0), (0, 0)])
        );
        next.families.push(Family::new("A", None, "3", 1).unwrap());
        assert_eq!(
            ordered(&[first.clone(), next.clone()], 0),
            Ok(vec![(0, 0), (1, 0)])
        );
        // A specific product row takes precedence over the null default.
        next.families
            .push(Family::new("A", Some(PRODUCT), "1", 1).unwrap());
        assert_eq!(
            ordered(&[first.clone(), next.clone()], 0),
            Ok(vec![(1, 0), (0, 0)])
        );
        next.families.push(Family::new("B", None, "3", 0).unwrap());
        assert_eq!(
            ordered(&[first.clone(), next.clone()], 0),
            Err(ERROR_PATCH_NO_SEQUENCE)
        );
        // Supersedence precedes the final sort, so the removed patches no
        // longer introduce the crossed A and B dependencies.
        third.families.push(Family::new("A", None, "4", 1).unwrap());
        third.families.push(Family::new("B", None, "4", 1).unwrap());
        assert_eq!(
            ordered(&[first.clone(), next.clone(), third.clone()], 0),
            Ok(vec![(NO_ORDER, 0), (NO_ORDER, 0), (0, 0)])
        );
        assert_eq!(
            ordered(&[third, first, next], 1),
            Ok(vec![(NO_ORDER, 0), (NO_ORDER, 0)])
        );
    }

    #[test]
    fn compact_guid_family_names_survive_extraction_and_compare_as_opaque_keys() {
        let name = "0AE54C638D3E4713BFE5EE08BB3FD9C6";
        let old = xml::parse(&blob(
            FIRST,
            PRODUCT,
            "1.2.3",
            &family(name, "1.1.19388.37230", 0),
        ))
        .unwrap();
        assert_eq!(xml::parse(&xml::render(&old)).unwrap(), old);
        let next = xml::parse(&blob(NEXT, PRODUCT, "1.2.3", &family(name, "1.1.19388.37231", 1))).unwrap();
        assert_eq!(ordered(&[old, next], 0), Ok(vec![(NO_ORDER, 0), (0, 0)]));
        for invalid in ["123", "0AE54C638D3E4713BFE5EE08BB3FD9CG", "Bad<key>", ""] {
            assert!(Family::new(invalid, None, "1", 0).is_none());
        }
    }

    #[test]
    fn conflicting_identities_and_unresolved_language_changes_do_not_issue_orders() {
        let mut patch = xml::parse(&blob(FIRST, PRODUCT, "1.2.3", "")).unwrap();
        patch.targets[0].updated_languages = vec![1031, 1036];
        assert_eq!(ordered(&[patch.clone()], 0), Err(ERROR_PATCH_NO_SEQUENCE));
        patch.targets[0].updated_languages = vec![1031, 1033];
        assert_eq!(ordered(&[patch.clone()], 0), Ok(vec![(0, 0)]));
        let mut alternate = patch.targets[0].clone();
        alternate.updated_languages = vec![1036];
        patch.targets.push(alternate);
        assert_eq!(ordered(&[patch.clone()], 0), Err(ERROR_PATCH_NO_SEQUENCE));
        patch.targets.remove(0);
        patch.families.push(Family::new("Fix", None, "1", 0).unwrap());
        assert_eq!(ordered(&[patch], 0), Err(ERROR_PATCH_NO_SEQUENCE));
    }

    #[test]
    fn version_transitions_place_updates_at_the_highest_applicable_stage() {
        let mut fix = xml::parse(&blob(FIRST, PRODUCT, "1.2.3", &family("Fixes", "1", 0))).unwrap();
        let mut upgrade = xml::parse(&blob(NEXT, PRODUCT, "1.2.3", &family("Fixes", "2", 0))).unwrap();
        upgrade.targets[0].updated_version = Version::parse("1.2.4");
        let next = xml::parse(&blob(THIRD, PRODUCT, "1.2.4", &family("Fixes", "3", 0))).unwrap();
        assert_eq!(
            ordered(&[next.clone(), upgrade.clone(), fix.clone()], 0),
            Ok(vec![(2, 0), (1, 0), (0, 0)])
        );
        fix.targets[0].validation = validation::PRODUCT | validation::MINOR | validation::EQUAL;
        assert_eq!(
            ordered(&[next.clone(), upgrade.clone(), fix.clone()], 0),
            Ok(vec![(2, 0), (0, 0), (1, 0)])
        );
        assert_eq!(
            ordered(&[upgrade.clone(), next.clone(), fix.clone()], 1),
            Ok(vec![(1, 0), (0, 0)])
        );
        let mut legacy = fix.clone();
        legacy.families.clear();
        legacy.targets[0].updated_version = Version::parse("1.2.8");
        upgrade.targets_rtm = true;
        assert_eq!(
            ordered(&[next.clone(), legacy, upgrade], 0),
            Ok(vec![(1, 0), (NO_ORDER, 0), (0, 0)])
        );
        let mut ambiguous = fix;
        let mut target = ambiguous.targets[0].clone();
        target.updated_version = Version::parse("2.0.0");
        ambiguous.targets.push(target);
        assert_eq!(ordered(&[ambiguous], 0), Err(ERROR_PATCH_NO_SEQUENCE));
    }

    #[test]
    fn reject_malformed_xml_and_unbounded_sources_before_issuing_orders() {
        let dir = TestDir::new();
        let clean = blob(FIRST, PRODUCT, "1.2.3", &family("Fixes", "1", 0));
        let secure = clean.replace("http:", "https:");
        assert_eq!(xml::parse(&clean), xml::parse(&secure));
        assert!(xml::parse(&clean).is_ok());
        for data in [
            clean.replace("http:", "ftp:"),
            clean.replace("<TargetLanguage", "<AnotherLanguage"),
            clean.replace("ComparisonType=\"Equal\"", "ComparisonType=\"Invalid\""),
            clean.replace("Validate=\"true\"", "Validate=\"sometimes\""),
            clean.replace("1033", "65536"),
            clean.replace("Fixes", "9fixes"),
            clean.replace("1.2.3", "1.2.3.4.5"),
            clean.replace("<Sequence>1<", "<Sequence>65536<"),
            clean.replace("<Sequence>1<", "<Sequence>1</Sequence><Sequence>1<"),
            clean.replace("<Sequence>1<", "<Sequence>1&#49;<"),
            clean.replace("<Sequence>1<", "<Sequence><Nested/>1<"),
            format!("<!DOCTYPE MsiPatch>{clean}"),
            format!("{clean}{clean}"),
        ] {
            assert_eq!(xml::parse(&data), Err(ERROR_INVALID_PATCH_XML));
        }
        let file = store(&dir, "untrusted.xml", clean.as_bytes());
        let mut small = clean.len() - 1;
        assert_eq!(xml::from_file(&file, &mut small), Err(ERROR_OUTOFMEMORY));
        fs::File::options()
            .write(true)
            .open(dir.root.join("untrusted.xml"))
            .unwrap()
            .set_len(MAX_XML as u64 + 1)
            .unwrap();
        let mut budget = MAX_SOURCES;
        assert_eq!(xml::from_file(&file, &mut budget), Err(ERROR_INVALID_PATCH_XML));
        assert_eq!(budget, MAX_SOURCES);
        let mut count = 100;
        unsafe {
            // Invalid guest pointers are rejected before touching memory.
            let bad = usize::MAX as LPCSTR;
            assert_eq!(
                MsiExtractPatchXMLDataA(bad, 0, null_mut(), &mut count),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(count, 100);
            assert_eq!(
                MsiDetermineApplicablePatchesA(bad, 1, usize::MAX as *mut PatchInfo<u8>),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn registered_product_reads_cached_package() {
        let dir = TestDir::new();
        let file = store(&dir, "cached.msi", &compound::write::package(&package()).unwrap());
        let registration = unsafe { registration::tests::Fixture::machine_product(PRODUCT, &file) };
        let xml = blob(FIRST, PRODUCT, "1.2.3", "");
        let product = format!("{PRODUCT}\0");
        let ansi = format!("{xml}\0");
        let mut a = info(ansi.as_ptr(), 2);
        let wide = odd_wide(&xml);
        let code = odd_wide(PRODUCT);
        unsafe {
            assert_eq!(
                MsiDeterminePatchSequenceA(product.as_ptr(), null(), 4, 1, &mut a),
                ERROR_SUCCESS
            );
            assert_eq!((a.dwOrder, a.uStatus), (0, ERROR_SUCCESS));
            let mut w = info(wide.as_ptr().add(1).cast::<u16>(), 2);
            assert_eq!(
                MsiDeterminePatchSequenceW(code.as_ptr().add(1).cast(), null(), 4, 1, &mut w),
                ERROR_SUCCESS
            );
            assert_eq!((w.dwOrder, w.uStatus), (0, ERROR_SUCCESS));
            for malformed in [r"cached.msi", r"X:\branch\..\cached.msi", r"X:\NUL.msi"] {
                registration[0].set("LocalPackage", 1, malformed);
                assert_eq!(
                    MsiDeterminePatchSequenceA(product.as_ptr(), null(), 4, 1, &mut a),
                    ERROR_BAD_CONFIGURATION
                );
                assert_eq!((a.dwOrder, a.uStatus), (NO_ORDER, ERROR_BAD_CONFIGURATION));
            }
            registration[0].set("LocalPackage", 1, &file);
            let cached = with_family(msp());
            let path = store(&dir, "cached.msp", &cached);
            let installed = registration::tests::Fixture::machine_patch(PRODUCT, FIRST, &path);
            let patch = format!("{}\0", blob(NEXT, PRODUCT, "1.2.3", &family("Fixes", "1", 0)));
            let mut earlier = info(patch.as_ptr(), 2);
            assert_eq!(
                MsiDeterminePatchSequenceA(product.as_ptr(), null(), 4, 1, &mut earlier),
                ERROR_SUCCESS
            );
            assert_eq!((earlier.dwOrder, earlier.uStatus), (NO_ORDER, ERROR_SUCCESS));
            installed[2].set("LocalPackage", 1, "cached.msp");
            assert_eq!(
                MsiDeterminePatchSequenceA(product.as_ptr(), null(), 4, 1, &mut earlier),
                ERROR_BAD_CONFIGURATION
            );
            assert_eq!(
                (earlier.dwOrder, earlier.uStatus),
                (NO_ORDER, ERROR_BAD_CONFIGURATION)
            );
            installed[2].set("LocalPackage", 1, &path);
            installed[0].dword("State", 2);
            assert_eq!(
                MsiDeterminePatchSequenceA(product.as_ptr(), null(), 4, 1, &mut earlier),
                ERROR_SUCCESS
            );
            assert_eq!((earlier.dwOrder, earlier.uStatus), (0, ERROR_SUCCESS));
            installed[0].dword("State", 1);
            fs::remove_file(dir.root.join("cached.msp")).unwrap();
            assert_eq!(
                MsiDeterminePatchSequenceA(product.as_ptr(), null(), 4, 1, &mut earlier),
                ERROR_UNKNOWN_PATCH
            );
            assert_eq!(
                (earlier.dwOrder, earlier.uStatus),
                (NO_ORDER, ERROR_UNKNOWN_PATCH)
            );
            let mut other = package();
            other.set_property("ProductCode", Some(UPGRADE));
            store(&dir, "cached.msi", &compound::write::package(&other).unwrap());
            assert_eq!(
                MsiDeterminePatchSequenceA(product.as_ptr(), null(), 4, 1, &mut a),
                ERROR_BAD_CONFIGURATION
            );
            assert_eq!(a.dwOrder, NO_ORDER);
        }
    }
}
