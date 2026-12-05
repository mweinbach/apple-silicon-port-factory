//! Observe the mismatch at recording and discard it. Submit only matching
//! dimensions to the reference producer, keeping that legal output oracle
//! for isolated native replay.
use super::*;
use crate::projection_capture::{self, descriptor};
use d3d12_metal::metal::dispatch_snapshot::*;

#[test]
#[ignore = "requires Metal 4, the reference converter and offline Metal tools"]
fn projected_capture() {
    projection_capture::run(
        "cube::replay::projected_capture",
        false,
        |q, _| exercise(q, Case::RecordOnly),
        |q| exercise(q, Case::Reference),
        replay,
    );
}

#[test]
#[ignore = "requires Metal 4, the reference converter and offline Metal tools"]
fn projected_array_capture() {
    projection_capture::run_with_error(
        "cube::replay::projected_array_capture",
        Some("requires the original tracked cube SRV write"),
        |q, tracked| exercise(q, Case::RecordArrayOnly { tracked }),
        |q| exercise(q, Case::Reference),
        replay_array,
    );
}

fn replay_array(mut s: Snapshot) {
    assert!(!s.requires_guarded_replay());
    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert_eq!(execute(&s, &s.kernel, Layout::Compatible).unwrap(), after);

    // Exercise both directions at once with independent parameters, then
    // isolate the array projection and share one physical cube entry.
    let cube = descriptor(&mut s, 1).clone();
    let array = descriptor(&mut s, 0).clone();
    *descriptor(&mut s, 0) = cube.clone();
    *descriptor(&mut s, 1) = array;
    assert!(s.requires_cube_projection().unwrap());
    assert!(s.requires_cube_array_projection().unwrap());
    projection_capture::guarded_only(&s);
    *descriptor(&mut s, 1) = cube;
    let separate = s.clone();
    separate.validate().unwrap();
    for b in &mut s.bindings {
        if let Binding::Table { index: i @ 0, .. } = b {
            *i = 1;
        }
    }
    let bytes = s.encode().unwrap();
    let s = Snapshot::decode(&bytes).unwrap();
    assert_eq!(s.encode().unwrap(), bytes);
    assert!(!s.requires_cube_projection().unwrap());
    assert!(s.requires_cube_array_projection().unwrap());
    projection_capture::guarded_only(&s);

    // Keep the slots separate so these errors cannot be explained by
    // disagreement between two descriptions of a shared heap entry.
    let mut bad = separate.clone();
    let Descriptor::Texture { resource: src, .. } = *descriptor(&mut bad, 0) else {
        panic!()
    };
    let Descriptor::Buffer { resource, .. } = descriptor(&mut bad, 4) else {
        panic!()
    };
    let dst = *resource;
    *resource = src;
    assert!(bad.encode().unwrap_err().contains("writable alias"));
    let mut bad = separate.clone();
    let placement = bad.resources[src as usize].placement.unwrap();
    bad.resources[dst as usize].placement = Some(placement);
    assert!(bad.encode().unwrap_err().contains("overlapping placed"));

    for n in 0..13 {
        let mut bad = separate.clone();
        let Descriptor::Texture {
            origin,
            view,
            metadata,
            ..
        } = descriptor(&mut bad, 0)
        else {
            panic!()
        };
        let Some(ViewDesc::Explicit(w)) = origin else {
            panic!()
        };
        match n {
            0 => *origin = None,
            1 => *origin = Some(ViewDesc::Default),
            2 => view.slices.0 = 6,
            3 => view.slices.1 = 12,
            4 => view.mips = (1, 5),
            5 => w[6] = 0.25f32.to_bits(),
            6 => w[2] = 0x1a0a,
            7 => *metadata = 1,
            8 => w[7] = 1,    // non-canonical inactive union field
            9 => view.ty = 6, // disguise the cube as a Metal cube array
            10 => w[1] = 10,  // disguise it in the D3D write instead
            11 => w[0] = 42,
            12 => view.min_lod_bits = 1,
            _ => unreachable!(),
        }
        assert!(bad.requires_guarded_replay());
        let err = bad.encode().unwrap_err();
        assert!(
            err.contains("projected cube"),
            "mutation {n} failed with {err}"
        );
    }
    let shared = overlapping(RootSignatureDesc::from_rts0(&s.root_signature).unwrap());
    assert!(projection_capture::shared_table_error(s, &shared).contains("original cube slot"));
}

fn replay(mut s: Snapshot) {
    assert_eq!(s.dxil, SHADER);
    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert!(!s.requires_guarded_replay());
    assert_eq!(execute(&s, &s.kernel, Layout::Compatible).unwrap(), after);
    let shader = s.compile_native_identified().unwrap().0;
    assert_eq!(execute_native(&s, &shader).unwrap(), after);
    let array = descriptor(&mut s, 0).clone();
    *descriptor(&mut s, 1) = array;
    // Keep separate slots for the mutation tests. Otherwise a rejection
    // could simply mean the two descriptions of one heap entry disagree.
    let separate = s.clone();
    separate.validate().unwrap();
    // Both parameters now address the same guest slot. The second one
    // must retain its original CubeArray view throughout replay.
    for b in &mut s.bindings {
        if let Binding::Table { index, .. } = b {
            if *index == 0 {
                *index = 1;
            }
        }
    }
    let s = Snapshot::decode(&s.encode().unwrap()).unwrap();
    assert!(s.requires_guarded_replay() && s.requires_cube_projection().unwrap());
    projection_capture::guarded_only(&s);
    for n in 0..10 {
        let mut bad = separate.clone();
        let Descriptor::Texture {
            origin,
            view,
            metadata,
            ..
        } = descriptor(&mut bad, 1)
        else {
            panic!()
        };
        let Some(ViewDesc::Explicit(w)) = origin else {
            panic!()
        };
        match n {
            0 => *origin = None,
            1 => w[7] = 2,
            2 => view.slices.0 = 6,
            3 => view.mips = (1, 5),
            4 => w[8] = 0.25f32.to_bits(),
            5 => w[2] = 0x1a0a,
            6 => *metadata = 1,
            7 => w[9] = 123,  // non-canonical origin
            8 => view.ty = 5, // disguise the array as a Metal cube
            9 => w[1] = 9,    // disguise it in the D3D write instead
            _ => unreachable!(),
        }
        assert!(bad.requires_guarded_replay());
        let err = bad.encode().unwrap_err();
        assert!(
            err.contains("projected cube"),
            "mutation {n} failed with {err}"
        );
    }
    // Putting both declarations at the same offset in *one* parameter
    // leaves no place for two different Metal types. Reject on load too.
    let shared = overlapping(RootSignatureDesc::from_rts0(&s.root_signature).unwrap());
    assert!(projection_capture::shared_table_error(s, &shared).contains("original cube-array slot"));
}
