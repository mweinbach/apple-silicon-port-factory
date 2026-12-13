//! Fixed-function draw setup shared by ID3DXLine and ID3DXSprite.
//! IDirect3DDevice9 method numbers are from d3d9.h. Keep explicit copies
//! of touched state as well as D3DSBT_ALL. The runtime state block only
//! records render/sampler/stage keys already present at capture time.

use super::{
    checked_method,
    image::D3DXERR_INVALIDDATA,
    math::{matrix_ortho_off_center_lh, D3DVIEWPORT9, D3DXMATRIX},
    mesh_object::Interface,
    surface_load::Hr,
    D3DERR_INVALIDCALL,
};
use std::ptr::{addr_of_mut, null_mut};

enum Saved {
    Transform(u32, D3DXMATRIX),
    Render(u32, u32),
    Stage(usize, u32, u32, u32),
    Binding(usize, Option<Interface>),
    Stream(Option<Interface>, u32, u32),
    Fvf(u32),
}

pub(super) struct DrawState {
    block: Option<Interface>,
    saved: Vec<Saved>,
}

pub(super) unsafe fn viewport(device: &Interface) -> Hr<D3DVIEWPORT9> {
    let mut vp = D3DVIEWPORT9::default();
    device.request(48, [addr_of_mut!(vp) as u64])?;
    if vp.width == 0 || vp.height == 0 {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(vp)
}

impl DrawState {
    pub(super) unsafe fn begin(
        device: &Interface,
        save: bool,
        setup: impl FnOnce(&mut Self) -> Hr<()>,
    ) -> Hr<Self> {
        let block = if save {
            let mut raw = null_mut();
            device.request(59, [1, addr_of_mut!(raw) as u64])?; // CreateStateBlock(ALL)
            let block = Interface::adopt(raw)?;
            checked_method(block.ptr(), 5)?;
            Some(block)
        } else {
            None
        };
        let mut state = Self {
            block,
            saved: Vec::new(),
        };
        if let Err(e) = setup(&mut state) {
            let _ = state.restore(device);
            return Err(e);
        }
        Ok(state)
    }

    unsafe fn can_read(&self, device: &Interface, slot: usize) -> bool {
        self.block.is_some() && checked_method(device.ptr(), slot).is_ok()
    }

    pub(super) unsafe fn transforms(
        &mut self,
        device: &Interface,
        view: D3DXMATRIX,
        origin: bool,
    ) -> Hr<()> {
        let vp = viewport(device)?;
        let (x, y, min, max) = if origin {
            (vp.x as f32 + 0.5, vp.y as f32 + 0.5, vp.min_z, vp.max_z)
        } else {
            (0.0, 0.0, 0.0, 1.0)
        };
        if !min.is_finite() || !max.is_finite() || min == max {
            return Err(D3DXERR_INVALIDDATA);
        }
        let mut projection = D3DXMATRIX::identity();
        matrix_ortho_off_center_lh(
            &mut projection,
            x,
            x + vp.width as f32,
            y + vp.height as f32,
            y,
            min,
            max,
        );
        for (kind, matrix) in [(256, D3DXMATRIX::identity()), (2, view), (3, projection)] {
            if self.can_read(device, 45) {
                let mut old = D3DXMATRIX::identity();
                if device
                    .request(45, [kind as u64, addr_of_mut!(old) as u64])
                    .is_ok()
                {
                    self.saved.push(Saved::Transform(kind, old));
                }
            }
            device.request(44, [kind as u64, &matrix as *const _ as u64])?;
        }
        Ok(())
    }

    pub(super) unsafe fn render(&mut self, device: &Interface, settings: &[(u32, u32)]) -> Hr<()> {
        let snapshot = self.can_read(device, 58);
        for &(key, value) in settings {
            if snapshot {
                let mut old = 0u32;
                if device
                    .request(58, [key as u64, addr_of_mut!(old) as u64])
                    .is_ok()
                {
                    self.saved.push(Saved::Render(key, old));
                }
            }
            device.request(57, [key as u64, value as u64])?;
        }
        Ok(())
    }

    pub(super) unsafe fn stage(
        &mut self,
        device: &Interface,
        setter: usize,
        stage: u32,
        settings: &[(u32, u32)],
    ) -> Hr<()> {
        let snapshot = self.can_read(device, setter - 1);
        for &(key, value) in settings {
            if snapshot {
                let mut old = 0u32;
                if device
                    .request(
                        setter - 1,
                        [stage as u64, key as u64, addr_of_mut!(old) as u64],
                    )
                    .is_ok()
                {
                    self.saved.push(Saved::Stage(setter, stage, key, old));
                }
            }
            device.request(setter, [stage as u64, key as u64, value as u64])?;
        }
        Ok(())
    }

    /// DrawPrimitiveUP changes stream zero. The draw also supplies a new
    /// vertex format and stage-zero texture, and may disable both shaders.
    pub(super) unsafe fn bindings(&mut self, device: &Interface, shaders: bool) -> Hr<()> {
        for (getter, setter) in [(64, 65), (88, 87), (93, 92), (108, 107)] {
            if !shaders && setter >= 92 {
                continue;
            }
            if self.can_read(device, getter) {
                let mut raw = null_mut();
                let dst = addr_of_mut!(raw) as u64;
                let result = if getter == 64 {
                    device.request(getter, [0, dst])
                } else {
                    device.request(getter, [dst])
                };
                if result.is_ok() {
                    self.saved.push(Saved::Binding(setter, optional(raw)?));
                }
            }
            if setter >= 92 {
                device.request(setter, [0])?;
            }
        }
        if self.can_read(device, 90) {
            let mut fvf = 0u32;
            if device.request(90, [addr_of_mut!(fvf) as u64]).is_ok() && fvf != 0 {
                // SetFVF must follow SetVertexDeclaration during restoration.
                self.saved.insert(0, Saved::Fvf(fvf));
            }
        }
        if self.can_read(device, 101) {
            let mut raw = null_mut();
            let (mut offset, mut stride) = (0u32, 0u32);
            if device
                .request(
                    101,
                    [
                        0,
                        addr_of_mut!(raw) as u64,
                        addr_of_mut!(offset) as u64,
                        addr_of_mut!(stride) as u64,
                    ],
                )
                .is_ok()
            {
                self.saved
                    .push(Saved::Stream(optional(raw)?, offset, stride));
            }
        }
        Ok(())
    }

    pub(super) unsafe fn restore(self, device: &Interface) -> Hr<()> {
        let mut result = self.block.as_ref().map_or(Ok(()), |b| b.request(5, []));
        // Always attempt every restore, retaining the first error.
        for item in self.saved.into_iter().rev() {
            let restored = match item {
                Saved::Transform(kind, matrix) => {
                    device.request(44, [kind as u64, &matrix as *const _ as u64])
                }
                Saved::Render(key, value) => device.request(57, [key as u64, value as u64]),
                Saved::Stage(slot, stage, key, value) => {
                    device.request(slot, [stage as u64, key as u64, value as u64])
                }
                Saved::Binding(65, texture) => device.request(65, [0, ptr(&texture)]),
                Saved::Binding(slot, obj) => device.request(slot, [ptr(&obj)]),
                Saved::Stream(buffer, offset, stride) => {
                    device.request(100, [0, ptr(&buffer), offset as u64, stride as u64])
                }
                Saved::Fvf(fvf) => device.request(89, [fvf as u64]),
            };
            result = result.and(restored);
        }
        result
    }
}

pub(super) unsafe fn optional(raw: *mut std::ffi::c_void) -> Hr<Option<Interface>> {
    if raw.is_null() {
        Ok(None)
    } else {
        Interface::adopt(raw).map(Some)
    }
}

pub(super) fn ptr(value: &Option<Interface>) -> u64 {
    value.as_ref().map_or(0, |v| v.ptr() as u64)
}

pub(super) unsafe fn vertices<T>(
    device: &Interface,
    primitive: u32,
    chunk: usize,
    items: &[T],
) -> Hr<()> {
    if items.is_empty() {
        return Ok(());
    }
    if !items.len().is_multiple_of(chunk) {
        return Err(D3DERR_INVALIDCALL);
    }
    for group in items.chunks(16384 * chunk) {
        device.request(
            83,
            [
                primitive as u64,
                (group.len() / chunk) as u64,
                group.as_ptr() as u64,
                std::mem::size_of::<T>() as u64,
            ],
        )?;
    }
    Ok(())
}
