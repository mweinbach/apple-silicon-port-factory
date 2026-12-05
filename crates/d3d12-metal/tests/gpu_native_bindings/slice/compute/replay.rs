use super::{exercise, range, run, Class, Param, RootSignature, RootSignatureDesc, IMAGE};
use crate::projection_capture::{self, descriptor};
use d3d12_metal::metal::dispatch_snapshot::*;

#[test]
#[ignore = "requires Metal 4, the reference converter and offline Metal tools"]
fn projected_capture() {
    projection_capture::run(
        "slice::compute::replay::projected_capture",
        true,
        |q, tracked| exercise(q, false, Some(tracked)),
        |q| run(q, false),
        replay,
    );
}

fn replay(mut s: Snapshot) {
    assert_eq!(
        s.dxil,
        include_bytes!("../../../fixtures/single_slice.cs.dxil")
    );
    assert!(!s.requires_slice_projection().unwrap());
    assert!(!s.requires_guarded_replay());
    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert_eq!(execute(&s, &s.kernel, Layout::Compatible).unwrap(), after);
    let image = descriptor(&mut s, 0).clone();
    *descriptor(&mut s, 1) = image;
    let separate = s.clone();
    separate.validate().unwrap();

    // The same original slot is still 2D in a second parameter. Keep
    // both guest writes and their original shared heap index on disk.
    for b in &mut s.bindings {
        if let Binding::Table { index: i @ 0, .. } = b {
            *i = 1;
        }
    }
    let bytes = s.encode().unwrap();
    let mut s = Snapshot::decode(&bytes).unwrap();
    assert_eq!(s.encode().unwrap(), bytes);
    assert!(s.requires_slice_projection().unwrap());
    assert!(!s.requires_cube_projection().unwrap());
    let Descriptor::Texture {
        origin: Some(ViewDesc::Explicit(words)),
        view,
        ..
    } = descriptor(&mut s, 1)
    else {
        panic!()
    };
    assert_eq!(&words[..6], IMAGE);
    assert_eq!(view.ty, 2);
    projection_capture::guarded_only(&s);

    let mut default = separate.clone();
    let Descriptor::Texture { origin, .. } = descriptor(&mut default, 1) else {
        panic!()
    };
    *origin = Some(ViewDesc::Default);
    default.validate().unwrap();
    assert!(default.requires_slice_projection().unwrap());
    let shader = default.compile_native_identified().unwrap().0;
    assert_eq!(execute_native(&default, &shader).unwrap(), after);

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
            1 => {
                w[1] = 5;
                w[7] = 1;
            }
            2 => view.ty = 3,
            3 => view.mips = (1, 1),
            4 => w[7] = 0.25f32.to_bits(),
            5 => w[2] = 0x1a0a,
            6 => *metadata = 1,
            7 => w[9] = 123,
            8 => view.slices.1 = 2,
            9 => w[0] = 42,
            _ => unreachable!(),
        }
        assert!(bad.requires_guarded_replay());
        let err = bad.encode().unwrap_err();
        assert!(
            err.contains("projected slice"),
            "mutation {n} failed with {err}"
        );
    }

    let mut desc = RootSignatureDesc::from_rts0(&s.root_signature).unwrap();
    desc.parameters.pop();
    let Param::DescriptorTable(ranges) = &mut desc.parameters[0].kind else {
        panic!()
    };
    ranges.push(range(Class::Srv, 1, 0, 1, 1));
    let shared = RootSignature::new_deferred(desc);
    assert!(projection_capture::shared_table_error(s, &shared).contains("original 2D slot"));
}
