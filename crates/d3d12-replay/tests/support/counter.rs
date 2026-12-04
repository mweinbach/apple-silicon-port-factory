//! Capture one deterministic update after a preceding dispatch has already
//! changed the counter. Replay must restore both allocations from that point.
use super::*;
use d3d12_replay::dispatch::{
    binding_plan, Binding, Descriptor, Runner, Snapshot, Source, ViewDesc,
};
use dxil_metal::native::NativeBindings;
mod portable;

fn expected(passes: u32) -> [Vec<u8>; 2] {
    let mut data = vec![0x5b; 128];
    let mut counter = vec![0x39; 4112];
    counter[4096..4100].copy_from_slice(&(1 + passes).to_le_bytes());
    for ticket in 1..=passes {
        let offset = (4 + ticket as usize) * 4;
        let word = portable::answer().unwrap_or(ticket ^ 0x12345678);
        data[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
    }
    [data, counter]
}

fn input() -> (Vec<u8>, RootSignatureDesc) {
    if portable::answer().is_some() {
        return portable::input();
    }
    let mut dxil = include_bytes!("../fixtures/counter.cs.dxil").to_vec();
    dxil_metal::dxbc::sign_container(&mut dxil).unwrap();
    let desc = RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![RootParameter {
            visibility: 0,
            kind: Param::DescriptorTable(vec![range(Class::Uav, 1, 0)]),
        }],
        flags: 0,
        static_samplers: vec![],
    };
    (dxil, desc)
}

pub fn record() -> Result<(), String> {
    let (dxil, desc) = input();
    let slots = binding_plan(&dxil, &desc.to_rts0())?;
    let external = portable::answer().is_some();
    assert_eq!(slots.len(), if external { 2 } else { 1 });
    let rs = RootSignature::new_deferred(desc);
    // Each fixture uses one live entry at the beginning of a separate
    // finite table. Allocate the complete declared table on the original.
    let mut size = 0u32;
    let mut tables = Vec::new();
    for slot in slots {
        let Source::Table {
            parameter,
            offset: 0,
        } = slot.source
        else {
            panic!("expected table")
        };
        let dxil_metal::RootParameterLayoutKind::DescriptorTable { ranges, .. } =
            &rs.layout().parameters[parameter].kind
        else {
            unreachable!()
        };
        assert_eq!(ranges.len(), 1);
        assert!(!tables.iter().any(|&(p, _, _)| p == parameter));
        tables.push((parameter, size, slot.psv_type));
        size += ranges[0].num_descriptors.unwrap();
    }
    assert_eq!(tables.iter().filter(|t| t.2 == 9).count(), 1);
    let pso = Arc::new(ComputePipeline::new(rs.clone(), &dxil, "counter fixture")?);
    let q = Queue::new(ListType::Compute, "counter capture").unwrap();
    let alloc = CommandAllocator::new(ListType::Compute).unwrap();
    let mut list = CommandList::new_for_queue(ListType::Compute).unwrap();
    let heap = DescriptorHeap::new(0, size, true, "counter view")?;
    let initial = expected(0);
    let src = initial.each_ref().map(|bytes| upload(bytes));
    let dst = initial
        .each_ref()
        .map(|bytes| buffer(bytes.len(), hp::DEFAULT));
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(pso);
    list.compute_root.set_root_signature(rs)?;
    list.set_descriptor_heaps(heap.gpu_base, 0);
    let image = external.then(|| portable::image(&mut list));
    for (parameter, base, ty) in tables {
        let entry = match ty {
            9 => {
                let d = words(&[0, 1, 4, 0, 8, 4, 4096]);
                views::uav_entry_with_counter(Some(&dst[0]), Some((&dst[1], 0)), Some(&d))?
            }
            3 => views::srv_entry(
                Some(&image.as_ref().unwrap().0),
                Some(&words(&[2, 4, 0x1688, 0, 0, 1])),
            )?,
            _ => panic!("expected a counter or a texture"),
        };
        write(&heap, base as usize, entry);
        list.compute_root
            .set_table(parameter as u32, heap.gpu_base + 24 * u64::from(base))?;
    }
    for i in 0..2 {
        list.copy_buffer(&dst[i], 0, &src[i], 0, initial[i].len() as u64)
            .unwrap();
    }
    list.barrier();
    for _ in 0..2 {
        list.dispatch(1, 1, 1)?;
        list.barrier();
    }
    list.close().unwrap();
    assert_eq!(
        q.try_execute_command_lists(&mut [&mut list])?.submitted_cbs,
        1
    );
    q.wait_idle();
    Ok(())
}

pub fn verify(s: &Snapshot) {
    assert_eq!(s.identity.dispatch_index, 1);
    assert_eq!(
        s.resources.len(),
        if portable::answer().is_some() { 3 } else { 2 }
    );
    let index = s
        .slots()
        .unwrap()
        .iter()
        .position(|slot| slot.psv_type == 9)
        .unwrap();
    let Binding::Table {
        descriptor:
            Descriptor::Buffer {
                resource,
                offset,
                texture: Some(t),
                ..
            },
        ..
    } = &s.bindings[index]
    else {
        panic!("expected a counter view")
    };
    assert_eq!((*offset, t.view.offset, t.view.elements), (16, 4096, 1));
    for (i, id) in [*resource, t.resource].into_iter().enumerate() {
        let r = &s.resources[id as usize];
        assert_eq!(r.before, expected(1)[i]);
        assert_eq!(r.after, expected(2)[i]);
    }

    let runner = Runner::new(s).unwrap();
    assert!(runner.reference().unwrap().passed());
    let native = runner.compile_native().unwrap();
    let cached = dxil_metal::cache::run_cache_only(|| runner.compile_native()).unwrap();
    assert_eq!(native.native_bindings, cached.native_bindings);
    let Some(NativeBindings::Dxil(access)) = &cached.native_bindings else {
        unreachable!()
    };
    assert!(access.iter().any(|a| a.counter && !a.atomic));
    for shader in [&native, &cached] {
        let result = runner.run_native(shader).unwrap();
        assert!(result.passed(), "{result}");
    }

    if s.bindings.len() == 1 {
        // A single non-indexed slot can alias itself through its counter.
        // Put the word at the start of the data in one allocation. Even
        // the complete, self-consistent descriptor must fail admission.
        let mut alias = s.clone();
        alias.resources = vec![s.resources[*resource as usize].clone()];
        let Binding::Table {
            descriptor:
                Descriptor::Buffer {
                    resource,
                    offset,
                    texture: Some(view),
                    origin: Some(ViewDesc::Explicit(w)),
                    ..
                },
            ..
        } = &mut alias.bindings[0]
        else {
            unreachable!()
        };
        *resource = 0;
        *offset = 0;
        view.resource = 0;
        view.view.offset = 0;
        w[2] = 0;
        w[6] = 0;
        let e = Runner::new(&alias)
            .unwrap()
            .run_native(&cached)
            .unwrap_err();
        assert!(e.contains("counter overlaps shader-visible data"), "{e}");
    }

    // Check the internal element bias with a synthetic CPU postimage.
    // Only the original D3D-aligned layout is compared with MSC.
    let mut biased = s.clone();
    let Binding::Table {
        descriptor:
            Descriptor::Buffer {
                metadata,
                texture: Some(view),
                origin: Some(ViewDesc::Explicit(words)),
                ..
            },
        ..
    } = &mut biased.bindings[index]
    else {
        unreachable!()
    };
    view.view.elements = 2;
    *metadata = dxil_metal::runtime::buffer_metadata(32, 1, false);
    words[6] = 4100;
    let counter = &mut biased.resources[t.resource as usize];
    for image in [&mut counter.before, &mut counter.after] {
        image[4096..4104].rotate_left(4);
    }
    let result = Runner::new(&biased).unwrap().run_native(&cached).unwrap();
    assert!(result.passed(), "{result}");

    for id in [*resource, t.resource] {
        let mut denied = s.clone();
        denied.resources[id as usize].desc.Flags &= !resource_flags::ALLOW_UNORDERED_ACCESS;
        let e = Runner::new(&denied)
            .unwrap()
            .run_native(&cached)
            .unwrap_err();
        assert!(e.contains("ALLOW_UNORDERED_ACCESS"), "{e}");
    }

    // Keep the captured Metal bytes intact. Losing the origin, changing
    // its counter offset, moving the data range, or describing the very
    // same data bytes with a different stride must all prevent submission.
    for (edit, reason) in [
        (0, "original D3D view"),
        (1, "counter offset"),
        (2, "differs from relocated"),
        (3, "counter structure stride"),
    ] {
        let mut bad = s.clone();
        let Binding::Table {
            descriptor: Descriptor::Buffer { origin, .. },
            ..
        } = &mut bad.bindings[index]
        else {
            unreachable!()
        };
        let Some(ViewDesc::Explicit(w)) = origin else {
            unreachable!()
        };
        match edit {
            0 => *origin = None,
            1 => w[6] = 0,
            2 => w[2] += 1,
            _ => w[2..6].copy_from_slice(&[2, 0, 4, 8]),
        }
        let e = Runner::new(&bad).unwrap().run_native(&cached).unwrap_err();
        assert!(e.contains(reason), "{e}");
    }
    let mut wrong = (*cached).clone();
    let Some(NativeBindings::Dxil(access)) = &mut wrong.native_bindings else {
        unreachable!()
    };
    access.iter_mut().find(|a| a.counter).unwrap().counter = false;
    let e = runner.run_native(&wrong).unwrap_err();
    assert!(e.contains("wrong native counter requirement"), "{e}");
}

// The views fixture places its counter at byte zero of an independent
// allocation. An ordinary raw SRV cannot include that word, even if the
// counter is the only atomic operation in the shader.
pub fn check_view_aliases(
    s: &Snapshot,
    native: &dxil_metal::CompiledShader,
    overlapping_reads: bool,
) {
    let word = s
        .bindings
        .iter()
        .find_map(|b| match b {
            Binding::Table {
                index: 8,
                descriptor:
                    Descriptor::Buffer {
                        texture: Some(t), ..
                    },
            } => Some(t.resource),
            _ => None,
        })
        .unwrap();
    let mut alias = s.clone();
    let raw = alias
        .bindings
        .iter_mut()
        .find(|b| matches!(b, Binding::Table { index: 3, .. }))
        .unwrap();
    let Binding::Table {
        descriptor:
            Descriptor::Buffer {
                resource,
                offset,
                origin: Some(ViewDesc::Explicit(w)),
                ..
            },
        ..
    } = raw
    else {
        unreachable!()
    };
    *resource = word;
    *offset = 0;
    w[4] = 0;
    let e = Runner::new(&alias).unwrap().run_native(native).unwrap_err();
    assert!(e.contains("counter overlaps shader-visible data"), "{e}");

    if overlapping_reads {
        // Simulate the previous access requirements. The old kernel
        // used atomic raw loads, which must still be kept separate from
        // overlapping typed reads. Admission must fail before execution.
        let mut old = native.clone();
        let Some(NativeBindings::Dxil(rows)) = &mut old.native_bindings else {
            unreachable!()
        };
        let c = rows.iter_mut().find(|a| a.counter).unwrap();
        assert!(!c.atomic);
        c.atomic = true;
        let e = Runner::new(s).unwrap().run_native(&old).unwrap_err();
        assert!(
            e.contains("incompatible overlapping buffer") && e.contains("AtomicRead"),
            "{e}"
        );
    }
}
