// SPDX-License-Identifier: LGPL-2.1-or-later
// Lifecycle and state setup adapted from Wine 12.0-rc2 dlls/d3dx9_36/line.c,
// Copyright 2010 Christian Costa. Interface per include/d3dx9core.h,
// Copyright 2007-2008 Tony Wasserka. See LICENSE-LGPL-2.1.
//! ID3DXLine. Expand the screen-space strip to fixed-function primitives
//! for the caller's IDirect3DDevice9. Never report a failed draw as success.

use super::children::{create, get_device, query, Child, Object, Out, Session};
use super::draw_state::{vertices, DrawState};
use super::image::D3DXERR_INVALIDDATA;
use super::math::{vec3_transform_coord, D3DXMATRIX, D3DXVECTOR2, D3DXVECTOR3};
use super::mesh_object::Interface;
use super::surface_load::{run, Hr};
use super::{checked_range, D3DERR_INVALIDCALL};
use crate::com::{com_add_ref, com_release, guid, register_vtable_once, ComObj, Guid};
use crate::types::{BOOL, E_OUTOFMEMORY, HRESULT, S_OK};
use std::sync::{Mutex, MutexGuard, OnceLock};

#[derive(Clone, Copy)]
struct Style {
    width: f32,
    pattern: u32,
    scale: f32,
    antialias: bool,
    gl: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            width: 1.0,
            pattern: u32::MAX,
            scale: 1.0,
            antialias: false,
            gl: false,
        }
    }
}

struct Line {
    session: Session<Option<DrawState>>,
    style: Mutex<Style>,
    device: Interface,
}
type This = *mut ComObj<Line>;

impl Child for Line {
    const IID: Guid = guid("d379ba7f-9042-4ac4-9f5e-58192a4c6bd8");

    fn device(&self) -> &Interface {
        &self.device
    }
    fn table() -> *const usize {
        static TABLE: OnceLock<[usize; 20]> = OnceLock::new();
        register_vtable_once(&TABLE, || {
            [
                query::<Self> as *const () as usize,
                com_add_ref::<Self> as *const () as usize,
                com_release::<Self> as *const () as usize,
                get_device::<Self> as *const () as usize,
                begin as *const () as usize,
                draw as *const () as usize,
                draw_transform as *const () as usize,
                set_pattern as *const () as usize,
                get_pattern as *const () as usize,
                crate::bridge_entry!(set_scale) as usize,
                crate::bridge_entry!(get_scale) as usize,
                crate::bridge_entry!(set_width) as usize,
                crate::bridge_entry!(get_width) as usize,
                set_antialias as *const () as usize,
                get_antialias as *const () as usize,
                set_gl as *const () as usize,
                get_gl as *const () as usize,
                end as *const () as usize,
                reset as *const () as usize,
                reset as *const () as usize,
            ]
        })
    }
}

pub unsafe extern "win64" fn D3DXCreateLine(device: Object, out: Out) -> HRESULT {
    create(device, out, |device| {
        Ok(Line {
            session: Session::new(None),
            style: Mutex::new(Style::default()),
            device,
        })
    })
}

unsafe fn style<'a>(this: This) -> MutexGuard<'a, Style> {
    ComObj::inner(this)
        .style
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

unsafe extern "win64" fn set_width(this: This, value: f32) -> HRESULT {
    if !value.is_finite() || value <= 0.0 {
        return D3DERR_INVALIDCALL;
    }
    style(this).width = value;
    S_OK
}
crate::win64_bridge!(fn set_width(This, f32) -> HRESULT);
unsafe extern "win64" fn get_width(this: This) -> f32 {
    style(this).width
}
crate::win64_bridge!(fn get_width(This) -> f32);

unsafe extern "win64" fn set_scale(this: This, value: f32) -> HRESULT {
    if !value.is_finite() || value <= 0.0 {
        return D3DERR_INVALIDCALL;
    }
    style(this).scale = value;
    S_OK
}
crate::win64_bridge!(fn set_scale(This, f32) -> HRESULT);
unsafe extern "win64" fn get_scale(this: This) -> f32 {
    style(this).scale
}
crate::win64_bridge!(fn get_scale(This) -> f32);

unsafe extern "win64" fn set_pattern(this: This, value: u32) -> HRESULT {
    style(this).pattern = value;
    S_OK
}
unsafe extern "win64" fn get_pattern(this: This) -> u32 {
    style(this).pattern
}

unsafe extern "win64" fn set_antialias(this: This, value: BOOL) -> HRESULT {
    style(this).antialias = value != 0;
    S_OK
}
unsafe extern "win64" fn get_antialias(this: This) -> BOOL {
    i32::from(style(this).antialias)
}

unsafe extern "win64" fn set_gl(this: This, value: BOOL) -> HRESULT {
    style(this).gl = value != 0;
    S_OK
}
unsafe extern "win64" fn get_gl(this: This) -> BOOL {
    i32::from(style(this).gl)
}

unsafe extern "win64" fn begin(this: This) -> HRESULT {
    let line = ComObj::inner(this);
    run(|| {
        line.session.edit(|session| {
            if session.is_some() {
                return Err(D3DERR_INVALIDCALL);
            }
            let device = &line.device;
            *session = Some(
                DrawState::begin(device, true, |s| {
                    s.transforms(device, D3DXMATRIX::identity(), false)?;
                    s.render(
                        device,
                        &[
                            (137, 0),
                            (28, 0),
                            (9, 1),
                            (27, 1),
                            (19, 5),
                            (20, 6),
                            (22, 1),
                            (176, 0),
                        ],
                    )?;
                    s.bindings(device, true)?;
                    s.stage(device, 67, 0, &[(1, 2), (2, 0), (4, 2), (5, 0)])?; // SELECTARG1 DIFFUSE
                    s.stage(device, 67, 1, &[(1, 1), (4, 1)])?;
                    device.request(65, [0, 0])?;
                    device.request(89, [0x42]) // XYZ | DIFFUSE
                })
                .map_err(|_| D3DXERR_INVALIDDATA)?,
            );
            Ok(())
        })
    })
}

unsafe extern "win64" fn end(this: This) -> HRESULT {
    let line = ComObj::inner(this);
    run(|| {
        line.session.edit(|session| {
            let state = session.take().ok_or(D3DERR_INVALIDCALL)?;
            state.restore(&line.device).map_err(|_| D3DXERR_INVALIDDATA)
        })
    })
}

unsafe extern "win64" fn reset(this: This) -> HRESULT {
    let line = ComObj::inner(this);
    run(|| {
        line.session.edit(|session| {
            // State blocks cannot be applied after a device loss.
            *session = None;
            Ok(())
        })
    })
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Vertex {
    point: D3DXVECTOR3,
    color: u32,
}
const _: () = assert!(std::mem::size_of::<Vertex>() == 16);

impl Style {
    fn segment(&self, a: D3DXVECTOR3, b: D3DXVECTOR3, color: u32, out: &mut Vec<Vertex>) -> Hr<()> {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len = dx.hypot(dy);
        if len == 0.0 {
            return Ok(());
        }
        let native = self.width == 1.0 && !self.gl;
        let n = if native {
            2
        } else if self.antialias {
            18
        } else {
            6
        };
        if out.len() + n > 1 << 22 {
            return Err(E_OUTOFMEMORY);
        }
        out.try_reserve(n).map_err(|_| E_OUTOFMEMORY)?;
        if native {
            out.extend([Vertex { point: a, color }, Vertex { point: b, color }]);
            return Ok(());
        }
        // OpenGL-style aliased wide lines duplicate fragments along the
        // minor axis. D3DX screen-space strips expand along the normal.
        let (nx, ny) = if self.gl {
            if dx.abs() >= dy.abs() {
                (0.0, dx.signum())
            } else {
                (-dy.signum(), 0.0)
            }
        } else {
            (-dy / len, dx / len)
        };
        let edge = |point: D3DXVECTOR3, t: f32, color| Vertex {
            point: D3DXVECTOR3 {
                x: point.x + nx * t,
                y: point.y + ny * t,
                z: point.z,
            },
            color,
        };
        let mut quad = |lo, hi, c0, c1| {
            let l0 = edge(a, lo, c0);
            let l1 = edge(b, lo, c0);
            let h0 = edge(a, hi, c1);
            let h1 = edge(b, hi, c1);
            out.extend([l0, l1, h1, l0, h1, h0]);
        };
        let half = self.width * 0.5;
        if self.antialias {
            let inner = (half - 0.5).max(0.0);
            let outer = half + 0.5;
            let faded = color & 0x00ff_ffff;
            let opaque =
                faded | ((((color >> 24) as f32) * self.width.min(1.0)).round() as u32) << 24;
            quad(-outer, -inner, faded, opaque);
            quad(-inner, inner, opaque, opaque);
            quad(inner, outer, opaque, faded);
        } else {
            quad(-half, half, color, color);
        }
        Ok(())
    }

    fn geometry(
        &self,
        count: usize,
        mut input: impl FnMut(usize) -> D3DXVECTOR3,
        color: u32,
    ) -> Hr<Vec<Vertex>> {
        if count < 2 || count > 1 << 20 {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut out = Vec::new();
        let mut phase = 0.0f64;
        let mut previous = None;
        for i in 0..count {
            let b = input(i);
            if !finite(b) {
                crate::report_boundary_nan("ID3DXLine", 0, 0, "non-finite point after projection");
                return Err(D3DXERR_INVALIDDATA);
            }
            let Some(a) = previous.replace(b) else {
                continue;
            };
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let length = f64::from(dx.hypot(dy));
            if !length.is_finite() {
                return Err(D3DXERR_INVALIDDATA);
            }
            if length == 0.0 || self.pattern == 0 {
                continue;
            }
            if self.pattern == u32::MAX {
                self.segment(a, b, color, &mut out)?;
                continue;
            }
            // Carry the bit phase across the entire strip, even when
            // consecutive legs are shorter than one pattern interval.
            let steps = length / f64::from(self.scale);
            if steps > (1 << 22) as f64 {
                return Err(E_OUTOFMEMORY);
            }
            let at = |t: f64| {
                let k = (t / steps) as f32;
                D3DXVECTOR3 {
                    x: a.x + k * dx,
                    y: a.y + k * dy,
                    z: a.z + k * (b.z - a.z),
                }
            };
            let mut start = 0.0;
            while start < steps {
                let pos = phase + start;
                let next = (pos.floor() + 1.0 - phase).min(steps);
                if next <= start {
                    return Err(D3DXERR_INVALIDDATA);
                }
                if self.pattern & (1 << ((pos as u32) & 31)) != 0 {
                    self.segment(at(start), at(next), color, &mut out)?;
                }
                start = next;
            }
            phase = (phase + steps) % 32.0;
        }
        if out.iter().any(|v| !finite(v.point)) {
            return Err(D3DXERR_INVALIDDATA);
        }
        Ok(out)
    }
}

fn finite(p: D3DXVECTOR3) -> bool {
    p.x.is_finite() && p.y.is_finite() && p.z.is_finite()
}

unsafe fn submit(
    this: This,
    count: u32,
    color: u32,
    input: impl FnMut(usize) -> D3DXVECTOR3,
) -> HRESULT {
    let line = ComObj::inner(this);
    let style = *style(this);
    run(|| {
        line.session.edit(|session| {
            if session.is_none() {
                return Err(D3DERR_INVALIDCALL);
            }
            let points = style.geometry(count as usize, input, color)?;
            if points.is_empty() {
                return Ok(());
            }
            let narrow = style.width == 1.0 && !style.gl;
            let device = &line.device;
            let result = (|| {
                device.request(57, [176, u64::from(narrow && style.antialias)])?;
                device.request(57, [9, if style.antialias { 2 } else { 1 }])?;
                if narrow {
                    vertices(device, 2, 2, &points)
                } else {
                    vertices(device, 4, 3, &points)
                }
            })();
            result.map_err(|_| D3DXERR_INVALIDDATA)
        })
    })
}

unsafe extern "win64" fn draw(
    this: This,
    points: *const D3DXVECTOR2,
    count: u32,
    color: u32,
) -> HRESULT {
    if count < 2 || checked_range(points, count as usize, false).is_err() {
        return D3DERR_INVALIDCALL;
    }
    submit(this, count, color, |i| {
        let p = points.add(i).read_unaligned();
        D3DXVECTOR3 {
            x: p.x,
            y: p.y,
            z: 0.0,
        }
    })
}

unsafe extern "win64" fn draw_transform(
    this: This,
    points: *const D3DXVECTOR3,
    count: u32,
    matrix: *const D3DXMATRIX,
    color: u32,
) -> HRESULT {
    if count < 2
        || checked_range(points, count as usize, false).is_err()
        || checked_range(matrix, 1, false).is_err()
    {
        return D3DERR_INVALIDCALL;
    }
    let matrix = matrix.read_unaligned();
    if style(this).pattern != u32::MAX && matrix.m[..3].iter().any(|row| row[3] != 0.0) {
        log::warn!("ID3DXLine::DrawTransform lacks perspective-correct stippling");
        return D3DXERR_INVALIDDATA;
    }
    submit(this, count, color, |i| {
        let mut result = D3DXVECTOR3::default();
        vec3_transform_coord(&mut result, points.add(i), &matrix);
        result
    })
}

#[cfg(test)]
mod tests {
    use super::super::mesh_object::tests::TestDevice;
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn line_lifetime_width_and_failed_begin_leave_state_unchanged() {
        let mut device = TestDevice::new();
        unsafe {
            let mut out = null_mut();
            assert_eq!(D3DXCreateLine(null_mut(), &mut out), D3DERR_INVALIDCALL);
            assert_eq!(D3DXCreateLine(device.ptr(), &mut out), S_OK);
            let line = out.cast();
            assert_eq!(device.refs(), 2);
            assert_eq!(get_width(line), 1.0);
            assert_eq!(set_width(line, 3.0), S_OK);
            for width in [0.0, -1.0, f32::NAN, f32::INFINITY] {
                assert_eq!(set_width(line, width), D3DERR_INVALIDCALL);
            }
            assert_eq!(get_width(line), 3.0);
            assert_eq!(set_scale(line, 2.0), S_OK);
            assert_eq!(set_scale(line, 0.0), D3DERR_INVALIDCALL);
            assert_eq!(get_scale(line), 2.0);
            assert_eq!(draw(line, null(), 2, 0), D3DERR_INVALIDCALL);
            assert_eq!(begin(line), D3DXERR_INVALIDDATA); // fixture has no state block
            assert_eq!(end(line), D3DERR_INVALIDCALL);
            assert_eq!(com_release(line), 0);
            assert_eq!(device.refs(), 1);
        }
    }

    #[test]
    fn line_geometry_carries_phase_and_generates_width_and_coverage() {
        let style = Style {
            pattern: 5,
            scale: 2.0,
            ..Style::default()
        };
        let points = [0.0, 1.0, 6.0];
        let verts = style
            .geometry(
                3,
                |i| D3DXVECTOR3 {
                    x: points[i],
                    y: 3.0,
                    z: 0.0,
                },
                u32::MAX,
            )
            .unwrap();
        assert_eq!(
            verts.iter().map(|v| v.point.x).collect::<Vec<_>>(),
            [0.0, 1.0, 1.0, 2.0, 4.0, 6.0]
        );
        let style = Style {
            width: 4.0,
            antialias: true,
            ..Style::default()
        };
        let verts = style
            .geometry(
                2,
                |i| D3DXVECTOR3 {
                    x: i as f32 * 8.0,
                    y: 3.0,
                    z: 0.0,
                },
                u32::MAX,
            )
            .unwrap();
        assert_eq!(verts.len(), 18);
        assert_eq!((verts[0].point.y, verts[0].color), (0.5, 0x00ff_ffff));
        assert_eq!((verts[2].point.y, verts[2].color), (1.5, u32::MAX));
        assert_eq!(verts[14].point.y, 5.5);
    }
}
