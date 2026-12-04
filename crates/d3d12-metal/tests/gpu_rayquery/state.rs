//! Differential test for all DXR 1.1 inline query operations. Use the D3D
//! command list for AS construction, descriptor binding and compute dispatch.
use super::{bytes_of, mk_buf, pipeline, ready};
use d3d12_metal::metal::{
    cmdlist::{CommandAllocator, CommandList},
    descriptor::{bump_desc_heap_range, heap_kind, DescriptorHeap},
    queue::{ListType, Queue},
    resource::Resource,
    views::srv_entry,
};
use d3d12_metal::rt::{
    accel::{prebuild_info, BuildArgs},
    d3d::{
        instance_flags as instance, AabbsDesc, Geometry, Inputs, InstanceDesc, TrianglesDesc,
        GEOMETRY_FLAG_NO_DUPLICATE_ANYHIT_INVOCATION,
    },
};
use std::sync::Arc;

const CS: &[u8] = include_bytes!("../fixtures/rayquery_state.cs.dxil");
type Row = [u32; 4];
const UNWRITTEN: Row = [0xabab_abab; 4];
const ROWS: usize = 32;
const ROOT_BIAS: u32 = 0x10_0000;
const ID: u32 = 0x52_3456;
const CONTRIBUTION: u32 = 0x81_0003;

const ACCEPT: u32 = 0;
const REJECT: u32 = 1;
const ABORT: u32 = 2;
const COMMIT_ABORT: u32 = 3;
const ABORT_BEFORE_PROCEED: u32 = 4;
const FAR_ONLY: u32 = 5;

#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct Ray {
    origin: [f32; 3],
    min: f32,
    direction: [f32; 3],
    max: f32,
    flags: u32,
    mask: u32,
    action: u32,
}
const _: () = assert!(size_of::<Ray>() == 44);

fn transform(index: u32) -> [[f32; 4]; 3] {
    // Reflect the far instance. DXR winding is defined in object space.
    if index == 2 {
        [[0., 2., 0., 3.5], [4., 0., 0., 1.], [0., 0., 0.5, 4.]]
    } else {
        [[0., -2., 0., 4.], [4., 0., 0., 1.], [0., 0., 0.5, 2.]]
    }
}

fn scene(triangles: u64, boxes: u64, bias: u32) -> Resource {
    let specs = [
        (triangles, 0x80, instance::TRIANGLE_FRONT_COUNTERCLOCKWISE),
        (boxes, 2, 0),
        (
            triangles,
            4,
            instance::TRIANGLE_CULL_DISABLE | instance::FORCE_OPAQUE,
        ),
        (boxes, 8, instance::FORCE_OPAQUE),
    ];
    let instances: Vec<_> = specs
        .into_iter()
        .enumerate()
        .map(|(i, (blas, mask, flags))| {
            let i = i as u32;
            InstanceDesc::new(
                transform(i),
                ID + bias + i,
                mask,
                CONTRIBUTION + bias + i,
                flags as u8,
                blas,
            )
        })
        .collect();
    mk_buf(bytes_of(&instances))
}

// Intersections surviving the mask, range and cull rules, before shader
// decisions. Box carries CandidateProceduralPrimitiveNonOpaque.
#[derive(Clone, Copy, Debug)]
enum Hit {
    Triangle(u32),
    Auto(u32),
    Box(u32, bool),
}

fn cases() -> Vec<(Ray, &'static [Hit])> {
    use Hit::*;
    let pair: &[Hit] = &[Triangle(0), Triangle(2)];
    let ray = |mask, flags, action| Ray {
        origin: [3.75, 2., -2.],
        min: 0.125,
        direction: [0., 0., 2.],
        max: 8.,
        flags,
        mask,
        action,
    };
    let tri = ray(128, 0, ACCEPT);
    let aabb = ray(2, 0, ACCEPT);
    vec![
        // Triangle intervals are open, including for automatically committed
        // opaque hits (the independent query in this shader).
        (
            Ray {
                min: f32::from_bits(2f32.to_bits() - 1),
                max: f32::from_bits(2f32.to_bits() + 1),
                ..tri
            },
            &[Triangle(0)],
        ),
        (Ray { min: 2., ..tri }, &[]),
        (Ray { max: 2., ..tri }, &[]),
        (
            Ray {
                min: 2.,
                max: 2.,
                ..tri
            },
            &[],
        ),
        (
            Ray {
                max: f32::INFINITY,
                ..tri
            },
            &[Triangle(0)],
        ),
        (ray(132, 6, FAR_ONLY), pair),
        (ray(2, 4, ACCEPT), &[Box(1, true)]),
        (ray(4, 2, ACCEPT), &[Triangle(2)]),
        (tri, &[Triangle(0)]),
        (ray(0xffff_ff80, 4, ACCEPT), &[Triangle(0)]),
        (ray(0xffff_ff00, 0, ACCEPT), &[]),
        (ray(0, 0, ACCEPT), &[]),
        (ray(1, 0, ACCEPT), &[]),
        (Ray { min: 2.5, ..tri }, &[]),
        (Ray { max: 1.75, ..tri }, &[]),
        (ray(128, 0, REJECT), &[Triangle(0)]),
        (ray(128, 0, ABORT), &[Triangle(0)]),
        (ray(128, 0, COMMIT_ABORT), &[Triangle(0)]),
        (ray(128, 0, ABORT_BEFORE_PROCEED), &[]),
        (ray(128, 1, REJECT), &[Auto(0)]),
        (ray(128, 0x10, ACCEPT), &[Triangle(0)]),
        (ray(128, 0x20, ACCEPT), &[]),
        (ray(128, 0x40, ACCEPT), &[Triangle(0)]),
        (ray(128, 0x80, ACCEPT), &[]),
        (ray(128, 0x100, ACCEPT), &[]),
        (ray(128, 0x200, ACCEPT), &[Triangle(0)]),
        (ray(4, 0x10, REJECT), &[Auto(2)]), // instance disables back-face culling
        (ray(4, 0x40, ACCEPT), &[]),
        (aabb, &[Box(1, true)]),
        (
            Ray {
                min: 2.25,
                max: 2.75,
                ..aabb
            },
            &[Box(1, true)],
        ), // both inclusive endpoints
        (ray(2, 0, REJECT), &[Box(1, true)]),
        (ray(2, 0, ABORT), &[Box(1, true)]),
        (ray(2, 0, COMMIT_ABORT), &[Box(1, true)]),
        (ray(2, 1, ACCEPT), &[Box(1, false)]),
        (ray(2, 0x200, ACCEPT), &[]),
        (ray(2, 0x100, ACCEPT), &[Box(1, true)]),
        (ray(8, 0, ACCEPT), &[Box(3, false)]),
        (ray(8, 2, ACCEPT), &[Box(3, true)]),
        (ray(8, 0x40, ACCEPT), &[]),
        (ray(2, 0x80, ACCEPT), &[]),
        (ray(128, 0x210, ACCEPT), &[Triangle(0)]),
        (ray(128, 0x214, ACCEPT), &[Triangle(0)]),
        (ray(132, 1, ACCEPT), &[Auto(0), Auto(2)]),
        (ray(132, 1 | 4, ACCEPT), &[Auto(0), Auto(2)]),
        (ray(132, 2, ACCEPT), pair),
        (ray(132, 2, REJECT), pair),
        (ray(132, 2, ABORT), pair),
        (ray(132, 2, COMMIT_ABORT), pair),
        (ray(132, 2, FAR_ONLY), pair),
        (ray(132, 2 | 0x204, ACCEPT), pair),
    ]
}

fn f(v: f32) -> u32 {
    v.to_bits()
}

// Inverting the instance transform maps this ray to (.25, .125, -8)
// (or z = -12 for the farther triangle), with direction (0, 0, 4).
// It intersects triangle 1 in geometry 1 at t=2 or 3 and the box over [2,3].
fn object(rows: &mut [Row], index: u32) {
    let z = if index == 2 { -8. } else { -4. };
    rows[0] = [f(0.25), f(0.125), f(z - 4.), 0];
    rows[1] = [0, 0, f(4.), 0];
    rows[2..5].copy_from_slice(&transform(index).map(|r| r.map(f)));
    rows[5] = [0, f(0.25), 0, f(-0.25)];
    rows[6] = if index == 2 {
        [f(0.5), 0, 0, f(-1.75)]
    } else {
        [f(-0.5), 0, 0, f(2.)]
    };
    rows[7] = [0, 0, f(2.), f(z)];
}

fn expected(r: Ray, order: impl Iterator<Item = Hit>, root: bool) -> [Row; ROWS] {
    let mut out = [UNWRITTEN; ROWS];
    out[0] = [8 | r.flags, 0, f(r.min), f(r.max)];
    out[1] = [f(3.75), f(2.), f(-2.), 0];
    out[2] = [0, 0, f(2.), 0];
    let (mut visits, mut status, mut t) = (0, 0, r.max);
    for hit in order {
        let index = match hit {
            Hit::Triangle(i) | Hit::Auto(i) | Hit::Box(i, _) => i,
        };
        let procedural = matches!(hit, Hit::Box(..));
        let candidate = !matches!(hit, Hit::Auto(_));
        let geom = u32::from(!procedural);
        let front = u32::from(index == 0);
        let distance = if procedural {
            2.25
        } else if index == 0 {
            2.
        } else {
            3.
        };
        if distance > t {
            continue;
        }
        if candidate {
            visits += 1;
            out[3] = [procedural as u32, index, ID + index, CONTRIBUTION + index];
            out[4] = [geom, geom, status, f(t)];
            out[5] = match hit {
                Hit::Box(_, non_opaque) => [non_opaque as u32, 0, 0, 0],
                _ => [front, f(distance), f(0.25), f(0.125)],
            };
            object(&mut out[6..14], index);
            if r.action == ABORT {
                break;
            }
            if r.action == REJECT || (r.action == FAR_ONLY && index == 0) {
                continue;
            }
        }
        status = if procedural { 2 } else { 1 };
        t = distance;
        if candidate {
            out[14] = [status, f(t), ID + index, 0];
        }
        out[16] = [index, ID + index, CONTRIBUTION + index, geom];
        out[17] = [geom, 0, 0, 0];
        if !procedural {
            out[18] = [front, f(0.25), f(0.125), 0];
        }
        object(&mut out[19..27], index);
        if r.flags & 4 != 0 || (candidate && r.action == COMMIT_ABORT) {
            break;
        }
    }
    out[15] = [visits, 0, status, f(t)];
    let other = root && r.min < 2. && r.max > 2.;
    out[27] = [other as u32, f(if other { 2. } else { r.max }), 0x201, 0];
    out[28] = [9, 0, f(7.), 0];
    out[29] = [0, root as u32, f(if root { 3. } else { 7. }), 0];
    if root {
        out[30] = [2, ID + ROOT_BIAS + 2, CONTRIBUTION + ROOT_BIAS + 2, 0];
    }
    out
}

fn check(got: &[Row], ray: Ray, hits: &[Hit], root: bool) {
    // There are at most two intersections. Either traversal order is legal,
    // but the entire transcript must agree with one of them.
    let a = difference(got, expected(ray, hits.iter().copied(), root));
    let b = difference(got, expected(ray, hits.iter().rev().copied(), root));
    if let (Some(a), Some(b)) = (a, b) {
        panic!("{ray:?} {hits:?} root={root}, forward {a}, reverse {b}");
    }
}

fn difference(got: &[Row], want: [Row; ROWS]) -> Option<String> {
    for (i, (&g, w)) in got.iter().zip(want).enumerate() {
        for j in 0..4 {
            // Integer fields, sentinels and stored input bits must match exactly.
            // Permit Metal's ordinary rounding and signed zero on intersection data.
            let float = w != UNWRITTEN
                && match i {
                    4 => j == 3,
                    5 => j > 0 && want[3][0] == 0,
                    6..=13 | 19..=26 => true,
                    14 | 27 => j == 1,
                    15 => j == 3,
                    18 => j == 1 || j == 2,
                    29 => j == 2,
                    _ => false,
                };
            if g[j] != w[j]
                && !(float && (f32::from_bits(g[j]) - f32::from_bits(w[j])).abs() < 1e-5)
            {
                return Some(format!("record {i} lane {j}, got {g:x?}, expected {w:x?}"));
            }
        }
    }
    None
}

fn build(list: &mut CommandList, inputs: Inputs, scratch: &mut Vec<Resource>) -> Resource {
    let info = prebuild_info(&inputs).unwrap();
    let dest = mk_buf(&vec![0; info.ResultDataMaxSizeInBytes as usize]);
    let tmp = mk_buf(&vec![0; info.ScratchDataSizeInBytes as usize]);
    list.build_accel(
        &BuildArgs {
            dest: dest.gpu_va,
            source: 0,
            scratch: tmp.gpu_va,
            inputs,
            owner: scratch.len() as u64 + 1,
        },
        &[],
    )
    .unwrap();
    list.barrier();
    scratch.push(tmp);
    dest
}

#[test]
fn rayquery_state_and_transforms() {
    if !ready() {
        return;
    }
    let p = Arc::new(pipeline(CS, "rayquery_state"));
    let q = Queue::new(ListType::Direct, "query state").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();

    // First geometry misses. Second geometry has one miss and one hit, so
    // neither geometry nor primitive ID can be replaced by a constant zero.
    let vertices = mk_buf(bytes_of(&[
        [4f32, 0., 0.],
        [5., 0., 0.],
        [4., 1., 0.],
        [0., 0., 0.],
        [1., 0., 0.],
        [0., 1., 0.],
    ]));
    let bounds = mk_buf(bytes_of(&[0f32, 0., 0., 1., 1., 4.]));
    let flags = GEOMETRY_FLAG_NO_DUPLICATE_ANYHIT_INVOCATION;
    let triangles = |count| Geometry::Triangles {
        flags,
        desc: TrianglesDesc {
            VertexFormat: 6,
            VertexCount: count,
            VertexBufferStart: vertices.gpu_va,
            VertexBufferStride: 12,
            ..Default::default()
        },
    };
    let aabb = Geometry::Aabbs {
        flags,
        desc: AabbsDesc {
            AABBCount: 1,
            Start: bounds.gpu_va,
            Stride: 24,
        },
    };
    let mut scratch = vec![];
    let tri = build(
        &mut list,
        Inputs::Bottom {
            flags: 0,
            geometries: vec![triangles(3), triangles(6)],
        },
        &mut scratch,
    );
    let boxes = build(
        &mut list,
        Inputs::Bottom {
            flags: 0,
            geometries: vec![aabb],
        },
        &mut scratch,
    );
    let instances = [0, ROOT_BIAS].map(|bias| scene(tri.gpu_va, boxes.gpu_va, bias));
    let [table, root] = instances.each_ref().map(|inst| {
        build(
            &mut list,
            Inputs::Top {
                flags: 0,
                count: 4,
                instances: inst.gpu_va,
                pointers: false,
            },
            &mut scratch,
        )
    });

    let cases = cases();
    let n = cases.len();
    let groups = (n as u32).div_ceil(8);
    let rows = ROWS * (groups as usize * 8 + 1);
    let rays = mk_buf(bytes_of(&cases.iter().map(|c| c.0).collect::<Vec<_>>()));
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 9, true, "query scenes").unwrap();
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root
        .set_root_signature(Arc::clone(&p.rs))
        .unwrap();
    list.set_compute_pipeline(p);
    let mut outputs = vec![];
    for (i, (table_va, root_va)) in [
        (table.gpu_va, root.gpu_va),
        (0, root.gpu_va),
        (table.gpu_va, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let mut desc = [0u8; 40];
        desc[4..8].copy_from_slice(&11u32.to_le_bytes());
        desc[16..24].copy_from_slice(&table_va.to_le_bytes());
        let entry = srv_entry(None, Some(&desc)).unwrap();
        let base = 3 * i * entry.len();
        let dst = heap.cpu_base + base + 2 * entry.len();
        unsafe { std::ptr::copy_nonoverlapping(entry.as_ptr(), dst as *mut u8, entry.len()) };
        bump_desc_heap_range(dst, entry.len());
        let result = mk_buf(bytes_of(&vec![UNWRITTEN; rows]));
        list.compute_root
            .set_table(0, heap.gpu_base + base as u64)
            .unwrap();
        list.compute_root.set_descriptor(1, root_va).unwrap();
        list.compute_root.set_descriptor(2, rays.gpu_va).unwrap();
        list.compute_root.set_descriptor(3, result.gpu_va).unwrap();
        list.compute_root.set_constants(4, 0, &[n as u32]).unwrap();
        list.dispatch(groups, 1, 1).unwrap();
        outputs.push((table_va != 0, root_va != 0, result));
    }
    list.close().unwrap();
    q.submit(&[&list.cb]);
    q.wait_idle();
    for (table, root, buf) in outputs {
        let out = unsafe { std::slice::from_raw_parts(buf.cpu_ptr().unwrap().cast::<Row>(), rows) };
        for (record, &(ray, encounter)) in out.chunks_exact(ROWS).zip(&cases) {
            check(record, ray, if table { encounter } else { &[] }, root);
        }
        assert!(out[n * ROWS..].iter().all(|r| *r == UNWRITTEN));
    }
    eprintln!("{n} ray cases with both scenes bound, a null table SRV and a null root SRV");
}
