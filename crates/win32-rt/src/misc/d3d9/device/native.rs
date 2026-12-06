//! Native programmable draws. All borrowed COM children below are retained
//! by Device9State for the duration of the locked draw.
use super::*;
use d3d12_metal::metal::sm13 as gpu;
use dxil_metal::{native_sm13 as sm, ShaderStage};
use sm13::{Draw, Indices, Vertices};

fn programmable(st: &Device9State) -> bool {
    !st.vs.is_null() || !st.ps.is_null()
}

pub(super) unsafe fn active(this: PDevice9) -> bool {
    if this.is_null() {
        return false;
    }
    let dev = ComObj::inner(this);
    dev.native && programmable(&dev.state.lock().unwrap_or_else(|e| e.into_inner()))
}

pub(super) unsafe fn submit(this: PDevice9, draw: Draw) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let dev = ComObj::inner(this);
    let mut st = dev.state.lock().unwrap_or_else(|e| e.into_inner());
    if !dev.native || !programmable(&st) {
        st.draw_calls += 1;
        return D3D_OK;
    }
    let result = render(this, &st, &draw);
    // D3D9 UP calls unbind stream 0, and indexed UP also unbinds the IB.
    let vb = if draw.up() {
        let stream = &mut st.streams[0];
        stream.offset = 0;
        stream.stride = 0;
        std::mem::replace(&mut stream.vb, std::ptr::null_mut())
    } else {
        std::ptr::null_mut()
    };
    let ib = if draw.indexed_up() {
        std::mem::replace(&mut st.indices, std::ptr::null_mut())
    } else {
        std::ptr::null_mut()
    };
    if result.is_ok() {
        st.draw_calls += 1;
    }
    drop(st);
    for p in [vb, ib] {
        if !p.is_null() {
            com_call_release(p);
        }
    }
    result.map_or_else(
        |e| sm13::fail(&format!("D3D9 {}", draw.name()), e),
        |_| D3D_OK,
    )
}

unsafe fn color_target(this: PDevice9, st: &Device9State) -> Result<&D3d9Surface, String> {
    if st.render_targets[1..].iter().any(|p| !p.is_null()) {
        return Err("multiple render targets".into());
    }
    let rt = &ComObj::<D3d9Surface>::from_iface(st.render_targets[0], surface9_vtbl())
        .ok_or("missing render target")?
        .inner;
    if rt.device != this
        || rt.desc.multi_sample_type != 0
        || rt.desc.usage & D3DUSAGE_RENDERTARGET == 0
    {
        return Err("expected this device's single-sample render target".into());
    }
    Ok(rt)
}

pub(super) unsafe fn clear(
    this: PDevice9,
    count: u32,
    rects: *const c_void,
    flags: u32,
    color: u32,
) -> Result<(), String> {
    if flags != 1 {
        return Err("native Clear supports D3DCLEAR_TARGET only".into());
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let rt = color_target(this, &st)?;
    let scissor = (st.render_states.get(&174).copied().unwrap_or(0) != 0).then_some(st.scissor);
    let mut pixels = rt.pixels.lock().unwrap_or_else(|e| e.into_inner());
    sm13::clear_color(
        gpu::Target {
            width: rt.desc.width,
            height: rt.desc.height,
            format: rt.desc.format,
            pixels: &mut pixels,
        },
        st.viewport,
        scissor,
        count,
        rects,
        color,
    )
}

unsafe fn render(this: PDevice9, st: &Device9State, draw: &Draw) -> Result<(), String> {
    if st.vs.is_null() || st.ps.is_null() {
        return Err("native drawing requires both programmable stages".into());
    }
    if st.npatch_mode != 0.0 {
        return Err("N-patch tessellation".into());
    }
    // Stream zero carries the instance count even if the shader only reads
    // attributes on other streams. UP draws bypass the bound stream reader.
    if st.streams[0].freq != 1 {
        return Err("stream 0 instancing or frequency divider".into());
    }
    let shader = |ptr, is_pixel| {
        let obj =
            ComObj::<D3d9Shader>::from_iface(ptr, shader9_vtbl()).ok_or("invalid shader object")?;
        if obj.inner.device != this || obj.inner.is_pixel != is_pixel {
            return Err("wrong shader stage or device");
        }
        obj.inner
            .function
            .shader
            .as_ref()
            .ok_or("missing native shader")
    };
    let vs = shader(st.vs, false)?;
    let ps = shader(st.ps, true)?;
    let rt = color_target(this, st)?;
    let raster = sm13::raster(
        &st.render_states,
        st.viewport,
        Some(st.scissor),
        !st.depth_stencil.is_null(),
    )?;
    let fvf;
    let elements = if st.use_fvf {
        fvf = fvf_elements(st.fvf)?;
        &fvf
    } else {
        let decl = &ComObj::<D3d9VertexDecl>::from_iface(st.vertex_decl, decl9_vtbl())
            .ok_or("set a vertex declaration or FVF")?
            .inner;
        if decl.device != this {
            return Err("vertex declaration belongs to another device".into());
        }
        &decl.elements
    };
    let attrs = attributes(vs.translation(), elements)?;
    let geometry = draw.geometry(
        attrs,
        || {
            let ib = &ComObj::<D3d9Buffer>::from_iface(st.indices, buffer9_vtbl())
                .ok_or("missing index buffer")?
                .inner;
            let BufferDesc9::Index(desc) = &ib.desc else {
                return Err("expected an index buffer".into());
            };
            if ib.device != this {
                return Err("index buffer belongs to another device".into());
            }
            Ok(Indices {
                bytes: &ib.bytes,
                format: desc.format,
                base: 0,
            })
        },
        |slot| {
            let stream = st.streams.get(slot as usize).ok_or("bad stream index")?;
            if stream.freq != 1 {
                return Err(format!("stream {slot} instancing or frequency divider"));
            }
            let vb = &ComObj::<D3d9Buffer>::from_iface(stream.vb, buffer9_vtbl())
                .ok_or_else(|| format!("unbound stream {slot}"))?
                .inner;
            if vb.device != this || !matches!(vb.desc, BufferDesc9::Vertex(_)) {
                return Err("wrong vertex buffer or device".into());
            }
            Ok(Vertices {
                bytes: &vb.bytes,
                offset: stream.offset,
                stride: stream.stride,
            })
        },
    )?;
    sm13::check_legacy_coords(&st.tss, ps.translation())?;
    let vertex = gpu::Stage {
        shader: vs,
        constants: vs.translation().bindings.pack_constants(
            &st.vs_const_f,
            &st.vs_const_i,
            &st.vs_const_b,
        )?,
        textures: textures(this, st, vs.translation())?,
    };
    let pixel = gpu::Stage {
        shader: ps,
        constants: ps.translation().bindings.pack_constants(
            &st.ps_const_f,
            &st.ps_const_i,
            &st.ps_const_b,
        )?,
        textures: textures(this, st, ps.translation())?,
    };
    let mut pixels = rt.pixels.lock().unwrap_or_else(|e| e.into_inner());
    gpu::draw(
        &vertex,
        &pixel,
        &geometry,
        &raster,
        gpu::Target {
            width: rt.desc.width,
            height: rt.desc.height,
            format: rt.desc.format,
            pixels: &mut pixels,
        },
    )
}

unsafe fn textures(
    this: PDevice9,
    st: &Device9State,
    shader: &sm::Translation,
) -> Result<Vec<gpu::Texture>, String> {
    let mut result = Vec::new();
    for binding in &shader.bindings.samplers {
        // D3DVERTEXTEXTURESAMPLER0 follows D3DDMAPSAMPLER (256).
        let slot = u32::from(binding.register)
            + if shader.version.stage == ShaderStage::Vertex {
                257
            } else {
                0
            };
        let ptr = st
            .textures
            .get(&slot)
            .copied()
            .ok_or_else(|| format!("missing texture at stage {slot}"))?;
        let tex = &ComObj::<D3d9Texture>::from_iface(ptr, tex2d9_vtbl())
            .ok_or_else(|| format!("stage {slot} requires a 2D texture"))?
            .inner;
        if tex.device != this || tex.lod.load(Ordering::Relaxed) != 0 {
            return Err(format!(
                "wrong texture device or nonzero texture LOD at stage {slot}"
            ));
        }
        let TexLevels::Tex2D(levels) = &tex.levels else {
            return Err("expected 2D levels".into());
        };
        let sampler = sm13::sampler(&st.sampler_states, slot, false)?;
        let desc = ComObj::inner(*levels.first().ok_or("texture has no levels")?).desc;
        let mut data = Vec::new();
        for &s in levels
            .iter()
            .take(if sampler.mip == 0 { 1 } else { levels.len() })
        {
            if s.cast() == st.render_targets[0] {
                return Err("render target is also a sampled texture".into());
            }
            data.push(
                ComObj::inner(s)
                    .pixels
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            );
        }
        result.push(gpu::Texture {
            register: binding.register,
            width: desc.width,
            height: desc.height,
            format: desc.format,
            levels: data,
            sampler,
        });
    }
    Ok(result)
}

fn attributes(
    vs: &sm::Translation,
    elements: &[D3DVERTEXELEMENT9],
) -> Result<Vec<gpu::Attribute>, String> {
    if !elements
        .last()
        .is_some_and(|e| e.stream == 0xff && e.elem_type == 17)
    {
        return Err("unterminated vertex declaration".into());
    }
    let mut by_usage = HashMap::new();
    for e in &elements[..elements.len() - 1] {
        if e.method != 0 || e.usage == 9 || e.stream >= 16 {
            return Err(format!(
                "unsupported vertex element {e:?} (POSITIONT bypasses vertex processing)"
            ));
        }
        let key = sm::Semantic {
            usage: e.usage,
            index: e.usage_index,
        };
        if by_usage.insert(key, e).is_some() {
            return Err(format!("duplicate vertex semantic {key:?}"));
        }
    }
    vs.inputs
        .iter()
        .map(|input| {
            let sm::Register::Input(register) = input.register else {
                return Err("expected vN".into());
            };
            let semantic = input
                .semantic
                .ok_or_else(|| format!("Direct3D 9 needs a DCL semantic for v{register}"))?;
            let e = by_usage
                .get(&semantic)
                .ok_or_else(|| format!("missing vertex element {semantic:?} for v{register}"))?;
            Ok(gpu::Attribute {
                register,
                stream: e.stream,
                offset: e.offset.into(),
                format: e.elem_type,
            })
        })
        .collect()
}

// Ordinary untransformed FVF layouts. Reject pretransformed and blended
// positions instead of guessing a programmable vertex register assignment.
fn fvf_elements(fvf: u32) -> Result<Vec<D3DVERTEXELEMENT9>, String> {
    let position = match fvf & 0x400e {
        2 => 2,
        0x4002 => 3,
        _ => return Err(format!("unsupported programmable FVF {fvf:#x}")),
    };
    let count = (fvf >> 8) & 15;
    if count > 8 || fvf & 0xb001 != 0 || (fvf as u64) >> (16 + 2 * count) != 0 {
        return Err(format!("invalid or unsupported FVF {fvf:#x}"));
    }
    let mut elements = Vec::new();
    let mut offset = 0;
    let mut add = |usage, usage_index, elem_type| {
        elements.push(D3DVERTEXELEMENT9 {
            stream: 0,
            offset,
            elem_type,
            method: 0,
            usage,
            usage_index,
        });
        offset += if elem_type == 4 {
            4
        } else {
            4 * (u16::from(elem_type) + 1)
        };
    };
    add(0, 0, position);
    for (bit, usage, index, ty) in [
        (16, 3, 0, 2),
        (32, 4, 0, 0),
        (64, 10, 0, 4),
        (128, 10, 1, 4),
    ] {
        if fvf & bit != 0 {
            add(usage, index, ty);
        }
    }
    for n in 0..count {
        let ty = [1, 2, 3, 0][((fvf >> (16 + 2 * n)) & 3) as usize];
        add(5, n as u8, ty);
    }
    elements.push(D3DVERTEXELEMENT9 {
        stream: 0xff,
        elem_type: 17,
        ..Default::default()
    });
    Ok(elements)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fvf_layout_and_invalid_transformed_input() {
        let e = fvf_elements(2 | 16 | 64 | 0x200 | (3 << 18)).unwrap();
        assert_eq!(
            e.iter()
                .map(|e| (e.usage, e.offset, e.elem_type))
                .collect::<Vec<_>>(),
            [
                (0, 0, 2),
                (3, 12, 2),
                (10, 24, 4),
                (5, 28, 1),
                (5, 36, 0),
                (0, 0, 17)
            ]
        );
        assert!(fvf_elements(4 | 64).is_err());
    }
}
