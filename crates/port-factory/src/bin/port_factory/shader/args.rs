use super::*;
use dxil_metal::{
    native::parse_target,
    spirv_metal::{MetalSlot, MetalTarget, ShaderOptions},
    ShaderStage,
};
use std::collections::{BTreeMap, HashSet};

pub const HELP: &str = "usage: port-factory shader-convert INPUT [options]

Select one original shader
  --entry NAME, -e NAME        Source entry, or recorded Metal name for compiled input
  --stage STAGE                vertex, fragment, compute, mesh, amplification, geometry,
                               hull, domain or a ray stage. Short names such as vs/ps/cs work
  --offset N                   Embedded PE shader at this byte offset (decimal or 0x...)
  --compiler NAME              DXIL/SM4-5 use native (default, strict), msc (reference) or prefer-native
                               SM1-3 uses native, including in mixed caches. SPIR-V/WGSL use naga.
                               GLSL uses naga (Vulkan-style default) or opengl (desktop GL stage).
                               MSL uses metal
  --root-signature FILE        Exact global root from DXBC (RTS0 or library RDAT), or bare RTS0
  --covering-root              Request a diagnostic layout inferred from resource metadata
  --linear                     Explicitly omit the root. Requires a compatible compiler
  --target OS-VERSION          macos-27.0, ios-26.0 or ios-simulator-26.0
  --sdk SDK --deployment X.Y   Equivalent SDK spelling (macosx, iphoneos, iphonesimulator)

Choose outputs
  --out FILE, -o FILE          Metal library
  --msl-out FILE, --msl FILE   Generated MSL or original Metal source. Unavailable from MSC
  --msl-only                   Stop after translation without Apple tools. Defaults to native
                               for Direct3D. Prints MSL when --msl-out is omitted
  --source-out FILE            Exact selected input, including extracted PE shader bytes
  --root-out FILE              Serialize the chosen global root as a reusable DXBC signature
  --aw2s-out FILE              Export a runtime cache record or preserve an existing one
  --reflection-out FILE        Write the complete JSON build report
  --json                       Emit the v1 JSON envelope, including diagnostics on failure

Frontend options
  --constant ID=NUMBER         Naga specialization by numeric ID or unnumbered WGSL name
  --bind SET:BINDING=KIND:N    Assign a Naga buffer, texture or sampler slot. Repeat as needed
  --push-buffer N              Push constant slot (default 30)
  --sizes-buffer N             Runtime array lengths slot (default 29)
  --flip-spirv-y               Flip SPIR-V vertex position Y
  --point-size                 Request point size for a Naga vertex entry
  --no-optimize                Disable optional Naga, OpenGL or SM1-3 passes
  --spirv-out FILE             Separate SPIR-V cleanup only. Combine with --offset or --json

An embedded signature wins unless you override it. Otherwise MSC keeps its historical
diagnostic covering layout when available. No failed layout is retried.
Use --compiler naga for explicit entry selection and checked indexing. Original SPIR-V
and WGSL invocations retain first-entry selection and unchecked indexing.
For desktop GL use --compiler opengl with main and a vertex, fragment or compute stage.
The GL layout is fixed. Use --json for guest locations, uniforms, blocks and Metal slots.
Before dispatch, set each reported threadgroup memory length at the listed index.
A .metallib can only be copied. A verified .aw2s can be extracted or copied unchanged.
Use shader-inspect to inspect these files without writing. See docs/OFFLINE_SHADERS.md.";

#[derive(Default)]
pub struct Args<'a> {
    pub input: PathBuf,
    pub offset: Option<usize>,
    pub compiler: Option<&'a str>,
    pub target: Option<(String, MetalTarget)>,
    pub root_file: Option<&'a Path>,
    pub covering: bool,
    pub linear: bool,
    pub shader: ShaderOptions,
    pub naga_option: Option<&'a str>,
    pub legacy_naga: bool,
    pub msl_only: bool,
    pub json: bool,
    pub outputs: BTreeMap<&'a str, &'a Path>,
}

fn stage(s: &str) -> Result<ShaderStage> {
    use ShaderStage::*;
    Ok(match s.to_ascii_lowercase().as_str() {
        "vertex" | "vert" | "vs" => Vertex,
        "fragment" | "pixel" | "frag" | "ps" | "fs" => Fragment,
        "compute" | "comp" | "cs" => Compute,
        "mesh" | "ms" => Mesh,
        "amplification" | "object" | "as" => Amplification,
        "geometry" | "gs" => Geometry,
        "hull" | "hs" => Hull,
        "domain" | "ds" => Domain,
        "closesthit" | "closest-hit" => ClosestHit,
        "intersection" => Intersection,
        "anyhit" | "any-hit" => AnyHit,
        "miss" => Miss,
        "raygeneration" | "raygen" => RayGeneration,
        "callable" => Callable,
        "stage-in" => StageIn,
        "stream-out" => StreamOut,
        _ => return Err(usage_err(format!("unknown shader stage {s:?}"))),
    })
}

fn slot(s: &str) -> Result<u8> {
    s.parse()
        .map_err(|_| usage_err(format!("expected a Metal slot number, got {s:?}")))
}

pub(super) fn offset(raw: &str) -> Result<usize> {
    match raw.strip_prefix("0x") {
        Some(hex) => usize::from_str_radix(hex, 16),
        None => raw.parse(),
    }
    .map_err(|_| usage_err(format!("invalid PE offset {raw:?}")))
}

fn bind(options: &mut ShaderOptions, s: &str) -> Result<()> {
    let bad = || usage_err("--bind requires SET:BINDING=buffer:N, texture:N or sampler:N");
    let (source, dest) = s.split_once('=').ok_or_else(bad)?;
    let (set, binding) = source.split_once(':').ok_or_else(bad)?;
    let key = (
        set.parse().map_err(|_| bad())?,
        binding.parse().map_err(|_| bad())?,
    );
    let (kind, n) = dest.split_once(':').ok_or_else(bad)?;
    let dest = match kind {
        "buffer" => MetalSlot::Buffer(slot(n)?),
        "texture" => MetalSlot::Texture(slot(n)?),
        "sampler" => MetalSlot::Sampler(slot(n)?),
        _ => return Err(bad()),
    };
    if options.bindings.slots.insert(key, dest).is_some() {
        return Err(usage_err(format!("duplicate --bind for {source}")));
    }
    Ok(())
}

fn constant(options: &mut ShaderOptions, s: &str) -> Result<()> {
    let bad = || usage_err("--constant requires ID=NUMBER with a finite numeric value");
    let (name, value) = s.split_once('=').ok_or_else(bad)?;
    let value = value.parse::<f64>().map_err(|_| bad())?;
    if name.is_empty() || !value.is_finite() {
        return Err(bad());
    }
    if options.constants.insert(name.into(), value).is_some() {
        return Err(usage_err(format!("duplicate --constant for {name}")));
    }
    Ok(())
}

fn destination(
    target: Option<&str>,
    sdk: Option<&str>,
    deployment: Option<&str>,
) -> Result<Option<(String, MetalTarget)>> {
    let text = match (target, sdk, deployment) {
        (None, None, None) => return Ok(None),
        (Some(t), None, None) => t.to_owned(),
        (None, Some(sdk), Some(v)) => {
            let platform = match sdk {
                "macosx" => "macos",
                "iphoneos" => "ios",
                "iphonesimulator" => "ios-simulator",
                _ => return Err(usage_err(format!("unknown SDK {sdk:?}"))),
            };
            format!("{platform}-{v}")
        }
        _ => {
            return Err(usage_err(
                "use either --target OS-VERSION or --sdk SDK with --deployment X.Y",
            ))
        }
    };
    let parsed = parse_target(&text).map_err(|e| usage_err(e.to_string()))?;
    Ok(Some((text, parsed)))
}

pub fn parse(args: &[String]) -> Result<Args<'_>> {
    let mut out = Args {
        legacy_naga: true,
        ..Default::default()
    };
    let (mut target, mut sdk, mut deployment) = (None, None, None);
    let mut seen = HashSet::new();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let flag = match arg {
            "-o" => "--out",
            "-e" => "--entry",
            "--msl" => "--msl-out",
            "--root" => "--root-signature",
            "--min-os" => "--deployment",
            p if !p.starts_with('-') => {
                if !out.input.as_os_str().is_empty() {
                    return Err(usage_err("shader-convert accepts exactly one input"));
                }
                out.input = PathBuf::from(p);
                continue;
            }
            flag => flag,
        };
        if !seen.insert(flag) && !matches!(flag, "--constant" | "--bind") {
            return Err(usage_err(format!("duplicate {flag}")));
        }
        let mut value = || {
            args.next()
                .filter(|s| !s.is_empty() && !s.starts_with('-'))
                .ok_or_else(|| usage_err(format!("{flag} requires a value")))
        };
        match flag {
            "--json" => out.json = true,
            "--msl-only" => out.msl_only = true,
            "--root-signature" => out.root_file = Some(Path::new(value()?)),
            "--covering-root" => out.covering = true,
            "--linear" => out.linear = true,
            "--entry" => out.shader.entry_point = Some(value()?.into()),
            "--offset" => out.offset = Some(offset(value()?)?),
            "--out" | "--msl-out" | "--source-out" | "--root-out" | "--aw2s-out"
            | "--reflection-out" | "--spirv-out" => {
                out.outputs.insert(flag, Path::new(value()?));
            }
            _ => {
                out.legacy_naga = false;
                match flag {
                    "--compiler" => out.compiler = Some(value()?),
                    "--target" => target = Some(value()?),
                    "--sdk" => sdk = Some(value()?),
                    "--deployment" => deployment = Some(value()?),
                    "--stage" => out.shader.stage = Some(stage(value()?)?),
                    "--constant" => constant(&mut out.shader, value()?)?,
                    "--bind" => bind(&mut out.shader, value()?)?,
                    "--push-buffer" => out.shader.bindings.push_constant_buffer = slot(value()?)?,
                    "--sizes-buffer" => out.shader.bindings.sizes_buffer = slot(value()?)?,
                    "--flip-spirv-y" => out.shader.flip_spirv_y = true,
                    "--point-size" => out.shader.point_size = true,
                    "--no-optimize" => out.shader.optimize = false,
                    _ => return Err(usage_err(format!("unknown shader-convert option {flag:?}"))),
                }
            }
        }
    }
    if out.input.as_os_str().is_empty() {
        return Err(usage_err(
            "shader-convert requires INPUT. See shader-convert --help",
        ));
    }
    if usize::from(out.root_file.is_some()) + usize::from(out.covering) + usize::from(out.linear)
        > 1
    {
        return Err(usage_err(
            "choose only one of --root-signature, --covering-root or --linear",
        ));
    }
    if out.msl_only && (seen.contains("--out") || seen.contains("--aw2s-out")) {
        return Err(usage_err("--msl-only cannot emit --out or --aw2s-out"));
    }
    if seen.contains("--spirv-out")
        && seen
            .iter()
            .any(|s| !matches!(*s, "--spirv-out" | "--json" | "--offset"))
    {
        return Err(usage_err(
            "--spirv-out performs standalone cleanup and accepts only --offset and --json",
        ));
    }
    out.target = destination(target, sdk, deployment)?;
    // An explicitly requested slot can equal Naga's default. Preserve the
    // request so other compilers still reject it.
    out.naga_option = [
        "--constant",
        "--bind",
        "--push-buffer",
        "--sizes-buffer",
        "--flip-spirv-y",
        "--point-size",
    ]
    .into_iter()
    .find(|flag| seen.contains(flag));
    Ok(out)
}
