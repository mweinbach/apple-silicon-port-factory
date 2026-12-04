//! Write the project-owned inputs from docs/OFFLINE_SHADERS.md to a new directory.
#[path = "shader_inputs/sources.rs"]
mod sources;

use anyhow::{ensure, Context, Result};
use dxil_metal::{spirv_metal::sample_vulkan_compute_spirv, RootSignatureDesc};
use sources::*;
use std::{env, fs, path::PathBuf};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let dir = PathBuf::from(args.next().context("usage: shader_inputs NEW_DIRECTORY")?);
    ensure!(args.next().is_none(), "expected exactly one destination");
    fs::create_dir(&dir).with_context(|| format!("create a new directory at {}", dir.display()))?;
    let root = RootSignatureDesc::covering_dxil(DXIL).context("missing fixture bindings")?;
    fs::write(dir.join("sample.dxil"), DXIL)?;
    fs::write(dir.join("sample.root"), root.to_blob())?;
    fs::write(dir.join("guard.dxil"), GUARD)?;
    fs::write(dir.join("guard.root"), guard_root())?;
    fs::write(dir.join("group.dxbc"), sm5())?;
    fs::write(dir.join("pixel.pso"), sm1())?;
    fs::write(dir.join("empty.spv"), sample_vulkan_compute_spirv())?;
    fs::write(dir.join("store.spv"), words(VULKAN_COMPUTE))?;
    fs::write(dir.join("store.wgsl"), WGSL)?;
    fs::write(dir.join("store.comp"), GLSL)?;
    fs::write(dir.join("desktop-cs.glsl"), GL_COMPUTE)?;
    fs::write(dir.join("desktop-vs.glsl"), GL_VERTEX)?;
    fs::write(dir.join("desktop-fs.glsl"), GL_FRAGMENT)?;
    fs::write(dir.join("functions.metal"), MSL)?;
    Ok(())
}
