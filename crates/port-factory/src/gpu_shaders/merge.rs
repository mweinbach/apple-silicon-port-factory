//! Combine closed capture directories before compiling or packaging them.
//! Use the same readers and content-addressed exporters as the player.

use crate::{
    bundle_codesign::{hex_encode, sha256_file},
    bundle_common::TempDirGuard,
};
use anyhow::{ensure, Context, Result};
use dxil_metal::{
    manifest::Manifest,
    pso_manifest::{export_portable_manifests, PortablePsoManifest, RECORDS_FILE},
};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

pub struct Stream {
    pub file: PathBuf,
    pub sha256: String,
    pub records: usize,
}

pub struct Merged {
    pub inputs: Vec<Stream>,
    pub output: Stream,
    pub blobs: usize,
}

fn digest(file: &Path) -> Result<String> {
    ensure!(
        fs::symlink_metadata(file)?.is_file(),
        "expected a regular record file at {}",
        file.display()
    );
    Ok(hex_encode(&sha256_file(file)?))
}

// Exporters can recover valid prefixes and skip incomplete recipes during
// development. Here every input stream must decode completely and every
// distinct request must survive export, in first-seen order.
fn collect<T: Eq>(
    dirs: &[PathBuf],
    dst: &Path,
    name: &str,
    read: impl Fn(&Path) -> Result<Vec<T>>,
    key: impl Fn(&T) -> u128,
    export: impl FnOnce() -> Result<usize>,
) -> Result<Merged> {
    let mut inputs = Vec::new();
    let mut entries = Vec::new();
    let mut positions = HashMap::new();
    for dir in dirs {
        let file = dir.join(name);
        let sha256 = digest(&file).with_context(|| format!("hash {}", file.display()))?;
        let records = read(dir).with_context(|| format!("read {}", file.display()))?;
        inputs.push(Stream {
            file,
            sha256,
            records: records.len(),
        });
        for record in records {
            let id = key(&record);
            let i = *positions.entry(id).or_insert(entries.len());
            if i == entries.len() {
                entries.push(record);
            } else {
                ensure!(
                    entries[i] == record,
                    "conflicting records for {id:032x} in {}",
                    dir.display()
                );
            }
        }
    }
    let blobs = export()?;
    ensure!(
        read(dst)? == entries,
        "export changed or omitted records in {name}"
    );
    let file = dst.join(name);
    let output = Stream {
        sha256: digest(&file)?,
        file,
        records: entries.len(),
    };
    Ok(Merged {
        inputs,
        output,
        blobs,
    })
}

/// Keep both outputs private until their record streams and referenced blobs
/// have passed verification. A valid copy of a blob may be in any supplied
/// directory of the same kind, as with the recorder's fallback directories.
pub fn captures(shaders: &[PathBuf], pipelines: &[PathBuf], out: &Path) -> Result<Vec<Merged>> {
    ensure!(
        !shaders.is_empty() || !pipelines.is_empty(),
        "supply at least one capture"
    );
    ensure!(
        !out.try_exists()?,
        "output already exists at {}",
        out.display()
    );
    let scratch = TempDirGuard::beside(out)?;
    let root = scratch.path().join("merged");
    let mut reports = Vec::new();
    if !shaders.is_empty() {
        let dst = root.join("shaders");
        reports.push(collect(
            shaders,
            &dst,
            "records.aw2m",
            |dir| Ok(Manifest::load_strict(dir)?.entries),
            |entry| entry.key,
            || Ok(Manifest::export_portable(shaders, &dst)?.1),
        )?);
    }
    if !pipelines.is_empty() {
        let dst = root.join("pso");
        reports.push(collect(
            pipelines,
            &dst,
            RECORDS_FILE,
            |dir| {
                let m = PortablePsoManifest::load(dir.to_owned()).map_err(anyhow::Error::msg)?;
                ensure!(m.clean_tail, "torn or corrupt pipeline records");
                Ok(m.entries)
            },
            |entry| entry.key,
            || {
                let m = export_portable_manifests(pipelines, &dst).map_err(anyhow::Error::msg)?;
                ensure!(
                    m.recipes_skipped_missing_blobs == 0,
                    "{} pipeline recipes lack verified blobs",
                    m.recipes_skipped_missing_blobs
                );
                Ok(m.blobs_copied)
            },
        )?);
    }
    for report in &mut reports {
        for input in &report.inputs {
            ensure!(
                digest(&input.file)? == input.sha256,
                "capture changed during merge at {}",
                input.file.display()
            );
        }
        report.output.file = out.join(report.output.file.strip_prefix(&root)?);
    }
    // Reserve the destination exclusively, including against concurrent
    // invocations. Rename over only the empty directory we just created.
    fs::create_dir(out).with_context(|| format!("reserve {}", out.display()))?;
    if let Err(e) = fs::rename(&root, out) {
        let _ = fs::remove_dir(out);
        return Err(e).with_context(|| format!("publish {}", out.display()));
    }
    Ok(reports)
}
