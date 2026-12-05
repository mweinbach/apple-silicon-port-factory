//! Capture an actual reference dispatch, including its D3D sampler. Verify
//! both the independent mip colors and the effect of changing just the limit.
use super::*;
use d3d12_replay::dispatch::{Binding, Descriptor, Runner, Snapshot};

pub fn record(immutable: bool, levels: bool) -> Result<(), String> {
    let bias = if levels { -0.5 } else { 0. };
    let mut desc = signature(immutable, false);
    if immutable {
        desc.static_samplers = vec![StaticSampler {
            filter: 0x55,
            max_anisotropy: 8,
            mip_lod_bias: bias,
            max_lod: 3.,
            ..Default::default()
        }];
    } else {
        desc.parameters[2].kind = Param::DescriptorTable(vec![range(Class::Sampler, 1, 0)]);
    }
    let rs = RootSignature::new_deferred(desc);
    let mut dxil = if levels {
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
            Format: 2,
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
                let i = f.offset as usize + (y * f.row_pitch + x * 16) as usize;
                data[i..i + 4].copy_from_slice(&(10. + mip as f32).to_le_bytes());
            }
        }
    }
    let src = upload(&data);
    let dst = buffer(64, hp::DEFAULT);
    let init = upload(&[0x53; 64]);
    let heap = DescriptorHeap::new(0, 1, true, "mip chain")?;
    write(
        &heap,
        0,
        views::srv_entry(Some(&tex), Some(&words(&[2, 4, 0x1688, 0, 0, 5])))?,
    );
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
            max_anisotropy: 8,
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

pub fn verify(s: &Snapshot, levels: bool) {
    let out = s.resources.iter().position(|r| r.desc.is_buffer()).unwrap();
    let output = &s.resources[out];
    assert_eq!(output.before, [0x53; 64]);
    // D3D11.3 §22.4.18 honors the sampler bias on SampleLevel. Some MSC
    // versions ignore it. Preserve the real capture, including that mismatch,
    // and check the native result independently, byte for byte.
    let expected = if levels {
        postimage(&[10., 10.5, 10.75, 13.])
    } else {
        postimage(&[10., 0., 11.25, 13., 10., 0., 0., 0.])
    };
    let unbiased = postimage(&[10., 11., 11.25, 13.]);
    let matches_capture = output.after == expected;
    if !matches_capture {
        assert!(levels);
        assert_eq!(output.after, unbiased);
        eprintln!("MSC ignored SampleLevel bias. Native must differ from these captured bytes.");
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
            assert_eq!((d[0], d[5]), (0x55, 8));
            assert_ne!(d[word], value);
            d[word] = value;
            other
        };
        let wrong = if levels { replace(4, 0) } else { replace(5, 1) };
        let control = Runner::new(&wrong).unwrap();
        let actual = control.readback_native(&shader).unwrap();
        assert_ne!(actual[out], expected);
        if levels {
            assert_eq!(actual[out], unbiased);
        } else {
            assert!(!control.reference().unwrap().passed());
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
