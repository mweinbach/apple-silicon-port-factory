//! Reproducible offline and device checks. See docs/design/VULKAN_MESH.md.
//! External Vulkan-Samples inputs are read-only and never part of this crate.

use dxil_metal::vulkan_shader::program::{mesh, ExecutionModel as Model, Stage};
use std::{fs, path::PathBuf};

#[cfg(all(target_os = "macos", feature = "metal"))]
#[path = "vulkan_mesh/device.rs"]
mod device;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../out/vkmesh")
}

#[path = "vulkan_mesh/fixtures.rs"]
mod fixtures;

fn stage<'a>(words: &'a [u32], model: Model, specialization: &'a [(u32, u32)]) -> Stage<'a> {
    Stage {
        words,
        model: Some(model),
        entry: "main",
        specialization,
    }
}

#[test]
fn typed_contract() {
    let (task, mesh, frag) = (fixtures::task(), fixtures::mesh(), fixtures::fragment());
    let stages = [
        stage(&task, Model::TaskEXT, &[(7, 2)]),
        stage(&mesh, Model::MeshEXT, &[(13, 1)]),
        stage(&frag, Model::Fragment, &[]),
    ];
    let t = mesh::translate(&stages).unwrap();
    let info = mesh::Interface::read(&t.interface, &t.functions).unwrap();
    assert_eq!(info.stages[0].threads, Some([2, 1, 1]));
    assert_eq!(info.stages[0].specialization, [(7, 2)]);
    assert_eq!(info.stages[1].specialization, [(13, 1)]);
    assert_eq!(
        info.stages[2].specialization,
        [(17, 0.125f32.to_bits()), (18, 1)]
    );
    assert_eq!(info.stages[0].child_grid_upper_bound, Some([32, 1, 1]));
    assert_eq!(info.stages[0].payload, info.stages[1].payload);
    assert_eq!(
        info.stages[0].payload.as_ref().unwrap().allocation_bytes,
        16
    );
    assert_eq!(info.stages[0].size_words(&[72]).unwrap(), [72]);
    assert!(info.stages[0].size_words(&[2]).is_err());
    let output = info.stages[1].mesh_output.as_ref().unwrap();
    assert_eq!(output.topology, mesh::Topology::Points);
    assert!(output.point_size && output.cull_primitive);
    assert_eq!(output.varyings, info.stages[2].fragment_inputs);
    assert!(output.varyings[0].per_primitive);
    assert!(!info.requires_mesh && !info.requires_object && info.rasterization);
    assert!(t.msl.contains("[[object]]") && t.msl.contains("[[mesh]]"));
    assert!(!t.msl.contains("kernel void"));
    let obj = mesh::translate(&stages[..1]).unwrap();
    assert_eq!(obj.interface["requires_mesh"], true);
    let ms = mesh::translate(&stages[1..2]).unwrap();
    assert_eq!(ms.interface["requires_object"], true);
    let mut bad = t.interface.clone();
    bad["stages"][0]["threads"][0] = 8.into();
    assert!(mesh::Interface::read(&bad, &t.functions).is_err());
    let mut wrong = t.functions.clone();
    wrong.swap(0, 1);
    assert!(mesh::Interface::read(&t.interface, &wrong).is_err());
    let mut missing = t.interface.clone();
    missing["stages"][0]
        .as_object_mut()
        .unwrap()
        .remove("mesh_output");
    assert!(mesh::Interface::read(&missing, &t.functions).is_err());
    assert!(info.warnings.is_empty());
}

#[test]
fn dispatch_contracts() {
    let task = fixtures::dispatch();
    let grid = fixtures::grid(false);
    let t = stage(&task, Model::TaskEXT, &[]);
    let m = stage(&grid, Model::MeshEXT, &[]);
    let program = mesh::translate(&[t, m]).unwrap();
    let info = mesh::Interface::read(&program.interface, &program.functions).unwrap();
    assert!(!info.requires_mesh && !info.requires_object && !info.rasterization);
    assert!(info.stages[0].payload.is_none());
    assert_eq!(info.stages[0].object_grid_scratch_bytes, 16);
    assert_eq!(info.stages[0].object_threadgroup_lengths, [16]);
    assert_eq!(info.stages[0].child_grid_upper_bound, Some([3, 2, 2]));
    assert_eq!(info.stages[0].required_simd_width, Some(32));
    assert_eq!(info.stages[1].size_words(&[64]).unwrap(), [64]);
    assert!(info.stages[1].size_words(&[1u64 << 32]).is_err());
    assert!(info.check_grid([32, 32, 1]).is_ok());
    assert!(info.check_grid([32, 33, 1]).is_err());
    assert!(info.check_grid([u32::MAX; 3]).is_err());
    assert!(info.check_grid([0, 1, 1]).is_ok());
    let other = fixtures::grid(true);
    assert!(mesh::translate(&[t, stage(&other, Model::MeshEXT, &[])]).is_err());
    let mut large = task.clone();
    // A legal source dispatch bound may exceed the per-draw geometry budget
    // when many roots launch the largest possible grid.
    edit(
        &mut large,
        spirv::Op::Constant,
        |a| a[1] == 14,
        |a| a[2] = 255,
    );
    edit(
        &mut large,
        spirv::Op::BitwiseAnd,
        |a| a[1] == 47,
        |a| a[3] = 14,
    );
    let large = mesh::translate(&[stage(&large, Model::TaskEXT, &[]), m]).unwrap();
    let info = mesh::Interface::read(&large.interface, &large.functions).unwrap();
    assert!(info.check_grid([64, 1, 1]).is_ok());
    assert!(info.check_grid([65, 1, 1]).is_err());
}

fn edit(
    words: &mut [u32],
    op: spirv::Op,
    select: impl Fn(&[u32]) -> bool,
    change: impl FnOnce(&mut [u32]),
) {
    let mut at = 5;
    while at < words.len() {
        let n = (words[at] >> 16) as usize;
        if words[at] & 0xffff == op as u32 && select(&words[at + 1..at + n]) {
            change(&mut words[at + 1..at + n]);
            return;
        }
        at += n;
    }
    panic!("missing {op:?}");
}

fn unbounded() -> Vec<u32> {
    let mut words = fixtures::task();
    edit(
        &mut words,
        spirv::Op::EmitMeshTasksEXT,
        |_| true,
        |a| a[0] = 43,
    );
    words
}

fn grid_stride(stride: u32) -> Vec<u32> {
    let mut words = fixtures::grid(false);
    edit(
        &mut words,
        spirv::Op::Decorate,
        |a| a[1] == spirv::Decoration::ArrayStride as u32,
        |a| a[2] = stride,
    );
    words
}

#[test]
fn refusals() {
    use spirv::{Decoration as D, Op};
    let (task, ms, frag) = (fixtures::task(), fixtures::mesh(), fixtures::fragment());
    let t = stage(&task, Model::TaskEXT, &[]);
    let m = stage(&ms, Model::MeshEXT, &[]);
    let f = stage(&frag, Model::Fragment, &[]);
    for (index, group) in [
        vec![],
        vec![f],
        vec![t, f],
        vec![m, t],
        vec![m, m],
        vec![t, m, f, f],
        vec![Stage {
            entry: "missing",
            ..m
        }],
        vec![stage(&task, Model::TaskNV, &[])],
        vec![stage(&task, Model::TaskEXT, &[(7, 0)])],
        vec![stage(&task, Model::TaskEXT, &[(7, 257)])],
        vec![stage(&task, Model::TaskEXT, &[(7, 4), (7, 1)])],
        vec![stage(&ms, Model::MeshEXT, &[(99, 0)])],
        vec![t, m, stage(&frag, Model::Fragment, &[(18, 2)])],
        vec![
            t,
            m,
            stage(&frag, Model::Fragment, &[(17, f32::NAN.to_bits())]),
        ],
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            mesh::translate(&group).is_err(),
            "unexpected success for group {index}"
        );
    }
    let mut wrong = frag.clone();
    edit(
        &mut wrong,
        Op::Decorate,
        |a| a[1] == D::Location as u32 && a[2] == 5,
        |a| a[2] = 6,
    );
    assert!(mesh::translate(&[t, m, stage(&wrong, Model::Fragment, &[])]).is_err());
    // Flat vertex and flat primitive data can have identical scalar types
    // and locations. Removing only the rate must break this link.
    let mut wrong = frag.clone();
    let rate = [
        (3 << 16) | Op::Decorate as u32,
        20,
        D::PerPrimitiveEXT as u32,
    ];
    let at = wrong.windows(3).position(|w| w == rate).unwrap();
    wrong.drain(at..at + 3);
    assert!(
        mesh::translate(&[t, m, stage(&wrong, Model::Fragment, &[])])
            .unwrap_err()
            .to_string()
            .contains("matching mesh output")
    );
    let mut wrong = ms.clone();
    // Valid standalone payload with a different fixed array length.
    edit(&mut wrong, Op::TypeArray, |a| a[0] == 17, |a| a[2] = 13);
    let other = stage(&wrong, Model::MeshEXT, &[]);
    mesh::translate(&[other]).unwrap();
    assert!(mesh::translate(&[t, other])
        .unwrap_err()
        .to_string()
        .contains("payload"));
    let wrong = unbounded();
    assert!(mesh::translate(&[stage(&wrong, Model::TaskEXT, &[])])
        .unwrap_err()
        .to_string()
        .contains("bound"));
    // Word arrays may have an explicit larger stride. Overlapping words
    // still cannot be represented by the storage buffer layout.
    mesh::translate(&[stage(&grid_stride(8), Model::MeshEXT, &[])]).unwrap();
    assert!(mesh::translate(&[stage(&grid_stride(2), Model::MeshEXT, &[])]).is_err());
    let mut wrong = ms.clone();
    edit(&mut wrong, Op::SetMeshOutputsEXT, |_| true, |a| a[0] = 14);
    assert!(mesh::translate(&[stage(&wrong, Model::MeshEXT, &[])]).is_err());
    let mut wrong = ms.clone();
    edit(&mut wrong, Op::AccessChain, |a| a[2] == 32, |a| a[0] = 43);
    assert!(mesh::translate(&[stage(&wrong, Model::MeshEXT, &[])]).is_err());
    let mut wrong = ms.clone();
    edit(
        &mut wrong,
        Op::Decorate,
        |a| a[1] == D::Flat as u32,
        |a| a[1] = D::Invariant as u32,
    );
    assert!(mesh::translate(&[stage(&wrong, Model::MeshEXT, &[])]).is_err());
    let mut wrong = task.clone();
    wrong[5] = (2 << 16) | 65535;
    assert!(mesh::translate(&[stage(&wrong, Model::TaskEXT, &[])]).is_err());
    for n in 0..ms.len() {
        assert!(mesh::translate(&[stage(&ms[..n], Model::MeshEXT, &[])]).is_err());
    }
    let mut wrong = task.clone();
    wrong.insert(wrong.len() - 1, (1 << 16) | Op::Return as u32);
    assert!(mesh::translate(&[stage(&wrong, Model::TaskEXT, &[])]).is_err());
    let mut wrong = ms.clone();
    edit(
        &mut wrong,
        Op::Constant,
        |a| a[1] == 14,
        |a| a[2] = u32::MAX,
    );
    assert!(mesh::translate(&[stage(&wrong, Model::MeshEXT, &[])]).is_err());
    let mut wrong = ms.clone();
    let at = wrong
        .iter()
        .position(|&w| w == (3 << 16) | Op::SetMeshOutputsEXT as u32)
        .unwrap();
    let counts: Vec<_> = wrong.drain(at..at + 3).collect();
    wrong.splice(wrong.len() - 2..wrong.len() - 2, counts);
    assert!(mesh::translate(&[stage(&wrong, Model::MeshEXT, &[])]).is_err());
}

#[test]
#[ignore = "write the authored inputs for independent spirv-val validation"]
fn export_fixtures() {
    let dir = root().join("authored");
    fs::create_dir_all(&dir).unwrap();
    for (name, words) in [
        ("task", fixtures::task()),
        ("mesh", fixtures::mesh()),
        ("fragment", fixtures::fragment()),
        ("votes-2d", fixtures::votes(true)),
        ("dispatch", fixtures::dispatch()),
        ("grid", fixtures::grid(false)),
        ("parents", fixtures::parents()),
        ("child", fixtures::grid(true)),
        ("refuse-unbounded", unbounded()),
        ("grid-padded", grid_stride(8)),
    ] {
        fs::write(
            dir.join(format!("{name}.spv")),
            words
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    }
}
