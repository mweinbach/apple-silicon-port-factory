// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{texture.c,tests/math.c}.
// Copyright (C) 2008 David Adam, Luis Busquets, Philip Nilsson and Henri
// Verbeet, 2009 Tony Wasserka, 2010 Christian Costa, Owen Rudge and Matteo
// Bruni for CodeWeavers. See LICENSE-LGPL-2.1.
// Wine's projection follows DirectXMath, Copyright (c) Microsoft Corporation,
// licensed under the MIT License. See LICENSE-MIT.
//! Project the six base faces of a caller-owned D3D9 cube texture into
//! the same real spherical harmonic basis used by D3DXSHEvalDirection.

use super::checked_method;
use super::fill::cube_coordinate;
use super::image::D3DERR_INVALIDCALL;
use super::math::{
    sh_eval_direction, vec3_normalize_val, D3DXSH_MAXORDER, D3DXSH_MINORDER, D3DXVECTOR3,
};
use super::requirements::{describe_level, Channel, Kind, MAX_LOCKED_BYTES};
use super::surface_load::{check, decode, paired_pixel, run, Hr, Layout, Region, Span};
use crate::misc::d3d9::D3DLOCKED_RECT;
use crate::types::HRESULT;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};

const COEFFICIENTS: usize = (D3DXSH_MAXORDER * D3DXSH_MAXORDER) as usize;

pub(in crate::misc) struct Projection {
    order: u32,
    dest: [*mut f32; 3],
    sum: [[f32; COEFFICIENTS]; 3],
    solid_angle: f32,
    total: [[f64; COEFFICIENTS]; 3],
    total_angle: f64,
    samples: usize,
}

impl Projection {
    pub(in crate::misc) fn new(order: u32, dest: [*mut f32; 3]) -> Hr<Self> {
        if !(D3DXSH_MINORDER..=D3DXSH_MAXORDER).contains(&order) || dest.iter().all(|p| p.is_null())
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let result = Self {
            order,
            dest,
            sum: [[0.; COEFFICIENTS]; 3],
            solid_angle: 0.,
            total: [[0.; COEFFICIENTS]; 3],
            total_angle: 0.,
            samples: 0,
        };
        result.check_outputs()?;
        Ok(result)
    }

    fn count(&self) -> usize {
        (self.order * self.order) as usize
    }

    fn check_outputs(&self) -> Hr<()> {
        for p in self.dest {
            if !p.is_null() {
                check(p, self.count() * size_of::<f32>(), true)?;
            }
        }
        Ok(())
    }

    // Keep the inner loop's native f32 arithmetic, but limit the
    // rounding error that would otherwise grow with millions of texels.
    fn merge(&mut self) {
        for (dst, src) in self.total.iter_mut().zip(&mut self.sum) {
            for (value, part) in dst.iter_mut().zip(src) {
                *value += f64::from(*part);
                *part = 0.;
            }
        }
        self.total_angle += f64::from(self.solid_angle);
        self.solid_angle = 0.;
        self.samples = 0;
    }

    // The D3D9 and DXGI paths validate their own mapped byte ranges and
    // decode texels differently, but share cube coordinates and the SH basis.
    pub(in crate::misc) fn face(
        &mut self,
        face: usize,
        edge: usize,
        sample: impl Fn(usize, usize) -> [f32; 4],
    ) {
        let mut basis = [0.; COEFFICIENTS];
        let n = self.count();
        let axis = |i: usize| (2. * i as f32 + 1.) / edge as f32 - 1.;
        for y in 0..edge {
            let v = axis(y);
            for x in 0..edge {
                let color = sample(x, y);
                let u = axis(x);
                let [x, y, z] = cube_coordinate(face, x, y, edge);
                let dir = vec3_normalize_val(D3DXVECTOR3 { x, y, z });
                unsafe { sh_eval_direction(basis.as_mut_ptr(), self.order, &dir) };
                // Differential solid angle of a unit cube face. The common
                // 1/edge² factor cancels during normalization.
                let r2 = 1. + u * u + v * v;
                let weight = 4. / (r2 * r2.sqrt());
                if self.samples == 1024 {
                    self.merge();
                }
                self.samples += 1;
                self.solid_angle += weight;
                for (i, b) in basis[..n].iter().enumerate() {
                    let weighted = b * weight;
                    for (channel, &value) in color[..3].iter().enumerate() {
                        if !self.dest[channel].is_null() {
                            self.sum[channel][i] += weighted * value;
                        }
                    }
                }
            }
        }
    }

    pub(in crate::misc) unsafe fn write(&mut self) -> Hr<()> {
        self.merge();
        // No guest references cross callbacks. Revalidate after the final
        // UnlockRect or Unmap and only expose complete projections.
        self.check_outputs()?;
        let scale = 4. * std::f64::consts::PI / self.total_angle;
        for (p, values) in self.dest.into_iter().zip(&self.total) {
            if !p.is_null() {
                for (i, &value) in values[..self.count()].iter().enumerate() {
                    p.add(i).write_unaligned((scale * value) as f32);
                }
            }
        }
        Ok(())
    }
}

pub unsafe extern "win64" fn D3DXSHProjectCubeMap(
    order: u32,
    texture: *mut c_void,
    red: *mut f32,
    green: *mut f32,
    blue: *mut f32,
) -> HRESULT {
    run(|| {
        if texture.is_null() || red.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut result = Projection::new(order, [red, green, blue])?;
        let ([width, height, _], code) = describe_level(texture, Kind::Cube, 0)?;
        let layout = Layout::get(code).map_err(|_| D3DERR_INVALIDCALL)?;
        if layout.block_w == 4 || layout.format.rgb == Channel::Index {
            log::warn!("D3DXSHProjectCubeMap cannot directly sample D3DFORMAT {code:#x}");
            return Err(D3DERR_INVALIDCALL);
        }
        let area = Region::new(None, width, height)?;
        Span::new(layout, area, layout.row(area.width), MAX_LOCKED_BYTES)?;
        for face in 0..6 {
            let lock = checked_method(texture, 19)?;
            let unlock = checked_method(texture, 20)?;
            let mut mapping = D3DLOCKED_RECT {
                bits: null_mut(),
                pitch: 0,
            };
            let hr = crate::call_guest8(
                lock,
                texture as u64,
                face,
                0,
                addr_of_mut!(mapping) as u64,
                0,
                0x10,
                0,
                0, // level zero, entire face, D3DLOCK_READONLY
            ) as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            let projected: Hr<()> = (|| {
                let pitch = usize::try_from(mapping.pitch).map_err(|_| D3DERR_INVALIDCALL)?;
                let span = Span::new(layout, area, pitch, MAX_LOCKED_BYTES)?;
                check(mapping.bits, span.end, false)?;
                let base = mapping.bits.cast::<u8>();
                result.face(face as usize, span.rows, |x, y| {
                    let paired = layout.block_w == 2;
                    let at = (if paired { x / 2 } else { x }) * layout.unit;
                    let texel =
                        std::slice::from_raw_parts(base.add(y * span.pitch + at), layout.unit);
                    if paired {
                        paired_pixel(layout.format.code, texel, x % 2)
                    } else {
                        decode(layout.format, texel, &[[0; 4]; 256])
                    }
                });
                Ok(())
            })();
            let hr = crate::call_guest8(unlock, texture as u64, face, 0, 0, 0, 0, 0, 0) as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            projected?;
        }
        result.write()
    })
}

#[cfg(test)]
mod tests {
    use super::super::image::{D3DFMT_A8R8G8B8, D3DFMT_DXT1};
    use super::*;
    use crate::com::register_vtable;
    use crate::misc::d3d9::D3DSURFACE_DESC;
    use crate::types::{E_FAIL, S_OK};
    use std::cell::Cell;

    #[repr(C)]
    struct Cube {
        table: *const usize,
        desc: D3DSURFACE_DESC,
        pitch: i32,
        faces: [Vec<u8>; 6],
        held: Cell<Option<u32>>,
        unlocks: Cell<u32>,
        fail_lock: Option<u32>,
        fail_unlock: Option<u32>,
    }

    unsafe extern "win64" fn describe(
        this: *const Cube,
        level: u32,
        out: *mut D3DSURFACE_DESC,
    ) -> HRESULT {
        if level != 0 {
            return E_FAIL;
        }
        out.write_unaligned((*this).desc);
        S_OK
    }

    unsafe extern "win64" fn lock(
        this: *const Cube,
        face: u32,
        level: u32,
        out: *mut D3DLOCKED_RECT,
        rect: u64,
        flags: u32,
    ) -> HRESULT {
        let cube = &*this;
        if level != 0
            || face >= 6
            || rect != 0
            || flags != 0x10
            || cube.held.get().is_some()
            || cube.fail_lock == Some(face)
        {
            return E_FAIL;
        }
        cube.held.set(Some(face));
        out.write_unaligned(D3DLOCKED_RECT {
            bits: cube.faces[face as usize].as_ptr().add(1).cast_mut().cast(),
            pitch: cube.pitch,
        });
        S_OK
    }

    unsafe extern "win64" fn unlock(this: *const Cube, face: u32, level: u32) -> HRESULT {
        let cube = &*this;
        if level != 0 || cube.held.take() != Some(face) {
            return E_FAIL;
        }
        cube.unlocks.set(cube.unlocks.get() + 1);
        if cube.fail_unlock == Some(face) {
            E_FAIL
        } else {
            S_OK
        }
    }

    impl Cube {
        fn new(edge: u32, format: u32) -> Self {
            static TABLE: std::sync::OnceLock<[usize; 22]> = std::sync::OnceLock::new();
            let table = TABLE.get_or_init(|| {
                let mut slots = [0; 22];
                slots[17] = describe as *const () as usize;
                slots[19] = lock as *const () as usize;
                slots[20] = unlock as *const () as usize;
                register_vtable(slots)
            });
            let pitch = Layout::get(format).unwrap().row(edge as usize) + 3;
            Self {
                table: table.as_ptr(),
                desc: D3DSURFACE_DESC {
                    format,
                    width: edge,
                    height: edge,
                    ..Default::default()
                },
                pitch: pitch as i32,
                faces: std::array::from_fn(|_| vec![0; 1 + edge as usize * pitch]),
                held: Cell::new(None),
                unlocks: Cell::new(0),
                fail_lock: None,
                fail_unlock: None,
            }
        }
        fn object(&self) -> *mut c_void {
            (self as *const Self).cast_mut().cast()
        }
        fn pattern(&mut self) {
            for (face, bytes) in self.faces.iter_mut().enumerate() {
                for (y, row) in bytes[1..].chunks_exact_mut(self.pitch as usize).enumerate() {
                    for (x, byte) in row.iter_mut().enumerate() {
                        *byte = (face * 111 + y * 39 + x * 7) as u8;
                    }
                }
            }
        }
        unsafe fn project(&self, order: u32, red: *mut f32) -> HRESULT {
            D3DXSHProjectCubeMap(order, self.object(), red, null_mut(), null_mut())
        }
    }

    #[test]
    fn projection_matches_wine_order_two_rgb_and_optional_channels() {
        for v in 24..=43 {
            assert_eq!(
                crate::lookup(&format!("d3dx9_{v}.dll"), "D3DXSHProjectCubeMap"),
                Some(D3DXSHProjectCubeMap as *const ())
            );
        }
        let mut cube = Cube::new(8, D3DFMT_A8R8G8B8);
        cube.pattern();
        let expected = [
            [1.77656245, -0.0111197047, 0.0208763797, -0.0210229922],
            [1.75811982, -0.0482511893, 0.0167397819, -0.0171497762],
            [1.75515056, -0.0407523997, 0.0105397226, -0.0246812664],
        ];
        let mut actual = [[0f32; 4]; 3];
        unsafe {
            assert_eq!(
                D3DXSHProjectCubeMap(
                    2,
                    cube.object(),
                    actual[0].as_mut_ptr(),
                    actual[1].as_mut_ptr(),
                    actual[2].as_mut_ptr()
                ),
                S_OK
            );
            for (value, reference) in actual
                .into_iter()
                .flatten()
                .zip(expected.into_iter().flatten())
            {
                assert!((value - reference).abs() < 3e-6, "{value} vs {reference}");
            }
            let mut red = [0.; 4];
            assert_eq!(cube.project(2, red.as_mut_ptr()), S_OK);
            assert_eq!(red, actual[0]);
            assert_eq!(cube.unlocks.get(), 12);
            assert!(cube.held.get().is_none());
        }
    }

    #[test]
    fn odd_paired_faces_project_the_same_as_individual_texels() {
        const EDGE: usize = 3;
        for (code, pair, first, second) in [
            (
                *b"RGBG",
                [10, 20, 30, 40],
                [40, 10, 20, 255],
                [40, 30, 20, 255],
            ),
            (
                *b"GRGB",
                [20, 10, 40, 30],
                [40, 10, 20, 255],
                [40, 30, 20, 255],
            ),
            (
                *b"YUY2",
                [15, 128, 47, 128],
                [15, 15, 15, 255],
                [47, 47, 47, 255],
            ),
            (
                *b"UYVY",
                [128, 15, 128, 47],
                [15, 15, 15, 255],
                [47, 47, 47, 255],
            ),
        ] {
            let mut packed = Cube::new(EDGE as u32, u32::from_le_bytes(code));
            let mut plain = Cube::new(EDGE as u32, D3DFMT_A8R8G8B8);
            for bytes in &mut packed.faces {
                for row in bytes[1..].chunks_exact_mut(packed.pitch as usize) {
                    row[..4].copy_from_slice(&pair);
                    row[4..8].copy_from_slice(&pair);
                    row[8..].fill(0xef);
                }
            }
            for bytes in &mut plain.faces {
                for row in bytes[1..].chunks_exact_mut(plain.pitch as usize) {
                    row[..4].copy_from_slice(&first);
                    row[4..8].copy_from_slice(&second);
                    row[8..12].copy_from_slice(&first);
                }
            }
            let project = |cube: &Cube| {
                let mut rgb = [[0.; 9]; 3];
                unsafe {
                    assert_eq!(
                        D3DXSHProjectCubeMap(
                            3,
                            cube.object(),
                            rgb[0].as_mut_ptr(),
                            rgb[1].as_mut_ptr(),
                            rgb[2].as_mut_ptr()
                        ),
                        S_OK
                    );
                }
                assert_eq!(cube.unlocks.get(), 6);
                rgb
            };
            assert_eq!(project(&packed), project(&plain));
        }
    }

    #[test]
    fn single_bright_face_projects_all_orders_and_writes_exactly_order_squared_floats() {
        let mut cube = Cube::new(1, D3DFMT_A8R8G8B8);
        cube.faces[0][3] = 255;
        let mut expected = [0.; 36];
        unsafe {
            sh_eval_direction(
                expected.as_mut_ptr(),
                6,
                &D3DXVECTOR3 {
                    x: 1.,
                    y: 0.,
                    z: 0.,
                },
            );
            for order in 2..=6 {
                let mut bytes = [0xccu8; 146];
                let ptr = bytes.as_mut_ptr().add(1).cast::<f32>();
                assert_eq!(cube.project(order, ptr), S_OK);
                let count = (order * order) as usize;
                assert_eq!(bytes[0], 0xcc);
                assert!(bytes[1 + count * 4..].iter().all(|v| *v == 0xcc));
                for (i, &basis) in expected[..count].iter().enumerate() {
                    assert!(
                        (ptr.add(i).read_unaligned() - basis * (2. * std::f32::consts::PI / 3.))
                            .abs()
                            < 1e-6
                    );
                }
            }
        }
    }

    #[test]
    fn rejects_bad_orders_formats_and_locks_without_partial_output() {
        let mut cube = Cube::new(2, D3DFMT_A8R8G8B8);
        let mut out = [42.; 4];
        unsafe {
            for order in [1, 7, u32::MAX] {
                assert_eq!(cube.project(order, out.as_mut_ptr()), D3DERR_INVALIDCALL);
            }
            assert_eq!(cube.project(2, null_mut()), D3DERR_INVALIDCALL);
            for format in [41, D3DFMT_DXT1, 0] {
                cube.desc.format = format;
                assert_eq!(cube.project(2, out.as_mut_ptr()), D3DERR_INVALIDCALL);
            }
            cube.desc.format = D3DFMT_A8R8G8B8;
            cube.desc.width = 1;
            assert_eq!(cube.project(2, out.as_mut_ptr()), D3DERR_INVALIDCALL);
            cube.desc.width = 2;
            assert_eq!(cube.unlocks.get(), 0);
            cube.fail_lock = Some(3);
            assert_eq!(cube.project(2, out.as_mut_ptr()), E_FAIL);
            assert_eq!(cube.unlocks.get(), 3);
            cube.fail_unlock = Some(1);
            assert_eq!(cube.project(2, out.as_mut_ptr()), E_FAIL);
            assert_eq!(cube.unlocks.get(), 5);
            cube.pitch = 7;
            assert_eq!(cube.project(2, out.as_mut_ptr()), D3DERR_INVALIDCALL);
            assert_eq!(cube.unlocks.get(), 6);
            assert!(cube.held.get().is_none());
            assert_eq!(out, [42.; 4]);
        }
    }

    #[test]
    fn uniform_map_preserves_unit_radiance() {
        for size in [1, 3, 8, 64, 128] {
            let mut cube = Cube::new(size, D3DFMT_A8R8G8B8);
            for face in &mut cube.faces {
                face.fill(255);
            }
            let mut red = [0.; 4];
            assert_eq!(unsafe { cube.project(2, red.as_mut_ptr()) }, S_OK);
            assert!(
                (red[0] - 2. * std::f32::consts::PI.sqrt()).abs() < 1e-5,
                "edge {size} {red:?}"
            );
            assert!(
                red[1..].iter().all(|&v| v.abs() < 1e-5),
                "edge {size} {red:?}"
            );
        }
    }
}
