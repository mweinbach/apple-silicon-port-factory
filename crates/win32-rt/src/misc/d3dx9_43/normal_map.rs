//! D3DXComputeNormalMap for caller-owned, lockable IDirect3DTexture9 levels.
//! ABI and flags follow Wine 12.0-rc2 include/d3dx9tex.h. Its texture.c
//! implementation does not generate pixels. Microsoft Learn specifies a
//! 3x3 central difference with denominator 2. Microsoft's DirectXTex
//! ComputeNormalMap clarifies row averaging, mirror boundaries and the
//! optional alpha term. This implementation operates on D3D9 layouts.

use super::fill::{encode, TextureLevel as Level};
use super::image::{D3DERR_INVALIDCALL, D3DFMT_A8B8G8R8};
use super::requirements::{level_count, Channel, MAX_LOCKED_BYTES};
use super::surface_load::{
    check, encode_pairs, run, storage, Hr, Layout, Palette, Pixels, Transfer, MIRROR_U, MIRROR_V,
    NONE,
};
use super::volume_load::encode_box;
use crate::types::{E_OUTOFMEMORY, HRESULT};
use std::ffi::c_void;
use std::mem::size_of;

const RED: u32 = 1;
const BLUE: u32 = 2;
const GREEN: u32 = 4;
const ALPHA: u32 = 8;
const LUMINANCE: u32 = 16;
const INVERT: u32 = 0x8_0000;
const OCCLUSION: u32 = 0x10_0000;
type Colors = [[u8; 4]; 256];

#[derive(Clone, Copy)]
pub(in crate::misc) struct Kernel {
    api: &'static str,
    channel: u32,
    flags: u32,
    amplitude: f64,
}

fn neighborhood(i: usize, n: usize, mirror: bool) -> [usize; 3] {
    let previous = if i > 0 {
        i - 1
    } else if mirror {
        0
    } else {
        n - 1
    };
    let next = if i + 1 < n {
        i + 1
    } else if mirror {
        n - 1
    } else {
        0
    };
    [previous, i, next]
}

impl Kernel {
    fn new(flags: u32, channel: u32, amplitude: f32) -> Hr<Self> {
        Self::new_for("D3DXComputeNormalMap", flags, channel, amplitude)
    }

    pub(in crate::misc) fn new_for(
        api: &'static str,
        flags: u32,
        channel: u32,
        amplitude: f32,
    ) -> Hr<Self> {
        if !amplitude.is_finite() {
            crate::report_boundary_nan(
                api,
                &amplitude as *const f32 as usize,
                4,
                "non-finite amplitude",
            );
            return Err(D3DERR_INVALIDCALL);
        }
        if flags & !(MIRROR_U | MIRROR_V | INVERT | OCCLUSION) != 0
            || !matches!(channel, RED | GREEN | BLUE | ALPHA | LUMINANCE)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Self {
            api,
            channel,
            flags,
            amplitude: f64::from(amplitude),
        })
    }

    fn height(self, [r, g, b, a]: [f32; 4]) -> Hr<f32> {
        let value = match self.channel {
            RED => r,
            GREEN => g,
            BLUE => b,
            ALPHA => a,
            _ => 0.2125 * r + 0.7154 * g + 0.0721 * b,
        };
        if !value.is_finite() {
            crate::report_boundary_nan(
                self.api,
                &value as *const f32 as usize,
                4,
                "non-finite source height",
            );
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(value)
    }

    fn normal(self, rows: &[Vec<f32>; 3], columns: [usize; 3], biased: bool) -> [f32; 4] {
        let [left, x, right] = columns;
        // Average three centered differences. Use a wider intermediate
        // for high dynamic range source heights and finite amplitudes.
        let horizontal = rows
            .iter()
            .map(|row| f64::from(row[left]) - f64::from(row[right]))
            .sum::<f64>();
        let vertical = columns
            .into_iter()
            .map(|i| f64::from(rows[0][i]) - f64::from(rows[2][i]))
            .sum::<f64>();
        let dx = horizontal * self.amplitude / 6.0;
        let dy = vertical * self.amplitude / 6.0;
        let sign = if self.flags & INVERT == 0 { 1.0 } else { -1.0 };
        let scale = sign / (1.0 + dx * dx + dy * dy).sqrt();
        let [r, g, b] = [dx, dy, 1.0].map(|component| {
            let signed = component * scale;
            if biased {
                (0.5 + 0.5 * signed) as f32
            } else {
                signed as f32
            }
        });
        let alpha = if self.flags & OCCLUSION != 0 {
            // Only higher neighbors obscure the center. The center itself
            // contributes exactly zero to this sum over the 3x3 window.
            let center = f64::from(rows[1][x]);
            let mut rise = 0.0;
            for row in rows {
                for i in columns {
                    rise += (f64::from(row[i]) - center).max(0.0);
                }
            }
            let slope = (rise * self.amplitude / 8.0).max(0.0);
            (1.0 - slope / slope.hypot(1.0)) as f32
        } else {
            1.0
        };
        [r, g, b, alpha]
    }

    pub(in crate::misc) fn render_rows(
        self,
        width: usize,
        height: usize,
        biased: bool,
        mut sample: impl FnMut(usize, usize) -> [f32; 4],
        mut write: impl FnMut(usize, usize, [f32; 4]),
    ) -> Hr<()> {
        if width == 0 || height == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        if width > MAX_LOCKED_BYTES / size_of::<[f32; 3]>() {
            return Err(E_OUTOFMEMORY);
        }
        let mut rows: [Vec<f32>; 3] = std::array::from_fn(|_| Vec::new());
        let mut read = |row: &mut Vec<f32>, y: usize| -> Hr<()> {
            row.clear();
            row.try_reserve_exact(width).map_err(|_| E_OUTOFMEMORY)?;
            for x in 0..width {
                row.push(self.height(sample(x, y))?);
            }
            Ok(())
        };
        let mirror_y = self.flags & MIRROR_V != 0;
        for (row, y) in rows.iter_mut().zip(neighborhood(0, height, mirror_y)) {
            read(row, y)?;
        }
        for y in 0..height {
            if y != 0 {
                rows.rotate_left(1);
                read(&mut rows[2], neighborhood(y, height, mirror_y)[2])?;
            }
            for x in 0..width {
                let columns = neighborhood(x, width, self.flags & MIRROR_U != 0);
                write(x, y, self.normal(&rows, columns, biased));
            }
        }
        Ok(())
    }

    fn render(self, input: &Pixels, colors: Colors, output: Layout) -> Hr<Vec<u8>> {
        let rect = input.rect;
        let [width, height] = [rect.width, rect.height];
        let rgba = Layout::get(D3DFMT_A8B8G8R8)?.format;
        let format = if output.block_w > 1 {
            rgba
        } else {
            output.format
        };
        // Unsigned RGB stores a biased normal. Floating-point and signed
        // bump-map channels can represent the signed components directly.
        let biased = !matches!(format.rgb, Channel::Float | Channel::Snorm);
        let transfer = Transfer::new(input, rgba, colors, NONE, 0)?;
        let size = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(format.bytes))
            .filter(|&n| n <= MAX_LOCKED_BYTES)
            .ok_or(E_OUTOFMEMORY)?;
        let mut pixels = storage(size)?;
        self.render_rows(
            width,
            height,
            biased,
            |x, y| transfer.sample(x, y),
            |x, y, value| {
                let offset = (y * width + x) * format.bytes;
                let encoded = encode(format, value);
                pixels[offset..offset + format.bytes].copy_from_slice(&encoded[..format.bytes]);
            },
        )?;
        match output.block_w {
            1 => Ok(pixels),
            2 => encode_pairs(output, rect, [width, height], &pixels, None),
            4 => encode_box(output, rect, [width, height], &pixels, None),
            _ => Err(D3DERR_INVALIDCALL),
        }
    }
}

impl Level {
    fn matches(self, base: Self, level: u32) -> bool {
        self.layout.format.code == base.layout.format.code
            && self.dimensions == base.dimensions.map(|n| (n >> level).max(1))
    }
}

pub(super) unsafe fn compute(
    dst: *mut c_void,
    src: *mut c_void,
    palette: Palette,
    flags: u32,
    channel: u32,
    amplitude: f32,
) -> HRESULT {
    run(|| {
        let kernel = Kernel::new(flags, channel, amplitude)?;
        if src.is_null() || dst.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let levels = level_count(src)?;
        if levels != level_count(dst)? {
            log::warn!("D3DXComputeNormalMap requires matching source and destination mip counts");
            return Err(D3DERR_INVALIDCALL);
        }
        let input = Level::describe(src, 0)?;
        let output = Level::describe(dst, 0)?;
        let max = input.dimensions[0].max(input.dimensions[1]);
        if input.dimensions != output.dimensions || levels > u32::BITS - max.leading_zeros() {
            return Err(D3DERR_INVALIDCALL);
        }
        if matches!(output.layout.format.rgb, Channel::Index | Channel::Hilo) {
            log::warn!(
                "D3DXComputeNormalMap cannot encode output format {:#x}",
                output.layout.format.code
            );
            return Err(D3DERR_INVALIDCALL);
        }
        let colors = if input.layout.format.rgb == Channel::Index {
            check(palette, size_of::<Colors>(), false)?;
            palette.cast::<Colors>().read_unaligned()
        } else {
            [[0; 4]; 256]
        };
        for level in 0..levels {
            let (source, target) = if level == 0 {
                (input, output)
            } else {
                let next = Level::describe(src, level)?;
                let dest = Level::describe(dst, level)?;
                if !next.matches(input, level) || !dest.matches(output, level) {
                    return Err(D3DERR_INVALIDCALL);
                }
                (next, dest)
            };
            // Release the source lock before computing or taking the
            // destination lock. This also supports in-place conversion.
            let pixels = source.map(src, level, true, |p, span, rect| {
                Pixels::read(source.layout, rect, p, span)
            })?;
            let bytes = kernel.render(&pixels, colors, target.layout)?;
            target.map(dst, level, false, |p, span, _| span.write(p, &bytes))?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::super::filter::tests::fixture as surface_fixture;
    use super::super::image::{D3DFMT_A32B32G32R32F, D3DFMT_DXT5, D3DFMT_P8, D3DFMT_R32F};
    use super::super::requirements::Kind;
    use super::*;
    use crate::misc::d3d9::{D3DLOCKED_RECT, D3DSURFACE_DESC};
    use crate::types::{E_FAIL, S_OK};
    use std::ptr::{addr_of_mut, null};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Mock {
        table: *const usize,
        width: u32,
        levels: u32,
        format: u32,
        pitch: i32,
        fail: usize,
        reads: u32,
        writes: u32,
        unlocks: u32,
        data: [[u8; 256]; 3],
    }

    unsafe extern "win64" fn method<const SLOT: usize>(
        this: u64,
        level: u64,
        a: u64,
        b: u64,
        flags: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let ptr = this as *mut Mock;
        let mut m = ptr.read_unaligned();
        let failed = E_FAIL as u32 as u64;
        if SLOT == 13 {
            return m.levels as u64;
        }
        if level >= m.levels as u64 || level >= 3 || (m.fail == SLOT && SLOT != 20) {
            return failed;
        }
        match SLOT {
            17 => {
                let n = (m.width >> level).max(1);
                (a as *mut D3DSURFACE_DESC).write_unaligned(D3DSURFACE_DESC {
                    width: n,
                    height: n,
                    format: m.format,
                    ..D3DSURFACE_DESC::default()
                });
            }
            19 => {
                if b != 0 || m.reads + m.writes != m.unlocks {
                    return failed;
                }
                match flags {
                    0 => m.writes += 1,
                    0x10 => m.reads += 1,
                    _ => return failed,
                }
                let bits = addr_of_mut!((*ptr).data)
                    .cast::<u8>()
                    .add(level as usize * 256 + 1);
                (a as *mut D3DLOCKED_RECT).write_unaligned(D3DLOCKED_RECT {
                    bits: bits.cast(),
                    pitch: m.pitch,
                });
            }
            20 => m.unlocks += 1,
            _ => return failed,
        }
        ptr.write_unaligned(m);
        if SLOT == m.fail {
            failed
        } else {
            0
        }
    }

    impl Mock {
        fn new(width: u32, levels: u32, format: u32) -> Self {
            static TABLE: std::sync::OnceLock<[usize; 21]> = std::sync::OnceLock::new();
            let table = TABLE.get_or_init(|| {
                let mut slots = [0; 21];
                slots[13] = method::<13> as *const () as usize;
                slots[17] = method::<17> as *const () as usize;
                slots[19] = method::<19> as *const () as usize;
                slots[20] = method::<20> as *const () as usize;
                crate::com::register_vtable(slots)
            });
            let pitch = Layout::get(format).unwrap().row(width as usize) + 3;
            assert!(width as usize * pitch + 1 <= 256);
            Self {
                table: table.as_ptr(),
                width,
                levels,
                format,
                pitch: pitch as i32,
                fail: 0,
                reads: 0,
                writes: 0,
                unlocks: 0,
                data: [[0xcd; 256]; 3],
            }
        }

        fn ptr(&mut self) -> *mut c_void {
            (self as *mut Self).cast()
        }

        fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
            let offset = 1 + y * self.pitch as usize + x * 4;
            self.data[0][offset..offset + 4].try_into().unwrap()
        }

        fn gradient() -> Self {
            let mut src = Self::new(3, 2, D3DFMT_A8B8G8R8);
            for y in 0..3 {
                for x in 0..3 {
                    let at = 1 + y * src.pitch as usize + x * 4;
                    let r = [0, 127, 255][x];
                    let g = [0, 127, 255][y];
                    src.data[0][at..at + 4].copy_from_slice(&[r, g, 255 - r, 255 - g]);
                }
            }
            src
        }
    }

    #[test]
    fn channel_masks_normalize_gradients_across_pitched_mips_and_invert_xyz() {
        unsafe {
            let mut src = Mock::gradient();
            for (flags, channel, expected) in [
                (0, RED, [37, 128, 218, 255]),
                (0, GREEN, [128, 37, 218, 255]),
                (0, BLUE, [218, 128, 218, 255]),
                (0, ALPHA, [128, 218, 218, 255]),
                (INVERT, RED, [218, 128, 37, 255]),
            ] {
                let mut dst = Mock::new(3, 2, D3DFMT_A8B8G8R8);
                assert_eq!(
                    compute(dst.ptr(), src.ptr(), null(), flags, channel, 2.),
                    S_OK
                );
                assert_eq!(dst.pixel(1, 1), expected);
                assert_eq!(
                    &dst.data[1][1..5],
                    &[128, 128, if flags == 0 { 255 } else { 0 }, 255]
                );
                assert_eq!(&dst.data[0][13..16], &[0xcd; 3]);
                assert_eq!((dst.reads, dst.writes, dst.unlocks), (0, 2, 2));
                assert_eq!(src.reads, src.unlocks);
            }
            let kernel = Kernel::new(0, LUMINANCE, 1.).unwrap();
            assert_eq!(kernel.height([1., 0., 0., 0.]).unwrap(), 0.2125);
            assert_eq!(kernel.height([0., 1., 0., 0.]).unwrap(), 0.7154);
            assert_eq!(kernel.height([0., 0., 1., 0.]).unwrap(), 0.0721);
        }
    }

    #[test]
    fn mirror_boundaries_and_in_place_maps_use_the_original_heights() {
        unsafe {
            for (channel, flag, index) in [(RED, MIRROR_U, 0), (GREEN, MIRROR_V, 1)] {
                for mirror in [0, flag] {
                    let mut texture = Mock::gradient();
                    let p = texture.ptr();
                    assert_eq!(compute(p, p, null(), mirror, channel, 2.), S_OK);
                    let edge = texture.pixel(0, 0)[index];
                    assert_eq!(edge, if mirror == 0 { 185 } else { 71 });
                    assert_eq!(texture.pixel(1, 1)[index], 37);
                    assert_eq!((texture.reads, texture.writes, texture.unlocks), (2, 2, 4));
                }
            }
        }
    }

    #[test]
    fn palette_height_and_local_occlusion_are_encoded_including_compressed_output() {
        unsafe {
            let mut src = Mock::new(3, 1, D3DFMT_P8);
            let mut palette = [[0u8; 4]; 256];
            palette[1] = [255; 4];
            src.data[0].fill(1);
            src.data[0][2 + src.pitch as usize] = 0;
            let mut dst = Mock::new(3, 1, D3DFMT_A8B8G8R8);
            assert_eq!(
                compute(dst.ptr(), src.ptr(), null(), OCCLUSION, RED, 1.),
                D3DERR_INVALIDCALL
            );
            assert_eq!(src.reads, 0);
            assert_eq!(
                compute(dst.ptr(), src.ptr(), palette.as_ptr(), OCCLUSION, RED, 1.),
                S_OK
            );
            assert_eq!(dst.pixel(1, 1), [128, 128, 255, 75]);
            assert_eq!(dst.pixel(0, 0)[3], 255);
            let mut dxt = Mock::new(3, 1, D3DFMT_DXT5);
            assert_eq!(
                compute(dxt.ptr(), src.ptr(), palette.as_ptr(), OCCLUSION, RED, 1.),
                S_OK
            );
            let color = super::super::dxt::dxt_pixel(D3DFMT_DXT5, &dxt.data[0][1..17], 5);
            assert!((color[3] - 75. / 255.).abs() < 0.01);
            assert_eq!(dxt.data[0][17], 0xcd);
        }
    }

    #[test]
    fn floating_components_preserve_signed_unit_vectors_and_reject_nonfinite_heights() {
        unsafe {
            let mut src = Mock::gradient();
            let mut dst = Mock::new(3, 2, D3DFMT_A32B32G32R32F);
            assert_eq!(compute(dst.ptr(), src.ptr(), null(), 0, RED, 2.), S_OK);
            let offset = 1 + dst.pitch as usize + 16;
            let v = dst.data[0]
                .as_ptr()
                .add(offset)
                .cast::<[f32; 4]>()
                .read_unaligned();
            let h = std::f32::consts::FRAC_1_SQRT_2;
            assert_eq!(v, [-h, 0., h, 1.]);
            let mut invalid = Mock::new(3, 2, D3DFMT_R32F);
            invalid.data[0][1..5].copy_from_slice(&f32::NAN.to_le_bytes());
            let saved = dst.data;
            assert_eq!(
                compute(dst.ptr(), invalid.ptr(), null(), 0, RED, 2.),
                D3DERR_INVALIDCALL
            );
            assert_eq!((invalid.reads, invalid.unlocks), (1, 1));
            assert_eq!(dst.data, saved);
        }
    }

    #[test]
    fn surface_levels_use_matching_descriptors_and_release_even_on_lock_failure() {
        unsafe {
            let (mut src, mut mips) = surface_fixture(Kind::Texture, 4);
            let mut dst = Mock::new(4, 3, D3DFMT_A8B8G8R8);
            let p = addr_of_mut!(src).cast::<c_void>();
            assert_eq!(compute(dst.ptr(), p, null(), 0, ALPHA, 1.), S_OK);
            for mip in &mips[..3] {
                assert_eq!(
                    (mip.refs, mip.releases, mip.reads, mip.unlocks),
                    (0, 1, 1, 1)
                );
            }
            assert_eq!(dst.pixel(2, 3), [128, 128, 255, 255]);
            mips[0].fail = 13;
            assert_eq!(compute(dst.ptr(), p, null(), 0, ALPHA, 1.), E_FAIL);
            assert_eq!((mips[0].refs, mips[0].releases), (0, 2));
        }
    }

    #[test]
    fn invalid_options_shapes_and_failed_callbacks_never_leave_a_lock() {
        unsafe {
            let mut src = Mock::gradient();
            let mut dst = Mock::new(3, 2, D3DFMT_A8B8G8R8);
            for (flags, channel, amplitude) in [
                (0, 0, 1.),
                (0, 3, 1.),
                (1, RED, 1.),
                (0, RED, f32::INFINITY),
            ] {
                assert_eq!(
                    compute(dst.ptr(), src.ptr(), null(), flags, channel, amplitude),
                    D3DERR_INVALIDCALL
                );
            }
            for (width, levels, format) in [(3, 3, 21), (4, 2, 21), (3, 2, 41), (3, 2, 117)] {
                let mut bad = Mock::new(width, levels, format);
                assert_eq!(
                    compute(bad.ptr(), src.ptr(), null(), 0, RED, 1.),
                    D3DERR_INVALIDCALL
                );
                assert_eq!(bad.writes, 0);
            }
            assert_eq!(src.reads, 0);
            let saved = dst.data;
            for failed in [17, 19, 20] {
                src.fail = failed;
                assert_eq!(compute(dst.ptr(), src.ptr(), null(), 0, RED, 1.), E_FAIL);
                assert_eq!(src.reads, src.unlocks);
                assert_eq!(dst.writes, 0);
            }
            src.fail = 0;
            dst.pitch = 11;
            assert_eq!(
                compute(dst.ptr(), src.ptr(), null(), 0, RED, 1.),
                D3DERR_INVALIDCALL
            );
            assert_eq!((dst.writes, dst.unlocks), (1, 1));
            assert_eq!(dst.data, saved);
            dst.pitch = 15;
            dst.fail = 20;
            assert_eq!(compute(dst.ptr(), src.ptr(), null(), 0, RED, 1.), E_FAIL);
            assert_eq!((dst.writes, dst.unlocks), (2, 2));
        }
    }
}
