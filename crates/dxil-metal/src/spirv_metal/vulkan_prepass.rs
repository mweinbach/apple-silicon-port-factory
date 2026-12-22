//! Adapt Vulkan SPIR-V that Naga cannot import but Metal can execute.
//!
//! * `SPV_KHR_float_controls`: accept the modes Metal's safe math profile already
//!   provides and report `RoundingModeRTZ 16`, which needs an MSL 4.1 compiler option.
//!   Any other mode fails instead of being dropped.
//! * `Dim = Buffer` images: import them as one-dimensional images, whose generated
//!   `read`, `write` and `get_width` calls are the same as for `metal::texture_buffer`,
//!   then restore the type in the emitted source.

use super::{decline, invalid};
use crate::{spirv_metal::spv::instructions, Error};
use spirv::{Capability, Decoration, Dim, ExecutionMode, FPRoundingMode, ImageOperands, Op};
use std::borrow::Cow;
use std::collections::BTreeSet;

const FLOAT_CONTROLS: &str = "SPV_KHR_float_controls";

pub(super) struct Adapted<'a> {
    pub words: Cow<'a, [u32]>,
    /// Compile with round-toward-zero `f32` to `f16` conversion.
    pub rtz_half: bool,
    texel_buffers: bool,
}

fn literal(words: &[u32]) -> String {
    words
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .take_while(|&b| b != 0)
        .map(char::from)
        .collect()
}

fn needs_adapt(words: &[u32]) -> bool {
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::Extension), [_, name @ ..]) if literal(name) == FLOAT_CONTROLS => return true,
            (Some(Op::Capability), &[_, cap])
                if matches!(
                    Capability::from_u32(cap),
                    Some(
                        Capability::DenormPreserve
                            | Capability::DenormFlushToZero
                            | Capability::SignedZeroInfNanPreserve
                            | Capability::RoundingModeRTE
                            | Capability::RoundingModeRTZ
                            | Capability::SampledBuffer
                            | Capability::ImageBuffer
                    )
                ) =>
            {
                return true;
            }
            (Some(Op::ExecutionMode), &[_, _, mode, _])
                if matches!(
                    ExecutionMode::from_u32(mode),
                    Some(
                        ExecutionMode::DenormPreserve
                            | ExecutionMode::DenormFlushToZero
                            | ExecutionMode::SignedZeroInfNanPreserve
                            | ExecutionMode::RoundingModeRTE
                            | ExecutionMode::RoundingModeRTZ
                    )
                ) =>
            {
                return true;
            }
            (Some(Op::Decorate), &[_, _, d, _]) if d == Decoration::FPRoundingMode as u32 => {
                return true;
            }
            (Some(Op::TypeImage), [_, _, _, dim, ..]) if *dim == Dim::DimBuffer as u32 => {
                return true;
            }
            _ => {}
        }
    }
    false
}

pub(super) fn adapt<'a>(words: &'a [u32], entry: &str) -> Result<Adapted<'a>, Error> {
    if !needs_adapt(words) {
        return Ok(Adapted {
            words: Cow::Borrowed(words),
            rtz_half: false,
            texel_buffers: false,
        });
    }
    let mut out_words = Vec::with_capacity(words.len());
    out_words.extend_from_slice(&words[..5]);
    let mut rtz_half = false;
    let mut texel_buffers = false;
    let selected: Vec<u32> = instructions(words)
        .filter(|(_, op, w)| *op == Some(Op::EntryPoint) && w.len() > 3 && literal(&w[3..]) == entry)
        .map(|(_, _, w)| w[2])
        .collect();
    let mut nearest_even = false;
    let mut line_images = false;
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::Extension), [_, name @ ..]) if literal(name) == FLOAT_CONTROLS => continue,
            (Some(Op::Capability), &[head, cap]) => match Capability::from_u32(cap) {
                Some(
                    Capability::DenormPreserve
                    | Capability::DenormFlushToZero
                    | Capability::SignedZeroInfNanPreserve
                    | Capability::RoundingModeRTE
                    | Capability::RoundingModeRTZ,
                ) => continue,
                Some(Capability::SampledBuffer) => {
                    out_words.extend([head, Capability::Sampled1D as u32]);
                    continue;
                }
                Some(Capability::ImageBuffer) => {
                    out_words.extend([head, Capability::Image1D as u32]);
                    continue;
                }
                _ => {}
            },
            (Some(Op::ExecutionMode), &[_, id, mode, width]) => {
                use ExecutionMode as M;
                let mode = M::from_u32(mode);
                if matches!(
                    mode,
                    Some(
                        M::DenormPreserve
                            | M::DenormFlushToZero
                            | M::SignedZeroInfNanPreserve
                            | M::RoundingModeRTE
                            | M::RoundingModeRTZ
                    )
                ) {
                    if selected.contains(&id) {
                        match (mode, width) {
                            (Some(M::SignedZeroInfNanPreserve), 16 | 32) => {}
                            (Some(M::RoundingModeRTE), 16) => nearest_even = true,
                            (Some(M::RoundingModeRTE), 32) => {}
                            (Some(M::RoundingModeRTZ), 16) => rtz_half = true,
                            _ => {
                                return Err(decline(format!(
                                    "float control {mode:?} for {width}-bit values has no Metal equivalent"
                                )))
                            }
                        }
                    }
                    continue;
                }
            }
            (Some(Op::Decorate), &[_, _, d, value]) if d == Decoration::FPRoundingMode as u32 => {
                match FPRoundingMode::from_u32(value) {
                    Some(FPRoundingMode::RTE) => nearest_even = true,
                    Some(FPRoundingMode::RTZ) => rtz_half = true,
                    _ => {
                        return Err(decline(format!(
                            "FPRoundingMode {value} has no Metal equivalent"
                        )))
                    }
                }
                continue;
            }
            (Some(Op::TypeImage), [_, _, _, dim, ..]) => {
                line_images |= *dim == Dim::Dim1D as u32;
                if *dim == Dim::DimBuffer as u32 {
                    texel_buffers = true;
                    let at = out_words.len();
                    out_words.extend_from_slice(w);
                    out_words[at + 3] = Dim::Dim1D as u32;
                    continue;
                }
            }
            _ => {}
        }
        out_words.extend_from_slice(w);
    }
    if rtz_half && nearest_even {
        return Err(decline(
            "one shader requests both nearest-even and toward-zero half conversion",
        ));
    }
    if texel_buffers && line_images {
        return Err(decline("texel buffers together with 1D images"));
    }
    if texel_buffers {
        out_words = add_fetch_levels(&out_words)?;
    }
    Ok(Adapted {
        words: Cow::Owned(out_words),
        rtz_half,
        texel_buffers,
    })
}

/// Texel buffer fetches have no level. Naga's 1D images require one, so name level zero.
fn add_fetch_levels(words: &[u32]) -> Result<Vec<u32>, Error> {
    let zero = words[3];
    let mut out = words[..5].to_vec();
    let mut images = BTreeSet::new();
    let mut values = BTreeSet::new();
    let mut declared = false;
    for (_, op, w) in instructions(words) {
        if op == Some(Op::TypeImage) {
            images.insert(w[1]);
        }
        if w.len() > 2 && images.contains(&w[1]) {
            values.insert(w[2]);
        }
        if op == Some(Op::ImageFetch) && w.len() == 5 && values.contains(&w[3]) {
            if !declared {
                return Err(invalid("texel fetch without a 32-bit integer type"));
            }
            out.push((7 << 16) | Op::ImageFetch as u32);
            out.extend_from_slice(&w[1..]);
            out.extend([ImageOperands::LOD.bits(), zero]);
            continue;
        }
        out.extend_from_slice(w);
        if !declared && op == Some(Op::TypeInt) && w[2] == 32 {
            out.extend([(4 << 16) | Op::Constant as u32, w[1], zero, 0]);
            out[3] = zero + 1;
            declared = true;
        }
    }
    Ok(out)
}

impl Adapted<'_> {
    /// Restore the Metal texel buffer type after emission.
    pub fn finish(&self, msl: &mut String) -> Result<(), Error> {
        if !self.texel_buffers {
            return Ok(());
        }
        if !msl.contains("texture1d<") {
            return Err(invalid("texel buffer import lost its Metal texture type"));
        }
        // Metal has no sampled access for texel buffers.
        let mut rest = msl.as_str();
        let mut out = String::with_capacity(msl.len());
        while let Some(at) = rest.find("texture1d<") {
            out.push_str(&rest[..at]);
            let end = rest[at..]
                .find('>')
                .map(|n| at + n)
                .ok_or_else(|| invalid("unterminated Metal texture type"))?;
            out.push_str("texture_buffer<");
            out.push_str(&rest[at + "texture1d<".len()..end].replace("access::sample", "access::read"));
            rest = &rest[end..];
        }
        out.push_str(rest);
        // The level zero bounds test is always true and has no texel buffer spelling.
        const LEVELS: &str = ".get_num_mip_levels() && ";
        while let Some(at) = out.find(LEVELS) {
            let start = out[..at]
                .rfind("uint(0")
                .filter(|&s| !out[s..at].contains(';'))
                .ok_or_else(|| invalid("unexpected texel buffer level test"))?;
            out.replace_range(start..at + LEVELS.len(), "");
        }
        *msl = out;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        spirv_metal::{
            vulkan::{compile_offline, translate, StageOptions},
            MetalTarget, MetalToolchain,
        },
        ShaderStage,
    };

    fn spirv(wgsl: &str) -> Vec<u32> {
        let m = naga::front::wgsl::parse_str(wgsl).unwrap();
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&m)
        .unwrap();
        let opts = naga::back::spv::Options {
            lang_version: (1, 4),
            ..Default::default()
        };
        naga::back::spv::write_vec(&m, &info, &opts, None).unwrap()
    }

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn string(s: &str) -> Vec<u32> {
        let mut b = s.as_bytes().to_vec();
        b.resize(b.len() / 4 * 4 + 4, 0);
        b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
    }

    fn push(out: &mut Vec<u32>, op: Op, args: &[u32]) {
        out.push((args.len() as u32 + 1) << 16 | op as u32);
        out.extend_from_slice(args);
    }

    /// Declare float controls on the only entry point.
    fn with_modes(words: &[u32], modes: &[(ExecutionMode, u32)]) -> Vec<u32> {
        let mut out = words[..5].to_vec();
        push(&mut out, Op::Capability, &[Capability::RoundingModeRTZ as u32]);
        let mut extended = false;
        let mut entry = 0;
        for (_, op, w) in instructions(words) {
            if op == Some(Op::EntryPoint) {
                entry = w[2];
            }
            if !extended && op != Some(Op::Capability) {
                push(&mut out, Op::Extension, &string(FLOAT_CONTROLS));
                extended = true;
            }
            if op == Some(Op::ExecutionMode) {
                for &(m, width) in modes {
                    push(&mut out, Op::ExecutionMode, &[entry, m as u32, width]);
                }
            }
            out.extend_from_slice(w);
        }
        out
    }

    const HALF: &str = "@group(0) @binding(0) var<storage, read_write> d: array<u32>;
        @compute @workgroup_size(1) fn main() { d[1] = pack2x16float(vec2(bitcast<f32>(d[0]), 0.0)); }";

    fn options() -> StageOptions {
        StageOptions::from_parts("main".into(), vec![], true, false, false).unwrap()
    }

    #[test]
    fn float_controls_are_honored_or_rejected() {
        use ExecutionMode as M;
        let base = spirv(HALF);
        assert!(!adapt(&base, "main").unwrap().rtz_half);
        let rtz = with_modes(&base, &[(M::RoundingModeRTZ, 16), (M::RoundingModeRTE, 32)]);
        let a = adapt(&rtz, "main").unwrap();
        assert!(a.rtz_half);
        assert_eq!(a.words, base, "only float control declarations are removed");
        assert!(!adapt(&rtz, "other").unwrap().rtz_half);
        for bad in [
            &[(M::RoundingModeRTZ, 32)][..],
            &[(M::DenormPreserve, 32)],
            &[(M::RoundingModeRTZ, 16), (M::RoundingModeRTE, 16)],
        ] {
            assert!(adapt(&with_modes(&base, bad), "main").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn texel_buffers_use_the_metal_buffer_texture_type() {
        let msl = translate(
            &bytes(&texel_buffer_module()),
            ShaderStage::Compute,
            &options(),
            MetalTarget::macos(26, 0).msl,
        )
        .unwrap();
        let src = msl.shader.msl_source();
        assert!(src.contains("texture_buffer<float, metal::access::read>"), "{src}");
        assert!(src.contains("texture_buffer<uint, metal::access::write>"), "{src}");
        assert!(!src.contains("texture1d") && !src.contains("mip_levels"), "{src}");
    }

    /// WGSL has no texel buffers. Author 1D images, then change only the dimension.
    fn texel_buffer_module() -> Vec<u32> {
        let mut words = spirv(
            "@group(0) @binding(0) var src: texture_1d<f32>;
             @group(0) @binding(1) var dst: texture_storage_1d<r32uint, write>;
             @compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
                 textureStore(dst, id.x, vec4(u32(textureLoad(src, id.x, 0).y)));
             }",
        );
        let edits: Vec<_> = instructions(&words)
            .filter_map(|(at, op, w)| match (op, w) {
                (Some(Op::TypeImage), _) => Some((at + 3, Dim::DimBuffer as u32)),
                (Some(Op::Capability), &[_, c]) if c == Capability::Sampled1D as u32 => {
                    Some((at + 1, Capability::SampledBuffer as u32))
                }
                (Some(Op::Capability), &[_, c]) if c == Capability::Image1D as u32 => {
                    Some((at + 1, Capability::ImageBuffer as u32))
                }
                _ => None,
            })
            .collect();
        for (at, v) in edits {
            words[at] = v;
        }
        let mut out = words[..5].to_vec();
        for (_, op, w) in instructions(&words) {
            if op == Some(Op::ImageFetch) {
                push(&mut out, Op::ImageFetch, &w[1..5]);
            } else {
                out.extend_from_slice(w);
            }
        }
        out
    }

    #[test]
    #[ignore = "requires Xcode Metal tools"]
    fn adapted_modules_compile_offline() {
        let tools = MetalToolchain::discover(MetalTarget::macos(27, 0)).unwrap();
        compile_offline(&bytes(&texel_buffer_module()), ShaderStage::Compute, &options(), &tools)
            .unwrap();
        let base = spirv(HALF);
        let rtz = with_modes(&base, &[(ExecutionMode::RoundingModeRTZ, 16)]);
        let a = compile_offline(&bytes(&base), ShaderStage::Compute, &options(), &tools).unwrap();
        let b = compile_offline(&bytes(&rtz), ShaderStage::Compute, &options(), &tools).unwrap();
        assert_ne!(a.metallib, b.metallib);
        let old = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
        assert!(compile_offline(&bytes(&rtz), ShaderStage::Compute, &options(), &old).is_err());
    }
}
