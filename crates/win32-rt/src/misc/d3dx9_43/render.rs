// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{render.c,tests/core.c} and
// include/d3dx9core.h. Copyright 2012 Józef Kucia, 2007-2009 Tony Wasserka.
// See LICENSE-LGPL-2.1.
//! ID3DXRenderToSurface and ID3DXRenderToEnvMap share state capture,
//! rollback, and offscreen readback. Only a successfully started scene
//! owns the old device state. Failure never strands a partially bound MRT.

use super::children::{create, get_device, query, Child, Object, Out, Session};
use super::draw_state::{optional, ptr, viewport};
use super::math::D3DVIEWPORT9 as Viewport;
use super::mesh_object::Interface;
use super::requirements::{requirements, Kind};
use super::surface_load::{run, Hr};
use super::{
    checked_method, checked_range, D3DXFilterTexture, D3DXLoadSurfaceFromSurface,
    D3DERR_INVALIDCALL,
};
use crate::com::{com_add_ref, com_release, guid, register_vtable_once, ComObj, Guid};
use crate::misc::d3d9::{
    D3DCAPS9, D3DERR_NOTAVAILABLE, D3DERR_NOTFOUND, D3DSURFACE_DESC as Surface,
};
use crate::types::{BOOL, E_NOTIMPL, HRESULT};
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::OnceLock;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Desc {
    width: u32,
    height_or_mips: u32,
    format: u32,
    depth: BOOL,
    depth_format: u32,
}
const _: () = assert!(std::mem::size_of::<Desc>() == 20);

struct Renderer<const CUBE: bool> {
    desc: Desc,
    slots: usize,
    active: Session<Option<Target>>,
    device: Interface,
}
type This<const CUBE: bool> = *mut ComObj<Renderer<CUBE>>;

impl<const CUBE: bool> Child for Renderer<CUBE> {
    const IID: Guid = if CUBE {
        guid("313f1b4b-c7b0-4fa2-9d9d-8d380b64385e")
    } else {
        guid("6985f346-2c3d-43b3-be8b-daae8a03d894")
    };

    fn device(&self) -> &Interface {
        &self.device
    }
    fn table() -> *const usize {
        static SURFACE: OnceLock<[usize; 9]> = OnceLock::new();
        static ENVIRONMENT: OnceLock<[usize; 13]> = OnceLock::new();
        if CUBE {
            register_vtable_once(&ENVIRONMENT, || {
                [
                    query::<Self> as *const () as usize,
                    com_add_ref::<Self> as *const () as usize,
                    com_release::<Self> as *const () as usize,
                    get_device::<Self> as *const () as usize,
                    get_desc::<true> as *const () as usize,
                    begin_cube as *const () as usize,
                    begin_sphere as *const () as usize,
                    begin_hemisphere as *const () as usize,
                    begin_parabolic as *const () as usize,
                    face as *const () as usize,
                    end::<true> as *const () as usize,
                    reset::<true> as *const () as usize,
                    reset::<true> as *const () as usize,
                ]
            })
        } else {
            register_vtable_once(&SURFACE, || {
                [
                    query::<Self> as *const () as usize,
                    com_add_ref::<Self> as *const () as usize,
                    com_release::<Self> as *const () as usize,
                    get_device::<Self> as *const () as usize,
                    get_desc::<false> as *const () as usize,
                    begin_surface as *const () as usize,
                    end::<false> as *const () as usize,
                    reset::<false> as *const () as usize,
                    reset::<false> as *const () as usize,
                ]
            })
        }
    }
}

unsafe fn renderer<const CUBE: bool>(device: Interface, mut desc: Desc) -> Hr<Renderer<CUBE>> {
    if CUBE {
        // D3DXCreateRenderToEnvMap negotiates a 2D renderable format
        // before any projection mode or destination has been selected.
        let [width, height, _, levels, format] = requirements(
            device.ptr(),
            Kind::Texture,
            [
                Some(desc.width),
                Some(desc.width),
                None,
                Some(desc.height_or_mips),
                Some(desc.format),
            ],
            1,
            0,
        )?;
        if width != height {
            return Err(D3DERR_NOTAVAILABLE);
        }
        desc.width = width;
        desc.height_or_mips = levels;
        desc.format = format;
    }
    let mut caps = D3DCAPS9::default();
    device.request(7, [addr_of_mut!(caps) as u64])?;
    let slots = caps.num_simultaneous_rts as usize;
    if !(1..=4).contains(&slots) {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(Renderer {
        desc,
        slots,
        active: Session::new(None),
        device,
    })
}

pub unsafe extern "win64" fn D3DXCreateRenderToSurface(
    device: Object,
    width: u32,
    height: u32,
    format: u32,
    depth: BOOL,
    depth_format: u32,
    out: Out,
) -> HRESULT {
    // D3DX permits even unknown formats in the descriptor. The concrete
    // D3DSURFACE_DESC is validated by BeginScene, not the constructor.
    create(device, out, |d| {
        renderer::<false>(
            d,
            Desc {
                width,
                height_or_mips: height,
                format,
                depth,
                depth_format,
            },
        )
    })
}

pub unsafe extern "win64" fn D3DXCreateRenderToEnvMap(
    device: Object,
    size: u32,
    levels: u32,
    format: u32,
    depth: BOOL,
    depth_format: u32,
    out: Out,
) -> HRESULT {
    create(device, out, |d| {
        renderer::<true>(
            d,
            Desc {
                width: size,
                height_or_mips: levels,
                format,
                depth,
                depth_format,
            },
        )
    })
}

unsafe extern "win64" fn get_desc<const CUBE: bool>(this: This<CUBE>, out: *mut Desc) -> HRESULT {
    run(|| {
        checked_range(out, 1, true)?;
        out.write_unaligned(ComObj::inner(this).desc);
        Ok(())
    })
}

struct Previous {
    viewport: Viewport,
    targets: Vec<Option<Interface>>,
    depth: Option<Interface>,
}

impl Previous {
    unsafe fn capture(device: &Interface, slots: usize) -> Hr<Self> {
        let viewport = viewport(device)?;
        let mut targets = Vec::with_capacity(slots);
        for i in 0..slots {
            let mut raw = null_mut();
            match device.request(38, [i as u64, addr_of_mut!(raw) as u64]) {
                Ok(()) => targets.push(optional(raw)?),
                Err(D3DERR_NOTFOUND) if i != 0 => targets.push(None),
                Err(e) => return Err(e),
            }
        }
        let mut raw = null_mut();
        let depth = match device.request(40, [addr_of_mut!(raw) as u64]) {
            Ok(()) => optional(raw)?,
            Err(D3DERR_NOTFOUND) => None,
            Err(e) => return Err(e),
        };
        Ok(Self {
            viewport,
            targets,
            depth,
        })
    }

    unsafe fn restore(self, device: &Interface) -> Hr<()> {
        let mut result = Ok(());
        for (index, target) in self.targets.iter().enumerate() {
            result = result.and(device.request(37, [index as u64, ptr(target)]));
        }
        result = result.and(device.request(39, [ptr(&self.depth)]));
        result.and(device.request(47, [&self.viewport as *const _ as u64]))
    }
}

unsafe fn surface(device: &Interface, desc: &Surface, slot: usize, format: u32) -> Hr<Interface> {
    let mut raw = null_mut();
    let callback = checked_method(device.ptr(), slot)?;
    // Both CreateRenderTarget and CreateDepthStencilSurface end in a
    // shared-handle pointer. Explicitly pass NULL beyond the register window.
    let status = crate::call_guest9(
        callback,
        [
            device.ptr() as u64,
            desc.width as u64,
            desc.height as u64,
            format as u64,
            desc.multi_sample_type as u64,
            desc.multi_sample_quality as u64,
            1, // lockable for D3DXLoadSurfaceFromSurface, discard for depth
            addr_of_mut!(raw) as u64,
            0,
        ],
    )
    .ok_or(D3DERR_NOTAVAILABLE)? as HRESULT;
    if status < 0 {
        return Err(status);
    }
    Interface::adopt(raw)
}

struct Scene {
    previous: Previous,
    face: Option<Interface>,
    filter: u32,
}
struct Target {
    destination: Interface,
    scratch: Option<Interface>,
    depth: Option<Interface>,
    scene: Option<Scene>,
}

impl Target {
    unsafe fn new<const CUBE: bool>(
        render: &Renderer<CUBE>,
        destination: Object,
        vp: Option<Viewport>,
    ) -> Hr<Self> {
        let destination = Interface::retain(destination)?;
        let mut desc = Surface::default();
        if CUBE {
            destination.request(17, [0, addr_of_mut!(desc) as u64])?;
        } else {
            destination.request(12, [addr_of_mut!(desc) as u64])?;
        }
        let expected = render.desc;
        let height = if CUBE {
            expected.width
        } else {
            expected.height_or_mips
        };
        if desc.format != expected.format || desc.width != expected.width || desc.height != height {
            return Err(D3DERR_INVALIDCALL);
        }
        let direct = desc.usage & 1 != 0;
        if let Some(v) = vp {
            if v.x.checked_add(v.width).is_none_or(|end| end > desc.width)
                || v.y
                    .checked_add(v.height)
                    .is_none_or(|end| end > desc.height)
                || !direct
                    && (v.x != 0 || v.y != 0 || v.width != desc.width || v.height != desc.height)
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        let scratch = if direct {
            None
        } else {
            if !CUBE {
                desc.multi_sample_type = 0;
                desc.multi_sample_quality = 0;
            }
            Some(surface(&render.device, &desc, 28, desc.format)?)
        };
        let depth = if expected.depth == 0 {
            None
        } else {
            Some(surface(&render.device, &desc, 29, expected.depth_format)?)
        };
        Ok(Self {
            destination,
            scratch,
            depth,
            scene: None,
        })
    }

    unsafe fn start<const CUBE: bool>(
        &mut self,
        render: &Renderer<CUBE>,
        vp: Option<Viewport>,
        index: u32,
        filter: u32,
    ) -> Hr<()> {
        let device = &render.device;
        let face = if CUBE {
            let mut raw = null_mut();
            self.destination
                .request(18, [index as u64, 0, addr_of_mut!(raw) as u64])?;
            Some(Interface::adopt(raw)?)
        } else {
            None
        };
        let target = self
            .scratch
            .as_ref()
            .or(face.as_ref())
            .unwrap_or(&self.destination);
        let previous = Previous::capture(device, render.slots)?;
        let result = (|| {
            for i in 1..render.slots {
                device.request(37, [i as u64, 0])?;
            }
            device.request(37, [0, target.ptr() as u64])?;
            device.request(39, [ptr(&self.depth)])?;
            if let Some(vp) = vp {
                device.request(47, [&vp as *const _ as u64])?;
            }
            device.request(41, [])
        })();
        if let Err(error) = result {
            let _ = previous.restore(device);
            return Err(error);
        }
        self.scene = Some(Scene {
            previous,
            face,
            filter,
        });
        Ok(())
    }

    unsafe fn finish(&mut self, device: &Interface, filter: Option<u32>, copy: bool) -> Hr<()> {
        let Some(scene) = self.scene.take() else {
            return Ok(());
        };
        let mut result = device.request(42, []);
        if result.is_ok() && copy {
            if let Some(source) = &self.scratch {
                let destination = scene.face.as_ref().unwrap_or(&self.destination);
                let hr = D3DXLoadSurfaceFromSurface(
                    destination.ptr(),
                    null(),
                    null(),
                    source.ptr(),
                    null(),
                    null(),
                    filter.unwrap_or(scene.filter),
                    0,
                );
                if hr < 0 {
                    result = Err(hr);
                }
            }
        }
        result.and(scene.previous.restore(device))
    }
}

unsafe extern "win64" fn begin_surface(
    this: This<false>,
    surface: Object,
    vp: *const Viewport,
) -> HRESULT {
    let render = ComObj::inner(this);
    run(|| {
        render.active.edit(|active| {
            if active.is_some() {
                return Err(D3DERR_INVALIDCALL);
            }
            let viewport = if vp.is_null() {
                None
            } else {
                checked_range(vp, 1, false)?;
                Some(vp.read_unaligned())
            };
            let mut target = Target::new(render, surface, viewport)?;
            target.start(render, viewport, 0, 0)?;
            *active = Some(target);
            Ok(())
        })
    })
}

unsafe extern "win64" fn begin_cube(this: This<true>, texture: Object) -> HRESULT {
    let render = ComObj::inner(this);
    run(|| {
        render.active.edit(|active| {
            if active.is_some() {
                return Err(D3DERR_INVALIDCALL);
            }
            *active = Some(Target::new(render, texture, None)?);
            Ok(())
        })
    })
}

unsafe extern "win64" fn face(this: This<true>, index: u32, filter: u32) -> HRESULT {
    let render = ComObj::inner(this);
    run(|| {
        render.active.edit(|active| {
            let target = active.as_mut().ok_or(D3DERR_INVALIDCALL)?;
            if index >= 6 {
                return Err(D3DERR_INVALIDCALL);
            }
            target.finish(&render.device, None, true)?;
            target.start(render, None, index, filter)
        })
    })
}

unsafe extern "win64" fn end<const CUBE: bool>(this: This<CUBE>, filter: u32) -> HRESULT {
    let render = ComObj::inner(this);
    run(|| {
        render.active.edit(|active| {
            let mut target = active.take().ok_or(D3DERR_INVALIDCALL)?;
            target.finish(&render.device, (!CUBE).then_some(filter), true)?;
            if CUBE {
                let hr = D3DXFilterTexture(target.destination.ptr(), null(), 0, filter);
                if hr < 0 {
                    return Err(hr);
                }
            }
            Ok(())
        })
    })
}

unsafe extern "win64" fn reset<const CUBE: bool>(this: This<CUBE>) -> HRESULT {
    let render = ComObj::inner(this);
    run(|| {
        render.active.edit(|active| {
            if let Some(mut target) = active.take() {
                target.finish(&render.device, None, false)?;
            }
            Ok(())
        })
    })
}

unsafe fn projected(this: This<true>, kind: &str, textures: &[Object]) -> HRESULT {
    let render = ComObj::inner(this);
    run(|| {
        render.active.edit(|active| {
            if active.is_some() || textures.iter().any(|p| p.is_null()) {
                return Err(D3DERR_INVALIDCALL);
            }
            for &raw in textures {
                let texture = Interface::retain(raw)?;
                let mut desc = Surface::default();
                texture.request(17, [0, addr_of_mut!(desc) as u64])?;
                if desc.width != render.desc.width
                    || desc.height != render.desc.width
                    || desc.format != render.desc.format
                {
                    return Err(D3DERR_INVALIDCALL);
                }
            }
            log::warn!("ID3DXRenderToEnvMap lacks {kind} projection");
            Err(E_NOTIMPL)
        })
    })
}

unsafe extern "win64" fn begin_sphere(this: This<true>, texture: Object) -> HRESULT {
    projected(this, "sphere", &[texture])
}
unsafe extern "win64" fn begin_hemisphere(this: This<true>, a: Object, b: Object) -> HRESULT {
    projected(this, "hemisphere", &[a, b])
}
unsafe extern "win64" fn begin_parabolic(this: This<true>, a: Object, b: Object) -> HRESULT {
    projected(this, "parabolic", &[a, b])
}

#[cfg(test)]
mod tests {
    use super::super::children::tests::device;
    use super::*;
    use crate::types::S_OK;

    #[test]
    fn render_surface_accepts_opaque_descriptors_and_rejects_partial_or_nested_scenes() {
        unsafe {
            let dev = device();
            let mut raw = null_mut();
            let mut bytes = [0x5au8; 22];
            let desc = bytes.as_mut_ptr().add(1).cast::<Desc>();
            assert_eq!(
                D3DXCreateRenderToSurface(dev.ptr(), 0, 0, 0, 0, 0, &mut raw),
                S_OK
            );
            assert_eq!(get_desc::<false>(raw.cast(), desc), S_OK);
            assert_eq!(&bytes[1..21], &[0u8; 20]);
            assert_eq!((bytes[0], bytes[21]), (0x5a, 0x5a));
            assert_eq!(com_release(raw.cast::<ComObj<Renderer<false>>>()), 0);
            let surface_desc = Surface {
                width: 8,
                height: 8,
                format: 21,
                ..Default::default()
            };
            let target = surface(&dev, &surface_desc, 28, 21).unwrap();
            assert_eq!(
                D3DXCreateRenderToSurface(dev.ptr(), 8, 8, 21, 0, 0, &mut raw),
                S_OK
            );
            let render = raw.cast::<ComObj<Renderer<false>>>();
            let previous = viewport(&dev).unwrap();
            let mut vp = Viewport {
                x: u32::MAX,
                y: 1,
                width: 4,
                height: 5,
                min_z: 0.0,
                max_z: 1.0,
            };
            assert_eq!(end(render, 1), D3DERR_INVALIDCALL);
            assert_eq!(begin_surface(render, target.ptr(), &vp), D3DERR_INVALIDCALL);
            vp.x = 1;
            assert_eq!(begin_surface(render, target.ptr(), &vp), S_OK);
            assert_eq!(viewport(&dev).unwrap(), vp);
            assert_eq!(
                begin_surface(render, target.ptr(), null()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(end(render, 1), S_OK);
            assert_eq!(viewport(&dev).unwrap(), previous);
            dev.request(41, []).unwrap();
            assert_eq!(begin_surface(render, target.ptr(), &vp), D3DERR_INVALIDCALL);
            assert_eq!(viewport(&dev).unwrap(), previous);
            dev.request(42, []).unwrap();
            assert_eq!(com_release(render), 0);
        }
    }

    #[test]
    fn environment_negotiates_mips_and_cycles_real_cube_faces() {
        unsafe {
            let dev = device();
            let mut raw = null_mut();
            assert_eq!(
                D3DXCreateRenderToEnvMap(dev.ptr(), 8, 0, 21, 0, 0, &mut raw),
                S_OK
            );
            let render = raw.cast::<ComObj<Renderer<true>>>();
            let mut desc = Desc::default();
            assert_eq!(get_desc(render, &mut desc), S_OK);
            assert_eq!((desc.width, desc.height_or_mips, desc.format), (8, 4, 21));
            let mut texture = null_mut();
            dev.request(25, [8, 1, 1, 21, 0, addr_of_mut!(texture) as u64, 0])
                .unwrap();
            let cube = Interface::adopt(texture).unwrap();
            assert_eq!(begin_cube(render, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(begin_cube(render, cube.ptr()), S_OK);
            assert_eq!(face(render, 6, 2), D3DERR_INVALIDCALL);
            for side in 0..6 {
                assert_eq!(face(render, side, 2), S_OK);
            }
            assert_eq!(end(render, 2), S_OK);
            assert_eq!(end(render, 2), D3DERR_INVALIDCALL);
            assert_eq!(com_release(render), 0);
        }
    }
}
