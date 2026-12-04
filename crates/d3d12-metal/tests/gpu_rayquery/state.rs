//! Differential test for all DXR 1.1 inline query operations. Use the D3D
//! command list for AS construction, descriptor binding and compute dispatch.
use super::{bytes_of, mk_buf, pipeline, ready, ComputePipeline};
use d3d12_metal::metal::{
    cmdlist::{CommandAllocator, CommandList},
    descriptor::{bump_desc_heap_range, heap_kind, DescriptorHeap, RESOURCE_DESCRIPTOR_SIZE},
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
const AT_MIN: u32 = 6;
const AT_MAX: u32 = 7;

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
        // Mixed geometry. An earlier triangle can survive rejected boxes or
        // be superseded by the shader. The reverse order is also legal.
        (ray(6, 0, ACCEPT), &[Auto(2), Box(1, true)]),
        (ray(6, 0, REJECT), &[Auto(2), Box(1, true)]),
        (ray(6, 4, ACCEPT), &[Auto(2), Box(1, true)]),
        (ray(6, 1, ACCEPT), &[Auto(2), Box(1, false)]),
        (ray(6, 1 | 4, ACCEPT), &[Auto(2), Box(1, false)]),
        (ray(6, 1 | 0x200, ACCEPT), &[Auto(2)]),
        (ray(6, 2, ACCEPT), &[Triangle(2), Box(1, true)]),
        (ray(6, 2, COMMIT_ABORT), &[Triangle(2), Box(1, true)]),
    ]
}

fn boundary_cases() -> Vec<(Ray, &'static [Hit])> {
    let boxes: &[Hit] = &[Hit::Box(1, true), Hit::Box(3, false)];
    let ray = Ray {
        origin: [3.75, 2., -2.],
        min: 0.125,
        direction: [0., 0., 2.],
        max: 8.,
        flags: 0,
        mask: 10,
        action: AT_MIN,
    };
    let point = Ray {
        origin: [3.75, 2., 3.],
        direction: [0.; 3],
        ..ray
    };
    vec![
        (Ray { min: 2.25, ..ray }, boxes),
        (
            Ray {
                max: 2.,
                action: AT_MAX,
                ..ray
            },
            boxes,
        ),
        (Ray { min: 3., ..ray }, boxes),
        (
            Ray {
                min: 2.25,
                max: 2.25,
                ..ray
            },
            boxes,
        ),
        (
            Ray {
                origin: point.origin,
                min: 0.,
                max: 0.,
                ..ray
            },
            boxes,
        ),
        (
            Ray {
                min: f32::INFINITY,
                max: f32::INFINITY,
                ..ray
            },
            &[],
        ),
        (point, boxes),
        (Ray { flags: 4, ..point }, boxes),
        // A procedural hit can be exactly at the origin, including an
        // outward-facing ray on the exit plane and a stationary point.
        (
            Ray {
                origin: [3.75, 2., 4.],
                min: 0.,
                max: 0.,
                ..ray
            },
            boxes,
        ),
        (
            Ray {
                origin: [3.75, 2., 2.],
                min: 0.,
                max: 0.,
                ..ray
            },
            boxes,
        ),
        (
            Ray {
                origin: [3.75, 2., 4.],
                min: 0.,
                max: 0.,
                ..point
            },
            boxes,
        ),
        (
            Ray {
                mask: 2,
                action: ACCEPT,
                ..point
            },
            &[Hit::Box(1, true)],
        ),
        (
            Ray {
                mask: 132,
                flags: 0x200,
                ..point
            },
            &[],
        ),
    ]
}

fn f(v: f32) -> u32 {
    v.to_bits()
}

// Inverting the instance transform maps every test ray to x=.25, y=.125.
// The ordinary moving ray intersects triangle 1 in geometry 1 at t=2 or 3
// and the box over [2,3].
fn object(rows: &mut [Row], index: u32, ray: Ray) {
    let z = if index == 2 { -8. } else { -4. };
    rows[0] = [f(0.25), f(0.125), f(2. * ray.origin[2] + z), 0];
    rows[1] = [0, 0, f(2. * ray.direction[2]), 0];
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
    out[1] = [f(3.75), f(2.), f(r.origin[2]), 0];
    out[2] = [0, 0, f(r.direction[2]), 0];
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
            match r.action {
                AT_MIN => r.min,
                AT_MAX => r.max,
                _ => 2.25,
            }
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
            object(&mut out[6..14], index, r);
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
        } else {
            out[18] = UNWRITTEN;
        }
        object(&mut out[19..27], index, r);
        if r.flags & 4 != 0 || (candidate && r.action == COMMIT_ABORT) {
            break;
        }
    }
    out[15] = [visits, 0, status, f(t)];
    let at = |z, lo, hi| {
        let t = (z - r.origin[2]) / r.direction[2];
        (root && t > lo && t < hi).then_some(t)
    };
    let other = at(2., r.min, r.max);
    out[27] = [other.is_some() as u32, f(other.unwrap_or(r.max)), 0x201, 0];
    out[28] = [9, 0, f(7.), f(0.125)];
    let last = at(4., 0.125, 7.);
    out[29] = [0, last.is_some() as u32, f(last.unwrap_or(7.)), 0];
    if last.is_some() {
        out[30] = [2, ID + ROOT_BIAS + 2, CONTRIBUTION + ROOT_BIAS + 2, 0];
    }
    out
}

fn mismatch(got: &[Row], ray: Ray, hits: &[Hit], root: bool) -> Option<String> {
    // There are at most two intersections. Either traversal order is legal,
    // but the entire transcript must agree with one of them.
    let a = difference(got, expected(ray, hits.iter().copied(), root))?;
    let b = difference(got, expected(ray, hits.iter().rev().copied(), root))?;
    Some(format!(
        "{ray:?} {hits:?} root={root}, forward {a}, reverse {b}"
    ))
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

pub(super) fn build(
    list: &mut CommandList,
    inputs: Inputs,
    scratch: &mut Vec<Resource>,
) -> Resource {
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

pub(super) fn single_triangle(
    list: &mut CommandList,
    keep: &mut Vec<Resource>,
    z: f32,
    id: u32,
    contribution: u32,
) -> Resource {
    let vb = mk_buf(bytes_of(&[[0f32, 0., 0.], [1., 0., 0.], [0., 1., 0.]]));
    let geometry = Geometry::Triangles {
        flags: 0,
        desc: TrianglesDesc {
            VertexFormat: 6,
            VertexCount: 3,
            VertexBufferStart: vb.gpu_va,
            VertexBufferStride: 12,
            ..Default::default()
        },
    };
    let blas = build(
        list,
        Inputs::Bottom {
            flags: 0,
            geometries: vec![geometry],
        },
        keep,
    );
    let transform = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., z]];
    let instances = mk_buf(bytes_of(&[InstanceDesc::new(
        transform,
        id,
        1,
        contribution,
        0,
        blas.gpu_va,
    )]));
    let scene = build(
        list,
        Inputs::Top {
            flags: 0,
            count: 1,
            instances: instances.gpu_va,
            pointers: false,
        },
        keep,
    );
    keep.extend([vb, blas, instances]);
    scene
}

pub(super) fn write_scene(heap: &DescriptorHeap, slot: usize, va: u64) {
    assert!(slot < heap.count as usize);
    let mut desc = [0u8; 40];
    desc[4..8].copy_from_slice(&11u32.to_le_bytes());
    desc[16..24].copy_from_slice(&va.to_le_bytes());
    let entry = srv_entry(None, Some(&desc)).unwrap();
    let dst = heap.cpu_base + slot * entry.len();
    unsafe { std::ptr::copy_nonoverlapping(entry.as_ptr(), dst as *mut u8, entry.len()) };
    bump_desc_heap_range(dst, entry.len());
}

#[test]
fn rayquery_state_and_transforms() {
    if !ready() {
        return;
    }
    let p = Arc::new(pipeline(CS, "rayquery_state", 2));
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

    let mut cases = cases();
    if p.shader.producer == dxil_metal::ShaderProducer::NativeDxil
        || std::env::var_os("PORT_TEST_RAY_QUERY_BOUNDARIES").is_some()
    {
        // MSC on the test device drops inclusive and stationary candidates.
        // These cases use the DXR CPU oracle and must run in the native lane.
        cases.extend(boundary_cases());
    } else {
        eprintln!("inclusive and stationary cases run by default on native only. Set PORT_TEST_RAY_QUERY_BOUNDARIES=1 to diagnose reference differences");
    }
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
        write_scene(&heap, 3 * i + 2, table_va);
        let base = 3 * i * RESOURCE_DESCRIPTOR_SIZE as usize;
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
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let mut failures = Vec::new();
    for (table, root, buf) in outputs {
        let out = unsafe { std::slice::from_raw_parts(buf.cpu_ptr().unwrap().cast::<Row>(), rows) };
        for (i, (record, &(ray, encounter))) in out.chunks_exact(ROWS).zip(&cases).enumerate() {
            if let Some(why) = mismatch(record, ray, if table { encounter } else { &[] }, root) {
                failures.push(format!("case {i} table={table} {why}"));
            }
        }
        assert!(out[n * ROWS..].iter().all(|r| *r == UNWRITTEN));
    }
    eprintln!("{n} ray cases with both scenes bound, a null table SRV and a null root SRV");
    assert!(
        failures.is_empty(),
        "{} mismatched records\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn rayquery_nonuniform_scenes() {
    if !ready() {
        return;
    }
    let queue = Queue::new(ListType::Direct, "indexed query").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    let mut keep = vec![];
    let near = single_triangle(&mut list, &mut keep, 0., 91, 37);
    let far = single_triangle(&mut list, &mut keep, 2., 13, 12);
    // Keep the static table disjoint from the volatile direct range.
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 14, true, "indexed scenes").unwrap();
    for i in 0..heap.count as usize {
        write_scene(
            &heap,
            i,
            match i {
                5 | 11 => near.gpu_va,
                7 | 13 => far.gpu_va,
                _ => 0,
            },
        );
    }
    list.set_descriptor_heaps(heap.gpu_base, 0);
    let mut outputs = vec![];
    for (direct, bytes, name) in [
        (
            false,
            &include_bytes!("../fixtures/rayquery_table.cs.dxil")[..],
            "query table",
        ),
        (
            true,
            &include_bytes!("../fixtures/rayquery_heap.cs.dxil")[..],
            "query heap",
        ),
    ] {
        let p = Arc::new(pipeline(bytes, name, 1));
        if let Some(dxil_metal::native::NativeBindings::Dxil(access)) = &p.shader.native_bindings {
            let scene = access
                .iter()
                .find(|r| r.kind == dxil_metal::native_dxil::ResourceKind::AccelerationStructure)
                .unwrap();
            assert!(scene.nonuniform && scene.index_value.is_some());
            let (slots, expected) = if direct { (8, 5..8) } else { (5, 2..5) };
            assert_eq!(scene.descriptor_range(slots).unwrap(), expected);
            assert!(scene.descriptor_range(slots - 1).is_err());
        }
        let result = mk_buf(bytes_of(&[UNWRITTEN; 17]));
        list.compute_root.set_root_signature(p.rs.clone()).unwrap();
        list.compute_root.set_descriptor(0, result.gpu_va).unwrap();
        if !direct {
            list.compute_root
                .set_table(1, heap.gpu_base + 9 * u64::from(RESOURCE_DESCRIPTOR_SIZE))
                .unwrap();
        }
        list.set_compute_pipeline(p);
        list.dispatch(2, 1, 1).unwrap();
        outputs.push((name, result));
    }
    list.close().unwrap();
    if dxil_metal::CompilerPolicy::from_env().unwrap() == dxil_metal::CompilerPolicy::Native {
        // The direct heap is volatile. Replacing its final possible scene
        // after Close must reject the entire batch, including the earlier
        // table dispatch. Repairing the descriptor permits the same list.
        let ordinary = mk_buf(&[0; 256]);
        write_scene(&heap, 7, ordinary.gpu_va);
        let error = queue.try_submit(&[&list.cb]).unwrap_err();
        assert!(
            error.contains("slot 7") && error.contains("no live top-level"),
            "{error}"
        );
        assert_eq!(
            unsafe {
                outputs[0]
                    .1
                    .cpu_ptr()
                    .unwrap()
                    .cast::<Row>()
                    .read_unaligned()
            },
            UNWRITTEN
        );
        write_scene(&heap, 7, far.gpu_va);
    }
    queue.try_submit(&[&list.cb]).unwrap();
    queue.wait_idle();
    let expected = [[1, 91, 37, f(1.)], [0, 0, 0, f(8.)], [1, 13, 12, f(3.)]];
    for (name, buf) in outputs {
        let out = unsafe { std::slice::from_raw_parts(buf.cpu_ptr().unwrap().cast::<Row>(), 17) };
        for i in 0..16 {
            assert_eq!(out[i], expected[i % 3], "{name} lane {i}");
        }
        assert_eq!(out[16], UNWRITTEN);
    }
}

/// A real, resident BLAS is still the wrong type for either TLAS binding.
pub(super) fn reject_blas(
    queue: &Queue,
    p: &Arc<ComputePipeline>,
    blas: u64,
    scene: u64,
    rays: u64,
) {
    for (table, root) in [(blas, scene), (scene, blas)] {
        let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "invalid scene").unwrap();
        write_scene(&heap, 0, table);
        let out = mk_buf(bytes_of(&[UNWRITTEN; 16]));
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.set_compute_pipeline(p.clone());
        list.compute_root.set_root_signature(p.rs.clone()).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.compute_root.set_descriptor(1, root).unwrap();
        list.compute_root.set_descriptor(2, out.gpu_va).unwrap();
        list.compute_root
            .set_constants(3, 0, &[0, 0, 255, 0])
            .unwrap();
        list.compute_root.set_descriptor(4, rays).unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        let error = queue.try_submit(&[&list.cb]).unwrap_err();
        assert!(error.contains("no live top-level"), "{error}");
        assert_eq!(
            unsafe { out.cpu_ptr().unwrap().cast::<Row>().read_unaligned() },
            UNWRITTEN
        );
    }
}
