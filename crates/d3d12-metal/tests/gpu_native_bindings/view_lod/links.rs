//! Hold the root layout and the image slots constant while changing the
//! sample operands, sampler limits and descriptors visible at submission.
use super::*;
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{Binding, ResourceAccess, SamplerLod},
    root_signature::flags,
    CompileOptions, CompileRequest,
};

const PAIRS: &[u8] = include_bytes!("../../fixtures/view_lod.pairs.dxil");
const BOTH: &[u8] = include_bytes!("../../fixtures/view_lod.two_samplers.dxil");
const GATHER: &[u8] = include_bytes!("../../fixtures/view_lod.other_gather.dxil");
const MIXED: &[u8] = include_bytes!("../../fixtures/view_lod.mixed.dxil");
const RANGED: &[u8] = include_bytes!("../../fixtures/view_lod.ranged.dxil");

fn root(immutable: bool, direct: bool) -> Arc<RootSignature> {
    let (start, samplers) = if immutable {
        (
            5,
            vec![StaticSampler {
                shader_register: 3,
                max_lod: 4.,
                ..Default::default()
            }],
        )
    } else {
        (3, vec![])
    };
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 2, 0)]),
            Param::DescriptorTable(vec![range(Class::Sampler, start, 0, 6 - start, start)]),
        ],
        samplers,
    );
    if !direct {
        return rs;
    }
    let mut desc = rs.desc().clone();
    desc.flags = flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | flags::SAMPLER_HEAP_DIRECTLY_INDEXED;
    RootSignature::new_deferred(desc)
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Location {
    Table(u32),
    Static(u32),
    Heap(u32),
}
use Location::{Heap, Static, Table};

fn location(a: &ResourceAccess) -> Location {
    match a.binding {
        Binding::Table { .. } => Table(a.register),
        Binding::StaticSampler { .. } => Static(a.register),
        Binding::Heap { index } => Heap(index),
        _ => panic!("expected a descriptor"),
    }
}

fn check_variants(mut check_source: impl FnMut(&str)) {
    let options = CompileOptions::default();
    for (blob, immutable, expected, sites) in [
        (
            PAIRS,
            false,
            vec![(Table(0), vec![Table(5)]), (Table(1), vec![Table(3)])],
            2,
        ),
        (
            PAIRS,
            true,
            vec![(Table(0), vec![Table(5)]), (Table(1), vec![Static(3)])],
            2,
        ),
        (
            BOTH,
            false,
            vec![
                (Table(0), vec![Table(3), Table(5)]),
                (Table(1), vec![Table(3), Table(5)]),
            ],
            4,
        ),
        (
            GATHER,
            false,
            vec![(Table(0), vec![Table(5)]), (Table(1), vec![])],
            1,
        ),
        (
            MIXED,
            false,
            vec![(Table(0), vec![Heap(0)]), (Heap(2), vec![Table(5)])],
            2,
        ),
        (RANGED, false, vec![(Table(0), vec![Table(3)])], 1),
    ] {
        assert!(dxil_metal::dxbc::verify_checksum(blob));
        let rs = root(immutable, blob == MIXED);
        let t =
            dxil_metal::translate_native(&CompileRequest::new(blob, Some(&rs), &options)).unwrap();
        let NativeBindings::Dxil(rows) = t.bindings else {
            panic!()
        };
        let mut links = vec![];
        for image in rows.iter().filter(|a| a.sampled) {
            assert_eq!(image.fractional_lod, !image.heap_lod_samplers.is_empty());
            let mut samplers: Vec<_> = image
                .heap_lod_samplers
                .iter()
                .map(|&i| {
                    let s = &rows[i as usize];
                    assert_eq!(s.class, Class::Sampler);
                    if blob == RANGED {
                        assert_eq!(s.count, Some(3));
                        assert!(s.root_index.is_none());
                        assert_eq!(s.sampler_lod, SamplerLod::Gradient);
                    } else if blob == MIXED && matches!(s.binding, Binding::Heap { .. }) {
                        assert!(s.root_index.is_some());
                    }
                    location(s)
                })
                .collect();
            samplers.sort();
            links.push((location(image), samplers));
        }
        links.sort();
        assert_eq!(links, expected);
        assert_eq!(
            t.msl
                .matches("pf_requested = pf_max(as_type<float>(uint(t.meta)), pf_min(pf_hi, pf_requested))")
                .count(),
            sites
        );
        check_source(&t.msl);
    }
}

#[test]
fn proof_links_only_the_actual_sample_operands() {
    check_variants(|_| {});
}

#[test]
#[ignore = "requires the macOS, iOS and iOS Simulator Metal 4 toolchains"]
fn offline() {
    use dxil_metal::spirv_metal::{MetalTarget, MetalToolchain};
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        check_variants(|msl| {
            let library = tools
                .compile(msl)
                .unwrap_or_else(|e| panic!("{target:?} {e}"));
            assert!(library.starts_with(b"MTLB"));
        });
        eprintln!(
            "compiled the fixed image variants for {:?}",
            target.platform
        );
    }
}

fn linear() -> SamplerDesc {
    SamplerDesc {
        filter: 0x15,
        address: [1; 3],
        max_anisotropy: 1,
        ..state()
    }
}

// A malformed live plan must fail even with both image minima at zero.
// The ordinary cache decoder separately checks the serialized links.
fn missing_sampler_proof(d: &Draw, legacy: bool) {
    let mut p = with_root(root(false, false), VS, PAIRS);
    let ps = Arc::get_mut(&mut p).unwrap().ps.as_mut().unwrap();
    let Some(NativeBindings::Dxil(rows)) = &mut Arc::make_mut(ps).native_bindings else {
        panic!()
    };
    let s = rows.iter().find(|a| a.sampled).unwrap().heap_lod_samplers[0];
    assert_eq!(rows[s as usize].instruction_clamp.take(), Some(false));
    let reason = if legacy {
        // Exercise the older floor-only contract independently.
        for row in rows {
            row.packed_samplers = None;
            row.float16_filter = false;
            row.fractional_lod = false;
        }
        "inconsistent resource minimum links"
    } else {
        "inconsistent packed filter sampler links"
    };
    let mut l = d.begin(&p, &d.target);
    l.gfx_root.set_constants(0, 0, &[0; 4]).unwrap();
    l.gfx_root.set_table(1, d.heap.gpu_base).unwrap();
    l.gfx_root.set_table(2, d.samplers.gpu_base).unwrap();
    let error = l.draw(3, 1, 0, 0).unwrap_err();
    // Release the open Metal command buffer before reusing the allocator.
    l.close().unwrap();
    assert!(error.contains(reason), "{error}");
}

fn pairs(q: &Queue, d: &Draw, image: &Resource) {
    let p = with_root(root(false, false), VS, PAIRS);
    let both = with_root(root(false, false), VS, BOTH);
    let low = SamplerDesc {
        mip_lod_bias: 0.,
        max_lod: 1.,
        ..linear()
    };
    let fractional = SamplerDesc {
        mip_lod_bias: 0.25,
        min_lod: 0.25,
        max_lod: 4.75,
        ..linear()
    };
    d.sampler(linear());
    d.sampler_at(3, fractional); // publish this ID before recording
    d.sampler_at(3, low);
    d.set(0, image, &single(0.));
    d.set(1, image, &single(0.));
    d.check(q, &d.record(&p, SMALL, 0), [0.; 4]);
    missing_sampler_proof(d, false);
    missing_sampler_proof(d, true);
    let late = d.record(&p, SMALL, 0);
    d.set(0, image, &single(3.));
    d.set(1, image, &single(1.));
    // s3 only reaches level one. Only t1 samples with it here.
    d.check(q, &late, [3., 0., 1., 0.]);
    let retry = d.record(&both, 0.125, 0);
    d.refuse(q, &retry, "sampler slot 3: ResourceMinLODClamp exceeds");
    d.sampler_at(3, fractional);
    // Eight texels give LOD 3. The implicit and explicit gradients add
    // -0.5, the biased sample adds 1.25 + 0.25, and explicit zero adds 0.25.
    d.check(q, &retry, [3., 1., 4.5, 2.5]);
    d.check(q, &d.record(&both, 0.125, 5), [3., 4.75, 4.5, 2.5]);
    // Both slots need private, distinct relative minima. In the second
    // slot the resource minimum is already below the first visible level.
    d.set(0, image, &[2, 4, 0x1688, 0, 2, 5, 0, 5f32.to_bits()]);
    d.set(1, image, &[2, 4, 0x1688, 0, 3, 4, 0, 1f32.to_bits()]);
    d.check(q, &d.record(&both, SMALL, 0), [5., 3.25, 5., 3.]);

    // A gather vetoes its own image. It can use the original sampler
    // even when the neighboring sample needs a private image table.
    let gather = with_root(root(false, false), VS, GATHER);
    let retry = d.record(&gather, SMALL, 0);
    d.refuse(q, &retry, "nonzero texture ResourceMinLODClamp");
    d.set(1, image, &[2, 4, 0x1688, 0, 3, 4, 0, 0]);
    d.check(q, &retry, [5., 3., 3., 3.]);

    // Static sampler limits still constrain the actual linked image.
    let fixed = with_root(root(true, false), VS, PAIRS);
    d.set(1, image, &single(5.));
    let retry = d.record(&fixed, SMALL, 0);
    d.refuse(q, &retry, "exceeds physical sampler MaxLOD");
    d.set(1, image, &single(4.));
    d.check(q, &retry, [5., 0., 4., 0.]);
}

fn selections(q: &Queue, d: &Draw, image: &Resource) {
    let mixed = with_root(root(false, true), VS, MIXED);
    let ranged = with_root(root(false, false), VS, RANGED);
    d.set(0, image, &single(4.));
    d.set(2, image, &single(2.));
    d.sampler_at(3, linear());
    d.sampler_at(4, linear());
    d.sampler(SamplerDesc {
        max_lod: 3.,
        ..linear()
    });
    // The inline word proves exactly one direct sampler index. The
    // directly indexed image uses the table sampler, with a lower floor.
    d.check(q, &d.record(&mixed, SMALL, 3), [4., 0., 2., 0.]);
    d.refuse(q, &d.record(&mixed, SMALL, 5), "sampler slot 5");
    // The modulo expression has no narrowing proof. Even a sampler the
    // shader will skip on this draw must pass the live range check.
    let retry = d.record(&ranged, SMALL, 0);
    d.refuse(q, &retry, "sampler slot 5");
    d.sampler(linear());
    d.check(q, &retry, [4., 0., 0., 0.]);
    // The explicit gradient spans 32 texels. An implicit derivative of
    // the coordinates would span four texels and stop at the floor.
    d.check(q, &d.record(&ranged, 0.5, 1), [4.5, 0., 0., 0.]);
}

// Fill each mip of a BC7 sRGB image with a single red and alpha endpoint.
pub(super) fn bc7(
    q: &Queue,
    width: u32,
    height: u32,
    levels: u16,
    endpoint: impl Fn(u16) -> (u8, u8),
) -> Box<Resource> {
    compressed_mips(q, 99, width, height, levels, |mip| {
        // Mode 5 with zero rotation and both sets of indices zero.
        // Endpoint zero has seven red bits and eight alpha bits.
        let (red, alpha) = endpoint(mip);
        assert!(red < 128);
        let block = 0x20 | (u64::from(red) << 8) | (u64::from(alpha) << 50);
        [block as u32, (block >> 32) as u32, 0, 0]
    })
}

pub(super) fn compressed_mips(
    q: &Queue,
    format: u32,
    width: u32,
    height: u32,
    levels: u16,
    block: impl Fn(u16) -> [u32; 4],
) -> Box<Resource> {
    let desc = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: width.into(),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: levels,
        SampleCount: 1,
        Format: format,
        ..Default::default()
    };
    let mut words = vec![];
    let mut copies = vec![];
    for mip in 0..levels {
        let (w, h) = ((width >> mip).max(1), (height >> mip).max(1));
        let pitch = (w.div_ceil(4) * 16).next_multiple_of(256);
        copies.push(PlacedFootprint {
            format,
            offset: words.len() as u64 * 4,
            row_pitch: pitch,
            ..footprint(w, h)
        });
        let tag = block(mip);
        for _ in 0..(h.div_ceil(4) * pitch / 16) {
            words.extend(tag);
        }
        words.resize(words.len().next_multiple_of(128), 0);
    }
    upload_image(q, desc, &words, copies)
}

// Distinguish color conversion, independent alpha, the resource minimum
// and blending across the next mip boundary.
fn compressed(q: &Queue, d: &Draw, detail: &Resource) {
    let image = bc7(q, 2048, 512, 7, |mip| match mip {
        3 => (64, 255),
        4 => (127, 0),
        _ => (0, 0),
    });
    let p = with_root(root(false, false), VS, PAIRS);
    d.sampler(linear());
    d.sampler_at(
        3,
        SamplerDesc {
            mip_lod_bias: 0.,
            max_lod: 1.,
            ..linear()
        },
    );
    d.set(1, detail, &single(1.));
    let mut view = single(0.);
    view[0] = 99;
    d.set(0, &image, &view);
    d.check(q, &d.record(&p, 1. / 2048., 0), [0., 0., 1., 0.]);
    let late = d.record(&p, 1. / 2048., 0);
    view[7] = 3f32.to_bits();
    d.set(0, &image, &view);
    // Replicating the high endpoint bit expands 64 to 129. Allow for
    // hardware sRGB conversion precision only on this color component.
    let red = ((129. / 255. + 0.055) / 1.055f64).powf(2.4) as f32;
    let check = |l: &CommandList, r: f32, alpha: f32| {
        let before = d.slots();
        submit(q, l);
        assert_eq!(d.slots(), before);
        for row in read::<128>(&d.out).chunks_exact(64) {
            for pixel in row[..16].chunks_exact(4) {
                let got = f32::from_bits(pixel[0]);
                assert!((got - r).abs() < 0.002, "red {got}, expected {r}");
                assert_eq!(pixel[1..], [alpha, 1., 0.].map(f32::to_bits));
            }
            assert_eq!(row[16..], [GUARD; 48]);
        }
    };
    check(&late, red, 1.);
    check(&d.record(&p, 1. / 128., 0), (red + 1.) / 2., 0.5);
}

pub(super) fn run(q: &Queue, d: &Draw, image: &Resource) {
    pairs(q, d, image);
    selections(q, d, image);
    compressed(q, d, image);
}
