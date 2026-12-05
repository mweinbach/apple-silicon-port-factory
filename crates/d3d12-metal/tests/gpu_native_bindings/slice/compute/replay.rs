use super::{exercise, range, run, Class, Observe, Param, RootSignature, RootSignatureDesc, IMAGE};
use crate::projection_capture::{self, descriptor};
use d3d12_metal::metal::dispatch_snapshot::*;

#[test]
#[ignore = "requires Metal 4, the reference converter and offline Metal tools"]
fn projected_capture() {
    projection_capture::run(
        "slice::compute::replay::projected_capture",
        true,
        |q, tracked| exercise(q, false, Some((Observe::ArrayReader, tracked))),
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

    reject_conflict(s);
}

fn reject_conflict(s: Snapshot) {
    let mut desc = RootSignatureDesc::from_rts0(&s.root_signature).unwrap();
    desc.parameters.pop();
    let Param::DescriptorTable(ranges) = &mut desc.parameters[0].kind else {
        panic!()
    };
    ranges.push(range(Class::Srv, 1, 0, 1, 1));
    let shared = RootSignature::new_deferred(desc);
    assert!(
        projection_capture::shared_table_error(s, &shared).contains("original 2D or array slot")
    );
}

#[test]
#[ignore = "requires Metal 4, the reference converter and offline Metal tools"]
fn selected_image_capture() {
    projection_capture::run(
        "slice::compute::replay::selected_image_capture",
        true,
        |q, tracked| exercise(q, false, Some((Observe::ImageReader, tracked))),
        |q| run(q, false),
        replay_image,
    );
}

fn replay_image(mut s: Snapshot) {
    // Start with the matching reference readback. First exercise both
    // directions in one dispatch, on separate copies of the original slot.
    assert!(!s.requires_guarded_replay());
    let array = descriptor(&mut s, 1).clone();
    let mut both = s.clone();
    *descriptor(&mut both, 1) = descriptor(&mut s, 0).clone();
    *descriptor(&mut both, 0) = array.clone();
    assert!(both.requires_image_projection().unwrap());
    assert!(both.requires_slice_projection().unwrap());
    projection_capture::guarded_only(&both);

    // Put the real chain at slice one, preceded by distinct sentinel
    // bytes. Both parameters select the same array slot. Only the second
    // reader requires a private 2D view. All captured bytes must survive.
    let mut selected = array;
    let Descriptor::Texture {
        resource,
        view,
        origin: Some(ViewDesc::Explicit(w)),
        ..
    } = &mut selected
    else {
        panic!()
    };
    let r = &mut s.resources[*resource as usize];
    assert_eq!(r.desc.DepthOrArraySize, 1);
    r.desc.DepthOrArraySize = 2;
    for bytes in [&mut r.before, &mut r.after] {
        bytes.splice(..0, std::iter::repeat_n(0x37, bytes.len()));
    }
    w[6] = 1;
    w[5] = u32::MAX;
    view.slices = (1, 1);
    *descriptor(&mut s, 1) = selected.clone();
    *descriptor(&mut s, 0) = selected;
    let separate = s.clone();
    for b in &mut s.bindings {
        if let Binding::Table { index: i @ 0, .. } = b {
            *i = 1;
        }
    }
    let bytes = s.encode().unwrap();
    let s = Snapshot::decode(&bytes).unwrap();
    assert_eq!(s.encode().unwrap(), bytes);
    assert!(s.requires_image_projection().unwrap());
    assert!(!s.requires_slice_projection().unwrap());
    projection_capture::guarded_only(&s);
    reject_conflict(s);

    for n in 0..17 {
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
            2 => view.ty = 2,
            3 => view.slices.0 = 0,
            4 => w[6] = 0,
            5 => w[7] = 2,
            6 => w[8] = 1,
            7 => w[9] = 1f32.to_bits(),
            8 => w[2] = 0x160a,
            9 => w[0] = 42,
            10 => w[5] = 3,
            11 => w[3] = 1,
            12 => *metadata = 1,
            13 => view.min_lod_bits = 1,
            14 => {
                // Even mutually consistent ranges cannot select two layers.
                w[6] = 0;
                w[7] = 2;
                view.slices = (0, 2);
            }
            15 => {
                view.ty = 2;
                *origin = None;
            }
            16 => {
                view.ty = 2;
                *w = [28, 4, 0x1688, 0, 0, u32::MAX, 0, 0, 0, 0];
            }
            _ => unreachable!(),
        }
        assert!(bad.requires_guarded_replay());
        let err = bad.encode().unwrap_err();
        assert!(
            err.contains("projected slice"),
            "mutation {n} failed with {err}"
        );
    }
}
