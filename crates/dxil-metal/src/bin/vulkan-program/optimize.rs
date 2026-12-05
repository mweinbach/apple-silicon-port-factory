use super::{build, Result};
use dxil_metal::{
    spirv_metal::SPIRV_MAGIC_BE,
    vulkan_shader::{optimize_module, program},
    vulkan_store::{digest, programs},
};
use serde_json::{json, Value};
use std::{ffi::OsString, fs, io::Write, path::Path};

pub(super) fn run(input: &Path, args: &[OsString]) -> Result<Value> {
    let (output, tool, rules) = build::source_options(args, |flag, _| {
        Err(format!("unexpected or repeated optimize option {flag:?}").into())
    })?;
    let validate =
        |bytes: &[u8]| build::validate(tool, &rules.target_env, rules.scalar_block_layout, bytes);
    let raw = fs::read(input)?;
    validate(&raw)?;
    let words = programs::words(&raw)?;
    let entries = program::entries(&words)?;
    let optimized = optimize_module(&words)?;
    if program::entries(&optimized.words)? != entries {
        return Err("optimizer changed the entry list".into());
    }
    let big_endian = raw.starts_with(&SPIRV_MAGIC_BE.to_le_bytes());
    let bytes: Vec<u8> = optimized
        .words
        .into_iter()
        .flat_map(|w| {
            if big_endian {
                w.to_be_bytes()
            } else {
                w.to_le_bytes()
            }
        })
        .collect();
    validate(&bytes)?;
    // Never replace an original, including through a hard link or symlink.
    let mut file = fs::File::create_new(output)?;
    if let Err(e) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(output);
        return Err(e.into());
    }
    let entries: Vec<_> = entries
        .into_iter()
        .map(|(model, name)| json!({"model": model.map(|m| m as u32), "entry":name}))
        .collect();
    Ok(json!({
        "validation": rules, "entries": entries, "big_endian": big_endian,
        "original_sha256":digest(&raw), "original_bytes":raw.len(),
        "optimized_sha256":digest(&bytes), "optimized_bytes":bytes.len(),
        "changed":raw != bytes, "rewrites":optimized.rewrites,
    }))
}
