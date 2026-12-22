//! Portable Vulkan stage groups. Capture preserves original modules privately.
//! A player compares the complete requested interface and original module
//! digests before loading any compiled stage. It never imports a shader.
//!
//! The checksums cover accidental damage and mismatched inputs. Authenticate
//! the whole output directory as part of the enclosing signed application.

use crate::vulkan_shader::{ProgramRequest, StageRequest};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

mod build;
mod capture;
mod playback;
pub mod programs;
#[cfg(test)]
mod tests;

pub use build::rebuild;
pub use capture::{record_linked, record_request, Capture};
pub use playback::{Artifact, Group, Inventory, Store};

/// Same typed interface as the compiler, with each original module identified
/// by the SHA-256 of its little-endian SPIR-V bytes.
pub type Recipe = ProgramRequest<String>;

/// Filename at the root of a portable build. No original shaders are needed
/// there. The Windows application still supplies them to the bridge.
pub const INDEX: &str = "inventory.json";

fn invalid(reason: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.to_string())
}

/// Lowercase SHA-256 used for original modules, libraries and inventories.
pub fn digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(64);
    for byte in crate::air_tbuf::sha256(bytes) {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

pub(crate) fn check_digest(id: &str) -> io::Result<()> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(invalid("expected lowercase SHA-256"));
    }
    Ok(())
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn json(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut data = serde_json::to_vec(value).map_err(invalid)?;
    data.push(b'\n');
    Ok(data)
}

fn parse<T: DeserializeOwned + Serialize>(data: &[u8]) -> io::Result<T> {
    let value: T = serde_json::from_slice(data).map_err(invalid)?;
    // Reject duplicate map keys, reordered/missing fields, trailing bytes and
    // alternate encodings. The same serialized bytes are used for identity.
    if json(&value)? != data {
        return Err(invalid("noncanonical Vulkan record"));
    }
    Ok(value)
}

fn names(root: &Path) -> io::Result<BTreeSet<String>> {
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(invalid(format!(
            "expected a directory at {}",
            root.display()
        )));
    }
    fs::read_dir(root)?
        .map(|item| {
            let entry = item?;
            if !entry.file_type()?.is_file() {
                return Err(invalid(format!(
                    "unexpected non-file {}",
                    entry.path().display()
                )));
            }
            entry
                .file_name()
                .into_string()
                .map_err(|_| invalid("non-UTF-8 filename"))
        })
        .collect()
}

// All names supplied by the inventory are derived from validated digests.
fn read(root: &Path, name: &str) -> io::Result<Vec<u8>> {
    crate::pso_manifest::read_regular_file_nofollow(root, Path::new(name))
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", root.join(name).display())))
}

fn read_blob(root: &Path, id: &str, extension: &str) -> io::Result<Vec<u8>> {
    check_digest(id)?;
    let name = format!("{id}.{extension}");
    let data = read(root, &name)?;
    if digest(&data) != id {
        return Err(invalid(format!("{name} checksum mismatch")));
    }
    Ok(data)
}

fn put(root: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    let file = root.join(name);
    if !file.try_exists()? && !file.is_symlink() {
        crate::cache::write_atomic(&file, data)?;
        return Ok(());
    }
    if read(root, name)? != data {
        return Err(invalid(format!("conflicting data in {}", file.display())));
    }
    Ok(())
}

// Exhaustive destructuring deliberately makes new ABI fields a compile-time
// decision for both capture and playback.
fn map_modules<A, B>(
    request: &ProgramRequest<A>,
    mut map: impl FnMut(&A) -> io::Result<B>,
) -> io::Result<ProgramRequest<B>> {
    let ProgramRequest {
        driver,
        stages,
        sets,
        pushes,
        graphics,
    } = request;
    Ok(ProgramRequest {
        driver: driver.clone(),
        stages: stages
            .iter()
            .map(
                |StageRequest {
                     stage,
                     words,
                     entry,
                     specialization,
                 }| {
                    Ok(StageRequest {
                        stage: *stage,
                        words: map(words)?,
                        entry: entry.clone(),
                        specialization: specialization.clone(),
                    })
                },
            )
            .collect::<io::Result<_>>()?,
        sets: sets.clone(),
        pushes: pushes.clone(),
        graphics: graphics.clone(),
    })
}

fn recipe(request: &ProgramRequest) -> io::Result<Recipe> {
    map_modules(request, |words| Ok(digest(&bytes(words))))
}

/// Target-independent group key. No shader parsing or compiler discovery.
pub fn request_key(request: &ProgramRequest) -> io::Result<String> {
    Ok(digest(&json(&recipe(request)?)?))
}

fn check_recipe(id: &str, recipe: &Recipe) -> io::Result<()> {
    if digest(&json(recipe)?) != id {
        return Err(invalid(format!("wrong Vulkan request key {id}")));
    }
    let stages: Vec<_> = recipe.stages.iter().map(|s| s.stage).collect();
    if !matches!(
        (recipe.graphics.is_some(), stages.as_slice()),
        (false, [32]) | (true, [1] | [1, 16] | [16, 1])
    ) {
        return Err(invalid(format!("{id}: incomplete or unknown stage group")));
    }
    for stage in &recipe.stages {
        check_digest(&stage.words)?;
        let mut ids = BTreeSet::new();
        if stage.entry.is_empty()
            || stage.entry.contains('\0')
            || stage.specialization.iter().any(|&(i, _)| !ids.insert(i))
        {
            return Err(invalid(format!(
                "{id}: invalid entry or duplicate specialization"
            )));
        }
    }
    Ok(())
}

fn batch_keys(requests: &[&ProgramRequest]) -> io::Result<Vec<String>> {
    if requests.is_empty() {
        return Err(invalid("empty Vulkan batch"));
    }
    requests.iter().map(|r| request_key(r)).collect()
}

fn linked_keys<'a>(
    requests: &BTreeMap<String, impl Sized>,
    batches: &'a BTreeSet<Vec<String>>,
) -> io::Result<BTreeSet<&'a str>> {
    let mut linked = BTreeSet::new();
    for batch in batches {
        if batch.is_empty() {
            return Err(invalid("empty Vulkan batch record"));
        }
        for key in batch {
            if !requests.contains_key(key) {
                return Err(invalid(format!(
                    "batch references missing Vulkan group {key}"
                )));
            }
            linked.insert(key.as_str());
        }
    }
    Ok(linked)
}
