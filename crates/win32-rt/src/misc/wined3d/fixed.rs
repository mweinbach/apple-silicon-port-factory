//! Immutable descriptors from Wine 12 dlls/wined3d/{device,sampler}.c
//! (LGPL-2.1-or-later). All fields, including floating point bit patterns,
//! have DWORD width. Different descriptor types own distinct references.
use super::*;

pub(super) struct Fixed<const WORDS: usize> {
    pub device: usize,
    pub desc: [u32; WORDS],
    parent: Parent,
}

impl<const N: usize> Fixed<N> {
    pub(super) fn owned(device: usize, desc: [u32; N]) -> Owned {
        Owned::new(Self {
            device,
            desc,
            parent: Parent::default(),
        })
    }
}

macro_rules! fixed {
    ($ty:ident, $n:literal, $new:ident, $inc:ident, $dec:ident, $get:ident) => {
        pub(super) type $ty = Fixed<$n>;
        pub unsafe extern "win64" fn $new(
            device: usize,
            desc: usize,
            parent: usize,
            ops: usize,
            dst: usize,
        ) -> i32 {
            if !is::<Device>(device) || !output::<usize>(dst) {
                return INVALID;
            }
            let Some(desc) = read::<[u32; $n]>(desc) else {
                return INVALID;
            };
            if $n == 18 && !valid_sampler(&desc) {
                return INVALID;
            }
            let Some(parent) = Parent::new(parent, ops) else {
                return INVALID;
            };
            write(
                dst,
                create(Fixed {
                    device,
                    desc,
                    parent,
                }),
            );
            S_OK
        }
        ref_pair!($ty, $inc, $dec);
        pub unsafe extern "win64" fn $get(state: usize) -> usize {
            access::<$ty, _>(state, |s| s.parent.addr).unwrap_or(0)
        }
    };
}
fn valid_sampler(desc: &[u32]) -> bool {
    desc[..3].iter().all(|v| (1..=5).contains(v))
        && desc[7..=8].iter().all(|v| (1..=2).contains(v))
        && desc[9] <= 2
}

// names: wined3d_blend_state_create wined3d_blend_state_incref wined3d_blend_state_decref wined3d_blend_state_get_parent
fixed!(
    Blend,
    66,
    wined3d_blend_state_create,
    wined3d_blend_state_incref,
    wined3d_blend_state_decref,
    wined3d_blend_state_get_parent
);
// names: wined3d_depth_stencil_state_create wined3d_depth_stencil_state_incref wined3d_depth_stencil_state_decref wined3d_depth_stencil_state_get_parent
fixed!(
    DepthStencil,
    14,
    wined3d_depth_stencil_state_create,
    wined3d_depth_stencil_state_incref,
    wined3d_depth_stencil_state_decref,
    wined3d_depth_stencil_state_get_parent
);
// names: wined3d_rasterizer_state_create wined3d_rasterizer_state_incref wined3d_rasterizer_state_decref wined3d_rasterizer_state_get_parent
fixed!(
    Rasterizer,
    9,
    wined3d_rasterizer_state_create,
    wined3d_rasterizer_state_incref,
    wined3d_rasterizer_state_decref,
    wined3d_rasterizer_state_get_parent
);
// names: wined3d_sampler_create wined3d_sampler_incref wined3d_sampler_decref wined3d_sampler_get_parent
fixed!(
    Sampler,
    18,
    wined3d_sampler_create,
    wined3d_sampler_incref,
    wined3d_sampler_decref,
    wined3d_sampler_get_parent
);
