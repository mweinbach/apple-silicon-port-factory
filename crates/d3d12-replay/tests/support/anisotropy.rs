//! Capture an actual reference dispatch, including its D3D sampler. Verify
//! both the independent mip colors and the effect of changing just the limit.
use super::*;
use d3d12_replay::dispatch::{Binding, Descriptor, Runner, Snapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Unbiased,
    Levels,
    Gradients,
    Null,
    Half,
}

const NULL_2D: [u32; 10] = [87, 4, 0x1688, 0, 0, 1, 0, 0, 0, 0];

impl Case {
    pub fn from_name(name: &str) -> Self {
        match name.split('/').next().unwrap() {
            "levels" => Self::Levels,
            "gradients" => Self::Gradients,
            "null" => Self::Null,
            "half" => Self::Half,
            "table" | "static" => Self::Unbiased,
            _ => panic!("unrecognized anisotropy case {name}"),
        }
    }

    fn sampler(self) -> (u32, f32) {
        match self {
            Self::Unbiased | Self::Null => (8, 0.),
            Self::Levels => (8, -0.5),
            Self::Gradients => (2, -0.5),
            Self::Half => (1, 0.),
        }
    }

    // A constant red of 10+m at each mip m. For the 8 by 1 gradient
    // the 2:1 cap gives minor length 4, hence LOD 2 before bias. The
    // explicit levels also honor bias and the maximum of 3.
    pub fn expected(self) -> Vec<u8> {
        match self {
            Self::Unbiased => postimage(&[10., 0., 11.25, 13., 10., 0., 0., 0.]),
            Self::Levels => postimage(&[10., 10.5, 10.75, 13.]),
            Self::Gradients => postimage(&[10., 0., 10.75, 13., 11.5, 0., 0., 0.]),
            Self::Null => postimage(&[0.; 8]),
            Self::Half => {
                // Every reachable level has even width. Its two center
                // columns are adjacent halves. With a 1:1 limit the
                // explicit gradient reaches mip three, identified by G.
                let m = 0.500244140625;
                postimage(&[m, 10., m, m, m, 13., 0., 1.])
            }
        }
    }

    pub fn matches_capture(self, s: &Snapshot) -> bool {
        let output = s.resources.iter().find(|r| r.desc.is_buffer()).unwrap();
        output.after == self.expected()
    }
}

pub fn record(immutable: bool, case: Case) -> Result<(), String> {
    let (limit, bias) = case.sampler();
    let mut desc = signature(immutable, false);
    if immutable {
        desc.static_samplers = vec![StaticSampler {
            filter: 0x55,
            max_anisotropy: limit,
            mip_lod_bias: bias,
            max_lod: 3.,
            ..Default::default()
        }];
    } else {
        desc.parameters[2].kind = Param::DescriptorTable(vec![range(Class::Sampler, 1, 0)]);
    }
    let rs = RootSignature::new_deferred(desc);
    let mut dxil = if case == Case::Levels {
        include_bytes!("../../../d3d12-metal/tests/fixtures/sampler_levels.cs.dxil").to_vec()
    } else {
        include_bytes!("../../../d3d12-metal/tests/fixtures/anisotropy.cs.dxil").to_vec()
    };
    dxil_metal::dxbc::sign_container(&mut dxil).unwrap();
    let p = Arc::new(ComputePipeline::new(
        rs.clone(),
        &dxil,
        "anisotropic capture",
    )?);
    assert_eq!(p.shader.producer, dxil_metal::ShaderProducer::Msc);
    let tex = resource(
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 16,
            Height: 16,
            DepthOrArraySize: 1,
            MipLevels: 5,
            Format: if case == Case::Half { 34 } else { 2 },
            SampleCount: 1,
            ..Default::default()
        },
        hp::DEFAULT,
    );
    let (levels, len) = copyable_footprints(&tex.desc, 0, 5, 0).unwrap();
    let mut data = vec![0; len as usize];
    for (mip, level) in levels.iter().enumerate() {
        let f = level.footprint;
        for y in 0..f.height {
            for x in 0..f.width {
                let row = f.offset as usize + (y * f.row_pitch) as usize;
                if case == Case::Half {
                    let i = row + x as usize * 4;
                    data[i..i + 2].copy_from_slice(&(0x3800u16 + (x & 1) as u16).to_le_bytes());
                    data[i + 2..i + 4]
                        .copy_from_slice(&(0x4900u16 + mip as u16 * 128).to_le_bytes());
                } else {
                    let i = row + x as usize * 16;
                    data[i..i + 4].copy_from_slice(&(10. + mip as f32).to_le_bytes());
                }
            }
        }
    }
    let src = upload(&data);
    let dst = buffer(64, hp::DEFAULT);
    let init = upload(&[0x53; 64]);
    let heap = if case == Case::Null {
        use descriptor::resource_heap;
        let dst = resource_heap::new(1, true, "fixed null")?;
        let staging = resource_heap::new(1, false, "fixed null staging")?;
        // Both handles cover one entry. Drop staging before recording.
        unsafe {
            resource_heap::write_srv(staging.cpu_base, None, Some(&words(&NULL_2D)))?;
            resource_heap::copy(dst.cpu_base, staging.cpu_base, 1);
        }
        dst
    } else {
        let heap = DescriptorHeap::new(0, 1, true, "mip chain")?;
        write(
            &heap,
            0,
            views::srv_entry(
                Some(&tex),
                Some(&words(&[tex.desc.Format, 4, 0x1688, 0, 0, 5])),
            )?,
        );
        heap
    };
    let samplers = descriptor::sampler_heap::new(1, true, "captured sampler")?;
    let q = Queue::new(ListType::Direct, "anisotropic capture").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new_for_queue(ListType::Direct).unwrap();
    list.begin(&alloc)?;
    list.set_compute_pipeline(p);
    list.compute_root.set_root_signature(rs)?;
    list.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
    list.compute_root.set_table(0, heap.gpu_base)?;
    list.compute_root.set_descriptor(1, dst.gpu_va)?;
    if !immutable {
        let d = SamplerDesc {
            filter: 0x55,
            address: [1; 3],
            max_anisotropy: limit,
            comparison: 2,
            mip_lod_bias: bias,
            max_lod: 3.,
            ..Default::default()
        };
        unsafe { descriptor::sampler_heap::write(samplers.cpu_base, &d)? };
        list.compute_root.set_table(2, samplers.gpu_base)?;
    }
    for (i, level) in levels.iter().enumerate() {
        list.copy_texture_region(
            CopyLoc::Subresource(&tex, i as u32),
            [0; 3],
            CopyLoc::Footprint(&src, level.footprint),
            None,
        )?;
    }
    list.copy_buffer(&dst, 0, &init, 0, 64)?;
    list.barrier();
    list.dispatch(1, 1, 1)?;
    list.close()?;
    assert_eq!(
        q.try_execute_command_lists(&mut [&mut list])?.submitted_cbs,
        1
    );
    q.wait_idle();
    Ok(())
}

fn postimage(pixels: &[f32]) -> Vec<u8> {
    let mut expected = pixels
        .iter()
        .copied()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    expected.resize(64, 0x53);
    expected
}

pub fn verify(s: &Snapshot, case: Case) {
    if case == Case::Null {
        assert!(!s.requires_guarded_replay());
        assert_eq!(s.resources.len(), 1);
        let at = s
            .bindings
            .iter()
            .position(|b| {
                matches!(
                    b,
                    Binding::Table {
                        descriptor: Descriptor::NullFixedTextureSrv(NULL_2D),
                        ..
                    }
                )
            })
            .expect("explicit fixed null survived the staging copy");
        let reject = |replacement| {
            let mut other = s.clone();
            let Binding::Table { descriptor, .. } = &mut other.bindings[at] else {
                unreachable!()
            };
            *descriptor = replacement;
            assert!(other.validate().is_err());
            assert!(other.encode().is_err());
        };
        reject(Descriptor::NullTextureSrv(NULL_2D));
        reject(Descriptor::UnwrittenTexture);
        for (i, word) in [(0, 42), (1, 5), (2, 0), (5, 0), (6, 1), (8, 1)] {
            let mut desc = NULL_2D;
            desc[i] = word;
            reject(Descriptor::NullFixedTextureSrv(desc));
        }
    }
    let out = s.resources.iter().position(|r| r.desc.is_buffer()).unwrap();
    let output = &s.resources[out];
    assert_eq!(output.before, [0x53; 64]);
    // D3D11.3 §§7.18.11 and 22.4.17–18 honor sampler bias. Recognize
    // only exact reference results with or without each operation's
    // sampler bias. Never rewrite those bytes or relax native comparisons.
    let expected = case.expected();
    let unbiased = match case {
        Case::Levels => postimage(&[10., 11., 11.25, 13.]),
        Case::Gradients => postimage(&[10., 0., 11.25, 13., 12., 0., 0., 0.]),
        Case::Unbiased | Case::Null | Case::Half => expected.clone(),
    };
    let matches_capture = case.matches_capture(s);
    if case == Case::Half {
        // The reference implementation can round back to storage
        // precision. Retain its real postimage and compare it strictly.
        assert_eq!(&output.after[4..8], &10f32.to_le_bytes());
        assert_eq!(&output.after[32..], &[0x53; 32]);
        let mut tagged = s.clone();
        let metadata = tagged
            .bindings
            .iter_mut()
            .find_map(|b| match b {
                Binding::Table {
                    descriptor: Descriptor::Texture { metadata, .. },
                    ..
                } => Some(metadata),
                _ => None,
            })
            .unwrap();
        assert_eq!(*metadata, 0);
        // Even the correct private word cannot come from the file.
        *metadata =
            dxil_metal::native_dxil::packed_filter::half_image(34, [2, 3, 4, 5]).unwrap() << 32;
        assert!(tagged.validate().unwrap_err().contains("texture view"));
        assert!(tagged.encode().is_err());
    } else if !matches_capture {
        for (op, range) in [("levels", 0..16), ("gradients", 16..64)] {
            if output.after[range.clone()] != expected[range.clone()] {
                assert_eq!(output.after[range.clone()], unbiased[range]);
                eprintln!(
                    "MSC returned the unbiased {op} result. Native must differ from this capture."
                );
            }
        }
    }
    let check = |actual: &[Vec<u8>], native: bool| {
        assert_eq!(actual.len(), s.resources.len());
        for (i, r) in s.resources.iter().enumerate() {
            assert_eq!(
                &actual[i],
                if native && i == out {
                    &expected
                } else {
                    &r.after
                }
            );
        }
        assert_eq!(
            d3d12_replay::dispatch::compare(s, actual).unwrap().passed(),
            !native || matches_capture
        );
    };
    let runner = Runner::new(s).unwrap();
    let shader = runner.compile_native().unwrap();
    if case == Case::Null && std::env::var("MTL_SHADER_VALIDATION").as_deref() == Ok("1") {
        // The unguarded MSC sample can abort under the shader validator.
        // The parent checks that library in its own process. Require the
        // guarded native shader to write every zero and preserve the tail
        // on cold compilation and again in a fresh cache-only child.
        assert!(matches_capture);
        check(&runner.readback_native(&shader).unwrap(), true);
        return;
    }
    assert!(runner.reference().unwrap().passed());
    check(&runner.readback_native(&shader).unwrap(), true);
    // Both static roots and volatile tables must survive repeated switches
    // between the original and native sampler metadata in a shared heap.
    let mut timed = d3d12_metal::metal::dispatch_snapshot::TimedReplay::new(s).unwrap();
    let candidate = timed.prepare_native(shader.clone()).unwrap();
    for variant in [candidate, 0, candidate, 0] {
        let (_, actual) = timed.sample(variant).unwrap();
        check(&actual, variant == candidate);
    }
    if let Some(index) = s.bindings.iter().position(|b| {
        matches!(
            b,
            Binding::Table {
                descriptor: Descriptor::Sampler(_),
                ..
            }
        )
    }) {
        let replace = |word: usize, value| {
            let mut other = s.clone();
            let Binding::Table {
                descriptor: Descriptor::Sampler(d),
                ..
            } = &mut other.bindings[index]
            else {
                unreachable!()
            };
            let (limit, bias) = case.sampler();
            assert_eq!((d[0], d[5], d[4]), (0x55, limit, bias.to_bits()));
            assert_ne!(d[word], value);
            d[word] = value;
            other
        };
        let wrong = if case == Case::Half {
            replace(0, 0)
        } else if case == Case::Unbiased {
            replace(5, 1)
        } else {
            replace(4, 0)
        };
        let control = Runner::new(&wrong).unwrap();
        let actual = control.readback_native(&shader).unwrap();
        assert_ne!(actual[out], expected);
        match case {
            Case::Half => assert_eq!(&actual[out][..4], &0.5f32.to_le_bytes()),
            Case::Unbiased => assert!(!control.reference().unwrap().passed()),
            _ => assert_eq!(actual[out], unbiased),
        }
        if case == Case::Gradients {
            let changed = replace(5, 4);
            let actual = Runner::new(&changed)
                .unwrap()
                .readback_native(&shader)
                .unwrap();
            assert_eq!(
                actual[out],
                postimage(&[10., 0., 10.75, 13., 10.5, 0., 0., 0.])
            );
        }
        for (bad, reason) in [
            (replace(5, 3), "MaxAnisotropy"),
            (replace(0, 0xd5), "sampler filter"),
        ] {
            let err = Runner::new(&bad).unwrap().run_native(&shader).unwrap_err();
            assert!(err.contains(reason), "{err}");
        }
        check(&runner.readback_native(&shader).unwrap(), true);
    }
}
