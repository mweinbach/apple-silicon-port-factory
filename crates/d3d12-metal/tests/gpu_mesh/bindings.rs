//! A different volatile heap slot supplies each channel. Check the closed
//! command list after each mutation, then execute that same recording.
use super::*;
use d3d12_metal::{
    layout::PlacedFootprint,
    metal::{
        cmdlist::{Barrier, CommandAllocator, CommandList, CopyLoc, TargetView},
        descriptor::{self, heap_kind, DescriptorHeap},
        indirect::{arg, IndirectLayout},
        queue::{ListType, Queue},
        resource::Resource,
        views,
    },
    types::{dim, heap_type, resource_flags, HeapProperties, Rect, ResourceDesc},
};

fn resource(ty: u32, desc: ResourceDesc) -> Resource {
    Resource::new_committed_default(
        &desc,
        &HeapProperties {
            Type: ty,
            ..Default::default()
        },
        "mesh tests",
    )
    .unwrap()
}

fn buffer(ty: u32, bytes: usize) -> Resource {
    resource(
        ty,
        ResourceDesc {
            Dimension: dim::BUFFER,
            Width: bytes as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        },
    )
}

fn render_target(slices: u16) -> Resource {
    resource(
        heap_type::DEFAULT,
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: SIZE as u64,
            Height: SIZE as u32,
            DepthOrArraySize: slices,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_RENDER_TARGET,
            ..Default::default()
        },
    )
}

fn read_slices(list: &mut CommandList, target: &Resource, read: &Resource, slices: u32) {
    list.barrier_list(&[Barrier::Transition(
        target as *const Resource as usize,
        4,
        0x800,
    )]);
    for slice in 0..slices {
        let fp = PlacedFootprint {
            offset: u64::from(slice) * (SIZE * SIZE * 4) as u64,
            format: DXGI_FORMAT_R8G8B8A8_UNORM,
            width: SIZE as u32,
            height: SIZE as u32,
            depth: 1,
            row_pitch: (SIZE * 4) as u32,
            _pad: 0,
        };
        list.copy_texture_region(
            CopyLoc::Footprint(read, fp),
            [0; 3],
            CopyLoc::Subresource(target, slice),
            None,
        )
        .unwrap();
    }
}

fn put(heap: &DescriptorHeap, slot: usize, value: views::Entry) {
    assert!(slot < heap.count as usize);
    unsafe {
        (heap.cpu_base as *mut views::Entry)
            .add(slot)
            .write_unaligned(value)
    };
    descriptor::bump_desc_heap_gen();
}

#[test]
pub(super) fn closed_list_checks_every_stage_before_each_submission() {
    if CompilerPolicy::from_env().unwrap() == CompilerPolicy::Msc || !ready() {
        return;
    }
    let a = signed(include_bytes!("../fixtures/mesh_heap.as.dxil"));
    let m = signed(include_bytes!("../fixtures/mesh_heap.ms.dxil"));
    let p = signed(include_bytes!("../fixtures/mesh_heap.ps.dxil"));
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&a).unwrap());
    let pipeline =
        Arc::new(MeshPipeline::new(rs.clone(), &desc(Some(&a), &m, &p), "mesh heap").unwrap());
    assert!(pipeline.mesh.producer.is_native());
    let queue = Queue::new(ListType::Direct, "mesh heap").unwrap();
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 3, true, "mesh channels").unwrap();
    let channels = [17u32, 38, 203].map(|v| {
        let r = buffer(heap_type::UPLOAD, 4);
        unsafe { r.cpu_ptr().unwrap().cast::<u32>().write_unaligned(v) };
        r
    });
    let mut srv = [0; 40];
    // D3D12_BUFFER_SRV, one raw R32_TYPELESS element with identity mapping.
    for (word, value) in srv
        .chunks_exact_mut(4)
        .zip([39u32, 1, 0x1688, 0, 0, 0, 1, 0, 1])
    {
        word.copy_from_slice(&value.to_le_bytes());
    }
    let entries = channels
        .each_ref()
        .map(|r| views::srv_entry(Some(r), Some(&srv)).unwrap());
    for (slot, &entry) in entries.iter().enumerate() {
        put(&heap, slot, entry);
    }
    let args = buffer(heap_type::UPLOAD, 16);
    // Three group dimensions followed by the indirect command count.
    unsafe {
        args.cpu_ptr()
            .unwrap()
            .cast::<[u32; 4]>()
            .write_unaligned([1; 4])
    };
    let layout = IndirectLayout::new(12, &[(arg::DISPATCH_MESH, [0; 3])]).unwrap();
    let short_count = buffer(heap_type::UPLOAD, 2);
    let short_predicate = buffer(heap_type::UPLOAD, 4);
    #[derive(Clone, Copy, Debug)]
    enum Mode {
        Direct,
        Predicated,
        Indirect,
        Counted,
        ShortArguments,
        ShortCount,
        ShortPredicate,
    }
    use Mode::*;
    for mode in [
        Direct,
        Predicated,
        Indirect,
        Counted,
        ShortArguments,
        ShortCount,
        ShortPredicate,
    ] {
        let target = render_target(1);
        let read = buffer(heap_type::READBACK, SIZE * SIZE * 4);
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        let tv = TargetView::rtv(&target, None).unwrap();
        unsafe { list.clear_rtv(&tv, [0.; 4], &[]).unwrap() };
        list.set_render_targets(vec![tv], None);
        list.set_viewports_raw(&[(0., 0., SIZE as f32, SIZE as f32, 0., 1.)]);
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.gfx_root.set_root_signature(rs.clone()).unwrap();
        list.set_mesh_pipeline(pipeline.clone());
        let bad_extent = match mode {
            Direct => {
                list.dispatch_mesh(1, 1, 1).unwrap();
                None
            }
            Predicated | ShortPredicate => {
                let short = matches!(mode, ShortPredicate);
                let predicate = if short {
                    short_predicate.gpu_va
                } else {
                    args.gpu_va
                };
                list.set_predication(Some((predicate, 0)));
                list.dispatch_mesh(1, 1, 1).unwrap();
                short.then_some("predicate")
            }
            Indirect | Counted | ShortArguments | ShortCount => {
                // Even a count of one cannot excuse an absent second record.
                // The expander may read every candidate.
                let (max, count, error) = match mode {
                    Indirect => (1, None, None),
                    Counted => (1, Some(args.gpu_va + 12), None),
                    ShortArguments => (2, Some(args.gpu_va + 12), Some("arguments")),
                    ShortCount => (1, Some(short_count.gpu_va), Some("count")),
                    _ => unreachable!(),
                };
                list.execute_indirect(&layout, max, args.gpu_va, None, count)
                    .unwrap();
                error
            }
        };
        if let Some(name) = bad_extent {
            list.close().unwrap();
            let e = queue.try_submit(&[&list.cb]).unwrap_err();
            assert!(
                e.contains(&format!("indirect {name}")) && e.contains("outside"),
                "{mode:?}: {e}"
            );
            continue;
        }
        read_slices(&mut list, &target, &read, 1);
        list.close().unwrap();
        for (slot, &entry) in entries.iter().enumerate() {
            put(&heap, slot, [0xff; 24]);
            let e = queue.try_submit(&[&list.cb]).unwrap_err();
            assert!(
                e.contains("native descriptor admission") && e.contains(&format!("slot {slot}")),
                "{mode:?}: {e}"
            );
            put(&heap, slot, entry);
        }
        queue.try_execute_command_lists(&mut [&mut list]).unwrap();
        queue.wait_idle();
        let repeated = queue.try_submit(&[&list.cb]).unwrap_err();
        assert!(repeated.contains("already submitted"), "{repeated}");
        let px = unsafe {
            std::slice::from_raw_parts(read.cpu_ptr().unwrap().cast::<[u8; 4]>(), SIZE * SIZE)
        };
        for (i, pixel) in px.iter().enumerate() {
            assert_eq!(*pixel, [17, 64, 203, 255], "{mode:?} pixel {i}");
        }
    }
}

#[test]
pub(super) fn primitive_layer_and_viewport_route_and_reach_the_pixel_stage() {
    if CompilerPolicy::from_env().unwrap() == CompilerPolicy::Msc || !ready() {
        return;
    }
    let m = signed(include_bytes!("../fixtures/mesh_layers.ms.dxil"));
    let p = signed(include_bytes!("../fixtures/mesh_layers.ps.dxil"));
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&m).unwrap());
    let pipeline =
        Arc::new(MeshPipeline::new(rs.clone(), &desc(None, &m, &p), "mesh layers").unwrap());
    assert!(pipeline.mesh.producer.is_native());
    let queue = Queue::new(ListType::Direct, "mesh layers").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    let target = render_target(3);
    let read = buffer(heap_type::READBACK, 3 * SIZE * SIZE * 4);
    let view = TargetView::rtv(&target, None).unwrap();
    assert_eq!(view.slices, 3);
    unsafe { list.clear_rtv(&view, [0.; 4], &[]).unwrap() };
    list.set_render_targets(vec![view], None);
    let w = (SIZE / 2) as f32;
    list.set_viewports_raw(&[
        (0., 0., w, SIZE as f32, 0., 1.),
        (w, 0., w, SIZE as f32, 0., 1.),
    ]);
    list.set_scissors(vec![
        Rect {
            left: 0,
            top: 0,
            right: SIZE as i32,
            bottom: SIZE as i32
        };
        2
    ]);
    list.gfx_root.set_root_signature(rs).unwrap();
    list.set_mesh_pipeline(pipeline);
    list.dispatch_mesh(1, 2, 1).unwrap();
    read_slices(&mut list, &target, &read, 3);
    list.close().unwrap();
    queue.try_execute_command_lists(&mut [&mut list]).unwrap();
    queue.wait_idle();
    let px = unsafe {
        std::slice::from_raw_parts(read.cpu_ptr().unwrap().cast::<[u8; 4]>(), 3 * SIZE * SIZE)
    };
    // Group y=0 covers the left half of layer 1. Group y=1 covers the
    // right half of layer 0. Layer 2 and both opposite halves stay clear.
    for (i, &pixel) in px.iter().enumerate() {
        let expected = match (i / (SIZE * SIZE), i % SIZE < SIZE / 2) {
            (1, true) => [255, 0, 255, 255],
            (0, false) => [0, 255, 255, 255],
            _ => [0; 4],
        };
        assert_eq!(pixel, expected, "layered pixel {i}");
    }
}
