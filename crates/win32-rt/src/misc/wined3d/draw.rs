//! Direct and indirect draw argument handling, resource ownership and
//! topology from Wine 12 dlls/wined3d/{device,cs}.c (LGPL-2.1-or-later).
use super::*;
#[derive(Clone, Copy)]
struct Draw {
    base: Option<i32>,
    start: u32,
    count: u32,
    instances: u32,
}
enum Arguments {
    Direct(Draw),
    Indirect {
        buffer: Owned,
        offset: u32,
        indexed: bool,
    },
}
impl Arguments {
    fn read(&self, device: usize) -> Result<Draw, i32> {
        match self {
            Self::Direct(draw) => Ok(*draw),
            Self::Indirect {
                buffer,
                offset,
                indexed,
            } => {
                if offset % 4 != 0 {
                    return Err(INVALID);
                }
                if *indexed {
                    let [count, instances, start, base, _] =
                        read_buffer::<[u32; 5]>(device, buffer.key(), *offset)?;
                    Ok(Draw {
                        base: Some(base as i32),
                        start,
                        count,
                        instances,
                    })
                } else {
                    let [count, instances, start, _] =
                        read_buffer::<[u32; 4]>(device, buffer.key(), *offset)?;
                    Ok(Draw {
                        base: None,
                        start,
                        count,
                        instances,
                    })
                }
            }
        }
    }
}
impl Draw {
    fn indices(self, device: usize, p: &Pipeline) -> Result<Vec<u32>, i32> {
        let end = self.start.checked_add(self.count).ok_or(INVALID)?;
        let Some(base) = self.base else {
            return Ok((self.start..end).collect());
        };
        let b = p.bindings.get(Slot::Index).ok_or(INVALID)?;
        let stride = match b.args[0] {
            87 => 2usize,
            72 => 4,
            _ => return Err(INVALID),
        };
        access::<Resource, _>(b.handle, |r| {
            if r.device != device || r.texture() {
                return Err(INVALID);
            }
            let s = &r.subs[0];
            if s.busy()
                || !s.available(false)
                || b.args[1] as usize + end as usize * stride > s.size as usize
            {
                return Err(INVALID);
            }
            let addr = s.addr() + b.args[1] as usize;
            (self.start..end)
                .map(|i| {
                    let index = unsafe { load_texel(addr + i as usize * stride, stride) };
                    u32::try_from(index as i64 + base as i64).map_err(|_| INVALID)
                })
                .collect()
        })
        .ok_or(INVALID)?
    }
    fn execute(self, device: usize, p: &Pipeline) -> Result<(), i32> {
        if self.count == 0 || self.instances == 0 || !predicate_allows(p) {
            return Ok(());
        }
        if (self.count as u64) * (self.instances as u64) > MAX_VERTICES as u64 {
            return Err(E_OUTOFMEMORY);
        }
        let b = &p.bindings;
        if !matches!(p.topology, 1..=6)
            || (0..5).any(|s| b.handle(Slot::Shader(s)) != 0)
            || (0..4).any(|i| b.handle(Slot::Output(i)) != 0)
            || (1..8).any(|i| b.handle(Slot::Target(i)) != 0)
            || (0..8).any(|i| b.handle(Slot::ResourceView(0, i)) != 0)
        {
            return Err(NOT_AVAILABLE);
        }
        let mut frame = Fragments::new(p)?;
        let indices = self.indices(device, p)?;
        let input = input_vertices(
            device,
            b.handle(Slot::Declaration),
            |i| {
                let slot = Slot::Stream(i);
                let [offset, stride, frequency, flags] = b.args(slot);
                Stream {
                    buffer: b.handle(slot),
                    offset,
                    stride,
                    frequency,
                    flags,
                }
            },
            &indices,
        )?;
        let transform = p
            .legacy
            .as_deref()
            .map(|s| Lighting::new(device, s, &p.lights))
            .transpose()?;
        let mut vertices = Vec::with_capacity(input.len());
        for v in input {
            let output = if v.transformed {
                let [x, y, z, rhw] = v.position;
                let [left, top, width, height, min, max] = frame.vp;
                let w = rhw.recip();
                let clip = [
                    ((x - left) * 2. / width - 1.) * w,
                    (1. - (y - top) * 2. / height) * w,
                    (z - min) / (max.max(min + 0.001) - min) * w,
                    w,
                ];
                VertexOutput {
                    clip,
                    ..v.passthrough()
                }
            } else if let Some(transform) = &transform {
                transform.process(&v)?
            } else {
                v.passthrough()
            };
            if !output.clip.iter().all(|v| v.is_finite()) {
                return Err(INVALID);
            }
            vertices.push(output);
        }
        frame.stats.vertices = vertices.len() as u64 * u64::from(self.instances);
        frame.stats.vertex_invocations = frame.stats.vertices;
        for _ in 0..self.instances {
            match p.topology {
                1 => {
                    for &v in &vertices {
                        frame.point(v);
                    }
                }
                2 => {
                    for v in vertices.chunks_exact(2) {
                        frame.line(v[0], v[1]);
                    }
                }
                3 => {
                    for v in vertices.windows(2) {
                        frame.line(v[0], v[1]);
                    }
                }
                4 => {
                    for v in vertices.chunks_exact(3) {
                        frame.triangle([v[0], v[1], v[2]]);
                    }
                }
                5 => {
                    for (i, v) in vertices.windows(3).enumerate() {
                        frame.triangle([v[i & 1], v[1 - (i & 1)], v[2]]);
                    }
                }
                6 => {
                    for v in vertices[1..].windows(2) {
                        frame.triangle([vertices[0], v[0], v[1]]);
                    }
                }
                _ => return Err(INVALID),
            }
        }
        frame.finish(device)
    }
}
fn draw(ctx: usize, args: Arguments) {
    let Some((device, _)) = context(ctx) else {
        return;
    };
    let Some(p) = pipeline(ctx, |p| p.clone()) else {
        return;
    };
    let hr = submit(ctx, move || {
        match args.read(device).and_then(|draw| draw.execute(device, &p)) {
            Ok(()) => S_OK,
            Err(hr) => hr,
        }
    });
    if hr < 0 {
        log::warn!("WineD3D CPU draw rejected ({hr:#x}), topology or pipeline outside the active software capabilities");
    }
}
pub unsafe extern "win64" fn wined3d_device_context_draw(
    ctx: usize,
    start: u32,
    count: u32,
    _first_instance: u32,
    instances: u32,
) {
    // The D3D8/9 entry points pass zero for a non-instanced direct draw.
    draw(
        ctx,
        Arguments::Direct(Draw {
            base: None,
            start,
            count,
            instances: instances.max(1),
        }),
    )
}
pub unsafe extern "win64" fn wined3d_device_context_draw_indexed(
    ctx: usize,
    base: i32,
    start: u32,
    count: u32,
    _first_instance: u32,
    instances: u32,
) {
    draw(
        ctx,
        Arguments::Direct(Draw {
            base: Some(base),
            start,
            count,
            instances: instances.max(1),
        }),
    )
}
pub unsafe extern "win64" fn wined3d_device_context_draw_indirect(
    ctx: usize,
    buffer: usize,
    offset: u32,
    indexed: u8,
) {
    if let Some(buffer) = Owned::acquire::<Resource>(buffer) {
        draw(
            ctx,
            Arguments::Indirect {
                buffer,
                offset,
                indexed: indexed != 0,
            },
        );
    }
}
