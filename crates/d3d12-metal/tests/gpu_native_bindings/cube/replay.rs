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
