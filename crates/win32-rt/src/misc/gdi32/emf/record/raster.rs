//! DIB, gradient and bitmap transfer records, based on Wine
//! dlls/gdi32/emfdc.c (see parent). Record-local offsets are bytes.
//! A palette can end on a WORD boundary. Pixel storage begins on a DWORD.

use super::*;

fn bounds(dc: &DcState, [x, y, w, h]: [i32; 4]) -> [i32; 4] {
    let a = dc.device_edge(POINT { x, y });
    let b = dc.device_edge(POINT {
        x: x.saturating_add(w),
        y: y.saturating_add(h),
    });
    [
        a.x.min(b.x),
        a.y.min(b.y),
        a.x.max(b.x).saturating_sub(1),
        a.y.max(b.y).saturating_sub(1),
    ]
}

fn payload(header: usize, info: &[u8], bits: &[u8]) -> Result<(Vec<u8>, [u32; 4]), u32> {
    let aligned = info.len().next_multiple_of(4);
    let n = aligned + bits.len();
    let mut data = Vec::new();
    if n > LIMIT - header || data.try_reserve_exact(n).is_err() {
        return Err(NO_MEMORY);
    }
    data.extend_from_slice(info);
    data.resize(aligned, 0);
    data.extend_from_slice(bits);
    Ok((
        data,
        [
            header as u32,
            info.len() as u32,
            (header + aligned) as u32,
            bits.len() as u32,
        ],
    ))
}

impl Recorder {
    pub(in crate::misc::gdi32) fn dib(
        &self,
        dc: &DcState,
        dest: [i32; 4],
        source: [i32; 4],
        scans: Option<(u32, u32)>,
        usage: u32,
        rop: u32,
        info: &[u8],
        bits: &[u8],
    ) -> bool {
        let Ok((data, offsets)) = payload(if scans.is_some() { 76 } else { 80 }, info, bits) else {
            fail(NO_MEMORY);
            return false;
        };
        let bounds = bounds(dc, dest);
        let mut fields = Vec::with_capacity(18);
        fields.extend(bounds.map(|v| v as u32));
        fields.extend([dest[0] as u32, dest[1] as u32]);
        fields.extend(source.map(|v| v as u32));
        fields.extend(offsets);
        fields.push(usage);
        if let Some((start, rows)) = scans {
            fields.extend([start, rows]);
            self.write(80, &fields, &data, bounds)
        } else {
            fields.extend([rop, dest[2] as u32, dest[3] as u32]);
            self.write(81, &fields, &data, bounds)
        }
    }

    pub(in crate::misc::gdi32) fn gradient(
        &self,
        dc: &DcState,
        vertices: &[u8],
        mesh: &[u8],
        primitives: u32,
        mode: u32,
    ) -> bool {
        if self.kind == 4 {
            fail(UNSUPPORTED);
            return false;
        }
        let n = vertices.len() / 16;
        let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let mut data = Vec::new();
        let total = vertices.len() + mesh.len();
        if total > LIMIT - 36 || data.try_reserve_exact(total).is_err() {
            fail(NO_MEMORY);
            return false;
        }
        data.extend_from_slice(vertices);
        data.extend_from_slice(mesh);
        for index in data[vertices.len()..].chunks_exact(4) {
            let i = u32::from_le_bytes(index.try_into().unwrap()) as usize;
            if i >= n {
                fail(err::ERROR_INVALID_PARAMETER);
                return false;
            }
            let point = dc.device_point(POINT {
                x: super::super::dword(&data, i * 16) as i32,
                y: super::super::dword(&data, i * 16 + 4) as i32,
            });
            bounds[0] = bounds[0].min(point.x);
            bounds[1] = bounds[1].min(point.y);
            bounds[2] = bounds[2].max(point.x.saturating_sub(1));
            bounds[3] = bounds[3].max(point.y.saturating_sub(1));
        }
        let [l, t, r, b] = bounds.map(|v| v as u32);
        self.write(
            118,
            &[l, t, r, b, n as u32, primitives, mode],
            &data,
            bounds,
        )
    }

    pub(in crate::misc::gdi32) fn pat_blt(&self, dc: &DcState, dest: [i32; 4], rop: u32) -> bool {
        let bounds = bounds(dc, dest);
        let mut fields = [0u32; 23];
        fields[..4].copy_from_slice(&bounds.map(|v| v as u32));
        fields[4..8].copy_from_slice(&dest.map(|v| v as u32));
        fields[8] = rop;
        fields[11] = 1.0f32.to_bits();
        fields[14] = 1.0f32.to_bits();
        self.write(76, &fields, &[], bounds)
    }
}

impl Recorder {
    /// Snapshot pixels at call time. A later change to the source bitmap
    /// must not appear in a print job or in replay after CloseEnhMetaFile.
    pub(in crate::misc::gdi32) unsafe fn bitmap(
        &self,
        dc: &DcState,
        objects: &HashMap<usize, Obj>,
        source: usize,
        kind: u32,
        dest: [i32; 4],
        src: [i32; 4],
        op: u32,
    ) -> BOOL {
        if self.kind == 4 {
            return fail(UNSUPPORTED) as BOOL;
        }
        let Some(Obj::Dc(src_dc)) = objects.get(&source) else {
            return fail(err::ERROR_INVALID_HANDLE) as BOOL;
        };
        let Some(Obj::Bitmap(bm)) = objects.get(&src_dc.bitmap) else {
            return fail(UNSUPPORTED) as BOOL;
        };
        if !bm.valid_pixels(false) {
            return fail(err::ERROR_INVALID_PARAMETER) as BOOL;
        }
        if dest[2] == 0 || dest[3] == 0 || src[2] == 0 || src[3] == 0 {
            return crate::types::TRUE;
        }
        // Flatten source page mapping into pixel coordinates. EMR_BITBLT
        // has no cxSrc/cySrc, so a source scale needs EMR_STRETCHBLT.
        let rop = if matches!(kind, 76 | 77) { op } else { 0 };
        let Some((sx, sy, sw, sh)) =
            src_dc.device_transfer_rop(src[0], src[1], src[2], src[3], rop)
        else {
            return FALSE;
        };
        if kind == 114
            && (sx < 0
                || sy < 0
                || sw < 0
                || sh < 0
                || sx as i64 + sw as i64 > bm.width as i64
                || sy as i64 + sh as i64 > bm.height as i64
                || op >> 24 != 0 && bm.bpp != 32)
        {
            return fail(err::ERROR_INVALID_PARAMETER) as BOOL;
        }

        let kind = if kind == 76 && (sw != dest[2] || sh != dest[3]) {
            77
        } else {
            kind
        };
        let size = if kind == 76 { 100 } else { 108 };
        let Some(n) = bm
            .width
            .checked_mul(bm.height)
            .and_then(|pixels| pixels.checked_mul(4))
        else {
            return fail(NO_MEMORY) as BOOL;
        };
        let mut data = Vec::new();
        if n > LIMIT - size - 40 || data.try_reserve_exact(40 + n).is_err() {
            return fail(NO_MEMORY) as BOOL;
        }
        for v in [
            40,
            bm.width as u32,
            bm.height as u32,
            0x200001,
            0,
            n as u32,
            0,
            0,
            0,
            0,
        ] {
            data.extend(v.to_le_bytes());
        }
        for y in (0..bm.height).rev() {
            for x in 0..bm.width {
                let Some([r, g, b, a]) = bm.get_rgba(x as i32, y as i32) else {
                    return FALSE;
                };
                data.extend([b, g, r, a]);
            }
        }
        let bounds = bounds(dc, dest);
        let mut fields = [0u32; 25];
        fields[..4].copy_from_slice(&bounds.map(|v| v as u32));
        fields[4..8].copy_from_slice(&dest.map(|v| v as u32));
        fields[8] = op;
        fields[9] = sx as u32;
        fields[10] = sy as u32;
        fields[11] = 1.0f32.to_bits();
        fields[14] = 1.0f32.to_bits();
        fields[17] = src_dc.bk_color;
        fields[19..23].copy_from_slice(&[size as u32, 40, size as u32 + 40, n as u32]);
        fields[23] = sw as u32;
        fields[24] = sh as u32;
        self.write(kind, &fields[..(size - 8) / 4], &data, bounds) as BOOL
    }
}
