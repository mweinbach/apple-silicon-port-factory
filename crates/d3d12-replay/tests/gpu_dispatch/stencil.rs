use super::support::depth::{self, Case};
use d3d12_replay::dispatch::*;
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{compute_texture_load_components, ResourceKind},
    CompiledShader, RootSignature,
};

#[test]
fn stencil_component_proof_uses_the_original_program() {
    let dxil = depth::shader(Case::Stencil);
    let rs = RootSignature::new_deferred(depth::root(Case::Stencil));
    let mask = |space, register| compute_texture_load_components(&dxil, &rs, space, register);
    assert_eq!(mask(0, 1).unwrap(), 15);
    assert_eq!(mask(0, 2).unwrap(), 15);
    assert_eq!(mask(0, 3).unwrap(), 2);
    assert!(mask(0, 0).is_err(), "comparison sampling");
    assert!(mask(1, 3).is_err(), "wrong space");
    assert!(compute_texture_load_components(&dxil[..32], &rs, 0, 3).is_err());
}

fn srv(s: &mut Snapshot, register: u32) -> (&mut ViewKey, &mut [u32; 10]) {
    let i = s.slots().unwrap().iter().position(|p| p.class == Class::Srv && p.register == register).unwrap();
    let Binding::Table {
        descriptor: Descriptor::Texture { resource: 0, view, origin: Some(ViewDesc::Explicit(words)), .. },
        ..
    } = &mut s.bindings[i]
    else {
        panic!("expected a shared texture with exact SRV descriptions")
    };
    assert_eq!((view.mips, view.slices), ((1, 1), (1, 1)));
    (view, words)
}

pub(super) fn verify(original: &Snapshot, native: &CompiledShader) {
    let mut changed = original.clone();
    assert_eq!(srv(&mut changed, 1).0.swizzle, 0x0100_0200);
    assert_eq!(srv(&mut changed, 2).0.swizzle, 0x0201_0201);

    // Replace only the last mip of the second stencil slice. Leave all
    // depth bytes and the captured output oracle intact for the negative.
    let values = [0, 1, 2, 127, 128, 129, 254, 255];
    let image = &mut changed.resources[0];
    assert_eq!(image.before.len(), 400);
    image.before[392..].copy_from_slice(&values);
    image.after.clone_from(&image.before);
    let r = Runner::new(&changed).unwrap();
    for mismatch in [r.reference().unwrap(), r.run_native(native).unwrap()] {
        assert_eq!(mismatch.resources[0].mismatches, 0);
        assert_eq!(mismatch.resources[1].mismatches, 32);
    }
    changed.resources[1].after = depth::stencil_answer(&values);
    let r = Runner::new(&changed).unwrap();
    for result in [r.reference().unwrap(), r.linear_msc().unwrap(), r.run_native(native).unwrap()] {
        assert!(result.passed(), "{result}");
    }

    // Only the green-only register can use the historical zero-alpha
    // swizzle. Check both actual mappings with the original library too.
    let mut old = changed.clone();
    srv(&mut old, 3).0.swizzle = 0x0000_0200;
    let r = Runner::new(&old).unwrap();
    assert!(r.reference().unwrap().passed());
    assert!(r.run_native(native).unwrap().passed());
    srv(&mut old, 1).0.swizzle = 0x0000_0200;
    let r = Runner::new(&old).unwrap();
    assert_eq!(r.reference().unwrap().resources[1].mismatches, 16);
    let err = r.run_native(native).unwrap_err();
    assert!(err.contains("shader reads W"), "{err}");

    // The plane number disappears in the Metal entry. Check the original
    // description on both aspects even if those bytes still agree.
    for register in [0, 2] {
        let mut bad = changed.clone();
        srv(&mut bad, register).1[8] ^= 1;
        let err = Runner::new(&bad).unwrap().run_native(native).unwrap_err();
        assert!(err.contains("native descriptor admission") && err.contains("plane"), "{err}");
    }
    let mut bad = changed.clone();
    srv(&mut bad, 2).0.swizzle = 0x0100_0200;
    let err = Runner::new(&bad).unwrap().run_native(native).unwrap_err();
    assert!(err.contains("recreated D3D view differs"), "{err}");

    // A fully typed allocation has the same Metal format. We have no
    // proof that the original allocation permits both D3D casts.
    let mut typed = changed.clone();
    typed.resources[0].desc.Format = 20;
    let err = Runner::new(&typed).unwrap().run_native(native).unwrap_err();
    assert!(err.contains("native descriptor admission") && err.contains("R32G8X24_TYPELESS"), "{err}");

    let mut signed = native.clone();
    let Some(NativeBindings::Dxil(access)) = &mut signed.native_bindings else { unreachable!() };
    access.iter_mut().find(|a| a.class == Class::Srv && a.register == 2).unwrap().kind =
        ResourceKind::Texture2dArray { component: 4 };
    let err = Runner::new(&changed).unwrap().run_native(&signed).unwrap_err();
    assert!(err.contains("native descriptor admission") && err.contains("unsigned stencil"), "{err}");
}
