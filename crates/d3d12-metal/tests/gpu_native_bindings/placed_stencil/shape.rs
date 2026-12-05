//! The inactive DSV must still match the pass. Select two slices at
//! mip one of a larger texture, then exercise a four-sample attachment.
use super::*;
use d3d12_metal::metal::resource::allocation_info;

pub(super) fn run(q: &Queue, base: ResourceDesc) {
    let rs = signature(vec![], vec![]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let array = ResourceDesc {
        Format: 53,
        Width: 2 * base.Width,
        Height: 2 * base.Height,
        DepthOrArraySize: 3,
        MipLevels: 2,
        ..base
    };
    let ms = ResourceDesc {
        Format: 39,
        SampleCount: 4,
        ..base
    };
    for (desc, view, layers) in [
        (array, [55, 4, 0, 1, 1, 2], 2),
        (ms, [40, 5, 0, 0, 0, 0], 1),
    ] {
        let (bytes, alignment) = allocation_info(&desc).unwrap();
        let heap = Arc::new(
            Heap::new(
                &HeapDesc {
                    SizeInBytes: bytes,
                    Alignment: alignment,
                    Properties: HeapProperties {
                        Type: heap_type::DEFAULT,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "depth shape",
            )
            .unwrap(),
        );
        let depth = Resource::new_placed_default(&heap, 0, &desc, "shaped depth").unwrap();
        let dsv = TargetView::dsv(&depth, Some(&view)).unwrap();
        let color = color_target(ResourceDesc {
            DepthOrArraySize: layers,
            SampleCount: desc.SampleCount,
            ..base
        });
        let rtv = TargetView::rtv(&color, None).unwrap();
        let pso = pipeline(
            &rs,
            include_bytes!("../../fixtures/placed_stencil.ps.dxil"),
            DepthStencilState::without_depth_stencil(),
            view[0],
            desc.SampleCount,
        );
        let readback = buffer(&[GUARD; 128]);
        let resolved = (desc.SampleCount > 1).then(|| color_target(base));
        let mut list = begin(&alloc, 0, &rs, rtv, dsv);
        list.set_graphics_pipeline(pso);
        list.barrier_list(&[transition(&depth, 0, DS_WRITE)]);
        unsafe {
            list.clear_rtv(&rtv, [0.25; 4], &[]).unwrap();
            list.clear_dsv(&dsv, true, 0.625, false, 0, &[]).unwrap();
        }
        list.draw(3, 1, 0, 0).unwrap();
        if let Some(dst) = &resolved {
            list.barrier_list(&[transition(&color, 4, 0x2000), transition(dst, 0, 0x1000)]);
            list.resolve_subresource(dst, 0, &color, 0, 2).unwrap();
            list.barrier_list(&[transition(dst, 0x1000, 4)]);
        }
        read_color(&mut list, resolved.as_ref().unwrap_or(&color), &readback);
        list.close().unwrap();
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        for row in read::<128>(&readback).chunks_exact(64) {
            for pixel in row[..32].chunks_exact(4) {
                assert_eq!(pixel, [2f32, 3., 5., 7.].map(f32::to_bits));
            }
            assert_eq!(row[32..], [GUARD; 32]);
        }
    }
    eprintln!("placed DSV array mip and four-sample resolve preserved color and padding");
}
