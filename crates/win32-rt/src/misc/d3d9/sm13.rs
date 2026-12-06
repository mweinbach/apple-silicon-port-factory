//! Shared Direct3D 8/9 guest contract. Only programmable pairs on devices
//! using native compilation or an exact native player use the Metal draw path.
use super::{D3DERR_INVALIDCALL, D3DERR_MOREDATA, D3DVIEWPORT9, D3D_OK};
use crate::types::HRESULT;
use crate::user32::RECT;
use d3d12_metal::metal::sm13 as gpu;
use dxil_metal::{native_sm13 as sm, ShaderStage};
use std::{collections::HashMap, ffi::c_void};

mod geometry;
pub use geometry::{Draw, Indices, Source, Vertices};

// Match the shim's bounded CPU storage for snapshots of guest arrays.
const MAX_BYTES: usize = 64 * 1024 * 1024;

fn guest(ptr: *const c_void, offset: u64, size: usize) -> Result<Vec<u8>, String> {
    if ptr.is_null() || size == 0 || size > MAX_BYTES {
        return Err("invalid guest array or upload size".into());
    }
    let addr = (ptr as u64)
        .checked_add(offset)
        .ok_or("guest address overflow")?;
    addr.checked_add(size as u64)
        .ok_or("guest range overflow")?;
    let mut data = vec![0; size];
    if !crate::crash::safe_read(addr, &mut data) {
        return Err(format!("unreadable {size}-byte guest range"));
    }
    Ok(data)
}

/// These devices never create a D3D11 or D3D12 device. Install the same
/// deduplicated final flush so a short guest can reuse its device pipelines.
pub fn enable_device() -> bool {
    if !enabled() {
        return false;
    }
    crate::process::register_exit_hook(d3d12_metal::metal::pipeline::flush_pso_cache_if_initialized);
    true
}

fn enabled() -> bool {
    if std::env::var("PORT_SHADER_COMPILER").is_ok_and(|s| s.trim().eq_ignore_ascii_case("native"))
    {
        return true;
    }
    // A sealed player inherits its compiler policy from the package. Decide
    // this at device creation without opening a compiler. Missing stages are
    // reported by Create*Shader even when the environment has no policy knob.
    if let Some(bundle) = dxil_metal::precompiled::active() {
        return dxil_metal::CompilerPolicy::from_namespace(&bundle.namespace).is_some();
    }
    dxil_metal::ShaderPipeline::sm13_requires_cache()
        && std::env::var("PORT_SHADER_FINGERPRINT")
            .or_else(|_| std::env::var("AW2_SHADER_FINGERPRINT"))
            .is_ok_and(|s| dxil_metal::CompilerPolicy::from_namespace(s.trim()).is_some())
}

pub fn fail(call: &str, error: impl std::fmt::Display) -> HRESULT {
    log::warn!(target:"d3d","{call}: {error} (D3DERR_INVALIDCALL)");
    D3DERR_INVALIDCALL
}

/// D3D supplies pointers without lengths. Copy through the checked guest
/// reader so an unaligned DWORD or truncated mapping cannot fault the process.
pub fn word(ptr: *const u32, index: usize) -> Option<u32> {
    let addr = (ptr as u64).checked_add((index as u64).checked_mul(4)?)?;
    let mut bytes = [0; 4];
    crate::crash::safe_read(addr, &mut bytes).then(|| u32::from_le_bytes(bytes))
}

pub struct Function {
    pub bytes: Vec<u8>,
    pub shader: Option<gpu::Shader>,
}
impl Function {
    pub fn read(
        ptr: *const u32,
        stage: ShaderStage,
        native: bool,
        d3d8: bool,
    ) -> Result<Self, String> {
        let words = match sm::collect_tokens(|i| word(ptr, i)) {
            Ok(w) => w,
            Err(e) if !native => {
                // Preserve the legacy opaque-object path for unrecognized
                // bytecode. Known programs above retain embedded END values.
                let mut w = Vec::new();
                for i in 0..if d3d8 { 4096 } else { 65536 } {
                    let v = word(ptr, i).ok_or_else(|| e.to_string())?;
                    w.push(v);
                    if v == 0xffff {
                        break;
                    }
                }
                if w.last() != Some(&0xffff) {
                    return Err(e.to_string());
                }
                w
            }
            Err(e) => return Err(e.to_string()),
        };
        let bytes = words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect::<Vec<_>>();
        let shader = if native {
            if d3d8 && sm::detect(&bytes).is_none_or(|v| v.major != 1) {
                return Err("Direct3D 8 requires shader model 1".into());
            }
            let shader = gpu::Shader::compile(&bytes, stage, true)?;
            if d3d8
                && stage == ShaderStage::Vertex
                && shader
                    .translation()
                    .bindings
                    .floats
                    .iter()
                    .any(|&r| r >= 96)
            {
                return Err("Direct3D 8 vertex constant exceeds c95".into());
            }
            Some(shader)
        } else {
            None
        };
        Ok(Self { bytes, shader })
    }
}

pub unsafe fn get_function(bytes: &[u8], out: *mut c_void, size: *mut u32) -> HRESULT {
    if size.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let need = bytes.len() as u32;
    if out.is_null() {
        size.write_unaligned(need);
        return D3D_OK;
    }
    let cap = size.read_unaligned();
    size.write_unaligned(need);
    if cap < need {
        return D3DERR_MOREDATA;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast(), bytes.len());
    D3D_OK
}

pub fn full_viewport(width: u32, height: u32) -> D3DVIEWPORT9 {
    D3DVIEWPORT9 {
        x: 0,
        y: 0,
        width,
        height,
        min_z: 0.0,
        max_z: 1.0,
    }
}

/// Clear operates in target coordinates. The viewport and enabled D3D9
/// scissor clip even a null rectangle list. Draw write masks do not apply.
/// Snapshot the whole list before modifying any bytes, including when the
/// guest supplies unaligned D3DRECTs (four LONGs, the same layout as RECT).
pub fn clear_color(
    target: gpu::Target<'_>,
    vp: D3DVIEWPORT9,
    scissor: Option<RECT>,
    count: u32,
    rects: *const c_void,
    color: u32,
) -> Result<(), String> {
    let color = match target.format {
        super::D3DFMT_A8R8G8B8 => color,
        super::D3DFMT_X8R8G8B8 => color | 0xff00_0000,
        _ => return Err("expected A8R8G8B8 or X8R8G8B8 target".into()),
    }
    .to_le_bytes();
    let width = i32::try_from(target.width).map_err(|_| "target width overflow")?;
    let height = i32::try_from(target.height).map_err(|_| "target height overflow")?;
    let stride = width as usize * 4;
    if stride.checked_mul(height as usize) != Some(target.pixels.len()) {
        return Err("incomplete target storage".into());
    }
    let right =
        vp.x.checked_add(vp.width)
            .ok_or("viewport width overflow")?;
    let bottom =
        vp.y.checked_add(vp.height)
            .ok_or("viewport height overflow")?;
    if vp.width == 0 || vp.height == 0 || right > target.width || bottom > target.height {
        return Err("viewport outside target".into());
    }
    let viewport = RECT::new(vp.x as i32, vp.y as i32, right as i32, bottom as i32);
    let clip = match scissor {
        Some(s)
            if s.left < 0
                || s.top < 0
                || s.right > width
                || s.bottom > height
                || s.left > s.right
                || s.top > s.bottom =>
        {
            return Err("invalid scissor".into())
        }
        Some(s) => viewport.intersect(&s),
        None => Some(viewport),
    };
    if (count == 0) != rects.is_null() {
        return Err("rectangle count and pointer disagree".into());
    }
    let mut fill = |r: RECT| {
        for y in r.top as usize..r.bottom as usize {
            let row = y * stride;
            let start = row + r.left as usize * 4;
            let end = row + r.right as usize * 4;
            for pixel in target.pixels[start..end].chunks_exact_mut(4) {
                pixel.copy_from_slice(&color);
            }
        }
    };
    if count == 0 {
        if let Some(area) = clip {
            fill(area);
        }
    } else {
        const SIZE: usize = std::mem::size_of::<RECT>();
        let bytes = guest(rects, 0, count as usize * SIZE)?;
        for raw in bytes.chunks_exact(SIZE) {
            // RECT contains only four i32 fields and all bit patterns are valid.
            let r = unsafe { raw.as_ptr().cast::<RECT>().read_unaligned() };
            if let Some(area) = clip.and_then(|c| c.intersect(&r)) {
                fill(area);
            }
        }
    }
    Ok(())
}

pub fn raster(
    states: &HashMap<u32, u32>,
    vp: D3DVIEWPORT9,
    scissor: Option<RECT>,
    depth_bound: bool,
) -> Result<gpu::Raster, String> {
    let get = |k, default| states.get(&k).copied().unwrap_or(default);
    if get(7, depth_bound as u32) != 0 {
        return Err(
            "depth testing is unsupported on the color-only native draw path (D3DRS_ZENABLE)"
                .into(),
        );
    }
    // Fail before encoding any active state this renderer cannot reproduce.
    for (id, default, name) in [
        (8, 3, "FILLMODE"),
        (9, 2, "SHADEMODE"),
        (15, 0, "ALPHATESTENABLE"),
        (26, 0, "DITHERENABLE"),
        (28, 0, "FOGENABLE"),
        (52, 0, "STENCILENABLE"),
        (136, 1, "CLIPPING"),
        (152, 0, "CLIPPLANEENABLE"),
        (194, 0, "SRGBWRITEENABLE"),
    ] {
        if get(id, default) != default {
            return Err(format!("unsupported D3DRS_{name}={}", get(id, default)));
        }
    }
    if (128..=135).chain(198..=205).any(|i| get(i, 0) != 0) {
        return Err("texture coordinate wrapping render state".into());
    }
    let scissor = if get(174, 0) != 0 {
        let r = scissor.ok_or("scissor unavailable")?;
        if r.left < 0 || r.top < 0 || r.right < 0 || r.bottom < 0 {
            return Err("negative scissor".into());
        }
        Some([r.left as u32, r.top as u32, r.right as u32, r.bottom as u32])
    } else {
        None
    };
    let blend = if get(27, 0) != 0 {
        let rgb = [get(19, 2), get(20, 1), get(171, 1)];
        let alpha = if get(206, 0) != 0 {
            [get(207, 2), get(208, 1), get(209, 1)]
        } else {
            rgb
        };
        Some(gpu::Blend { rgb, alpha })
    } else {
        None
    };
    Ok(gpu::Raster {
        viewport: [vp.x, vp.y, vp.width, vp.height],
        depth_range: [vp.min_z, vp.max_z],
        scissor,
        cull: get(22, 3),
        write_mask: get(168, 15).try_into().map_err(|_| "color write mask")?,
        blend,
    })
}

pub fn sampler(
    states: &HashMap<(u32, u32), u32>,
    slot: u32,
    d3d8: bool,
) -> Result<gpu::Sampler, String> {
    let get = |id, default| states.get(&(slot, id)).copied().unwrap_or(default);
    // D3D8 keeps these fields in D3DTEXTURESTAGESTATETYPE. D3D9 split
    // them into D3DSAMPLERSTATETYPE and added sRGB decoding.
    let (u, v, mag, min, mip, bias, max) = if d3d8 {
        (13, 14, 16, 17, 18, 19, 20)
    } else {
        (1, 2, 5, 6, 7, 8, 9)
    };
    if f32::from_bits(get(bias, 0)) != 0.0 || get(max, 0) != 0 {
        return Err(format!("s{slot} uses LOD bias or MAXMIPLEVEL"));
    }
    Ok(gpu::Sampler {
        address: [get(u, 1), get(v, 1)],
        min: get(min, 1),
        mag: get(mag, 1),
        mip: get(mip, 0),
        srgb: !d3d8 && get(11, 0) != 0,
    })
}

pub fn check_legacy_coords(
    tss: &HashMap<(u32, u32), u32>,
    shader: &sm::Translation,
) -> Result<(), String> {
    if shader.version.major == 1 {
        for input in &shader.inputs {
            if let sm::Register::Coord(n) | sm::Register::Texture(n) = input.register {
                let n = u32::from(n);
                if tss.get(&(n, 11)).is_some_and(|&x| x != n)
                    || tss.get(&(n, 24)).is_some_and(|&x| x != 0)
                {
                    return Err(format!(
                        "unsupported texture coordinate remap or transform on stage {n}"
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_clips_unaligned_rectangles_and_rejects_bad_lists_before_writes() {
        let mut pixels = [0u8; 4 * 4 * 4];
        let vp = D3DVIEWPORT9 {
            x: 1,
            y: 1,
            ..full_viewport(3, 3)
        };
        let scissor = Some(RECT::new(0, 0, 3, 3));
        let clear = |dst: &mut [u8], count, ptr| {
            clear_color(
                gpu::Target {
                    width: 4,
                    height: 4,
                    format: super::super::D3DFMT_X8R8G8B8,
                    pixels: dst,
                },
                vp,
                scissor,
                count,
                ptr,
                0x0012_3456,
            )
        };
        let mut list = vec![0];
        for v in [-1i32, -1, 2, 2, 2, 2, 4, 4] {
            list.extend(v.to_le_bytes());
        }
        let unaligned = list[1..].as_ptr().cast();
        assert!(clear(&mut pixels, 0, unaligned).is_err());
        assert!(clear(&mut pixels, 1, std::ptr::null()).is_err());
        assert!(clear(&mut pixels, 2, usize::MAX as *const c_void).is_err());
        assert!(clear(&mut pixels, u32::MAX, unaligned).is_err());
        assert!(clear(&mut pixels[..63], 2, unaligned).is_err());
        assert_eq!(pixels, [0; 64]);
        clear(&mut pixels, 2, unaligned).unwrap();
        for (i, p) in pixels.chunks_exact(4).enumerate() {
            assert_eq!(
                p,
                if matches!(i, 5 | 10) {
                    [0x56, 0x34, 0x12, 255]
                } else {
                    [0; 4]
                }
            );
        }
        clear(&mut pixels, 0, std::ptr::null()).unwrap();
        for (i, p) in pixels.chunks_exact(4).enumerate() {
            assert_eq!(
                p,
                if matches!(i, 5 | 6 | 9 | 10) {
                    [0x56, 0x34, 0x12, 255]
                } else {
                    [0; 4]
                }
            );
        }
    }

    #[test]
    fn original_function_round_trip_includes_embedded_end_and_unaligned_size() {
        let mut input = vec![9];
        for w in [
            0xffff0101u32,
            0x0001fffe,
            0xffff,
            81,
            0xa00f0000,
            0xffff,
            0,
            0,
            0,
            1,
            0x800f0000,
            0xa0e40000,
            0xffff,
        ] {
            input.extend(w.to_le_bytes());
        }
        let f = Function::read(
            input[1..].as_ptr().cast(),
            ShaderStage::Fragment,
            false,
            true,
        )
        .unwrap();
        assert!(f.shader.is_none());
        assert_eq!(f.bytes, input[1..]);
        let mut size_bytes = [0u8; 5];
        let size = size_bytes[1..].as_mut_ptr().cast::<u32>();
        let mut out = vec![0x77; input.len()];
        unsafe {
            assert_eq!(
                get_function(&f.bytes, out[1..].as_mut_ptr().cast(), size),
                D3DERR_MOREDATA
            );
            assert_eq!(size.read_unaligned() as usize, f.bytes.len());
            assert!(out.iter().all(|&b| b == 0x77));
            assert_eq!(
                get_function(&f.bytes, out[1..].as_mut_ptr().cast(), size),
                D3D_OK
            );
        }
        assert_eq!(out[1..], input[1..]);
        assert!(Function::read(std::ptr::null(), ShaderStage::Vertex, true, false).is_err());
    }
}
