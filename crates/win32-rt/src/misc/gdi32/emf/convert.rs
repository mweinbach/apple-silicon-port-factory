//! Win16 record serialization and EMF ⇄ WMF conversion. Adapted from
//! Wine 12.0-rc2 dlls/gdi32/{metafile,enhmetafile,metadc}.c and tests.
//! Copyright 1994 David W. Metcalfe, 1996 Niels de Carpentier, Albrecht
//! Kleine and Huw Davies, 1998 Douglas Ridgway, 1999 Huw D M Davies,
//! 1993, 1994, 1996 Alexandre Julliard, 2021 Jacek Caban for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
mod text;
use crate::misc::{gdi32 as gdi, gdiplus};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

const UNSUPPORTED: u32 = err::ERROR_NOT_SUPPORTED;
type ResultCode<T> = Result<T, u32>;

pub unsafe extern "win64" fn SetWinMetaFileBits(
    size: u32,
    src: *const u8,
    reference: usize,
    picture: *const u8,
) -> usize {
    if reference != 0 && !matches!(gdi::GetObjectType(reference), 3 | 10 | 12) {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    let picture = if picture.is_null() {
        [8, 0, 0]
    } else if guest::valid(picture as usize, 12, false) {
        picture.cast::<[i32; 3]>().read_unaligned()
    } else {
        return fail(err::ERROR_NOACCESS);
    };
    let n = size as usize;
    if !(24..=LIMIT).contains(&n) || n & 1 != 0 {
        return fail(BAD);
    }
    if !guest::valid(src as usize, n, false) {
        return fail(err::ERROR_NOACCESS);
    }
    let mut owned = Vec::new();
    if owned.try_reserve_exact(n).is_err() {
        return fail(NO_MEMORY);
    }
    owned.extend_from_slice(std::slice::from_raw_parts(src, n));
    let Some(len) = gdiplus::validated_wmf_len(&owned) else {
        return fail(BAD);
    };
    owned.truncate(len);
    let device = [
        gdi::GetDeviceCaps(reference, 8),
        gdi::GetDeviceCaps(reference, 10),
    ];
    let mm = [
        gdi::GetDeviceCaps(reference, 4),
        gdi::GetDeviceCaps(reference, 6),
    ];
    match gdiplus::win_metafile_to_emf(&owned, device, mm, picture) {
        Ok(data) => create_enhanced_metafile(data),
        Err(2) => fail(err::ERROR_INVALID_PARAMETER),
        Err(3) => fail(NO_MEMORY),
        Err(6) => fail(UNSUPPORTED),
        Err(_) => fail(BAD),
    }
}

struct Writer {
    bytes: Vec<u8>,
    max_record: u32,
    handles: HashMap<u32, u16>,
    font_pages: HashMap<u32, u32>,
    page: u32,
    saved_pages: Vec<u32>,
    free: BinaryHeap<Reverse<u16>>,
    total: u16,
    slots: u16,
}

fn signed(v: u32) -> ResultCode<u16> {
    i16::try_from(v as i32)
        .map(|i| i as u16)
        .map_err(|_| UNSUPPORTED)
}

fn word(v: u32) -> ResultCode<u16> {
    u16::try_from(v).map_err(|_| UNSUPPORTED)
}

impl Writer {
    fn new(slots: u16) -> Self {
        Self {
            bytes: vec![0; 18],
            max_record: 0,
            handles: HashMap::new(),
            font_pages: HashMap::new(),
            page: crate::kernel32::string::resolve_cp(0),
            saved_pages: Vec::new(),
            free: BinaryHeap::new(),
            total: 0,
            slots,
        }
    }

    fn emit(&mut self, op: u16, fields: &[u16], tail: &[u8]) -> ResultCode<()> {
        let n = 6 + fields.len() * 2 + tail.len().next_multiple_of(2);
        if n > LIMIT - self.bytes.len() {
            return Err(NO_MEMORY);
        }
        self.bytes.try_reserve(n).map_err(|_| NO_MEMORY)?;
        let words = (n / 2) as u32;
        self.max_record = self.max_record.max(words);
        self.bytes.extend_from_slice(&words.to_le_bytes());
        self.bytes.extend_from_slice(&op.to_le_bytes());
        for v in fields {
            self.bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.bytes.extend_from_slice(tail);
        if tail.len() & 1 != 0 {
            self.bytes.push(0);
        }
        Ok(())
    }

    fn comment(&mut self, bytes: &[u8]) -> ResultCode<()> {
        self.emit(
            0x0626,
            &[15, u16::try_from(bytes.len()).map_err(|_| UNSUPPORTED)?],
            bytes,
        )
    }

    // MS-WMF META_ESCAPE / META_ESCAPE_ENHANCED_METAFILE. All chunks
    // precede ordinary commands. The first checksum covers the raw WMF.
    fn embed(&mut self, bits: &[u8]) -> ResultCode<()> {
        const CHUNK: usize = 8192;
        let count = bits.len().div_ceil(CHUNK) as u32;
        let mut remaining = bits.len() as u32;
        for chunk in bits.chunks(CHUNK) {
            let size = chunk.len() as u32;
            remaining -= size;
            let mut comment = Vec::with_capacity(34 + chunk.len());
            comment.extend_from_slice(b"WMFC");
            comment.extend_from_slice(&1u32.to_le_bytes());
            comment.extend_from_slice(&0x10000u32.to_le_bytes());
            comment.extend_from_slice(&0u16.to_le_bytes());
            for field in [0, count, size, remaining, bits.len() as u32] {
                comment.extend_from_slice(&field.to_le_bytes());
            }
            comment.extend_from_slice(chunk);
            self.comment(&comment)?;
        }
        Ok(())
    }

    fn finish(mut self, embedded: bool) -> ResultCode<Vec<u8>> {
        self.emit(0, &[], &[])?;
        let words = (self.bytes.len() / 2) as u32;
        let h = &mut self.bytes[..18];
        h[..6].copy_from_slice(&[1, 0, 9, 0, 0, 3]);
        h[6..10].copy_from_slice(&words.to_le_bytes());
        h[10..12].copy_from_slice(&self.total.to_le_bytes());
        h[12..16].copy_from_slice(&self.max_record.to_le_bytes());
        if embedded {
            let sum = checksum(&self.bytes);
            self.bytes[40..42].copy_from_slice(&sum.wrapping_neg().to_le_bytes());
        }
        Ok(self.bytes)
    }

    fn reserve_id(&mut self, id: u32) -> ResultCode<()> {
        if id == 0
            || (id < 0x8000_0000 && id >= self.slots as u32)
            || self.handles.contains_key(&id)
        {
            return Err(BAD);
        }
        let slot = match self.free.pop() {
            Some(Reverse(i)) => i,
            None => {
                let n = self.total;
                self.total = self.total.checked_add(1).ok_or(UNSUPPORTED)?;
                n
            }
        };
        self.handles.insert(id, slot);
        Ok(())
    }
}

fn checksum(bytes: &[u8]) -> u16 {
    bytes.chunks_exact(2).fold(0u16, |sum, p| {
        sum.wrapping_add(u16::from_le_bytes([p[0], p[1]]))
    })
}

impl Writer {
    fn select(&mut self, id: u32) -> ResultCode<()> {
        // WMF does not encode a high-bit stock-object id. Materialize
        // stock pens and brushes on first use instead of losing the choice.
        if id >= 0x8000_0000 && !self.handles.contains_key(&id) {
            self.reserve_id(id)?;
            let index = id & 0x7fff_ffff;
            if let Some(b) = gdi::stock_brush(index) {
                self.emit(
                    0x02fc,
                    &[
                        word(b.style)?,
                        b.color as u16,
                        (b.color >> 16) as u16,
                        b.hatch as u16,
                    ],
                    &[],
                )?;
            } else if let Some(p) = gdi::stock_pen(index) {
                self.emit(
                    0x02fa,
                    &[
                        word(p.style as u32)?,
                        signed(p.width as u32)?,
                        0,
                        p.color as u16,
                        (p.color >> 16) as u16,
                    ],
                    &[],
                )?;
            } else if let Some(font) = gdi::stock_font(index) {
                self.font(id, &gdi::serialize_logfont(&font, true))?;
            } else {
                return Err(UNSUPPORTED);
            }
        }
        if let Some(page) = self.font_pages.get(&id) {
            self.page = *page;
        }
        self.emit(0x012d, &[*self.handles.get(&id).ok_or(BAD)?], &[])
    }

    fn command(&mut self, kind: u32, rec: &[u8]) -> ResultCode<()> {
        let field = |at: usize| rec.get(at..at + 4).map(|b| dword(b, 0)).ok_or(BAD);
        let f = |i: usize| field(8 + 4 * i);
        let coord = |at| signed(field(at)?);
        match kind {
            3 | 4 | 86 | 87 => {
                let n = word(field(24)?)?;
                if n < 2 {
                    return Err(BAD);
                }
                let op = if matches!(kind, 3 | 86) {
                    0x0324
                } else {
                    0x0325
                };
                if kind >= 86 {
                    return self.emit(op, &[n], rec.get(28..28 + 4 * n as usize).ok_or(BAD)?);
                }
                let mut points = Vec::with_capacity(1 + 2 * n as usize);
                points.push(n);
                for i in 0..2 * n as usize {
                    points.push(coord(28 + 4 * i)?);
                }
                self.emit(op, &points, &[])
            }
            9..=12 | 26 | 27 | 54 | 120 => {
                let op = match kind {
                    9 => 0x020c,
                    10 => 0x020b,
                    11 => 0x020e,
                    12 => 0x020d,
                    26 => 0x0220,
                    27 => 0x0214,
                    54 => 0x0213,
                    _ => 0x020a,
                };
                self.emit(op, &[signed(f(1)?)?, signed(f(0)?)?], &[])
            }
            15 => {
                let color = f(2)?;
                self.emit(
                    0x041f,
                    &[
                        color as u16,
                        (color >> 16) as u16,
                        signed(f(1)?)?,
                        signed(f(0)?)?,
                    ],
                    &[],
                )
            }
            16 | 24 | 25 => {
                let v = f(0)?;
                self.emit(
                    match kind {
                        16 => 0x0231,
                        24 => 0x0209,
                        _ => 0x0201,
                    },
                    &[v as u16, (v >> 16) as u16],
                    &[],
                )
            }
            17..=22 | 34 | 115 => {
                if kind == 34 {
                    let level = f(0)? as i32;
                    if level >= 0 {
                        return Err(BAD);
                    }
                    let n = self
                        .saved_pages
                        .len()
                        .checked_sub(level.unsigned_abs() as usize)
                        .ok_or(BAD)?;
                    self.page = self.saved_pages[n];
                    self.saved_pages.truncate(n);
                }
                let op = match kind {
                    17 => 0x0103,
                    18 => 0x0102,
                    19 => 0x0106,
                    20 => 0x0104,
                    21 => 0x0107,
                    22 => 0x012e,
                    34 => 0x0127,
                    _ => 0x0149,
                };
                self.emit(
                    op,
                    &[if kind == 34 {
                        signed(f(0)?)?
                    } else {
                        word(f(0)?)?
                    }],
                    &[],
                )
            }
            29..=32 | 42..=47 => {
                let (op, n) = match kind {
                    29 => (0x0415, 4),
                    30 => (0x0416, 4),
                    31 => (0x0412, 4),
                    32 => (0x0410, 4),
                    42 => (0x0418, 4),
                    43 => (0x041b, 4),
                    44 => (0x061c, 6),
                    45 => (0x0817, 8),
                    46 => (0x0830, 8),
                    _ => (0x081a, 8),
                };
                let mut params = [0u16; 8];
                for i in 0..n {
                    params[n - i - 1] = signed(f(i)?)?;
                }
                self.emit(op, &params[..n], &[])
            }
            33 => {
                self.saved_pages.try_reserve(1).map_err(|_| NO_MEMORY)?;
                self.saved_pages.push(self.page);
                self.emit(0x001e, &[], &[])
            }
            37 => self.select(f(0)?),
            38 | 39 => {
                self.reserve_id(f(0)?)?;
                let style = word(f(1)?)?;
                if kind == 38 {
                    let color = f(4)?;
                    self.emit(
                        0x02fa,
                        &[
                            style,
                            signed(f(2)?)?,
                            signed(f(3)?)?,
                            color as u16,
                            (color >> 16) as u16,
                        ],
                        &[],
                    )
                } else {
                    if style > 2 {
                        return Err(UNSUPPORTED);
                    }
                    let color = f(2)?;
                    self.emit(
                        0x02fc,
                        &[style, color as u16, (color >> 16) as u16, word(f(3)?)?],
                        &[],
                    )
                }
            }
            40 => {
                let id = f(0)?;
                if id >= 0x8000_0000 {
                    return Err(BAD);
                }
                let slot = self.handles.remove(&id).ok_or(BAD)?;
                self.font_pages.remove(&id);
                self.free.push(Reverse(slot));
                self.emit(0x01f0, &[slot], &[])
            }
            48 => {
                let id = f(0)?;
                if id == 0x8000_0000 | gdi::DEFAULT_PALETTE && !self.handles.contains_key(&id) {
                    self.reserve_id(id)?;
                    let mut data = Vec::with_capacity(80);
                    for rgb in gdi::palette::STOCK {
                        data.extend(rgb.to_le_bytes());
                    }
                    self.emit(0x00f7, &[0x300, gdi::palette::STOCK.len() as u16], &data)?;
                }
                let slot = *self.handles.get(&id).ok_or(BAD)?;
                self.emit(0x0234, &[0, slot], &[])
            }
            49 => {
                self.reserve_id(f(0)?)?;
                let n = (f(1)? >> 16) as usize;
                self.emit(0x00f7, &[], rec.get(12..16 + 4 * n).ok_or(BAD)?)
            }
            52 => self.emit(0x0035, &[], &[]),
            53 => {
                let color = f(2)?;
                self.emit(
                    0x0548,
                    &[
                        word(f(3)?)?,
                        color as u16,
                        (color >> 16) as u16,
                        signed(f(1)?)?,
                        signed(f(0)?)?,
                    ],
                    &[],
                )
            }
            82 => {
                let id = f(0)?;
                self.reserve_id(id)?;
                self.font(id, rec.get(12..104).ok_or(BAD)?)
            }
            83 | 84 => self.text(kind, rec),
            106 => {
                let n = word(f(1)?)?;
                self.emit(
                    0x0626,
                    &[word(f(0)?)?, n],
                    rec.get(16..16 + n as usize).ok_or(BAD)?,
                )
            }
            70 => {
                let data = rec.get(12..12 + f(0)? as usize).ok_or(BAD)?;
                // A dual metafile's fallback drawing commands follow the
                // EMF+ comments. A WMF renderer cannot execute EMF+ data.
                if data.starts_with(b"EMF+") {
                    return Ok(());
                }
                if data.starts_with(b"GDIC\x01\0\0\x80") {
                    return Ok(());
                }
                self.comment(data)
            }
            76 if gdi::is_pattern_only_rop(field(40)?) => {
                let rop = field(40)?;
                if rec.len() < 100 {
                    return Err(BAD);
                }
                self.emit(
                    0x061d,
                    &[
                        rop as u16,
                        (rop >> 16) as u16,
                        coord(36)?,
                        coord(32)?,
                        coord(28)?,
                        coord(24)?,
                    ],
                    &[],
                )
            }
            80 | 81 => {
                let bmi = field(48)? as usize;
                let bmlen = field(52)? as usize;
                let bits = field(56)? as usize;
                let n = field(60)? as usize;
                let rop = field(68)?;
                let fixed = if kind == 80 { 76 } else { 80 };
                if bmi < fixed || bits < fixed || bmlen < 12 || n == 0 || bmlen + n > LIMIT {
                    return Err(BAD);
                }
                let info = rec.get(bmi..bmi + bmlen).ok_or(BAD)?;
                let bytes = rec.get(bits..bits + n).ok_or(BAD)?;
                let layout =
                    unsafe { gdi::dib::Layout::parse(info.as_ptr(), field(64)?, info.len()) }
                        .ok_or(UNSUPPORTED)?;
                let rows = if kind == 80 {
                    layout.height.min(field(72)? as usize)
                } else {
                    layout.height
                };
                if rows == 0 || rows.checked_mul(layout.stride).ok_or(BAD)? > n {
                    return Err(BAD);
                }
                let mut pixels = Vec::new();
                pixels
                    .try_reserve_exact(layout.info_len + n)
                    .map_err(|_| NO_MEMORY)?;
                pixels.extend_from_slice(&info[..layout.info_len]);
                pixels.extend_from_slice(bytes);
                if kind == 80 {
                    return self.emit(
                        0x0d33,
                        &[
                            word(field(64)?)?,
                            word(field(72)?)?,
                            word(field(68)?)?,
                            coord(36)?,
                            coord(32)?,
                            word(field(44)?)?,
                            word(field(40)?)?,
                            coord(28)?,
                            coord(24)?,
                        ],
                        &pixels,
                    );
                }
                self.emit(
                    0x0f43,
                    &[
                        rop as u16,
                        (rop >> 16) as u16,
                        word(field(64)?)?,
                        coord(44)?,
                        coord(40)?,
                        coord(36)?,
                        coord(32)?,
                        coord(76)?,
                        coord(72)?,
                        coord(28)?,
                        coord(24)?,
                    ],
                    &pixels,
                )
            }
            _ => {
                log::warn!("GDI EMF to WMF conversion cannot encode record {kind}");
                Err(UNSUPPORTED)
            }
        }
    }
}

// Match Wine's set_window, including its signed half-coordinate rounding.
fn muldiv(v: i64, n: i32, d: i64) -> ResultCode<i32> {
    if d <= 0 {
        return Err(BAD);
    }
    let product = i128::from(v) * i128::from(n);
    let d = i128::from(d);
    let mut q = (product + d / 2) / d;
    if 2 * product == (2 * q - 1) * d {
        q -= q.signum();
    }
    i32::try_from(q).map_err(|_| UNSUPPORTED)
}

fn mapping(
    w: &mut Writer,
    bits: &[u8],
    mode: i32,
    device: [i32; 2],
    mm: [i32; 2],
) -> ResultCode<[i32; 4]> {
    let frame = [24, 28, 32, 36].map(|at| i64::from(dword(bits, at) as i32));
    let mut origin = [0; 2];
    let mut extent = [0; 2];
    for i in 0..2 {
        let px = device[i];
        let den = i64::from(mm[i]) * 100;
        if px <= 0 || den <= 0 {
            return Err(BAD);
        }
        extent[i] = muldiv(frame[i + 2] - frame[i], px, den)?;
        origin[i] = match mode {
            1 | 7 | 8 => muldiv(frame[i], px, den)?,
            2..=6 => {
                let v = if i == 0 { frame[i] } else { -frame[i] };
                let p = match mode {
                    2 => muldiv(v, 1, 10)?,
                    3 => (v + i64::from(i == 0 && v < 0))
                        .try_into()
                        .map_err(|_| UNSUPPORTED)?,
                    4 => muldiv(v, 10, 254)?,
                    5 => muldiv(v, 100, 254)?,
                    _ => muldiv(v, 1440, 2540)?,
                };
                p.checked_add(i as i32).ok_or(UNSUPPORTED)?
            }
            _ => return Err(err::ERROR_INVALID_PARAMETER),
        };
    }
    w.emit(0x0103, &[mode as u16], &[])?;
    w.emit(
        0x020b,
        &[signed(origin[1] as u32)?, signed(origin[0] as u32)?],
        &[],
    )?;
    if extent[0] != 0 && extent[1] != 0 {
        w.emit(
            0x020c,
            &[signed(extent[1] as u32)?, signed(extent[0] as u32)?],
            &[],
        )?;
    }
    Ok([
        origin[0],
        origin[1],
        origin[0].saturating_add(extent[0]),
        origin[1].saturating_add(extent[1]),
    ])
}

fn placeable(raw: Vec<u8>, bounds: [i32; 4], dpi: u16) -> ResultCode<Vec<u8>> {
    let mut file = Vec::new();
    file.try_reserve_exact(raw.len() + 22)
        .map_err(|_| NO_MEMORY)?;
    file.extend_from_slice(&0x9ac6_cdd7u32.to_le_bytes());
    file.extend_from_slice(&0u16.to_le_bytes());
    for v in bounds {
        file.extend_from_slice(&signed(v as u32)?.to_le_bytes());
    }
    file.extend_from_slice(&dpi.to_le_bytes());
    file.extend_from_slice(&0u32.to_le_bytes());
    let xor = file
        .chunks_exact(2)
        .fold(0u16, |v, p| v ^ u16::from_le_bytes([p[0], p[1]]));
    file.extend_from_slice(&xor.to_le_bytes());
    file.extend_from_slice(&raw);
    Ok(file)
}

// Input is a checked, immutable EMF. No output is published until every
// command can be represented. In particular, embedding the source in WMFC
// comments is never a substitute for a stream of playable WMF records.
pub(in crate::misc::gdi32) fn serialize(
    bits: &[u8],
    map: Option<(i32, [i32; 2], [i32; 2])>,
    flags: i32,
) -> ResultCode<Vec<u8>> {
    let mut writer = Writer::new(dword(bits, 56) as u16);
    if flags & 1 != 0 {
        writer.embed(bits)?;
    }
    let mut place = None;
    if let Some((mode, device, mm)) = map {
        let bounds = mapping(&mut writer, bits, mode, device, mm)?;
        if flags & 2 != 0 {
            let dpi = match mode {
                2 => 254,
                3 => 2540,
                4 => 100,
                5 => 1000,
                6 => 1440,
                _ => (device[0] as f64 * 25.4 / mm[0] as f64)
                    .round()
                    .clamp(1., 65535.) as u16,
            };
            place = Some((bounds, dpi));
        }
    }
    let mut rest = bits.get(dword(bits, 4) as usize..).ok_or(BAD)?;
    loop {
        if rest.len() < 8 {
            return Err(BAD);
        }
        let kind = dword(rest, 0);
        let size = dword(rest, 4) as usize;
        if size < 8 || size & 3 != 0 {
            return Err(BAD);
        }
        let (rec, tail) = rest.split_at_checked(size).ok_or(BAD)?;
        if kind == 14 {
            break;
        }
        writer.command(kind, rec)?;
        rest = tail;
    }
    let bytes = writer.finish(flags & 1 != 0)?;
    if let Some((bounds, dpi)) = place {
        placeable(bytes, bounds, dpi)
    } else {
        Ok(bytes)
    }
}

pub unsafe extern "win64" fn GetWinMetaFileBits(
    hemf: usize,
    size: u32,
    dst: *mut u8,
    mode: i32,
    reference: usize,
) -> u32 {
    if !matches!(gdi::GetObjectType(reference), 3 | 10 | 12) {
        return fail(err::ERROR_INVALID_HANDLE) as u32;
    }
    let Some(bits) = enhanced_metafile_bits(hemf) else {
        return 0;
    };
    let device = [
        gdi::GetDeviceCaps(reference, 8),
        gdi::GetDeviceCaps(reference, 10),
    ];
    let mm = [
        gdi::GetDeviceCaps(reference, 4),
        gdi::GetDeviceCaps(reference, 6),
    ];
    match serialize(&bits, Some((mode, device, mm)), 1) {
        Ok(bytes) => output(&bytes, size, dst),
        Err(e) => fail(e) as u32,
    }
}

pub(crate) unsafe fn emf_to_wmf_bits(
    bits: &[u8],
    size: u32,
    dst: *mut u8,
    mode: i32,
    flags: i32,
) -> u32 {
    if flags & !7 != 0 {
        return 0;
    }
    let device = [dword(bits, 72) as i32, dword(bits, 76) as i32];
    let mm = [dword(bits, 80) as i32, dword(bits, 84) as i32];
    match serialize(bits, Some((mode, device, mm)), flags) {
        Ok(bytes) if dst.is_null() || bytes.len() <= size as usize => output(&bytes, size, dst),
        Ok(_) => fail(err::ERROR_INSUFFICIENT_BUFFER) as u32,
        Err(e) => fail(e) as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn sample() -> Vec<u8> {
        let mut b = vec![0u8; 108];
        let words = [43, 24, 0, 0, 32, 32, 14, 20, 0, 16, 20];
        for (at, v) in [
            (0, 1u32),
            (4, 108),
            (32, 2540),
            (36, 2540),
            (40, 0x464d4520),
            (44, 0x10000),
            (48, 152),
            (52, 3),
            (56, 1),
            (72, 960),
            (76, 960),
            (80, 254),
            (84, 254),
        ] {
            b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        for v in words {
            b.extend_from_slice(&(v as u32).to_le_bytes());
        }
        b
    }

    #[test]
    fn emf_conversion_preserves_source_and_places_headers_correctly() {
        unsafe {
            let source = sample();
            let h = SetEnhMetaFileBits(source.len() as u32, source.as_ptr());
            assert_ne!(h, 0);
            let dc = gdi::CreateCompatibleDC(0);
            let n = GetWinMetaFileBits(h, 0, null_mut(), 8, dc);
            assert!(n > source.len() as u32);
            let mut wmf = vec![0xaau8; n as usize + 2];
            let out = wmf.as_mut_ptr().add(1);
            assert_eq!(GetWinMetaFileBits(h, n, out, 8, dc), n);
            let data = &wmf[1..1 + n as usize];
            assert_eq!(checksum(data), 0);
            assert_eq!(&data[28..32], b"WMFC");
            assert_eq!(gdiplus::validated_wmf_len(data), Some(n as usize));
            let restored = SetWinMetaFileBits(n, out, 0, null());
            assert_ne!(restored, h);
            assert_eq!(enhanced_metafile_bits(restored).unwrap().as_ref(), &source);
            assert_eq!(DeleteEnhMetaFile(restored), TRUE);
            assert_eq!(GetWinMetaFileBits(h, n, out, 9, dc), 0);
            assert_eq!(gdi::DeleteDC(dc), TRUE);
            assert_eq!(DeleteEnhMetaFile(h), TRUE);
            let map = Some((8, [960; 2], [254; 2]));
            let file = serialize(&source, map, 2).unwrap();
            assert_eq!(dword(&file, 0), 0x9ac6_cdd7);
            assert_eq!(
                file[..22]
                    .chunks_exact(2)
                    .fold(0u16, |a, b| a ^ u16::from_le_bytes([b[0], b[1]])),
                0
            );
            assert_eq!(
                gdiplus::validated_wmf_len(&file[22..]),
                Some(file.len() - 22)
            );
            assert_eq!(
                &file[file.len() - 20..file.len() - 6],
                &[7, 0, 0, 0, 0x1b, 4, 32, 0, 32, 0, 0, 0, 0, 0]
            );
            let rebuilt = SetWinMetaFileBits(
                (file.len() - 22) as u32,
                file.as_ptr().add(22),
                0,
                [8, 2540, 5080i32].as_ptr().cast(),
            );
            let bytes = enhanced_metafile_bits(rebuilt).unwrap();
            assert_eq!((dword(&bytes, 32), dword(&bytes, 36)), (2540, 5080));
            assert_eq!(DeleteEnhMetaFile(rebuilt), TRUE);
        }
    }

    #[test]
    fn downlevel_conversion_rejects_unknown_records_and_unrepresentable_coordinates() {
        let mut bytes = sample();
        bytes[108] = 0xff;
        assert_eq!(serialize(&bytes, None, 1), Err(UNSUPPORTED));
        bytes[108] = 43;
        bytes[116..120].copy_from_slice(&i32::MIN.to_le_bytes());
        assert_eq!(serialize(&bytes, None, 1), Err(UNSUPPORTED));
    }
}
