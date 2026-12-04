//! Independently supplied 64 by 64 attachment planes for one original
//! dispatch. Use the same readback and comparison on both producers.
use super::*;
use crate::{
    layout::copyable_footprints,
    metal::{
        cmdlist::{Barrier, CommandAllocator, CommandList, CopyLoc, TargetView},
        descriptor::{self, heap_kind, DescriptorHeap},
        queue::{ListType, Queue},
        resource::Resource,
        views,
    },
    types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind as Kind},
    DescriptorRangeType as Class,
};
use std::{fs, path::Path};

mod inputs;

const N: usize = 64;

fn resource(ty: u32, d: ResourceDesc) -> Resource {
    Resource::new_committed_default(
        &d,
        &HeapProperties {
            Type: ty,
            ..Default::default()
        },
        "mesh probe",
    )
    .unwrap()
}

fn buffer(ty: u32, bytes: usize, uav: bool) -> Resource {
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
            Flags: if uav {
                resource_flags::ALLOW_UNORDERED_ACCESS
            } else {
                0
            },
            ..Default::default()
        },
    )
}

fn target(format: u32, flags: u32) -> Resource {
    resource(
        heap_type::DEFAULT,
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: N as u64,
            Height: N as u32,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleCount: 1,
            Flags: flags,
            ..Default::default()
        },
    )
}

pub(super) fn run(p: &Arc<MeshPipeline>, access: &[ResourceAccess], dir: &Path) {
    assert_eq!((p.dsv_format, p.sample_count), (40, 1));
    let depth = target(p.dsv_format, resource_flags::ALLOW_DEPTH_STENCIL);
    let colors: Vec<_> = p
        .rtv_formats
        .iter()
        .map(|&f| target(f, resource_flags::ALLOW_RENDER_TARGET))
        .collect();
    let q = Queue::new(ListType::Direct, "original mesh").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    let dsv = TargetView::dsv(&depth, None).unwrap();
    unsafe { list.clear_dsv(&dsv, true, 0.375, false, 0, &[]).unwrap() };
    let mut views = Vec::new();
    for color in &colors {
        let view = TargetView::rtv(color, None).unwrap();
        unsafe { list.clear_rtv(&view, [0.; 4], &[]).unwrap() };
        views.push(view);
    }
    list.set_render_targets(views, Some(dsv));
    list.set_viewports_raw(&[(0., 0., N as f32, N as f32, 0., 1.)]);
    list.set_mesh_pipeline(p.clone());
    let mut inputs = inputs::bind(&mut list, p, access, dir);
    list.dispatch_mesh(1, 1, 1).unwrap();

    let targets = std::iter::once((&depth, 0x10, dir.join("depth.f32"))).chain(
        colors
            .iter()
            .enumerate()
            .map(|(i, r)| (r, 4, dir.join(format!("color{i}.raw")))),
    );
    let mut reads = Vec::new();
    for (target, state, file) in targets {
        let layout = copyable_footprints(&target.desc, 0, 1, 0).unwrap().0[0];
        assert_eq!(layout.num_rows as usize, N);
        let row = layout.row_size as usize;
        let pitch = layout.footprint.row_pitch as usize;
        assert!(row >= N && row % N == 0 && pitch >= row);
        let expected = fs::read(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        assert_eq!(expected.len(), N * row, "{}", file.display());
        let read = buffer(heap_type::READBACK, N * pitch, false);
        list.barrier_list(&[Barrier::Transition(
            target as *const Resource as usize,
            state,
            0x800,
        )]);
        list.copy_texture_region(
            CopyLoc::Footprint(&read, layout.footprint),
            [0; 3],
            CopyLoc::Subresource(target, 0),
            None,
        )
        .unwrap();
        reads.push((file, read, expected, row, pitch));
    }
    list.close().unwrap();
    if p.mesh.producer.is_native() {
        inputs.check_tails(&q, &list);
    }
    q.try_execute_command_lists(&mut [&mut list]).unwrap();
    q.wait_idle();
    for (file, read, expected, row, pitch) in reads {
        for y in 0..N {
            // Only the texels in each completed row are initialized.
            let bytes =
                unsafe { std::slice::from_raw_parts(read.cpu_ptr().unwrap().add(y * pitch), row) };
            let want = &expected[y * row..][..row];
            for (x, (got, want)) in bytes
                .chunks_exact(row / N)
                .zip(want.chunks_exact(row / N))
                .enumerate()
            {
                assert_eq!(got, want, "pixel ({x},{y}) in {}", file.display());
            }
        }
    }
}
