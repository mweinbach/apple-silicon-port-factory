//! File selection and output checks shared by the original API and the CLI.

use anyhow::{bail, Context, Result};
use dxil_metal::formats::{
    convert_raw_shader_to_metal, detect_shader_format, RawShaderConversion, ShaderFormatId,
};
use dxil_metal::{pe::extract_pe_shaders, spirv_metal::extract_pe_spirv_shaders};
use std::{collections::HashSet, fs, path::Path};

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

/// Check all destinations before writing any payload. In particular a missing
/// MSL result or an aliased sidecar must never overwrite the user's source.
pub fn write_shader_outputs(inputs: &[&Path], outputs: &[(&Path, &[u8])]) -> Result<()> {
    let mut used = HashSet::new();
    #[cfg(unix)]
    let mut ids = HashSet::new();
    #[cfg(unix)]
    let mut remember = |file: &Path| -> Result<bool> {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        Ok(ids.insert((meta.dev(), meta.ino())))
    };
    for input in inputs {
        used.insert(input.canonicalize()?);
        #[cfg(unix)]
        remember(input)?;
    }
    for (file, _) in outputs {
        let parent = file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        let name = file.file_name().context("expected an output filename")?;
        let dest = if file.exists() {
            if !file.is_file() {
                bail!("expected an output file at {}", file.display());
            }
            #[cfg(unix)]
            if !remember(file)? {
                bail!(
                    "shader output aliases an input or another output: {}",
                    file.display()
                );
            }
            file.canonicalize()?
        } else {
            if file.is_symlink() {
                bail!("dangling output symlink at {}", file.display());
            }
            parent.canonicalize()?.join(name)
        };
        if !used.insert(dest) {
            bail!(
                "shader output aliases an input or another output: {}",
                file.display()
            );
        }
    }
    for (file, data) in outputs {
        fs::write(file, data).with_context(|| format!("write {}", file.display()))?;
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
