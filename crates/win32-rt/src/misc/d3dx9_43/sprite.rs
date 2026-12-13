// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{sprite.c,tests/core.c} and
// include/d3dx9core.h, Copyright 2007-2008 Tony Wasserka.
// See LICENSE-LGPL-2.1. Flag semantics per Microsoft Learn D3DXSPRITE.
//! ID3DXSprite batches device-owned textures and snapshots the transform
//! and source rectangle at Draw. End restores device state even when the
//! device rejects a submission. No locks span COM callbacks.

use super::children::{create, get_device, query, Child, Object, Out, Session};
use super::draw_state::{vertices, DrawState};
use super::image::D3DXERR_INVALIDDATA;
use super::math::{
    matrix_inverse, matrix_multiply, vec3_transform_coord, vec3_transform_normal,
    D3DXMATRIX as Matrix, D3DXVECTOR3 as Point,
};
use super::mesh_object::Interface;
use super::requirements::device_caps;
use super::surface_load::{run, Hr};
use super::{checked_method, checked_range, D3DERR_INVALIDCALL};
use crate::com::{com_add_ref, com_release, guid, register_vtable_once, ComObj, Guid};
use crate::misc::d3d9::{D3DCAPS9, D3DSURFACE_DESC};
use crate::types::{E_OUTOFMEMORY, HRESULT};
use crate::user32::RECT;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::OnceLock;

const NO_SAVE: u32 = 1;
const NO_MODIFY: u32 = 2;
const OBJECT_SPACE: u32 = 4;
const BILLBOARD: u32 = 8;
const ALPHA: u32 = 0x10;
const TEXTURE_ORDER: u32 = 0x20;
const FRONT: u32 = 0x40;
const BACK: u32 = 0x80;
const BORROW_TEXTURE: u32 = 0x100;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Vertex {
    point: Point,
    color: u32,
    uv: [f32; 2],
}
const _: () = assert!(std::mem::size_of::<Vertex>() == 24);

struct Quad {
    texture: usize,
    _reference: Option<Interface>,
    depth: f32,
    vertices: [Vertex; 4],
}

struct Batch {
    flags: u32,
    saved: DrawState,
    sprites: Vec<Quad>,
}

#[derive(Clone, Copy)]
struct Camera {
    world_view: Matrix,
    right_handed: bool,
}

struct State {
    transform: Matrix,
    camera: Option<Camera>,
    batch: Option<Batch>,
}

struct Sprite {
    state: Session<State>,
    caps: D3DCAPS9,
    device: Interface,
}
type This = *mut ComObj<Sprite>;

impl Child for Sprite {
    const IID: Guid = guid("ba0b762d-7d28-43ec-b9dc-2f84443b0614");

    fn device(&self) -> &Interface {
        &self.device
    }
    fn table() -> *const usize {
        static TABLE: OnceLock<[usize; 14]> = OnceLock::new();
        register_vtable_once(&TABLE, || {
            [
                query::<Self> as *const () as usize,
                com_add_ref::<Self> as *const () as usize,
                com_release::<Self> as *const () as usize,
                get_device::<Self> as *const () as usize,
                get_transform as *const () as usize,
                set_transform as *const () as usize,
                set_world_view::<true> as *const () as usize,
                set_world_view::<false> as *const () as usize,
                begin as *const () as usize,
                draw as *const () as usize,
                flush as *const () as usize,
                end as *const () as usize,
                reset as *const () as usize,
                reset as *const () as usize,
            ]
        })
    }
}

pub unsafe extern "win64" fn D3DXCreateSprite(device: Object, out: Out) -> HRESULT {
    create(device, out, |device| {
        Ok(Sprite {
            state: Session::new(State {
                transform: Matrix::identity(),
                camera: None,
                batch: None,
            }),
            caps: device_caps(device.ptr())?,
            device,
        })
    })
}

unsafe extern "win64" fn get_transform(this: This, out: *mut Matrix) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        let matrix = ComObj::inner(this)
            .state
            .edit(|state| Ok(state.transform))?;
        out.write_unaligned(matrix);
        Ok(())
    })
}

unsafe extern "win64" fn set_transform(this: This, matrix: *const Matrix) -> HRESULT {
    run(|| {
        checked_range(matrix, 1, false)?;
        ComObj::inner(this).state.edit(|state| {
            state.transform = matrix.read_unaligned();
            Ok(())
        })
    })
}

unsafe fn input<T: Copy>(ptr: *const T, default: T) -> Hr<T> {
    if ptr.is_null() {
        return Ok(default);
    }
    checked_range(ptr, 1, false)?;
    Ok(ptr.read_unaligned())
}

unsafe extern "win64" fn set_world_view<const RH: bool>(
    this: This,
    world: *const Matrix,
    view: *const Matrix,
) -> HRESULT {
    run(|| {
        let world = input(world, Matrix::identity())?;
        let view = input(view, Matrix::identity())?;
        let mut world_view = Matrix::identity();
        matrix_multiply(&mut world_view, &world, &view);
        ComObj::inner(this).state.edit(|state| {
            state.camera = Some(Camera {
                world_view,
                right_handed: RH,
            });
            Ok(())
        })
    })
}

impl Sprite {
    unsafe fn setup(&self, state: &mut DrawState, flags: u32) -> Hr<()> {
        let device = &self.device;
        let caps = &self.caps;
        let modify = flags & NO_MODIFY == 0;
        state.bindings(device, modify)?;
        if !modify {
            return Ok(());
        }
        let alpha = flags & ALPHA != 0;
        state.render(
            device,
            &[
                (27, u32::from(alpha)),
                (25, 5),
                (24, 0),
                (15, u32::from(alpha && caps.alpha_cmp_caps & 0x10 != 0)),
                (171, 1),
                (136, 1),
                (152, 0),
                (168, 15),
                (22, 1),
                (20, 6),
                (145, 1),
                (184, 0),
                (8, 3),
                (28, 0),
                (167, 0),
                (137, 0),
                (48, 0),
                (206, 0),
                (9, 2),
                (29, 0),
                (19, 5),
                (194, 0),
                (52, 0),
                (151, 0),
                (128, 0),
            ],
        )?;
        state.stage(
            device,
            67,
            0,
            &[
                (5, 2),
                (6, 0),
                (4, 4),
                (2, 2),
                (3, 0),
                (1, 4),
                (11, 0),
                (24, 0),
            ],
        )?;
        state.stage(device, 67, 1, &[(4, 1), (1, 1)])?;
        let anisotropic = |flag| {
            if caps.texture_filter_caps & flag != 0 {
                3
            } else {
                2
            }
        };
        let mip = if caps.texture_filter_caps & 0x20000 != 0 {
            2
        } else {
            1
        };
        state.stage(
            device,
            69,
            0,
            &[
                (1, 3),
                (2, 3),
                (5, anisotropic(0x0400_0000)),
                (9, 0),
                (10, caps.max_anisotropy.max(1)),
                (6, anisotropic(0x400)),
                (7, mip),
                (8, 0),
                (11, 0),
            ],
        )?;
        if flags & OBJECT_SPACE == 0 {
            state.transforms(device, Matrix::identity(), true)?;
        }
        Ok(())
    }
}

unsafe extern "win64" fn begin(this: This, flags: u32) -> HRESULT {
    let sprite = ComObj::inner(this);
    run(|| {
        sprite.state.edit(|state| {
            if state.batch.is_some()
                || flags & !0x1ff != 0
                || flags & (FRONT | BACK) == (FRONT | BACK)
                || (flags & (FRONT | BACK | BILLBOARD) != 0 && state.camera.is_none())
            {
                return Err(D3DERR_INVALIDCALL);
            }
            let saved = DrawState::begin(&sprite.device, flags & NO_SAVE == 0, |s| {
                sprite.setup(s, flags)
            })?;
            state.batch = Some(Batch {
                flags,
                saved,
                sprites: Vec::new(),
            });
            Ok(())
        })
    })
}

unsafe fn point(p: Point, matrix: &Matrix) -> Hr<Point> {
    let mut result = Point::default();
    vec3_transform_coord(&mut result, &p, matrix);
    if !result.x.is_finite() || !result.y.is_finite() || !result.z.is_finite() {
        crate::report_boundary_nan("ID3DXSprite", 0, 0, "non-finite position after projection");
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(result)
}

unsafe fn geometry(
    flags: u32,
    transform: &Matrix,
    camera: Option<Camera>,
    size: [u32; 2],
    rect: RECT,
    center: Point,
    position: Point,
    color: u32,
) -> Hr<([Vertex; 4], f32)> {
    let mut rotation = Matrix::identity();
    if flags & BILLBOARD != 0 {
        let view = camera.ok_or(D3DERR_INVALIDCALL)?.world_view;
        if matrix_inverse(&mut rotation, null_mut(), &view).is_null() {
            return Err(D3DXERR_INVALIDDATA);
        }
        for row in &mut rotation.m[..3] {
            let scale = row[0].hypot(row[1]).hypot(row[2]);
            if !scale.is_finite() || scale == 0.0 {
                return Err(D3DXERR_INVALIDDATA);
            }
            for c in &mut row[..3] {
                *c /= scale;
            }
        }
    }
    let depth = if flags & (FRONT | BACK) != 0 {
        let camera = camera.ok_or(D3DERR_INVALIDCALL)?;
        let z = point(point(position, transform)?, &camera.world_view)?.z;
        if camera.right_handed {
            -z
        } else {
            z
        }
    } else {
        0.0
    };

    let mut result = [Vertex {
        point: Point::default(),
        color,
        uv: [0.0; 2],
    }; 4];
    for (v, (x, y)) in result.iter_mut().zip([
        (rect.left, rect.top),
        (rect.right, rect.top),
        (rect.right, rect.bottom),
        (rect.left, rect.bottom),
    ]) {
        let local = Point {
            x: x as f32 - rect.left as f32 - center.x,
            y: y as f32 - rect.top as f32 - center.y,
            z: -center.z,
        };
        let mut directed = Point::default();
        vec3_transform_normal(&mut directed, &local, &rotation);
        directed.x += position.x;
        directed.y += position.y;
        directed.z += position.z;
        v.point = point(directed, transform)?;
        v.uv = [x as f32 / size[0] as f32, y as f32 / size[1] as f32];
    }
    Ok((result, depth))
}

unsafe extern "win64" fn draw(
    this: This,
    texture: Object,
    rect: *const RECT,
    center: *const Point,
    position: *const Point,
    color: u32,
) -> HRESULT {
    let sprite = ComObj::inner(this);
    run(|| {
        sprite.state.edit(|state| {
            let batch = state.batch.as_mut().ok_or(D3DERR_INVALIDCALL)?;
            if texture.is_null() {
                return Err(D3DERR_INVALIDCALL);
            }
            let center = input(center, Point::default())?;
            let position = input(position, Point::default())?;
            let rect = if rect.is_null() {
                None
            } else {
                checked_range(rect, 1, false)?;
                Some(rect.read_unaligned())
            };
            let reference = if batch.flags & BORROW_TEXTURE == 0 {
                Some(Interface::retain(texture)?)
            } else {
                None
            };
            let entry = checked_method(texture, 17)?;
            let mut desc = D3DSURFACE_DESC::default();
            let hr = crate::call_guest8(
                entry,
                texture as u64,
                0,
                addr_of_mut!(desc) as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            let valid = 1..=i32::MAX as u32;
            if !valid.contains(&desc.width) || !valid.contains(&desc.height) {
                return Err(D3DXERR_INVALIDDATA);
            }
            let rect = rect.unwrap_or(RECT::new(0, 0, desc.width as i32, desc.height as i32));
            let (vertices, depth) = geometry(
                batch.flags,
                &state.transform,
                state.camera,
                [desc.width, desc.height],
                rect,
                center,
                position,
                color,
            )?;
            if batch.sprites.len() >= 1 << 20 {
                return Err(E_OUTOFMEMORY);
            }
            batch.sprites.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            batch.sprites.push(Quad {
                texture: texture as usize,
                _reference: reference,
                depth,
                vertices,
            });
            Ok(())
        })
    })
}

impl Batch {
    unsafe fn submit(&mut self, device: &Interface) -> Hr<()> {
        if self.sprites.is_empty() {
            return Ok(());
        }
        // Take all references before the first device call. On failure,
        // release the entire batch so End cannot replay completed draws.
        let mut pending = std::mem::take(&mut self.sprites);
        if self.flags & (FRONT | BACK | TEXTURE_ORDER) != 0 {
            pending.sort_by(|a, b| {
                let order = if self.flags & BACK != 0 {
                    b.depth.total_cmp(&a.depth)
                } else {
                    a.depth.total_cmp(&b.depth)
                };
                if self.flags & TEXTURE_ORDER != 0 {
                    order.then(a.texture.cmp(&b.texture))
                } else {
                    order
                }
            });
        }
        device.request(89, [0x142])?; // XYZ | DIFFUSE | TEX1
        let mut points = Vec::new();
        let mut items = pending.as_slice();
        while let Some(first) = items.first() {
            let n = items
                .iter()
                .take(8192)
                .take_while(|item| item.texture == first.texture)
                .count();
            points.clear();
            points.try_reserve_exact(6 * n).map_err(|_| E_OUTOFMEMORY)?;
            for item in &items[..n] {
                let [a, b, c, d] = item.vertices;
                points.extend([a, b, c, d, a, c]);
            }
            checked_method(first.texture as Object, 1)?;
            device.request(65, [0, first.texture as u64])?;
            vertices(device, 4, 3, &points)?;
            items = &items[n..];
        }
        Ok(())
    }
}

unsafe extern "win64" fn flush(this: This) -> HRESULT {
    let sprite = ComObj::inner(this);
    run(|| {
        sprite.state.edit(|state| {
            state
                .batch
                .as_mut()
                .ok_or(D3DERR_INVALIDCALL)?
                .submit(&sprite.device)
        })
    })
}

unsafe extern "win64" fn end(this: This) -> HRESULT {
    let sprite = ComObj::inner(this);
    run(|| {
        sprite.state.edit(|state| {
            let mut batch = state.batch.take().ok_or(D3DERR_INVALIDCALL)?;
            let submitted = batch.submit(&sprite.device);
            submitted.and(batch.saved.restore(&sprite.device))
        })
    })
}

unsafe extern "win64" fn reset(this: This) -> HRESULT {
    let sprite = ComObj::inner(this);
    run(|| {
        sprite.state.edit(|state| {
            state.batch = None;
            Ok(())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, register_vtable_once};
    use crate::types::{E_FAIL, S_OK};
    use std::ptr::null;

    #[repr(C)]
    struct Fixture {
        vtable: *const usize,
        refs: u32,
        bound: u64,
        calls: u32,
        first: Option<Vertex>,
        fail: bool,
    }
    unsafe extern "win64" fn retain(f: *mut Fixture) -> u32 {
        (*f).refs += 1;
        (*f).refs
    }
    unsafe extern "win64" fn release(f: *mut Fixture) -> u32 {
        (*f).refs -= 1;
        (*f).refs
    }
    unsafe extern "win64" fn caps(_f: *mut Fixture, out: *mut D3DCAPS9) -> HRESULT {
        out.write_unaligned(D3DCAPS9::default());
        S_OK
    }
    unsafe extern "win64" fn desc(
        _f: *mut Fixture,
        level: u32,
        out: *mut D3DSURFACE_DESC,
    ) -> HRESULT {
        if level != 0 {
            return E_FAIL;
        }
        out.write_unaligned(D3DSURFACE_DESC {
            width: 16,
            height: 8,
            ..Default::default()
        });
        S_OK
    }
    unsafe extern "win64" fn texture(f: *mut Fixture, stage: u32, ptr: u64) -> HRESULT {
        if stage != 0 {
            return E_FAIL;
        }
        (*f).bound = ptr;
        S_OK
    }
    unsafe extern "win64" fn fvf(_f: *mut Fixture, code: u32) -> HRESULT {
        if code != 0x142 {
            return E_FAIL;
        }
        S_OK
    }
    unsafe extern "win64" fn send(
        f: *mut Fixture,
        kind: u32,
        n: u32,
        data: *const Vertex,
        stride: u32,
    ) -> HRESULT {
        if kind != 4 || n != 2 || stride != 24 || (*f).bound == 0 {
            return E_FAIL;
        }
        (*f).calls += 1;
        (*f).first = Some(data.read_unaligned());
        if (*f).fail {
            E_FAIL
        } else {
            S_OK
        }
    }

    impl Fixture {
        fn new() -> Self {
            static TABLE: OnceLock<[usize; 90]> = OnceLock::new();
            let vtable = register_vtable_once(&TABLE, || {
                let mut t = [0; 90];
                t[1] = retain as *const () as usize;
                t[2] = release as *const () as usize;
                t[7] = caps as *const () as usize;
                t[17] = desc as *const () as usize;
                t[65] = texture as *const () as usize;
                t[83] = send as *const () as usize;
                t[89] = fvf as *const () as usize;
                t
            });
            Self {
                vtable,
                refs: 1,
                bound: 0,
                calls: 0,
                first: None,
                fail: false,
            }
        }
        fn raw(&mut self) -> Object {
            (self as *mut Self).cast()
        }
    }

    #[test]
    fn sprite_snapshots_transform_releases_textures_and_propagates_draw_failure() {
        let mut device = Fixture::new();
        let mut tex = Fixture::new();
        unsafe {
            let mut out = null_mut();
            assert_eq!(D3DXCreateSprite(device.raw(), &mut out), S_OK);
            let sprite = out.cast();
            let mut m = Matrix::identity();
            m.m[3][0] = 2.5;
            let mut odd = [0u8; 66];
            let matrix = odd.as_mut_ptr().add(1).cast::<Matrix>();
            matrix.write_unaligned(m);
            assert_eq!(set_transform(sprite, matrix), S_OK);
            assert_eq!(begin(sprite, NO_SAVE | NO_MODIFY), S_OK);
            assert_eq!(begin(sprite, NO_SAVE | NO_MODIFY), D3DERR_INVALIDCALL);
            assert_eq!(
                draw(
                    sprite,
                    tex.raw(),
                    &RECT::new(4, 4, 10, 8),
                    null(),
                    null(),
                    0x87654321
                ),
                S_OK
            );
            assert_eq!(tex.refs, 2);
            assert_eq!(set_transform(sprite, &Matrix::identity()), S_OK);
            assert_eq!(flush(sprite), S_OK);
            assert_eq!(flush(sprite), S_OK);
            assert_eq!((tex.refs, device.calls), (1, 1));
            let first = device.first.unwrap();
            assert_eq!(
                (first.point.x, first.uv, first.color),
                (2.5, [0.25, 0.5], 0x87654321)
            );
            assert_eq!(draw(sprite, tex.raw(), null(), null(), null(), 0), S_OK);
            device.fail = true;
            assert_eq!(end(sprite), E_FAIL);
            assert_eq!((tex.refs, device.calls), (1, 2));
            assert_eq!(end(sprite), D3DERR_INVALIDCALL);
            assert_eq!(begin(sprite, NO_SAVE | NO_MODIFY | BORROW_TEXTURE), S_OK);
            assert_eq!(draw(sprite, tex.raw(), null(), null(), null(), 0), S_OK);
            assert_eq!(tex.refs, 1);
            assert_eq!(reset(sprite), S_OK);
            assert_eq!(end(sprite), D3DERR_INVALIDCALL);
            assert_eq!(com_call_release(out), 0);
            assert_eq!((device.refs, tex.refs), (1, 1));
        }
    }
}
