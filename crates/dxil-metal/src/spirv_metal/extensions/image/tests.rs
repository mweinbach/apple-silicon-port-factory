use super::*;
use crate::spirv_metal::{
    prepare, translate, MetalSlot, MetalTarget, ShaderOptions, ShaderSource, ShaderTranslation,
};
use fixtures::{bytes, fragment, sparse, Sample};
use spirv::{BuiltIn, Decoration as D};

mod fixtures;
#[cfg(all(target_os = "macos", feature = "metal"))]
mod gpu;

fn compile(words: &[u32], opts: &ShaderOptions) -> Result<ShaderTranslation, Error> {
    translate(
        ShaderSource::Spirv(&bytes(words)),
        opts,
        MetalTarget::macos(26, 0).msl,
    )
}

fn at(words: &[u32], find: Op) -> usize {
    instructions(words)
        .find(|(_, op, _)| *op == Some(find))
        .unwrap()
        .0
}

#[test]
fn fragment_input_is_internal_and_requires_a_real_buffer() {
    for density in [false, true] {
        let words = fragment(density);
        let t = compile(&words, &ShaderOptions::default()).unwrap();
        let c = FragmentContract::parse(&t.requirements()[FRAGMENT_REGIONS]).unwrap();
        assert_eq!(c.buffer, 0);
        assert_eq!(
            c.builtin,
            if density {
                FragmentBuiltin::FragSizeEXT
            } else {
                FragmentBuiltin::ShadingRateKHR
            }
        );
        assert!(t.bindings().resources.is_empty());
        assert!(t.translation().msl_source.contains("[[position]]"));
        assert!(!t.translation().msl_source.contains("[[user("));
        let mut opts = ShaderOptions::default();
        opts.bindings
            .slots
            .insert((u32::MAX, u32::MAX), MetalSlot::Buffer(4));
        assert!(compile(&words, &opts).is_err());
        opts.bindings.slots.clear();
        opts.limits.buffers = 0;
        assert!(compile(&words, &opts).is_err());
        for (old, new) in [
            ("\"buffer\":0", "\"buffer\":31"),
            ("origin_x", "origin_y"),
            ("replicate-scaled-region", "unknown"),
        ] {
            let bad = t.requirements()[FRAGMENT_REGIONS].replace(old, new);
            assert!(FragmentContract::parse(&bad).is_err());
        }
    }
    assert!(FragmentContract::parse(r#"{"builtin":"FragSizeEXT","buffer":31}"#).is_err());
    assert!(
        FragmentContract::parse(r#"{"builtin":"FragSizeEXT","buffer":1,"unknown":1}"#).is_err()
    );
}

#[test]
fn reject_unimplemented_builtins_and_ambiguous_interfaces() {
    for replacement in [
        BuiltIn::PrimitiveShadingRateKHR,
        BuiltIn::FragInvocationCountEXT,
        BuiltIn::FragSizeEXT,
    ] {
        let mut w = fragment(false);
        let i = at(&w, Op::Decorate);
        w[i + 7] = replacement as u32;
        assert!(compile(&w, &ShaderOptions::default()).is_err());
    }
    let mut w = fragment(true);
    let i = at(&w, Op::Decorate);
    w[i + 3] = u32::MAX;
    assert!(compile(&w, &ShaderOptions::default()).is_err());
    let mut w = fragment(true);
    let i = at(&w, Op::EntryPoint);
    w[i + 1] = spirv::ExecutionModel::Vertex as u32;
    assert!(compile(&w, &ShaderOptions::default()).is_err());
    let mut w = fragment(true);
    let i = at(&w, Op::Decorate);
    w.splice(
        i..i,
        [
            (4 << 16) | Op::Decorate as u32,
            12,
            D::BuiltIn as u32,
            BuiltIn::SampleId as u32,
        ],
    );
    assert!(compile(&w, &ShaderOptions::default()).is_err());
    let mut w = fragment(true);
    let i = at(&w, Op::ExecutionMode);
    w.splice(
        i..i,
        [
            (3 << 16) | Op::ExecutionMode as u32,
            50,
            spirv::ExecutionMode::EarlyFragmentTests as u32,
        ],
    );
    assert!(compile(&w, &ShaderOptions::default()).is_err());
    let mut w = fragment(true);
    let i = at(&w, Op::Return);
    w[i] = (1 << 16) | Op::Kill as u32;
    assert!(compile(&w, &ShaderOptions::default()).is_err());
    let mut w = fragment(false);
    let i = at(&w, Op::EntryPoint);
    w[i + 5] = 12; // remove the built-in from the declared interface
    assert!(compile(&w, &ShaderOptions::default()).is_err());
}

#[test]
fn density_is_a_reciprocal_with_an_explicit_clamp_policy() {
    let fetch = |rg| FragmentRegion::density_rg8([0, 0], [8, 8], rg).map(|r| r.fragment);
    assert_eq!(fetch([128, 127]).unwrap(), [1, 2]);
    assert_eq!(fetch([64, 63]).unwrap(), [2, 4]);
    assert_eq!(fetch([1, 255]).unwrap(), [4, 1]);
    assert!(fetch([0, 255]).is_err());
    assert!(fetch([1, 0]).is_err());
}

#[test]
fn region_validation_precedes_every_draw_and_expands_all_channels() {
    let c = FragmentContract {
        builtin: FragmentBuiltin::ShadingRateKHR,
        buffer: 3,
    };
    let a = FragmentRegion::shading_rate([0, 0], [4, 4], 4).unwrap();
    let b = FragmentRegion::shading_rate([4, 0], [4, 4], 1).unwrap();
    let mut image = [[u32::MAX; 2]; 32];
    c.render([8, 4], &[a, b], &mut image, |d| {
        assert_eq!(d.buffer, 3);
        let [w, h] = d.physical_size;
        Ok((0..w * h).map(|i| [d.uniform[0] + i % w, i / w]).collect())
    })
    .unwrap();
    assert_eq!(image[3 + 3 * 8], [1, 3]);
    assert_eq!(image[6 + 3 * 8], [6, 1]);
    for regions in [
        vec![a],
        vec![a, a],
        vec![
            a,
            FragmentRegion {
                origin: [5, 0],
                ..b
            },
        ],
        vec![
            a,
            FragmentRegion {
                fragment: [3, 1],
                ..b
            },
        ],
        vec![
            a,
            FragmentRegion {
                size: [u32::MAX, 4],
                ..b
            },
        ],
    ] {
        assert!(c
            .render([8, 4], &regions, &mut image, |_| panic!(
                "invalid partition drew"
            ))
            .is_err());
    }
    assert!(c
        .render([8, 4], &[a, b], &mut image, |_| Ok(vec![]))
        .is_err());
    // A cell-aligned boundary can still cut a derivative quad in half.
    let one = FragmentRegion::shading_rate([0, 0], [2, 4], 4).unwrap();
    let rest = FragmentRegion::shading_rate([2, 0], [6, 4], 4).unwrap();
    assert!(c
        .render([8, 4], &[one, rest], &mut image, |_| panic!("split quad"))
        .is_err());
    for bits in [3, 12, 16, u32::MAX] {
        assert!(FragmentRegion::shading_rate([0; 2], [4; 2], bits).is_err());
    }
}

#[test]
fn requirements_follow_vulkan_rebinding_and_are_part_of_the_cache_key() {
    let bytes = bytes(&sparse(Sample::Level));
    let opts = ShaderOptions::default();
    let shader = prepare(ShaderSource::Spirv(&bytes), &opts).unwrap();
    assert!(shader.has_extensions());
    let mut layout = opts.bindings.clone();
    let msl = MetalTarget::macos(26, 0).msl;
    let a = shader.emit_vulkan(&layout, msl).unwrap();
    assert!(a
        .spirv_capabilities()
        .contains(&(Capability::SparseResidency as u32)));
    layout.slots.insert((2, 3), MetalSlot::Texture(5));
    let b = shader.emit_vulkan(&layout, msl).unwrap();
    assert_ne!(a.request_key(), b.request_key());
    assert_ne!(a.requirements(), b.requirements());
    let reflection: serde_json::Value =
        serde_json::from_str(&b.translation().reflection.json).unwrap();
    let r = &b.requirements()[SPARSE_TEXTURE];
    assert_eq!(
        reflection["requirements"][SPARSE_TEXTURE].as_str(),
        Some(r.as_str())
    );
    let image = sparse_images(r, false).unwrap()[0];
    assert_eq!(image.texture, 5);
    assert!(sparse_images(r, true).is_err());
    assert!(sparse_images(&r.replace("native-metal-tiles", "unknown"), false).is_err());
    for other in [
        SparseImage { set: 99, ..image },
        SparseImage {
            sampler: 16,
            ..image
        },
        SparseImage {
            texture: 1,
            ..image
        },
    ] {
        let bad = residency::encode(vec![image, other]).unwrap();
        assert!(sparse_images(&bad, false).is_err());
    }
    let mut old = msl;
    old.naga_lang_version = (2, 2);
    assert!(shader.emit_vulkan(&layout, old).is_err());
}

#[test]
fn sparse_preserves_ordinary_samples_slots_and_mask_operands() {
    for mode in [
        Sample::Level,
        Sample::Coarse,
        Sample::Offset,
        Sample::Gradient,
        Sample::Implicit,
        Sample::Bias,
    ] {
        for optimize in [false, true] {
            let mut opts = ShaderOptions {
                optimize,
                ..Default::default()
            };
            opts.bindings.slots.insert((2, 3), MetalSlot::Texture(7));
            opts.bindings.slots.insert((1, 4), MetalSlot::Sampler(6));
            let t = compile(&sparse(mode), &opts).unwrap();
            let contract: serde_json::Value =
                serde_json::from_str(&t.requirements()[SPARSE_TEXTURE]).unwrap();
            assert_eq!(
                contract["images"][0],
                serde_json::json!({
                    "set":2,"binding":3,"texture":7,"sampler_set":1,"sampler_binding":4,"sampler":6
                })
            );
            let src = &t.translation().msl_source;
            for op in [".sparse_sample(", ".resident()", ".value()", ".sample("] {
                assert_eq!(src.matches(op).count(), 1, "{src}");
            }
            let mut sparse_line = src.lines().filter(|s| s.contains(".sparse_sample("));
            let call = sparse_line.next().unwrap();
            assert!(
                call.contains(match mode {
                    Sample::Level | Sample::Coarse => "metal::level(",
                    Sample::Offset => "metal::int2(1, 0)",
                    Sample::Gradient => "metal::gradient2d(",
                    Sample::Implicit => ".sparse_sample(",
                    Sample::Bias => "metal::bias(",
                }),
                "{call}"
            );
        }
    }
}

#[test]
fn sparse_rejects_lost_semantics_before_library_compilation() {
    let opts = ShaderOptions::default();
    let mut w = sparse(Sample::Level);
    let i = at(&w, Op::ImageSparseSampleExplicitLod);
    w[i + 5] |= spirv::ImageOperands::MIN_LOD.bits();
    assert!(compile(&w, &opts).is_err());
    for x in [-9i32, -8, 7, 8] {
        let mut w = sparse(Sample::Offset);
        let i = instructions(&w)
            .find(|(_, op, words)| *op == Some(Op::Constant) && words[2] == 27)
            .unwrap()
            .0;
        w[i + 3] = x as u32;
        assert_eq!(compile(&w, &opts).is_ok(), (-8..=7).contains(&x));
    }
    let mut w = sparse(Sample::Level);
    let i = at(&w, Op::TypeImage);
    w[i + 5] = 1;
    assert!(compile(&w, &opts).is_err());
    let mut w = sparse(Sample::Level);
    let i = at(&w, Op::ImageSparseSampleExplicitLod);
    w[i] = (w[i] & !0xffff) | Op::ImageSparseFetch as u32;
    assert!(compile(&w, &opts).is_err());
    let mut w = sparse(Sample::Level);
    w[3] = crate::spirv_metal::MAX_ID_BOUND;
    assert!(compile(&w, &opts).is_err());
    let mut w = sparse(Sample::Level);
    let i = at(&w, Op::Decorate);
    let mut name = b"pfSparse80Intrinsic\0".to_vec();
    name.resize(name.len().next_multiple_of(4), 0);
    let mut args = vec![((2 + name.len() as u32 / 4) << 16) | Op::Name as u32, 50];
    args.extend(
        name.chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap())),
    );
    w.splice(i..i, args);
    assert!(compile(&w, &opts).is_err());
}
