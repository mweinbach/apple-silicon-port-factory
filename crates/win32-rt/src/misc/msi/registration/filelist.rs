// SPDX-License-Identifier: LGPL-2.1-or-later
// Installer patch layout adapted from Wine 12.0-rc2 dlls/msi/{patch.c,
// tests/patch.c}, copyright 2004-2005 Aric Stewart and 2010-2011 Hans
// Leidekker for CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Read-only file list for an installed MSI and its applicable MSP transforms.
//! No installation actions, filesystem searches or package writes.

use super::*;
use std::io::{Cursor, Read};

const TRANSFORM: [u8; 16] = guid("000c1082-0000-0000-c000-000000000046").to_bytes();
const ERROR_PATCH_PACKAGE_INVALID: u32 = 1636;
const MAX_TRANSFORM: u64 = 64 * 1024 * 1024;

fn storage_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\', ':', '\0'])
        && name.encode_utf16().count() <= 31
}

/// Materialize a single, flat MST from an MSP. Child storage names are
/// literal (e.g. "target" and "#target"). Inner streams keep their original
/// compressed MSI names and are decoded by the existing compound reader.
pub(in crate::misc::msi) fn embedded_transform(bytes: &[u8], name: &str) -> Result<Vec<u8>, u32> {
    stored_transform(bytes, name, compound::PATCH)
}

/// Embedded installer-package transforms use the same direct storage layout.
/// Keep the expected parent class explicit so an MSP cannot be used as an MSI.
pub(in crate::misc::msi) fn stored_transform(
    bytes: &[u8],
    name: &str,
    root: [u8; 16],
) -> Result<Vec<u8>, u32> {
    let invalid = ERROR_PATCH_PACKAGE_INVALID;
    if !storage_name(name) {
        return Err(invalid);
    }
    if compound::Storage::open(bytes).ok_or(invalid)?.clsid() != root {
        return Err(invalid);
    }
    let mut patch = ms_cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|_| invalid)?;
    let entry = patch.entry(name).map_err(|_| invalid)?;
    if !entry.is_storage() || entry.clsid().to_bytes_le() != TRANSFORM {
        return Err(invalid);
    }
    let mut image = compound::create(TRANSFORM).ok_or(invalid)?;
    let mut budget = MAX_TRANSFORM.min(bytes.len() as u64);
    let mut entries = Vec::new();
    for stream in patch.read_storage(name).map_err(|_| invalid)? {
        if stream.is_storage() {
            log::warn!("MSI cannot materialize nested storages inside an embedded transform");
            return Err(invalid);
        }
        if !stream.is_stream() || !storage_name(stream.name()) || entries.len() >= 4096 {
            return Err(invalid);
        }
        budget = budget.checked_sub(stream.len()).ok_or(invalid)?;
        entries.push(stream);
    }
    if entries.is_empty() {
        return Err(invalid);
    }
    for entry in entries {
        let stream = patch.open_stream(entry.path()).map_err(|_| invalid)?;
        let mut dest = image.create_new_stream(entry.name()).map_err(|_| invalid)?;
        let copied =
            std::io::copy(&mut stream.take(entry.len()), &mut dest).map_err(|_| invalid)?;
        if copied != entry.len() {
            return Err(invalid);
        }
    }
    image.flush().map_err(|_| invalid)?;
    Ok(image.into_inner().into_inner())
}

mod changes;

const SUMMARY: &str = "\u{5}SummaryInformation";
const ERROR_PATCH_NO_SEQUENCE: u32 = 1648;
const ERROR_PATCH_PACKAGE_OPEN_FAILED: u32 = 1635;
const MAX_PATCHES: usize = 256;

fn unsupported(reason: &str) -> u32 {
    log::warn!("MsiGetPatchFileList cannot establish a destination for {reason}");
    ERROR_FUNCTION_FAILED
}

/// Validate a fully qualified guest-drive file name, without looking up
/// the host path or accepting device names, relative segments or a directory.
fn valid_absolute(name: &str) -> bool {
    matches!(name.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
        && name.encode_utf16().count() < 32768
        && name[3..].split(['\\', '/']).all(interchange::valid_leaf)
}

/// A registered package name refers to a literal cached file. Refuse
/// environment substitutions before resolving the guest drive or opening
/// the directory. A literal percent sign remains a valid filename character.
pub(in crate::misc::msi) fn valid_cache_path(name: &str) -> bool {
    valid_absolute(name)
        && (!name.contains('%') || crate::kernel32::process::expand_env(name) == name)
}

pub(super) fn package_bytes(filename: &str, budget: &mut usize, error: u32) -> Result<Vec<u8>, u32> {
    let _pin = install137::ContextPin::acquire(false)?;
    let mapped;
    let filename = if install137::is_offline_active() {
        mapped = install137::remap_installer_path(filename).ok_or(error)?;
        mapped.as_str()
    } else {
        filename
    };
    // Reject escaped paths before VFS case lookup can follow a link.
    if !valid_cache_path(filename) || !feature::installed_path_exists(filename) {
        return Err(error);
    }
    let (dir, leaf) = filename.rsplit_once(['\\', '/']).ok_or(error)?;
    interchange::ArchiveDir::open(&format!("{dir}\\"))
        .and_then(|dir| dir.read(leaf, budget))
        .map_err(|code| {
            if code == ERROR_OUTOFMEMORY {
                code
            } else {
                error
            }
        })
}

fn installed(product: &str) -> Result<(u32, String), u32> {
    // This API specifies unmanaged, managed, then machine, unlike the
    // legacy MsiGetProductInfo product-context search.
    for context in [2, 1, 4] {
        match product::property(product, None, Some(context), "LocalPackage") {
            Ok(path) => return Ok((context, path)),
            Err(ERROR_UNKNOWN_PRODUCT | ERROR_UNKNOWN_PROPERTY) => continue,
            Err(error) => return Err(error),
        }
    }
    Err(ERROR_UNKNOWN_PRODUCT)
}

pub(super) fn summary(bytes: &[u8]) -> Result<BTreeMap<u32, SummaryProp>, u32> {
    compound::Storage::open(bytes)
        .and_then(|storage| storage.stream(SUMMARY, false))
        .and_then(|bytes| compound::summary(&bytes))
        .ok_or(ERROR_PATCH_PACKAGE_INVALID)
}

/// Reject a mismatched registered patch or an orphan companion transform.
/// The PID_LASTAUTHOR list must actually name the selected pair.
pub(super) fn verify_pair(bytes: &[u8], name: &str, expected: Option<&str>) -> Result<(), u32> {
    let props = summary(bytes)?;
    let Some(SummaryProp::Str(list)) = props.get(&8) else {
        return Err(ERROR_PATCH_PACKAGE_INVALID);
    };
    if let Some(expected) = expected {
        let Some(SummaryProp::Str(revision)) = props.get(&9) else {
            return Err(ERROR_PATCH_PACKAGE_INVALID);
        };
        if !revision
            .get(..38)
            .is_some_and(|id| id.eq_ignore_ascii_case(expected))
        {
            return Err(ERROR_BAD_CONFIGURATION);
        }
    }
    let mut names = list.split(';');
    if !names.any(|item| item.strip_prefix(':') == Some(name))
        || !names
            .next()
            .is_some_and(|item| item.strip_prefix(":#") == Some(name))
    {
        return Err(ERROR_PATCH_PACKAGE_INVALID);
    }
    Ok(())
}

fn apply(
    db: &mut MsiDatabase,
    bytes: &[u8],
    changes: Option<&mut changes::Changes>,
) -> Result<(), u32> {
    // The low word of PID_CHARCOUNT carries the transform error suppression
    // flags. Never permit a package to request preview-only execution.
    let flags = match summary(bytes)?.get(&16) {
        Some(SummaryProp::Int(n)) if n & 0xffc0 == 0 => n & 0x3f,
        None => 0,
        _ => return Err(ERROR_PATCH_PACKAGE_INVALID),
    };
    if let Some(changes) = changes {
        const VIEW: i32 = 0x100;
        interchange::apply_embedded(db, bytes, flags | VIEW)?;
        let view = db
            .tables
            .remove("_TransformView")
            .ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
        changes.inspect(db, view)?;
    }
    interchange::apply_embedded(db, bytes, flags)
}

fn paths(product: &str, patches: &[&str]) -> Result<Vec<String>, u32> {
    let (context, cache) = installed(product)?;
    let transforms = match product::property(product, None, Some(context), "Transforms") {
        Ok(names) => names,
        Err(ERROR_UNKNOWN_PRODUCT | ERROR_UNKNOWN_PROPERTY) => String::new(),
        Err(error) => return Err(error),
    };
    let mut budget = 512usize << 20;
    let bytes = package_bytes(&cache, &mut budget, ERROR_INSTALL_PACKAGE_OPEN_FAILED)?;
    let mut db = compound::database(&bytes, None).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
    let identity = |db: &MsiDatabase| {
        db.get_property("ProductCode")
            .is_some_and(|code| code.eq_ignore_ascii_case(product))
    };
    if !identity(&db) || db.find_table_key("_TransformView").is_some() {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    // This isolated in-memory database has no path and is never committed.
    db.read_only = false;
    // Embedded installation transforms are part of the product baseline,
    // in listed order. Never resolve a filename outside this opened image.
    if !transforms.is_empty() {
        const ERROR_INSTALL_TRANSFORM_FAILURE: u32 = 1624;
        for (index, entry) in transforms.split(';').enumerate() {
            if index >= MAX_PATCHES {
                return Err(ERROR_OUTOFMEMORY);
            }
            let Some(name) = entry.strip_prefix(':') else {
                return Err(unsupported("external product transforms"));
            };
            let image = stored_transform(&bytes, name, compound::DATABASE)
                .map_err(|_| ERROR_INSTALL_TRANSFORM_FAILURE)?;
            apply(&mut db, &image, None).map_err(|_| ERROR_INSTALL_TRANSFORM_FAILURE)?;
            if !identity(&db) {
                return Err(unsupported("product code transition"));
            }
        }
    }
    drop(bytes);

    let cached = patch::applied_for(product, None, context)?;
    if cached.len().saturating_add(patches.len()) > MAX_PATCHES {
        return Err(ERROR_OUTOFMEMORY);
    }
    let mut inputs = Vec::with_capacity(cached.len() + patches.len());
    for path in cached
        .iter()
        .map(|(_, path)| path.as_str())
        .chain(patches.iter().copied())
    {
        inputs.push(package_bytes(
            path,
            &mut budget,
            ERROR_PATCH_PACKAGE_OPEN_FAILED,
        )?);
    }
    let plan = interchange::patch_plan(&db, &inputs)?;
    // A new patch that obsoletes, interleaves or replaces the installed
    // baseline needs rollback metadata. Never infer a partial result.
    if plan.len() != inputs.len()
        || plan
            .iter()
            .take(cached.len())
            .any(|(i, _)| *i >= cached.len())
    {
        return Err(ERROR_PATCH_NO_SEQUENCE);
    }
    let mut changes = changes::Changes::default();
    for (index, name) in plan {
        let patch = inputs.get(index).ok_or(ERROR_PATCH_NO_SEQUENCE)?;
        let expected = cached.get(index).map(|(id, _)| id.as_str());
        verify_pair(patch, &name, expected)?;
        for substorage in [name.clone(), format!("#{name}")] {
            let transform = embedded_transform(patch, &substorage)?;
            apply(
                &mut db,
                &transform,
                expected.is_none().then_some(&mut changes),
            )?;
            if !identity(&db) {
                return Err(unsupported("product code transition"));
            }
        }
    }
    changes.paths(&db, product, context)
}

/// Keep the contiguous MSIHANDLE elements valid until every handle in
/// this result is closed. The documented caller cleanup is MsiCloseHandle
/// for each element, including when callers close them out of order.
fn publish(paths: Vec<String>) -> Result<*mut MSIHANDLE, u32> {
    if paths.is_empty() {
        return Ok(null_mut());
    }
    let n = paths.len();
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    state
        .handles
        .try_reserve(n)
        .map_err(|_| ERROR_OUTOFMEMORY)?;
    state.owners.try_reserve(n).map_err(|_| ERROR_OUTOFMEMORY)?;
    state
        .file_record_arrays
        .try_reserve(n)
        .map_err(|_| ERROR_OUTOFMEMORY)?;
    let handles: Arc<[AtomicU32]> = (0..n).map(|_| AtomicU32::new(0)).collect();
    for (slot, path) in handles.iter().zip(paths) {
        let record = MsiRecord {
            fields: vec![FieldVal::Str(path)],
        };
        let handle = state.alloc(MsiObject::Record(record));
        state
            .file_record_arrays
            .insert(handle, Arc::clone(&handles));
        slot.store(handle, Ordering::Relaxed);
    }
    Ok(handles[0].as_ptr())
}

unsafe fn get_list<T: Copy + Default + PartialEq>(
    product: *const T,
    patches: *const T,
    count: *mut u32,
    records: *mut *mut MSIHANDLE,
    read: unsafe fn(*const T, usize) -> Option<String>,
) -> u32 {
    use crate::kernel32::memory::inaccessible;
    use std::mem::size_of;
    let result = (|| {
        let a = count as usize;
        let b = records as usize;
        if count.is_null()
            || records.is_null()
            || inaccessible(a, size_of::<u32>(), true).is_some()
            || inaccessible(b, size_of::<*mut MSIHANDLE>(), true).is_some()
            || (a < b.saturating_add(size_of::<*mut MSIHANDLE>())
                && b < a.saturating_add(size_of::<u32>()))
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let product = interchange::read_input(product, 39, read)?;
        if !is_valid_guid_braced(&product) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let list = interchange::read_input(patches, 32768, read)?;
        let patches: Vec<_> = list.split(';').map(str::trim).collect();
        if patches.len() > MAX_PATCHES || patches.iter().any(|name| !valid_absolute(name)) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let paths = paths(&product, &patches)?;
        let len = u32::try_from(paths.len()).map_err(|_| ERROR_OUTOFMEMORY)?;
        let data = publish(paths)?;
        records.write_unaligned(data);
        count.write_unaligned(len);
        Ok(())
    })();
    match result {
        Ok(()) => {
            set_error_record(None);
            ERROR_SUCCESS
        }
        Err(code) => {
            set_error_record(Some(MsiRecord {
                fields: vec![FieldVal::Null, FieldVal::Int(code as i32)],
            }));
            if code == ERROR_INVALID_PARAMETER {
                code
            } else {
                ERROR_FUNCTION_FAILED
            }
        }
    }
}

pub unsafe extern "win64" fn MsiGetPatchFileListA(
    product: LPCSTR,
    patches: LPCSTR,
    count: *mut u32,
    records: *mut *mut MSIHANDLE,
) -> u32 {
    get_list(
        product,
        patches,
        count,
        records,
        crate::strings::read_ansi_z_opt,
    )
}

pub unsafe extern "win64" fn MsiGetPatchFileListW(
    product: LPCWSTR,
    patches: LPCWSTR,
    count: *mut u32,
    records: *mut *mut MSIHANDLE,
) -> u32 {
    get_list(
        product,
        patches,
        count,
        records,
        crate::strings::read_wide_z_opt,
    )
}

#[cfg(test)]
mod tests;
