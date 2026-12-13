// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{texture.c,tests/texture.c}
// and include/d3dx9tex.h. Copyright (C) 2009 Tony Wasserka, 2010 Christian
// Costa, 2010 Owen Rudge and Matteo Bruni for CodeWeavers.
// See LICENSE-LGPL-2.1.
//! CPU mip generation on caller-owned IDirect3DBaseTexture9 objects.

use super::checked_method;
use super::image::{D3DERR_INVALIDCALL, D3DX_DEFAULT};
use super::requirements::{acquire_level, Kind};
pub(super) use super::requirements::{describe_level, level_count, Level};
use super::surface_load::{load_surface_pair, run, validate_filter, Hr, Palette, BOX};
use super::volume_load::load_volume_pair;
use crate::misc::d3d9::{D3DRTYPE_CUBETEXTURE, D3DRTYPE_TEXTURE, D3DRTYPE_VOLUMETEXTURE};
use crate::types::HRESULT;
use std::ffi::c_void;
use std::ptr::null;

pub(super) unsafe fn level(texture: *mut c_void, kind: Kind, face: u32, index: u32) -> Hr<Level> {
    acquire_level(checked_method(texture, 18)?, texture, kind, face, index)
}

pub(super) unsafe fn kind(texture: *mut c_void) -> Hr<Kind> {
    let method = checked_method(texture, 10)?;
    match crate::call_guest8(method, texture as u64, 0, 0, 0, 0, 0, 0, 0) as u32 {
        D3DRTYPE_TEXTURE => Ok(Kind::Texture),
        D3DRTYPE_VOLUMETEXTURE => Ok(Kind::Volume),
        D3DRTYPE_CUBETEXTURE => Ok(Kind::Cube),
        _ => Err(D3DERR_INVALIDCALL),
    }
}

pub unsafe extern "win64" fn D3DXFilterTexture(
    texture: *mut c_void,
    palette: Palette,
    source_level: u32,
    filter: u32,
) -> HRESULT {
    run(|| {
        let mut flags = validate_filter(filter)?;
        let source = if source_level == D3DX_DEFAULT {
            0
        } else {
            source_level
        };
        let levels = level_count(texture)?;
        if source >= levels {
            return Err(D3DERR_INVALIDCALL);
        }
        let kind = kind(texture)?;
        let (size, format) = describe_level(texture, kind, source)?;
        let largest = size[0].max(size[1]).max(size[2]);
        if levels - source > u32::BITS - largest.leading_zeros() {
            return Err(D3DERR_INVALIDCALL);
        }
        // Wine's Windows readbacks for non-powers of two match the normal
        // load default, TRIANGLE | DITHER. Powers of two use BOX instead.
        if filter == D3DX_DEFAULT && size.into_iter().all(u32::is_power_of_two) {
            flags = BOX;
        }
        let faces = if kind == Kind::Cube { 6 } else { 1 };
        for face in 0..faces {
            let mut dims = size;
            let mut src = level(texture, kind, face, source)?;
            for index in source + 1..levels {
                let dst = level(texture, kind, face, index)?;
                let hr = if kind == Kind::Volume {
                    load_volume_pair(
                        dst.object(),
                        palette,
                        null(),
                        src.object(),
                        palette,
                        null(),
                        flags,
                        0,
                        Some((dims, format)),
                    )
                } else {
                    load_surface_pair(
                        dst.object(),
                        palette,
                        null(),
                        src.object(),
                        palette,
                        null(),
                        flags,
                        0,
                        Some(([dims[0], dims[1]], format)),
                    )
                };
                if hr < 0 {
                    return Err(hr);
                }
                dims = dims.map(|n| (n / 2).max(1));
                src = dst;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::image::D3DFMT_A8;
    use super::super::surface_load::{DITHER, NONE, POINT, TRIANGLE};
    use super::*;
    use crate::misc::d3d9::{D3DLOCKED_BOX, D3DLOCKED_RECT, D3DSURFACE_DESC, D3DVOLUME_DESC};
    use crate::types::{E_FAIL, S_OK};
    use std::ptr::{addr_of_mut, null_mut};

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(in super::super) struct Mip {
        pub(in super::super) table: *const usize,
        pub(in super::super) dims: [u32; 3],
        pub(in super::super) bytes: [u8; 64],
        pub(in super::super) refs: i32,
        pub(in super::super) releases: u32,
        pub(in super::super) reads: u32,
        pub(in super::super) writes: u32,
        pub(in super::super) unlocks: u32,
        pub(in super::super) fail: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(in super::super) struct Texture {
        pub(in super::super) table: *const usize,
        pub(in super::super) kind: u32,
        pub(in super::super) levels: u32,
        pub(in super::super) mips: *mut Mip,
        pub(in super::super) fail_get: usize,
        pub(in super::super) fail_desc: bool,
    }

    unsafe fn describe(out: u64, volume: bool, [width, height, depth]: [u32; 3]) {
        if volume {
            (out as *mut D3DVOLUME_DESC).write_unaligned(D3DVOLUME_DESC {
                format: D3DFMT_A8,
                width,
                height,
                depth,
                ..D3DVOLUME_DESC::default()
            });
        } else {
            (out as *mut D3DSURFACE_DESC).write_unaligned(D3DSURFACE_DESC {
                format: D3DFMT_A8,
                width,
                height,
                ..D3DSURFACE_DESC::default()
            });
        }
    }

    const FAILED: u64 = E_FAIL as u32 as u64;
    const PER_FACE: usize = 3;

    unsafe extern "win64" fn texture<const SLOT: usize>(
        this: u64,
        a: u64,
        b: u64,
        c: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let t = (this as *const Texture).read_unaligned();
        match SLOT {
            10 => return t.kind as u64,
            13 => return t.levels as u64,
            17 if !t.fail_desc && a < PER_FACE as u64 => {
                describe(
                    b,
                    t.kind == D3DRTYPE_VOLUMETEXTURE,
                    t.mips.add(a as usize).read_unaligned().dims,
                );
            }
            18 => {
                let (face, index, out) = if t.kind == D3DRTYPE_CUBETEXTURE {
                    (a, b, c)
                } else {
                    (0, a, b)
                };
                if face >= 6 || index >= PER_FACE as u64 || index >= t.levels as u64 || out == 0 {
                    return FAILED;
                }
                let i = face as usize * PER_FACE + index as usize;
                if i == t.fail_get {
                    return FAILED;
                }
                let p = t.mips.add(i);
                let mut m = p.read_unaligned();
                m.refs += 1;
                p.write_unaligned(m);
                (out as *mut *mut Mip).write_unaligned(p);
            }
            _ => return FAILED,
        }
        0
    }

    unsafe extern "win64" fn subresource<const SLOT: usize>(
        this: u64,
        a: u64,
        b: u64,
        flags: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let p = this as *mut Mip;
        let mut m = p.read_unaligned();
        if m.refs != 1 || (m.fail == SLOT && !matches!(SLOT, 10 | 14)) {
            return FAILED;
        }
        match SLOT {
            2 => {
                m.refs -= 1;
                m.releases += 1;
            }
            8 | 12 => describe(a, SLOT == 8, m.dims),
            9 | 13 => {
                if b != 0 || m.reads + m.writes != m.unlocks {
                    return FAILED;
                }
                match flags {
                    0 => m.writes += 1,
                    0x10 => m.reads += 1,
                    _ => return FAILED,
                }
                let pitch = m.dims[0] as i32;
                let bits = addr_of_mut!((*p).bytes).cast();
                if SLOT == 9 {
                    (a as *mut D3DLOCKED_BOX).write_unaligned(D3DLOCKED_BOX {
                        row_pitch: pitch,
                        slice_pitch: pitch * m.dims[1] as i32,
                        bits,
                    });
                } else {
                    (a as *mut D3DLOCKED_RECT).write_unaligned(D3DLOCKED_RECT { pitch, bits });
                }
            }
            10 | 14 => m.unlocks += 1,
            _ => return FAILED,
        }
        p.write_unaligned(m);
        if m.fail == SLOT {
            FAILED
        } else {
            0
        }
    }

    pub(in super::super) fn fixture(kind: Kind, size: u32) -> (Texture, Box<[Mip; 18]>) {
        static TABLE: std::sync::OnceLock<[usize; 19]> = std::sync::OnceLock::new();
        static SUB: std::sync::OnceLock<[usize; 15]> = std::sync::OnceLock::new();
        let table = TABLE.get_or_init(|| {
            let mut slots = [0; 19];
            slots[10] = texture::<10> as *const () as usize;
            slots[13] = texture::<13> as *const () as usize;
            slots[17] = texture::<17> as *const () as usize;
            slots[18] = texture::<18> as *const () as usize;
            crate::com::register_vtable(slots)
        });
        let sub = SUB.get_or_init(|| {
            let mut slots = [0; 15];
            slots[2] = subresource::<2> as *const () as usize;
            slots[8] = subresource::<8> as *const () as usize;
            slots[9] = subresource::<9> as *const () as usize;
            slots[10] = subresource::<10> as *const () as usize;
            slots[12] = subresource::<12> as *const () as usize;
            slots[13] = subresource::<13> as *const () as usize;
            slots[14] = subresource::<14> as *const () as usize;
            crate::com::register_vtable(slots)
        });
        let mut mips = Box::new(std::array::from_fn(|i| {
            let n = (size >> (i % PER_FACE)).max(1);
            let depth = if kind == Kind::Volume { n } else { 1 };
            assert!(n * n * depth <= 64);
            Mip {
                table: sub.as_ptr(),
                dims: [n, n, depth],
                bytes: [0xcc; 64],
                refs: 0,
                releases: 0,
                reads: 0,
                writes: 0,
                unlocks: 0,
                fail: 0,
            }
        }));
        let texture = Texture {
            table: table.as_ptr(),
            kind: kind as u32,
            levels: PER_FACE as u32,
            mips: mips.as_mut_ptr(),
            fail_get: usize::MAX,
            fail_desc: false,
        };
        (texture, mips)
    }

    unsafe fn generate(t: &mut Texture, src: u32, flags: u32) -> HRESULT {
        D3DXFilterTexture((t as *mut Texture).cast(), null(), src, flags)
    }

    #[test]
    fn each_mip_reads_the_preceding_surface_or_volume_and_releases_it() {
        for kind in [Kind::Texture, Kind::Volume] {
            let (mut texture, mut mips) = fixture(kind, 4);
            mips[0].bytes = std::array::from_fn(|i| (i * 4) as u8);
            assert_eq!(
                unsafe { generate(&mut texture, D3DX_DEFAULT, D3DX_DEFAULT) },
                S_OK
            );
            if kind == Kind::Volume {
                assert_eq!(&mips[1].bytes[..8], &[42, 50, 74, 82, 170, 178, 202, 210]);
                assert_eq!(mips[2].bytes[0], 126);
            } else {
                assert_eq!(&mips[1].bytes[..4], &[10, 18, 42, 50]);
                assert_eq!(mips[2].bytes[0], 30);
            }
            for (i, m) in mips.iter().take(3).enumerate() {
                assert_eq!((m.refs, m.releases), (0, 1));
                assert_eq!(m.writes, u32::from(i != 0));
                assert_eq!(m.reads, u32::from(i != 2));
                assert_eq!(m.unlocks, m.reads + m.writes);
            }
        }
    }

    #[test]
    fn cube_faces_start_from_the_selected_level_and_do_not_cross() {
        let (mut texture, mut mips) = fixture(Kind::Cube, 4);
        for (face, chain) in mips.chunks_exact_mut(PER_FACE).enumerate() {
            chain[1].bytes[0] = 12 + face as u8;
        }
        assert_eq!(unsafe { generate(&mut texture, 1, POINT) }, S_OK);
        for (face, chain) in mips.chunks_exact(PER_FACE).enumerate() {
            assert_eq!(chain[0].releases, 0);
            assert_eq!(chain[1].reads, 1);
            assert_eq!(chain[2].bytes[0], 12 + face as u8);
            assert_eq!(chain[2].writes, 1);
            assert_eq!((chain[1].releases, chain[2].releases), (1, 1));
            assert!(chain.iter().all(|m| m.refs == 0));
        }
    }

    #[test]
    fn npot_default_matches_triangle_with_dither() {
        let sample = |flags| {
            let (mut texture, mut mips) = fixture(Kind::Texture, 6);
            texture.levels = 2;
            mips[0].bytes.fill(0);
            mips[0].bytes[0] = 255;
            assert_eq!(unsafe { generate(&mut texture, 0, flags) }, S_OK);
            mips[1].bytes
        };
        assert_eq!(sample(D3DX_DEFAULT), sample(TRIANGLE | DITHER));
        assert_ne!(sample(D3DX_DEFAULT), sample(BOX));
    }

    #[test]
    fn reject_invalid_mip_shapes_before_locking_either_level() {
        for kind in [Kind::Texture, Kind::Cube, Kind::Volume] {
            let (mut texture, mut mips) = fixture(kind, 4);
            mips[1].dims[if kind == Kind::Volume { 2 } else { 0 }] = 3;
            assert_eq!(
                unsafe { generate(&mut texture, 0, NONE) },
                D3DERR_INVALIDCALL
            );
            assert_eq!((mips[0].releases, mips[1].releases), (1, 1));
            assert!(mips
                .iter()
                .all(|m| m.refs == 0 && m.reads == 0 && m.writes == 0));
            texture.levels = 4;
            assert_eq!(
                unsafe { generate(&mut texture, 0, NONE) },
                D3DERR_INVALIDCALL
            );
            assert_eq!((mips[0].releases, mips[1].releases), (1, 1));
        }
    }

    #[test]
    fn invalid_filters_levels_and_failed_getters_never_report_generated_mips() {
        unsafe {
            let (mut texture, mut mips) = fixture(Kind::Texture, 4);
            assert_eq!(
                D3DXFilterTexture(null_mut(), null(), 0, NONE),
                D3DERR_INVALIDCALL
            );
            for (source, flags) in [(3, NONE), (0, 0), (0, 6), (0, 0x1000_0001)] {
                assert_eq!(generate(&mut texture, source, flags), D3DERR_INVALIDCALL);
            }
            texture.kind = 0;
            assert_eq!(generate(&mut texture, 0, NONE), D3DERR_INVALIDCALL);
            texture.kind = Kind::Texture as u32;
            texture.fail_desc = true;
            assert_eq!(generate(&mut texture, 0, NONE), E_FAIL);
            texture.fail_desc = false;
            texture.fail_get = 1;
            assert_eq!(generate(&mut texture, 0, NONE), E_FAIL);
            assert_eq!((mips[0].releases, mips[0].reads), (1, 0));
            texture.fail_get = usize::MAX;
            mips[1].fail = 14;
            assert_eq!(generate(&mut texture, 0, NONE), E_FAIL);
            assert_eq!(
                (mips[0].releases, mips[1].releases, mips[2].releases),
                (2, 1, 0)
            );
            assert_eq!((mips[1].writes, mips[1].unlocks), (1, 1));
            assert!(mips.iter().all(|m| m.refs == 0));
            assert_eq!(generate(&mut texture, 2, NONE), S_OK);
            assert_eq!((mips[2].releases, mips[2].writes), (1, 0));
        }
    }
}
