use super::*;

pub(super) unsafe extern "win64" fn active_texture(unit: u32) {
    with_current_ctx(|ctx| {
        run(ctx, |ctx, _| {
            let i = unit.wrapping_sub(0x84c0) as usize;
            let state = ctx.programmable.as_mut().unwrap();
            if i >= state.textures.len() {
                return Err(GL_INVALID_ENUM);
            }
            // The existing 1.1 texture operations see the selected unit.
            state.textures[state.active] = [ctx.bound_tex_1d, ctx.bound_tex_2d];
            state.active = i;
            [ctx.bound_tex_1d, ctx.bound_tex_2d] = state.textures[i];
            Ok(())
        })
    });
}

fn texture(t: &TextureObj) -> Result<gpu::Texture<'_>> {
    let level = t
        .levels
        .get(&0)
        .ok_or_else(|| reject("sampled texture has no level zero"))?;
    if t.target != GL_TEXTURE_2D
        || level.border != 0
        || !matches!(level.internal_format, 4 | 0x1908 | 0x8058)
        || level.format != GL_RGBA
        || level.data_type != GL_UNSIGNED_BYTE
        || level.width <= 0
        || level.height <= 0
    {
        return Err(reject("sampling requires a borderless RGBA8 2D texture"));
    }
    if t.params_i.keys().any(|&k| {
        !matches!(
            k,
            GL_TEXTURE_WRAP_S | GL_TEXTURE_WRAP_T | GL_TEXTURE_MIN_FILTER | GL_TEXTURE_MAG_FILTER
        )
    }) {
        return Err(reject("unsupported sampler parameter"));
    }
    Ok(gpu::Texture {
        width: level.width as u32,
        height: level.height as u32,
        pixels: &level.rgba_pixels,
        wrap: [
            t.params_i[&GL_TEXTURE_WRAP_S] as u32,
            t.params_i[&GL_TEXTURE_WRAP_T] as u32,
        ],
        min_filter: t.params_i[&GL_TEXTURE_MIN_FILTER] as u32,
        mag_filter: t.params_i[&GL_TEXTURE_MAG_FILTER] as u32,
    })
}

fn resources<'a>(
    state: &State,
    bound_2d: u32,
    sh: &'a SharedObjects,
    exe: &'a Executable,
) -> Result<gpu::Resources<'a>> {
    let mut r = gpu::Resources::default();
    for (location, u) in &exe.gpu.layout().uniforms {
        let value = &exe.values[location];
        r.uniforms.insert(&u.name, value);
        if u.ty == gl::UniformType::Sampler2D {
            let i = value[0] as usize;
            let id = if i == state.active {
                bound_2d
            } else {
                state.textures[i][1]
            };
            let t = sh
                .textures
                .get(&id)
                .filter(|_| id != 0)
                .ok_or_else(|| reject(format!("missing 2D texture on unit {i}")))?;
            r.textures.insert(value[0], texture(t)?);
        }
    }
    // Metal uploads each block independently, so overlapping writable views
    // could lose writes or read stale values. Decline before encoding.
    let mut views = Vec::new();
    for b in exe.gpu.stages().flat_map(|s| s.blocks.iter()) {
        let key = (b.storage, b.binding);
        let binding = state
            .indexed
            .get(&key)
            .ok_or_else(|| reject(format!("missing {} at binding {}", b.name, b.binding)))?;
        let data = &sh.gl.buffers[&binding.name.id].data;
        let range = binding.window(data.len())?;
        for &(id, start, end, write) in &views {
            if id == binding.name.id
                && (b.writable || write)
                && start < range.end
                && range.start < end
            {
                return Err(reject("overlapping writable block bindings"));
            }
        }
        views.push((binding.name.id, range.start, range.end, b.writable));
        r.blocks.insert(key, &data[range]);
    }
    Ok(r)
}

pub(super) unsafe extern "win64" fn dispatch(x: u32, y: u32, z: u32) {
    with_current_ctx(|ctx| {
        run(ctx, |ctx, sh| {
            if [x, y, z].iter().any(|&n| n > 65535) {
                return Err(GL_INVALID_VALUE);
            }
            let state = ctx.programmable.as_ref().unwrap();
            let exe = sh.gl.current(state)?;
            if exe.gpu.local_size().is_none() {
                return Err(reject("dispatch requires a compute program"));
            }
            if [x, y, z].contains(&0) {
                return Ok(());
            }
            let r = resources(state, ctx.bound_tex_2d, sh, exe)?;
            let writes = exe.gpu.dispatch([x, y, z], &r).map_err(reject)?;
            for (index, bytes) in writes {
                let binding = &state.indexed[&(true, index)];
                let data = &mut sh.gl.buffers.get_mut(&binding.name.id).unwrap().data;
                let window = binding.window(data.len())?;
                if bytes.len() != window.len() {
                    return Err(reject("unexpected storage readback size"));
                }
                data[window].copy_from_slice(&bytes);
            }
            Ok(())
        })
    });
}

pub(super) unsafe extern "win64" fn barrier(bits: u32) {
    with((), |_, _| {
        // Every submission waits for completion and copies writable storage
        // back before returning. These barriers are already satisfied.
        if bits != u32::MAX && bits & !0xffef != 0 {
            return Err(GL_INVALID_VALUE);
        }
        Ok(())
    })
}

pub(super) fn draw(
    ctx: &mut GlContext,
    sh: &SharedObjects,
    mode: u32,
    first: u32,
    count: u32,
    elements: Option<(u32, usize)>,
) -> Result<()> {
    let state = ctx.programmable.as_ref().unwrap();
    let exe = sh.gl.current(state)?;
    if exe.gpu.local_size().is_some() {
        return Err(reject("draw requires a graphics program"));
    }
    if !matches!(mode, GL_TRIANGLES | GL_TRIANGLE_STRIP) {
        return Err(reject("only triangle lists and strips are supported"));
    }
    if ctx.render_mode != GL_RENDER
        || ctx.draw_buffer != GL_BACK
        || ctx.polygon_mode != [GL_FILL; 2]
        || ctx.color_mask != [true; 4]
        || !matches!(ctx.front_face, GL_CCW | 0x0900)
        || ctx.enabled.iter().any(|&cap| {
            !matches!(
                cap,
                GL_CULL_FACE | GL_SCISSOR_TEST | GL_TEXTURE_1D | GL_TEXTURE_2D
            )
        })
    {
        return Err(reject("unsupported raster state (requires filled, unblended RGBA back buffer without depth/stencil)"));
    }
    let cull = if ctx.enabled.contains(&GL_CULL_FACE) {
        match ctx.cull_face {
            GL_FRONT => gpu::Cull::Front,
            GL_BACK => gpu::Cull::Back,
            GL_FRONT_AND_BACK => return Ok(()),
            _ => return Err(GL_INVALID_OPERATION),
        }
    } else {
        gpu::Cull::None
    };
    if count == 0 {
        return Ok(());
    }
    let vao = state.vao();
    let indices = elements
        .map(|(ty, offset)| vao.indices(&sh.gl, ty, offset, count as usize))
        .transpose()?;
    let vertices = vao.pack(
        &sh.gl,
        &exe.gpu.layout().attributes,
        first,
        count,
        indices.as_deref(),
    )?;
    let r = resources(state, ctx.bound_tex_2d, sh, exe)?;
    exe.gpu
        .draw(
            gpu::Draw {
                width: ctx.fb_width as u32,
                height: ctx.fb_height as u32,
                pixels: &mut ctx.color_buffer,
                viewport: ctx.viewport,
                depth_range: ctx.depth_range,
                scissor: ctx
                    .enabled
                    .contains(&GL_SCISSOR_TEST)
                    .then_some(ctx.scissor),
                clockwise: ctx.front_face == 0x0900,
                cull,
                strip: mode == GL_TRIANGLE_STRIP,
                first,
                count,
                indices: indices.as_deref(),
                vertices: &vertices,
            },
            &r,
        )
        .map_err(reject)?;
    ctx.total_vertices_submitted += u64::from(count);
    Ok(())
}
