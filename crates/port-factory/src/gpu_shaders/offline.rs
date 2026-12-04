//! File selection and output checks shared by the original API and the CLI.

use anyhow::{bail, Context, Result};
use dxil_metal::formats::{
    convert_raw_shader_to_metal, detect_shader_format, RawShaderConversion, ShaderFormatId,
};
use dxil_metal::{pe::extract_pe_shaders, spirv_metal::extract_pe_spirv_shaders};
use std::{collections::HashSet, fs, io::Write, path::Path};

pub struct ShaderInput {
    /// Original bytes of the selected shader, before any wrapping or translation.
    pub bytes: Vec<u8>,
    pub file_offset: Option<usize>,
}

/// Keep historical PE selection when the caller does not specify an offset.
/// Never try a second embedded shader if compilation of the selected one fails.
pub fn read_shader_input(input: &Path, offset: Option<usize>) -> Result<ShaderInput> {
    let bytes = fs::read(input).with_context(|| format!("read {}", input.display()))?;
    if detect_shader_format(Some(input), &bytes) != ShaderFormatId::PeEmbeddedContainer {
        if offset.is_some() {
            bail!("--offset requires a PE input");
        }
        return Ok(ShaderInput {
            bytes,
            file_offset: None,
        });
    }
    let name = input.display().to_string();
    let dxbc = extract_pe_shaders(&name, &bytes);
    let selected = match offset {
        Some(off) => dxbc.iter().position(|s| s.file_offset == off),
        None => dxbc
            .iter()
            .position(|s| !s.is_wave64)
            .or_else(|| (!dxbc.is_empty()).then_some(0)),
    };
    if let Some(i) = selected {
        let sh = dxbc.into_iter().nth(i).unwrap();
        return Ok(ShaderInput {
            bytes: sh.dxbc_bytes,
            file_offset: Some(sh.file_offset),
        });
    }
    if let Some(sh) = extract_pe_spirv_shaders(&name, &bytes)
        .into_iter()
        .find(|s| offset.is_none_or(|off| s.file_offset == off))
    {
        return Ok(ShaderInput {
            bytes: sh.spirv_bytes,
            file_offset: Some(sh.file_offset),
        });
    }
    bail!(
        "{} contains no matching embedded DXBC/DXIL or SPIR-V shader",
        input.display()
    )
}

#[cfg(unix)]
fn identity(file: &fs::File, _: &Path) -> Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn identity(_: &fs::File, path: &Path) -> Result<std::path::PathBuf> {
    Ok(path.canonicalize()?)
}

/// Open every destination before truncating anything. On a case-insensitive
/// volume two new names can refer to the same file even if neither existed.
pub fn write_shader_outputs(inputs: &[&Path], outputs: &[(&Path, &[u8])]) -> Result<()> {
    if outputs.is_empty() {
        return Ok(());
    }
    let mut used = HashSet::new();
    for input in inputs {
        used.insert(identity(&fs::File::open(input)?, input)?);
    }
    let mut created = Vec::new();
    let opened = outputs
        .iter()
        .map(|&(path, _)| -> Result<_> {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("create {}", parent.display()))?;
            }
            let file = if path.try_exists()? {
                if !path.is_file() {
                    bail!("expected an output file at {}", path.display());
                }
                fs::OpenOptions::new()
                    .write(true)
                    .open(path)
                    .with_context(|| format!("open {}", path.display()))?
            } else {
                let file = fs::File::create_new(path)
                    .with_context(|| format!("create {}", path.display()))?;
                created.push(path);
                file
            };
            if !used.insert(identity(&file, path)?) {
                bail!(
                    "shader output aliases an input or another output: {}",
                    path.display()
                );
            }
            Ok(file)
        })
        .collect::<Result<Vec<_>>>()
        .inspect_err(|_| {
            for path in created {
                let _ = fs::remove_file(path);
            }
        })?;
    for (mut file, (path, data)) in opened.into_iter().zip(outputs) {
        file.set_len(0)
            .and_then(|()| file.write_all(data))
            .with_context(|| format!("write {}", path.display()))?;
    }
    Ok(())
}

/// Original single-library API, including automatic embedded PE selection.
pub fn convert_shader_file(
    input_path: &Path,
    entry_point: Option<&str>,
    out_metallib: Option<&Path>,
    out_msl: Option<&Path>,
) -> Result<RawShaderConversion> {
    let input = read_shader_input(input_path, None)?;
    let conv = convert_raw_shader_to_metal(Some(input_path), &input.bytes, entry_point, None)?;
    let mut outputs = Vec::new();
    if let Some(file) = out_metallib {
        outputs.push((file, conv.compiled.metallib.as_slice()));
    }
    if let Some(file) = out_msl {
        let msl = conv
            .msl_source
            .as_ref()
            .context("the selected path has no MSL source")?;
        outputs.push((file, msl.as_bytes()));
    }
    write_shader_outputs(&[input_path], &outputs)?;
    Ok(conv)
}
