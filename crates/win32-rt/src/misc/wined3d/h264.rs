//! DXVA supplies picture parameters instead of SPS/PPS NAL units. Convert
//! the progressive, 8-bit 4:2:0 subset into an AVC configuration for the
//! runtime's existing VideoToolbox decoder. Field mapping follows Wine 12
//! dlls/wined3d/decoder.c (Elizabeth Figura, LGPL-2.1-or-later) and
//! include/dxva.h (Michael Müller). DXVA structs use one-byte packing.
pub(super) const PARAMS: usize = 1040;
pub(super) const MATRIX: usize = 224;
pub(super) const CONTROL: usize = 4096;
const SHORT: usize = 10;
const LONG: usize = 864;

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    count: u8,
}
impl Bits {
    fn bit(&mut self, b: bool) {
        if self.count == 0 {
            self.bytes.push(0);
        }
        if b {
            *self.bytes.last_mut().unwrap() |= 0x80 >> self.count;
        }
        self.count = (self.count + 1) & 7;
    }
    fn field(&mut self, n: u32, v: u32) {
        for shift in (0..n).rev() {
            self.bit((v >> shift) & 1 != 0);
        }
    }
    fn ue(&mut self, v: u32) {
        let code = v + 1;
        let n = 31 - code.leading_zeros();
        self.field(n, 0);
        self.field(n + 1, code);
    }
    fn se(&mut self, v: i32) {
        self.ue(v.unsigned_abs() * 2 - u32::from(v > 0));
    }
    fn finish(mut self, header: u8) -> Vec<u8> {
        self.bit(true);
        let mut nal = vec![header];
        let mut zeroes = 0;
        for b in self.bytes {
            if zeroes == 2 && b <= 3 {
                nal.push(3);
                zeroes = 0;
            }
            nal.push(b);
            zeroes = if b == 0 { zeroes + 1 } else { 0 };
        }
        nal
    }
}

fn slice_pps_id(nal: &[u8]) -> Option<u32> {
    if !matches!(nal.first()? & 0x9f, 1 | 5) {
        return None;
    }
    let mut rbsp = Vec::with_capacity(20);
    let mut zeroes = 0;
    for b in nal[1..].iter().take(24).copied() {
        if zeroes == 2 && b == 3 {
            zeroes = 0;
            continue;
        }
        rbsp.push(b);
        zeroes = if b == 0 { zeroes + 1 } else { 0 };
    }
    let mut bits = rbsp
        .iter()
        .flat_map(|x| (0..8).rev().map(move |s| (x >> s) & 1));
    let mut ue = || {
        let mut n = 0;
        while bits.next()? == 0 {
            n += 1;
            if n > 20 {
                return None;
            }
        }
        let mut code = 1u32;
        for _ in 0..n {
            code = (code << 1) | u32::from(bits.next()?);
        }
        Some(code - 1)
    };
    ue()?; // first_mb_in_slice
    if ue()? > 9 {
        return None;
    } // slice_type
    ue().filter(|v| *v < 256)
}

/// Convert the exact slices, dropping Annex B prefixes and trailing padding.
pub(super) fn access_unit(stream: &[u8], control: &[u8], long: bool) -> Option<(u32, Vec<u8>)> {
    let stride = if long { LONG } else { SHORT };
    if control.is_empty() || control.len() > CONTROL || control.len() % stride != 0 {
        return None;
    }
    let mut dest = Vec::new();
    let mut id = None;
    let mut end = 0usize;
    for slice in control.chunks_exact(stride) {
        let start = u32::from_le_bytes(slice[..4].try_into().ok()?) as usize;
        let len = u32::from_le_bytes(slice[4..8].try_into().ok()?) as usize;
        if start < end || slice[8..10] != [0, 0] {
            return None;
        }
        end = start.checked_add(len)?;
        let bytes = stream.get(start..end)?;
        let mut nal = bytes
            .strip_prefix(&[0, 0, 0, 1])
            .or_else(|| bytes.strip_prefix(&[0, 0, 1]))
            .unwrap_or(bytes);
        while nal.last() == Some(&0) {
            nal = &nal[..nal.len() - 1];
        }
        let idx = slice_pps_id(nal)?;
        if id.replace(idx).is_some_and(|old| old != idx) {
            return None;
        }
        dest.extend_from_slice(&u32::try_from(nal.len()).ok()?.to_be_bytes());
        dest.extend_from_slice(nal);
    }
    Some((id?, dest))
}

fn level(frame: u32, refs: u8) -> Option<u32> {
    let dpb = frame.checked_mul(u32::from(refs.max(1)))?;
    // H.264 Annex A MaxFS and MaxDpbMbs.
    [
        (10, 99, 396),
        (11, 396, 900),
        (12, 396, 2376),
        (21, 792, 4752),
        (22, 1620, 8100),
        (31, 3600, 18000),
        (32, 5120, 20480),
        (40, 8192, 32768),
        (42, 8704, 34816),
        (50, 22080, 110400),
        (51, 36864, 184320),
        (60, 139264, 696320),
    ]
    .into_iter()
    .find(|&(_, fs, n)| frame <= fs && dpb <= n)
    .map(|(id, _, _)| id)
}

pub(super) fn parameters(
    p: &[u8],
    matrix: &[u8],
    id: u32,
    width: u32,
    height: u32,
) -> Option<(Vec<u8>, Vec<u8>)> {
    if p.len() != PARAMS
        || matrix.len() != MATRIX
        || id > 255
        || width == 0
        || height == 0
        || (width | height) & 1 != 0
    {
        return None;
    }
    let w = u32::from(u16::from_le_bytes([p[0], p[1]])) + 1;
    let h = u32::from(u16::from_le_bytes([p[2], p[3]])) + 1;
    let flags = u16::from_le_bytes([p[6], p[7]]);
    // Progressive 8-bit 4:2:0 only. No FMO, split pictures or separate planes.
    if w != width.div_ceil(16)
        || h != height.div_ceil(16)
        || flags & 0x1037 != 0x1010
        || p[5] > 16
        || p[8] != 0
        || p[9] != 0
        || p[171] != 0
        || p[173] > 31
        || p[174] > 31
        || p[216] > 12
        || !matches!(p[217], 0 | 2)
        || p[218] > 12
        || p[223] != 0
        || flags & 0x600 == 0x600
    {
        return None;
    }
    let mut s = Bits::default();
    s.field(8, 100); // High profile
    s.field(8, 0);
    s.field(8, level(w.checked_mul(h)?, p[5])?);
    s.ue(0); // SPS id
    s.ue(1); // chroma_format_idc
    s.ue(0);
    s.ue(0);
    s.bit(false); // qpprime_y_zero_transform_bypass
    s.bit(false); // scaling matrices supplied through the PPS
    s.ue(p[216] as u32);
    s.ue(p[217] as u32);
    if p[217] == 0 {
        s.ue(p[218] as u32);
    }
    s.ue(p[5] as u32);
    s.bit(true);
    s.ue(w - 1);
    s.ue(h - 1);
    s.bit(true);
    s.bit(p[220] != 0);
    let crop = (w * 16 != width) || (h * 16 != height);
    s.bit(crop);
    if crop {
        s.ue(0);
        s.ue((w * 16 - width) / 2);
        s.ue(0);
        s.ue((h * 16 - height) / 2);
    }
    s.bit(false); // no VUI in DXVA

    let mut t = Bits::default();
    t.ue(id);
    t.ue(0);
    t.bit(p[221] != 0);
    t.bit(p[222] != 0);
    t.ue(0);
    t.ue(p[173] as u32);
    t.ue(p[174] as u32);
    t.bit(flags & 0x100 != 0);
    t.field(2, u32::from(flags >> 9) & 3);
    t.se(p[172] as i8 as i32);
    t.se(p[168] as i8 as i32);
    t.se(p[169] as i8 as i32);
    t.bit(p[225] != 0);
    t.bit(flags & 0x80 != 0);
    t.bit(p[226] != 0);
    let large = flags & 0x2000 != 0;
    t.bit(large);
    let tables = &matrix[..if large { MATRIX } else { 96 }];
    let custom = tables.iter().any(|&b| b != 16);
    t.bit(custom);
    if custom {
        if tables.contains(&0) {
            return None;
        }
        for list in tables[..96]
            .chunks_exact(16)
            .chain(tables[96..].chunks_exact(64))
        {
            t.bit(true);
            let mut last = 8u8;
            for &v in list {
                t.se(v.wrapping_sub(last) as i8 as i32);
                last = v;
            }
        }
    }
    t.se(p[170] as i8 as i32);
    Some((s.finish(0x67), t.finish(0x68)))
}
