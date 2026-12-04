//! One original depth-only recipe, a caller-supplied buffer image and an
//! independent expected D32 plane. The same inputs can be run on both producers.
use super::*;
use crate::{
    layout::PlacedFootprint,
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

const N: usize = 64;

fn resource(ty: u32, d: ResourceDesc) -> Resource {
    Resource::new_committed_default(
        &d,
        &HeapProperties {
            Type: ty,
            ..Default::default()
        },
        "mesh depth probe",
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

fn entry(a: &ResourceAccess, r: &Resource) -> views::Entry {
    let (fmt, stride, raw) = match a.kind {
        Kind::Structured { stride } => (0, stride, 0),
        Kind::Raw => (39, 0, 1),
        _ => panic!("expected a structured or raw probe buffer"),
    };
    let width = u32::try_from(r.desc.Width).unwrap();
    let size = stride.max(4);
    assert_eq!(width % size, 0);
    let n = width / size;
    let words = match a.class {
        Class::Srv => [fmt, 1, 0x1688, 0, 0, 0, n, stride, raw],
        Class::Uav => [fmt, 1, 0, 0, n, stride, 0, 0, raw],
        _ => panic!("expected an SRV or UAV"),
    };
    let mut desc = [0; 40];
    for (dst, v) in desc.chunks_exact_mut(4).zip(words) {
        dst.copy_from_slice(&v.to_le_bytes());
    }
    if a.class == Class::Srv {
        views::srv_entry(Some(r), Some(&desc)).unwrap()
    } else {
        views::uav_entry(Some(r), Some(&desc)).unwrap()
    }
}

pub(super) fn run(p: &Arc<MeshPipeline>, access: &[ResourceAccess], dir: &Path) {
    assert!(p.rtv_formats.is_empty());
    assert_eq!((p.dsv_format, p.sample_count), (40, 1));
    let expected = fs::read(dir.join("depth.f32")).unwrap();
    assert_eq!(expected.len(), N * N * 4);
    let target = resource(
        heap_type::DEFAULT,
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: N as u64,
            Height: N as u32,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 40,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_DEPTH_STENCIL,
            ..Default::default()
        },
    );
    let read = buffer(heap_type::READBACK, N * N * 4, false);
    let q = Queue::new(ListType::Direct, "original mesh depth").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    let depth = TargetView::dsv(&target, None).unwrap();
    unsafe { list.clear_dsv(&depth, true, 0.375, false, 0, &[]).unwrap() };
    list.set_render_targets(vec![], Some(depth));
    list.set_viewports_raw(&[(0., 0., N as f32, N as f32, 0., 1.)]);
    list.set_mesh_pipeline(p.clone());
    let slots = access
        .iter()
        .filter_map(|a| match a.binding {
            Binding::Table { index, .. } => {
                Some(index.checked_add(1).expect("probe slot overflow"))
            }
            _ => None,
        })
        .max();
    let heap = slots
        .map(|n| DescriptorHeap::new(heap_kind::CBV_SRV_UAV, n, true, "depth inputs").unwrap());
    if let Some(h) = &heap {
        list.set_descriptor_heaps(h.gpu_base, 0);
    }
    list.gfx_root.set_root_signature(p.rs.clone()).unwrap();
    let mut table = None;
    let mut used = BTreeSet::new();
    let mut inputs = Vec::new();
    for a in access {
        assert_eq!(
            a.count,
            Some(1),
            "only singleton probe bindings are supported"
        );
        let class = match a.class {
            Class::Cbv => "b",
            Class::Srv => "t",
            Class::Uav => "u",
            _ => panic!("unsupported probe class"),
        };
        let file = dir.join(format!("{class}{}_{}.raw", a.register, a.space));
        let bytes = fs::read(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        assert!(!bytes.is_empty(), "empty probe input {}", file.display());
        let param = |offset| {
            p.rs.layout()
                .parameters
                .iter()
                .position(|x| x.offset == offset)
                .unwrap() as u32
        };
        let r = buffer(heap_type::UPLOAD, bytes.len(), a.class == Class::Uav);
        // The fresh shared allocation has exactly the input length.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), r.cpu_ptr().unwrap(), bytes.len()) };
        match a.binding {
            Binding::Root { offset } => {
                assert!(used.insert((offset, None)), "duplicate probe binding");
                let Kind::ConstantBuffer { bytes: minimum } = a.kind else {
                    panic!("expected a root CBV")
                };
                assert!(bytes.len() >= minimum as usize);
                list.gfx_root
                    .set_descriptor(param(offset), r.gpu_va)
                    .unwrap();
            }
            Binding::Table { offset, index } => {
                assert_eq!(
                    *table.get_or_insert(offset),
                    offset,
                    "only one resource table per probe"
                );
                assert!(used.insert((offset, Some(index))), "aliased probe slots");
                let h = heap.as_ref().unwrap();
                let e = entry(a, &r);
                assert!(index < h.count);
                // No other command uses this live heap during construction.
                unsafe {
                    (h.cpu_base as *mut views::Entry)
                        .add(index as usize)
                        .write_unaligned(e)
                };
                descriptor::bump_desc_heap_gen();
                list.gfx_root.set_table(param(offset), h.gpu_base).unwrap();
            }
            _ => panic!("unsupported probe binding"),
        }
        inputs.push(r);
    }
    list.dispatch_mesh(1, 1, 1).unwrap();
    list.barrier_list(&[Barrier::Transition(
        &target as *const Resource as usize,
        0x10,
        0x800,
    )]);
    let fp = PlacedFootprint {
        offset: 0,
        format: 40,
        width: N as u32,
        height: N as u32,
        depth: 1,
        row_pitch: (N * 4) as u32,
        _pad: 0,
    };
    list.copy_texture_region(
        CopyLoc::Footprint(&read, fp),
        [0; 3],
        CopyLoc::Subresource(&target, 0),
        None,
    )
    .unwrap();
    list.close().unwrap();
    q.try_execute_command_lists(&mut [&mut list]).unwrap();
    q.wait_idle();
    // The queue has finished writing the entire tightly packed D32 plane.
    let bytes = unsafe { std::slice::from_raw_parts(read.cpu_ptr().unwrap(), N * N * 4) };
    for (n, (got, want)) in bytes
        .chunks_exact(4)
        .zip(expected.chunks_exact(4))
        .enumerate()
    {
        assert_eq!(
            got,
            want,
            "depth pixel ({},{}) in {}",
            n % N,
            n / N,
            dir.display()
        );
    }
}
