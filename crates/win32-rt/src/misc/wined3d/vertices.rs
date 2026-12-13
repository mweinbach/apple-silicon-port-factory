//! CPU-side FVF and declaration processing. See Wine 12
//! dlls/wined3d/device.c, process_vertices_strided (LGPL-2.1-or-later).
//! Read all source channels before writing any destination byte. This keeps
//! overlapping streams and failures at the final vertex deterministic.
use super::*;

#[derive(Clone, Copy, Default)]
pub(super) struct VertexInput {
    pub position: Color,
    pub transformed: bool,
    pub weights: Option<Color>,
    pub normal: Option<Color>,
    pub diffuse: Option<Color>,
    pub specular: Option<Color>,
    pub tex: [Option<Color>; 8],
    size: Option<Color>,
}
fn usage(e: &declaration::Element) -> (u32, u32) {
    ((e[6] >> 8) & 255, (e[6] >> 16) & 255)
}
impl VertexInput {
    fn put(&mut self, e: &declaration::Element, v: Color) {
        match usage(e) {
            (0, 0) | (9, 0) => {
                self.position = v;
                self.transformed = usage(e).0 == 9;
            }
            (1, 0) => self.weights = Some(v),
            (3, 0) => self.normal = Some(v),
            (4, 0) => self.size = Some(v),
            (5, n) if n < 8 => self.tex[n as usize] = Some(v),
            (10, 0) => self.diffuse = Some(v),
            (10, 1) => self.specular = Some(v),
            _ => (),
        }
    }
    pub fn passthrough(&self) -> VertexOutput {
        VertexOutput {
            clip: self.position,
            diffuse: self.diffuse.unwrap_or([1.; 4]),
            specular: self.specular.unwrap_or_default(),
        }
    }
    fn attribute(
        &self,
        output: &VertexOutput,
        position: Color,
        usage: (u32, u32),
    ) -> Option<Color> {
        match usage {
            (0, 0) | (9, 0) => Some(position),
            (3, 0) => self.normal,
            (4, 0) => self.size,
            (5, n) if n < 8 => self.tex[n as usize],
            (10, 0) => Some(output.diffuse),
            (10, 1) => Some(output.specular),
            _ => None,
        }
    }
}

pub(super) fn read_buffer<T: Copy>(device: usize, buffer: usize, offset: u32) -> Result<T, i32> {
    access::<Resource, _>(buffer, |r| {
        if r.device != device || r.texture() {
            return Err(INVALID);
        }
        let s = &r.subs[0];
        if s.busy()
            || !s.available(false)
            || offset as usize + std::mem::size_of::<T>() > s.size as usize
        {
            return Err(INVALID);
        }
        Ok(unsafe { ((s.addr() + offset as usize) as *const T).read_unaligned() })
    })
    .ok_or(INVALID)?
}

pub(super) const MAX_VERTICES: usize = 262144;
pub(super) fn input_vertices(
    device: usize,
    decl: usize,
    stream: impl Fn(u32) -> Stream,
    indices: &[u32],
) -> Result<Vec<VertexInput>, i32> {
    let elements =
        access::<Declaration, _>(decl, |d| (d.device == device).then(|| d.elements.clone()))
            .flatten()
            .ok_or(INVALID)?;
    if !elements.iter().any(|e| matches!(usage(e), (0, 0) | (9, 0))) {
        return Err(INVALID);
    }
    if indices.len() > MAX_VERTICES {
        return Err(E_OUTOFMEMORY);
    }
    let mut vertices = Vec::new();
    vertices
        .try_reserve_exact(indices.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    vertices.resize(indices.len(), VertexInput::default());
    for e in elements {
        let channel = stream(e[1]);
        if e[4] != 0 || channel.flags != 0 || e[6] & 255 != 0 {
            return Err(NOT_AVAILABLE);
        }
        let codec = Codec::new(e[0]).ok_or(NOT_AVAILABLE)?;
        let base = channel.offset as usize + e[2] as usize;
        access::<Resource, _>(channel.buffer, |r| {
            if r.device != device || r.texture() {
                return Err(INVALID);
            }
            let s = &r.subs[0];
            if s.busy() || !s.available(false) || base + codec.size > s.size as usize {
                return Err(INVALID);
            }
            let remaining = s.size as usize - base - codec.size;
            for (&index, dst) in indices.iter().zip(&mut vertices) {
                let advance = index as usize * channel.stride as usize;
                if advance > remaining {
                    return Err(INVALID);
                }
                let raw = unsafe { load_texel(s.addr() + base + advance, codec.size) };
                dst.put(&e, codec.decode(raw));
            }
            Ok(())
        })
        .ok_or(INVALID)??;
    }
    Ok(vertices)
}

fn process_vertices(
    device: usize,
    block: usize,
    src_idx: u32,
    dst_idx: u32,
    count: u32,
    dest: usize,
    decl: usize,
    flags: u32,
    fvf: u32,
) -> Result<(), i32> {
    let snapshot = access::<Block, _>(block, Block::snapshot)
        .filter(|b| b.device == device)
        .ok_or(INVALID)?;
    if flags & !1 != 0
        || !resource_for(device, dest, Some(false))
        || (decl == 0 && !matches!(fvf & 0x400e, 2 | 4))
    {
        return Err(INVALID);
    }
    let elements = if decl != 0 {
        let elements =
            access::<Declaration, _>(decl, |d| (d.device == device).then(|| d.elements.clone()))
                .flatten()
                .ok_or(INVALID)?;
        unsafe { wined3d_device_apply_stateblock(device, block) };
        if fvf == 0 {
            elements
        } else {
            fvf_elements(fvf).ok_or(INVALID)?
        }
    } else {
        fvf_elements(fvf).ok_or(INVALID)?
    };
    if !elements.iter().any(|e| matches!(usage(e), (0, 0) | (9, 0))) {
        return Err(INVALID);
    }
    let mut stride = 0usize;
    let mut channels = Vec::new();
    for e in elements {
        if e[1] != 0
            || e[4] != 0
            || !matches!(usage(&e), (0 | 3 | 4 | 9, 0) | (10, 0 | 1) | (5, 0..=7))
        {
            return Err(NOT_AVAILABLE);
        }
        let codec = Codec::new(e[0]).ok_or(NOT_AVAILABLE)?;
        stride = stride.max(e[2] as usize + codec.size);
        channels.push((e[2] as usize, codec, usage(&e)));
    }
    let end = dst_idx.checked_add(count).ok_or(INVALID)? as usize;
    let bytes = end.checked_mul(stride).ok_or(INVALID)?;
    if bytes > u32::MAX as usize || count as usize > MAX_VERTICES {
        return Err(INVALID);
    }
    if !access::<Resource, _>(dest, |r| bytes <= r.subs[0].size as usize).unwrap_or(false) {
        return Err(INVALID);
    }
    if count == 0 {
        return Ok(());
    }
    let ctx = unsafe { wined3d_device_get_immediate_context(device) };
    let state = &snapshot.data;
    let viewport = pipeline(ctx, |p| p.viewports.first().copied())
        .flatten()
        .unwrap_or(state.viewport);
    let indices: Vec<_> = (src_idx..src_idx.checked_add(count).ok_or(INVALID)?).collect();
    let inputs = input_vertices(
        device,
        state.declaration,
        |n| state.streams[n as usize],
        &indices,
    )?;
    let light = Lighting::new(device, state, &snapshot.active_lights())?;
    let outputs: Vec<_> = inputs
        .iter()
        .map(|v| light.process(v))
        .collect::<Result<_, _>>()?;
    access::<Resource, _>(dest, |r| {
        let s = &r.subs[0];
        if s.busy() || !s.available(true) || bytes > s.size as usize {
            return Err(INVALID);
        }
        let start = dst_idx as usize * stride;
        for (i, (input, output)) in inputs.iter().zip(&outputs).enumerate() {
            let position = viewport_transform(output.clip, viewport);
            let base = s.addr() + start + i * stride;
            for &(offset, codec, kind) in &channels {
                if flags & 1 != 0 && matches!(kind.0, 3..=5) {
                    continue;
                }
                if let Some(value) = input.attribute(output, position, kind) {
                    unsafe { store_texel(base + offset, codec.size, codec.encode(value)) };
                }
            }
        }
        r.mark(0, [start as u32, 0, bytes as u32, 1, 0, 1]);
        Ok(())
    })
    .ok_or(INVALID)?
}

pub unsafe extern "win64" fn wined3d_device_process_vertices(
    device: usize,
    block: usize,
    src_idx: u32,
    dst_idx: u32,
    count: u32,
    dest: usize,
    decl: usize,
    flags: u32,
    fvf: u32,
) -> i32 {
    match process_vertices(
        device, block, src_idx, dst_idx, count, dest, decl, flags, fvf,
    ) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}
