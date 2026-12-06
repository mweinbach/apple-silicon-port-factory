//! Direct3D 8 uses DWORD shader handles. The vertex declaration has its
//! own token language and assigns streams directly to vN, without semantics.
use super::*;
use d3d12_metal::metal::sm13 as gpu;
use dxil_metal::native_sm13 as sm;
use sm13::{Draw, Indices, Vertices};

const END: u32 = u32::MAX;
const MAX_DECL_WORDS: usize = 4096;

fn payload(w: u32) -> usize {
    match w >> 29 {
        4 => 4 * ((w >> 25) & 15) as usize, // CONSTMEM
        5 => ((w >> 24) & 31) as usize,     // EXT
        _ => 0,
    }
}

// Frame even opaque, fixed-function declarations. A constant's data can
// contain any bit pattern, including D3DVSD_END.
pub(super) fn declaration(ptr: *const u32) -> Result<Vec<u32>, String> {
    let mut words = Vec::new();
    let next = |i| sm13::word(ptr, i).ok_or_else(|| format!("unreadable declaration word {i}"));
    while words.len() < MAX_DECL_WORDS {
        let w = next(words.len())?;
        words.push(w);
        if w == END {
            return Ok(words);
        }
        if words.len() + payload(w) >= MAX_DECL_WORDS {
            break;
        }
        for _ in 0..payload(w) {
            words.push(next(words.len())?);
        }
    }
    Err("missing D3DVSD_END within 4096 words".into())
}

pub(super) struct Layout {
    attributes: HashMap<u16, gpu::Attribute>,
    constants: Vec<(usize, [f32; 4])>,
}
impl Layout {
    pub(super) fn parse(words: &[u32]) -> Result<Self, String> {
        let mut attributes = HashMap::new();
        let mut constants = Vec::new();
        let mut stream = None;
        let mut offset = 0u32;
        let mut i = 0;
        while let Some(&w) = words.get(i) {
            let at = i;
            i += 1;
            match w {
                END if i == words.len() => {
                    return Ok(Self {
                        attributes,
                        constants,
                    })
                }
                0 => (),
                w if w & !15 == 0x2000_0000 => {
                    stream = Some((w & 15) as u16);
                    offset = 0;
                }
                w if w & !0x0007_000f == 0x4000_0000 => {
                    let register = (w & 15) as u16;
                    let attr = gpu::Attribute {
                        register,
                        stream: stream.ok_or("D3DVSD_REG before STREAM")?,
                        offset,
                        format: ((w >> 16) & 7) as u8,
                    };
                    if attributes.insert(register, attr).is_some() {
                        return Err(format!("duplicate D3DVSD_REG v{register} at word {at}"));
                    }
                    offset += attr.size()?;
                }
                w if w & !0x000f_0000 == 0x5000_0000 && stream.is_some() => {
                    offset += 4 * ((w >> 16) & 15);
                }
                w if w & !0x1e00_007f == 0x8000_0000 => {
                    let reg = (w & 127) as usize;
                    let count = payload(w) / 4;
                    if count == 0 || reg + count > 96 {
                        return Err(format!("bad D3DVSD_CONST range at word {at}"));
                    }
                    let data = words
                        .get(i..i + 4 * count)
                        .ok_or("truncated D3DVSD_CONST")?;
                    for (j, c) in data.chunks_exact(4).enumerate() {
                        constants.push((reg + j, std::array::from_fn(|k| f32::from_bits(c[k]))));
                    }
                    i += data.len();
                }
                _ => {
                    return Err(format!(
                        "unsupported declaration token {w:#010x} at word {at}"
                    ))
                }
            }
        }
        Err("missing D3DVSD_END".into())
    }

    fn attributes(&self, vs: &sm::Translation) -> Result<Vec<gpu::Attribute>, String> {
        vs.inputs
            .iter()
            .map(|io| {
                let sm::Register::Input(n) = io.register else {
                    return Err("expected vN".into());
                };
                self.attributes
                    .get(&n)
                    .copied()
                    .ok_or_else(|| format!("undeclared D3D8 vertex input v{n}"))
            })
            .collect()
    }
}

fn programmable(st: &Device8State) -> bool {
    let fixed_vs = st.current_vs & 1 == 0
        || st
            .vs_shaders
            .get(&st.current_vs)
            .is_some_and(|s| s.func.is_none());
    !fixed_vs || st.current_ps != 0
}

pub(super) unsafe fn active(this: PDevice8) -> bool {
    if this.is_null() {
        return false;
    }
    let dev = ComObj::inner(this);
    dev.native && programmable(&dev.state.lock().unwrap_or_else(|e| e.into_inner()))
}

pub(super) unsafe fn submit(this: PDevice8, draw: Draw) -> HRESULT {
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
    let vb = if draw.up() {
        std::mem::replace(&mut st.streams[0], (std::ptr::null_mut(), 0)).0
    } else {
        std::ptr::null_mut()
    };
    let ib = if draw.indexed_up() {
        st.base_vertex_idx = 0;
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
        |e| sm13::fail(&format!("D3D8 {}", draw.name()), e),
        |_| D3D_OK,
    )
}

unsafe fn color_target(this: PDevice8, st: &Device8State) -> Result<&D3d8Surface, String> {
    let rt = &ComObj::<D3d8Surface>::from_iface(st.rt, surface8_vtbl())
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
    this: PDevice8,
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
    let mut pixels = rt.pixels.lock().unwrap_or_else(|e| e.into_inner());
    sm13::clear_color(
        gpu::Target {
            width: rt.desc.width,
            height: rt.desc.height,
            format: rt.desc.format,
            pixels: &mut pixels,
        },
        st.viewport,
        None,
        count,
        rects,
        color,
    )
}

unsafe fn render(this: PDevice8, st: &Device8State, draw: &Draw) -> Result<(), String> {
    let rec = st
        .vs_shaders
        .get(&st.current_vs)
        .ok_or("native draw needs a live programmable vertex shader handle")?;
    let layout = rec
        .layout
        .as_ref()
        .ok_or("mixed fixed and programmable stages")?;
    let vs = rec
        .func
        .as_ref()
        .and_then(|f| f.shader.as_ref())
        .ok_or("missing vertex shader")?;
    let ps = st
        .ps_shaders
        .get(&st.current_ps)
        .and_then(|f| f.shader.as_ref())
        .ok_or("native draw needs a live programmable pixel shader handle")?;
    let rt = color_target(this, st)?;
    let raster = sm13::raster(&st.render_states, st.viewport, None, !st.ds.is_null())?;
    let geometry = draw.geometry(
        layout.attributes(vs.translation())?,
        || {
            let ib = &ComObj::<D3d8Buffer>::from_iface(st.indices, buffer8_vtbl())
                .ok_or("missing index buffer")?
                .inner;
            let Buf8Desc::Index(desc) = &ib.desc else {
                return Err("expected index buffer".into());
            };
            if ib.device != this {
                return Err("index buffer belongs to another device".into());
            }
            Ok(Indices {
                bytes: &ib.bytes,
                format: desc.format,
                base: i64::from(st.base_vertex_idx),
            })
        },
        |slot| {
            let &(ptr, stride) = st.streams.get(slot as usize).ok_or("bad stream index")?;
            let vb = &ComObj::<D3d8Buffer>::from_iface(ptr, buffer8_vtbl())
                .ok_or_else(|| format!("unbound stream {slot}"))?
                .inner;
            if vb.device != this || !matches!(vb.desc, Buf8Desc::Vertex(_)) {
                return Err("wrong vertex buffer or device".into());
            }
            Ok(Vertices {
                bytes: &vb.bytes,
                offset: 0,
                stride,
            })
        },
    )?;
    // Relative addressing uses the common 256-register ABI. D3D8 exposes
    // c0..c95. Declaration constants are shader-local, just like DEF.
    let mut floats = [[0.0; 4]; 256];
    floats[..st.vs_const.len()].copy_from_slice(&st.vs_const);
    for &(i, v) in &layout.constants {
        floats[i] = v;
    }
    let vertex = gpu::Stage {
        shader: vs,
        constants: vs
            .translation()
            .bindings
            .pack_constants(&floats, &[], &[])?,
        textures: Vec::new(),
    };
    sm13::check_legacy_coords(&st.tss, ps.translation())?;
    let mut textures = Vec::new();
    for binding in &ps.translation().bindings.samplers {
        let slot = u32::from(binding.register);
        let ptr = *st
            .textures
            .get(&slot)
            .ok_or_else(|| format!("unbound s{slot}"))?;
        let tex = &ComObj::<D3d8Texture>::from_iface(ptr, tex2d8_vtbl())
            .ok_or_else(|| format!("s{slot} requires a 2D texture"))?
            .inner;
        if tex.device != this || tex.lod.load(Ordering::Relaxed) != 0 {
            return Err(format!(
                "wrong texture device or nonzero texture LOD at s{slot}"
            ));
        }
        let Tex8Levels::Tex2D(levels) = &tex.levels else {
            return Err("expected 2D levels".into());
        };
        let sampler = sm13::sampler(&st.tss, slot, true)?;
        let desc = ComObj::inner(*levels.first().ok_or("texture has no levels")?).desc;
        let mut data = Vec::new();
        for &s in levels
            .iter()
            .take(if sampler.mip == 0 { 1 } else { levels.len() })
        {
            if s.cast() == st.rt {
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
        textures.push(gpu::Texture {
            register: binding.register,
            width: desc.width,
            height: desc.height,
            format: desc.format,
            levels: data,
            sampler,
        });
    }
    let pixel = gpu::Stage {
        shader: ps,
        constants: ps
            .translation()
            .bindings
            .pack_constants(&st.ps_const, &[], &[])?,
        textures,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_skips_constant_data_and_tracks_stream_offsets() {
        let words = [
            0x20000003, 0x40010000, 0x50020000, 0x40040007, 0x82000003, END, 0, 0, 0, END,
        ];
        let framed = declaration(words.as_ptr()).unwrap();
        assert_eq!(framed, words);
        let layout = Layout::parse(&framed).unwrap();
        assert_eq!(
            (layout.attributes[&7].stream, layout.attributes[&7].offset),
            (3, 16)
        );
        assert_eq!(layout.constants[0].0, 3);
        assert_eq!(layout.constants[0].1[0].to_bits(), END);
        assert!(Layout::parse(&words[..8]).is_err());
        assert!(Layout::parse(&[0x82000060, 0, 0, 0, 0, END]).is_err());
        assert!(Layout::parse(&[0x40000000, END]).is_err());
        assert!(Layout::parse(&[0x20000000, 0x40000000, 0x40000000, END]).is_err());
        assert!(Layout::parse(&[0x30000000, END]).is_err());
    }
}
