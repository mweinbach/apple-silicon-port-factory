//! Reapply supported GDI+ metadata after ImageIO encodes the pixels.
//! Keep the encoder's own compressed image data, palettes and offsets.
//! Property identifiers from Wine 12.0-rc2 include/gdiplusimaging.h
//! (Wine authors, LGPL-2.1-or-later).

use super::*;

mod strip;

type ResultOf<T> = Result<T, GpStatus>;

fn reserve(dst: &mut Vec<u8>, n: usize) -> ResultOf<()> {
    if n > MAX_OWNED_BYTES.saturating_sub(dst.len()) {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    dst.try_reserve(n).map_err(|_| STATUS_OUT_OF_MEMORY)
}

fn push(dst: &mut Vec<u8>, bytes: &[u8]) -> ResultOf<()> {
    reserve(dst, bytes.len())?;
    dst.extend_from_slice(bytes);
    Ok(())
}

impl Properties {
    // Don't transfer imported location, color or camera metadata to a
    // different file type. Explicit SetPropertyItem edits remain eligible.
    fn selected(&self, format: [u8; 16]) -> impl Iterator<Item = &Property> {
        self.items
            .iter()
            .filter(move |item| item.edited || self.raw_format == format)
    }

    fn field(&self, format: [u8; 16], id: u16, kind: u16) -> Option<&[u8]> {
        self.selected(format)
            .find(|p| p.id == u32::from(id) && p.kind == kind)
            .map(|p| p.data.as_slice())
    }
}

fn text(data: &[u8]) -> Option<&[u8]> {
    let data = data.strip_suffix(&[0]).unwrap_or(data);
    (!data.is_empty() && !data.contains(&0)).then_some(data)
}

pub(in super::super) fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut x = i as u32;
            let mut bit = 0;
            while bit < 8 {
                x = if x & 1 == 0 {
                    x >> 1
                } else {
                    (x >> 1) ^ 0xedb8_8320
                };
                bit += 1;
            }
            t[i] = x;
            i += 1;
        }
        t
    };
    let mut value = u32::MAX;
    for &byte in data {
        value = (value >> 8) ^ TABLE[((value as u8) ^ byte) as usize];
    }
    !value
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payloads: &[&[u8]]) -> ResultOf<()> {
    let len = payloads.iter().map(|p| p.len()).sum::<usize>();
    reserve(out, 12 + len)?;
    out.extend_from_slice(&(len as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    for payload in payloads {
        out.extend_from_slice(payload);
    }
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
    Ok(())
}

fn png_date(ascii: &[u8]) -> Option<[u8; 7]> {
    let s = text(ascii)?;
    if s.len() != 19 || [s[4], s[7], s[10], s[13], s[16]] != *b":: ::" {
        return None;
    }
    let number = |range| std::str::from_utf8(&s[range]).ok()?.parse::<u8>().ok();
    let year = std::str::from_utf8(&s[..4]).ok()?.parse::<u16>().ok()?;
    let (month, day) = (number(5..7)?, number(8..10)?);
    let (h, m, s) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || h > 23 || m > 59 || s > 60 {
        return None;
    }
    let [hi, lo] = year.to_be_bytes();
    Some([hi, lo, month, day, h, m, s])
}

// PNG 11.3.2.1 stores x/y pairs for white, red, green and blue as
// integers scaled by 100000. GDI+ splits the eight rationals into two tags.
const SRGB_CHROMATICITIES: [u32; 8] = [31270, 32900, 64000, 33000, 30000, 60000, 15000, 6000];

fn png_chromaticities(props: &Properties) -> ResultOf<Option<[u32; 8]>> {
    let edited = props
        .items
        .iter()
        .any(|p| p.edited && matches!(p.id, 0x013e | 0x013f));
    let convert = || -> Option<[u32; 8]> {
        let white = props.field(IMAGE_FORMAT_PNG, 0x013e, RATIONAL)?;
        let primaries = props.field(IMAGE_FORMAT_PNG, 0x013f, RATIONAL)?;
        if white.len() != 16 || primaries.len() != 48 {
            return None;
        }
        let mut values = [0u32; 8];
        for (value, bytes) in values
            .iter_mut()
            .zip(white.chunks_exact(8).chain(primaries.chunks_exact(8)))
        {
            let n = u64::from(u32::from_le_bytes(bytes[..4].try_into().ok()?));
            let d = u64::from(u32::from_le_bytes(bytes[4..].try_into().ok()?));
            if d == 0 || n > d {
                return None;
            }
            *value = ((n * 100_000 + d / 2) / d) as u32;
        }
        // Each pair represents x, y with z = 1 - x - y.
        if values
            .chunks_exact(2)
            .any(|p| p[1] == 0 || p[0] + p[1] > 100_000)
        {
            return None;
        }
        // Three collinear primaries have no two-dimensional gamut.
        let [_, _, rx, ry, gx, gy, bx, by] = values.map(i64::from);
        if (rx - bx) * (gy - by) == (ry - by) * (gx - bx) {
            return None;
        }
        Some(values)
    };
    match convert() {
        None if edited => Err(STATUS_INVALID_PARAMETER),
        values => Ok(values),
    }
}

impl Properties {
    pub(in super::super) fn has_png_histogram(&self) -> bool {
        self.selected(IMAGE_FORMAT_PNG).any(|p| p.id == 0x5113)
    }
}

// PNG 11.3.4.2 requires one big-endian SHORT for each PLTE entry and
// forbids zero counts for any used index. Keep valid approximate values.
// An imported histogram can become stale after bitmap edits, in which
// case recompute frequencies from the actual snapshot before encoding.
fn png_histogram(props: &Properties, counts: Option<&[u32]>) -> ResultOf<Option<Vec<u8>>> {
    let Some(p) = props.selected(IMAGE_FORMAT_PNG).find(|p| p.id == 0x5113) else {
        return Ok(None);
    };
    let invalid = if p.edited {
        Err(STATUS_INVALID_PARAMETER)
    } else {
        Ok(None)
    };
    let Some(counts) = counts else {
        return invalid;
    };
    if p.kind != SHORT || counts.len() > 256 || p.data.len() > 512 {
        return invalid;
    }
    let peak = u64::from(counts.iter().copied().max().unwrap_or(0));
    if peak == 0 {
        return invalid;
    }
    let supplied = p
        .data
        .chunks_exact(2)
        .map(|v| u16::from_le_bytes([v[0], v[1]]));
    let scale = u64::from(supplied.clone().max().unwrap_or(0));
    let refresh = p.data.len() != counts.len() * 2
        || counts.iter().zip(supplied.clone()).any(|(&count, freq)| {
            // Compare in integer units with one quantum of rounding tolerance.
            (count == 0) != (freq == 0)
                || (u64::from(count) * scale).abs_diff(u64::from(freq) * peak) > peak
        });
    if refresh && p.edited {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut result = Vec::with_capacity(counts.len() * 2);
    if refresh {
        let scale = peak.min(u64::from(u16::MAX));
        for &count in counts {
            let value = if count == 0 {
                0
            } else {
                ((u64::from(count) * scale + peak / 2) / peak).max(1) as u16
            };
            result.extend_from_slice(&value.to_be_bytes());
        }
    } else {
        for value in supplied {
            result.extend_from_slice(&value.to_be_bytes());
        }
    }
    Ok(Some(result))
}

pub(in super::super) fn png(out: &mut Vec<u8>, props: &Properties) -> ResultOf<()> {
    png_with_histogram(out, props, None)
}

pub(in super::super) fn png_with_histogram(
    out: &mut Vec<u8>,
    props: &Properties,
    counts: Option<&[u32]>,
) -> ResultOf<()> {
    let field = |id, kind| props.field(IMAGE_FORMAT_PNG, id, kind);
    let mut metadata = Vec::new();
    let mut keywords = [false; PNG_TEXT.len()];
    for (i, &(key, id)) in PNG_TEXT.iter().enumerate() {
        if let Some(value) = field(id, ASCII).and_then(text) {
            png_chunk(&mut metadata, b"tEXt", &[key, &[0], value])?;
            keywords[i] = true;
        }
    }
    let date = field(0x0132, ASCII).and_then(png_date);
    if let Some(value) = date {
        png_chunk(&mut metadata, b"tIME", &[&value])?;
    }
    let dword =
        |id| field(id, LONG).and_then(|data| Some(u32::from_le_bytes(data.try_into().ok()?)));
    // The encoder already wrote the current bitmap resolution, including
    // changes from GdipBitmapSetResolution. Imported pHYs values may be stale.
    let edited_density = props
        .items
        .iter()
        .any(|p| p.edited && matches!(p.id, 0x5110..=0x5112));
    let mut physical = false;
    if let (true, Some(x), Some(y)) = (edited_density, dword(0x5111), dword(0x5112)) {
        if x != 0 && y != 0 {
            let unit = field(0x5110, BYTE)
                .and_then(|v| v.first())
                .copied()
                .unwrap_or(1);
            if unit <= 1 {
                png_chunk(
                    &mut metadata,
                    b"pHYs",
                    &[&x.to_be_bytes(), &y.to_be_bytes(), &[unit]],
                )?;
                physical = true;
            }
        }
    }
    // The GDI+ gamma ratio is the reciprocal of the PNG gAMA value.
    let mut gamma = None;
    if let Some(data) = field(0x0301, RATIONAL).filter(|v| v.len() == 8) {
        let numerator = u32::from_le_bytes(data[..4].try_into().unwrap()) as u64;
        let denominator = u32::from_le_bytes(data[4..].try_into().unwrap()) as u64;
        if numerator != 0 {
            gamma = u32::try_from((denominator * 100_000 + numerator / 2) / numerator)
                .ok()
                .filter(|&g| g != 0);
        }
    }
    if let Some(gamma) = gamma {
        png_chunk(&mut metadata, b"gAMA", &[&gamma.to_be_bytes()])?;
    }
    let chroma = png_chromaticities(props)?;
    if let Some(values) = chroma {
        let mut data = [0; 32];
        for (src, dst) in values.into_iter().zip(data.chunks_exact_mut(4)) {
            dst.copy_from_slice(&src.to_be_bytes());
        }
        png_chunk(&mut metadata, b"cHRM", &[&data])?;
    }
    let histogram = png_histogram(props, counts)?;
    if metadata.is_empty() && histogram.is_none() {
        return Ok(());
    }
    let mut histogram_written = false;
    let sig = b"\x89PNG\r\n\x1a\n";
    let mut src = out.strip_prefix(sig).ok_or(STATUS_GENERIC_ERROR)?;
    let mut result = Vec::new();
    push(&mut result, sig)?;
    let mut header = false;
    let mut end = false;
    while !src.is_empty() {
        let record = src;
        let n = take(&mut src, 4).ok_or(STATUS_GENERIC_ERROR)?;
        let len = u32::from_be_bytes(n.try_into().unwrap()) as usize;
        let kind = take(&mut src, 4).ok_or(STATUS_GENERIC_ERROR)?;
        let payload = take(&mut src, len).ok_or(STATUS_GENERIC_ERROR)?;
        take(&mut src, 4).ok_or(STATUS_GENERIC_ERROR)?;
        let replace = match kind {
            b"pHYs" => physical,
            b"tIME" => date.is_some(),
            b"gAMA" => gamma.is_some(),
            b"cHRM" => chroma.is_some(),
            b"hIST" => histogram.is_some(),
            // A conflicting sRGB chunk would override these properties.
            b"sRGB" => {
                gamma.is_some_and(|g| g != 45455)
                    || chroma.is_some_and(|c| c != SRGB_CHROMATICITIES)
            }
            b"tEXt" => PNG_TEXT.iter().enumerate().any(|(i, (name, _))| {
                keywords[i]
                    && payload
                        .strip_prefix(*name)
                        .is_some_and(|v| v.first() == Some(&0))
            }),
            _ => false,
        };
        if !replace {
            push(&mut result, &record[..len + 12])?;
        }
        if kind == b"IHDR" {
            if header || len != 13 {
                return Err(STATUS_GENERIC_ERROR);
            }
            header = true;
            push(&mut result, &metadata)?;
        }
        if kind == b"PLTE" {
            if let Some(data) = &histogram {
                if histogram_written || data.len() * 3 != len * 2 {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                png_chunk(&mut result, b"hIST", &[data])?;
                histogram_written = true;
            }
        }
        if kind == b"IEND" {
            end = true;
            break;
        }
    }
    if histogram.is_some() && !histogram_written {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if !header || !end || !src.is_empty() {
        return Err(STATUS_GENERIC_ERROR);
    }
    *out = result;
    Ok(())
}

impl Properties {
    pub(in super::super) fn gif_palette_indices(&self) -> (Option<u8>, Option<u8>) {
        let index = |id, imported| {
            self.item(u32::from(id))
                .filter(|p| {
                    p.kind == BYTE
                        && p.data.len() == 1
                        && (p.edited || (imported && self.raw_format == IMAGE_FORMAT_GIF))
                })
                .map(|p| p.data[0])
        };
        // A palette change may have superseded the original transparency.
        // Only a deliberate property edit overrides the current alpha values.
        (
            index(INDEX_BACKGROUND, true),
            index(INDEX_TRANSPARENT, false),
        )
    }
}

pub(in super::super) fn gif_single(out: &mut Vec<u8>, props: &Properties) -> ResultOf<()> {
    gif(out, 1, |_| Some(props))
}

fn gif<'a>(
    out: &mut Vec<u8>,
    count: usize,
    page: impl Fn(usize) -> Option<&'a Properties>,
) -> ResultOf<()> {
    let props = page(0).ok_or(STATUS_INVALID_PARAMETER)?;
    let loop_value = props.selected(IMAGE_FORMAT_GIF).find(|p| {
        p.id == u32::from(LOOP_COUNT)
            && p.kind == SHORT
            && p.data.len() == 2
            && (p.edited
                || props
                    .source
                    .iter()
                    .any(|v| matches!(&v.description, b"NETSCAPE2.0" | b"ANIMEXTS1.0")))
    });
    let comment = props
        .field(IMAGE_FORMAT_GIF, USER_COMMENT, ASCII)
        .and_then(text);
    let delays = |index: usize| -> Option<u32> {
        let page = page(index)?;
        let data = page
            .field(IMAGE_FORMAT_GIF, FRAME_DELAY, LONG)
            .or_else(|| props.field(IMAGE_FORMAT_GIF, FRAME_DELAY, LONG))?;
        let i = if data.len() == 4 {
            0
        } else if count == 1 {
            page.source_frame as usize
        } else {
            index
        };
        Some(u32::from_le_bytes(
            data.get(i * 4..i * 4 + 4)?.try_into().ok()?,
        ))
    };
    if loop_value.is_none() && comment.is_none() && !(0..count).any(|i| delays(i).is_some()) {
        return Ok(());
    }
    let mut src = out.as_slice();
    let header = take(&mut src, 13).ok_or(STATUS_GENERIC_ERROR)?;
    if !matches!(&header[..6], b"GIF87a" | b"GIF89a") {
        return Err(STATUS_GENERIC_ERROR);
    }
    let mut result = Vec::new();
    push(&mut result, b"GIF89a")?;
    push(&mut result, &header[6..])?;
    push(
        &mut result,
        take(&mut src, gif_table_size(header[10])).ok_or(STATUS_GENERIC_ERROR)?,
    )?;
    if let Some(value) = loop_value {
        push(&mut result, b"\x21\xff\x0bNETSCAPE2.0\x03\x01")?;
        push(&mut result, &value.data)?;
        push(&mut result, &[0])?;
    }
    if let Some(text) = comment {
        push(&mut result, b"\x21\xfe")?;
        for part in text.chunks(255) {
            push(&mut result, &[part.len() as u8])?;
            push(&mut result, part)?;
        }
        push(&mut result, &[0])?;
    }
    let mut frame = 0;
    let mut has_control = false;
    loop {
        let block = src;
        let marker = take(&mut src, 1).ok_or(STATUS_GENERIC_ERROR)?[0];
        let mut replace = false;
        match marker {
            0x3b if frame == count && src.is_empty() => {
                push(&mut result, &[0x3b])?;
                break;
            }
            0x21 => {
                let label = take(&mut src, 1).ok_or(STATUS_GENERIC_ERROR)?[0];
                let first = gif_block(&mut src).ok_or(STATUS_GENERIC_ERROR)?;
                if let Some(data) = first {
                    while gif_block(&mut src).ok_or(STATUS_GENERIC_ERROR)?.is_some() {}
                    match label {
                        0xff if loop_value.is_some()
                            && matches!(data, b"NETSCAPE2.0" | b"ANIMEXTS1.0") =>
                        {
                            replace = true
                        }
                        0xfe if comment.is_some() => replace = true,
                        0xf9 if data.len() == 4 => {
                            has_control = true;
                            if let Some(delay) = delays(frame) {
                                let d = u16::try_from(delay)
                                    .map_err(|_| STATUS_INVALID_PARAMETER)?
                                    .to_le_bytes();
                                push(
                                    &mut result,
                                    &[0x21, 0xf9, 4, data[0], d[0], d[1], data[3], 0],
                                )?;
                                replace = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            0x2c => {
                let descriptor = take(&mut src, 9).ok_or(STATUS_GENERIC_ERROR)?;
                take(&mut src, gif_table_size(descriptor[8]) + 1).ok_or(STATUS_GENERIC_ERROR)?;
                while gif_block(&mut src).ok_or(STATUS_GENERIC_ERROR)?.is_some() {}
                if !has_control {
                    if let Some(delay) = delays(frame) {
                        let d = u16::try_from(delay)
                            .map_err(|_| STATUS_INVALID_PARAMETER)?
                            .to_le_bytes();
                        push(&mut result, &[0x21, 0xf9, 4, 0, d[0], d[1], 0, 0])?;
                    }
                }
                frame += 1;
                has_control = false;
            }
            _ => return Err(STATUS_GENERIC_ERROR),
        }
        if !replace {
            push(&mut result, &block[..block.len() - src.len()])?;
        }
    }
    *out = result;
    Ok(())
}

// Only descriptive tags can be carried forward. Strip locations, file
// offsets, image dimensions, color maps, MakerNotes and compression tables
// must come from the new encoded image.
#[derive(Clone, Copy)]
enum Group {
    Root,
    Exif,
    Gps,
}

// GDI+ accepts arbitrary property IDs in memory. Only treat a small ID as
// a GPS reference if its value has the documented PropertyTagGps* shape.
fn gps_text(p: &Property) -> bool {
    let Some(value) = text(&p.data) else {
        return false;
    };
    match p.id {
        1 | 19 => matches!(value, b"N" | b"S"),
        3 | 21 => matches!(value, b"E" | b"W"),
        8 | 18 => value.is_ascii(),
        9 => matches!(value, b"A" | b"V"),
        10 => matches!(value, b"2" | b"3"),
        12 | 25 => matches!(value, b"K" | b"M" | b"N"),
        14 | 16 | 23 => matches!(value, b"T" | b"M"),
        29 => {
            value.len() == 10
                && value.iter().enumerate().all(|(i, &b)| {
                    if matches!(i, 4 | 7) {
                        b == b':'
                    } else {
                        b.is_ascii_digit()
                    }
                })
        }
        _ => false,
    }
}

fn group(p: &Property, format: [u8; 16]) -> Option<Group> {
    // Keep the newly encoded density unless it is an explicit property edit.
    if !p.edited && matches!(p.id, 0x011a | 0x011b | 0x0128) {
        return None;
    }
    let n = p.data.len();
    match (p.id, p.kind) {
        (0x010d..=0x0110 | 0x0131 | 0x0132 | 0x013b | 0x013c | 0x0320 | 0x8298, ASCII) => {
            Some(Group::Root)
        }
        (0x0112 | 0x0128, SHORT) if n == 2 => {
            let v = u16::from_le_bytes([p.data[0], p.data[1]]);
            (1..=if p.id == 0x0112 { 8 } else { 3 })
                .contains(&v)
                .then_some(Group::Root)
        }
        (0x011a | 0x011b, RATIONAL) if n == 8 => Some(Group::Root),
        (0x9000 | 0x9101 | 0xa000, 7) if n == 4 => Some(Group::Exif),
        (0x9003 | 0x9004 | 0x9010..=0x9012 | 0x9290..=0x9292 | 0xa420 | 0xa430..=0xa435, ASCII) => {
            Some(Group::Exif)
        }
        (
            0x829a | 0x829d | 0x9102 | 0x9202 | 0x9205 | 0x9206 | 0x920a | 0xa20e | 0xa20f | 0xa404,
            RATIONAL,
        ) if n == 8 => Some(Group::Exif),
        (0x9201 | 0x9203 | 0x9204, 10) if n == 8 => Some(Group::Exif),
        (
            0x8822
            | 0x8827
            | 0x9207..=0x9209
            | 0xa001
            | 0xa210
            | 0xa217
            | 0xa401..=0xa403
            | 0xa405..=0xa40a
            | 0xa40c,
            SHORT,
        ) if n == 2 => Some(Group::Exif),
        (0x9286, 7) => Some(Group::Exif),
        (0x9286, ASCII) if format == IMAGE_FORMAT_TIFF => Some(Group::Exif),
        (0, BYTE) if n == 4 => Some(Group::Gps),
        (5, BYTE) if n == 1 => Some(Group::Gps),
        (1..=29, ASCII) if gps_text(p) => Some(Group::Gps),
        (2 | 4 | 7 | 20 | 22, RATIONAL) if n == 24 => Some(Group::Gps),
        (6 | 11 | 13 | 15 | 17 | 24 | 26, RATIONAL) if n == 8 => Some(Group::Gps),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct Order {
    big: bool,
}

impl Order {
    fn word(self, b: &[u8]) -> u16 {
        let v = [b[0], b[1]];
        if self.big {
            u16::from_be_bytes(v)
        } else {
            u16::from_le_bytes(v)
        }
    }
    fn long(self, b: &[u8]) -> u32 {
        let v = [b[0], b[1], b[2], b[3]];
        if self.big {
            u32::from_be_bytes(v)
        } else {
            u32::from_le_bytes(v)
        }
    }
    fn w(self, v: u16) -> [u8; 2] {
        if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    }
    fn l(self, v: u32) -> [u8; 4] {
        if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    }

    fn entry(self, id: u16, kind: u16, count: u32, value: [u8; 4]) -> [u8; 12] {
        let mut record = [0; 12];
        record[..2].copy_from_slice(&self.w(id));
        record[2..4].copy_from_slice(&self.w(kind));
        record[4..8].copy_from_slice(&self.l(count));
        record[8..].copy_from_slice(&value);
        record
    }

    fn encode_field(self, dst: &mut Vec<u8>, p: &Property) -> ResultOf<[u8; 12]> {
        let nul = p.kind == ASCII && p.data.last() != Some(&0);
        let len = p.data.len() + usize::from(nul);
        let count = len / unit_size(p.kind).ok_or(STATUS_INVALID_PARAMETER)?;
        let mut value = [0u8; 4];
        if len <= 4 {
            value[..p.data.len()].copy_from_slice(&p.data);
            if self.big {
                swap_words(p.kind, &mut value[..len]);
            }
        } else {
            align(dst)?;
            let pos = dst.len();
            value = self.l(pos as u32);
            push(dst, &p.data)?;
            if nul {
                push(dst, &[0])?;
            }
            if self.big {
                swap_words(p.kind, &mut dst[pos..]);
            }
        }
        Ok(self.entry(p.id as u16, p.kind, count as u32, value))
    }
}

fn align(data: &mut Vec<u8>) -> ResultOf<()> {
    if data.len() & 1 != 0 {
        push(data, &[0])?;
    }
    Ok(())
}

#[derive(Default)]
struct Directory {
    records: Vec<[u8; 12]>,
    next: u32,
}

impl Directory {
    fn parse(data: &[u8], order: Order, offset: u32) -> ResultOf<Self> {
        if offset < 8 {
            return Err(STATUS_GENERIC_ERROR);
        }
        let mut src = data.get(offset as usize..).ok_or(STATUS_GENERIC_ERROR)?;
        let count = order.word(take(&mut src, 2).ok_or(STATUS_GENERIC_ERROR)?) as usize;
        let fields = take(&mut src, count * 12).ok_or(STATUS_GENERIC_ERROR)?;
        let next = order.long(take(&mut src, 4).ok_or(STATUS_GENERIC_ERROR)?);
        let mut records = Vec::new();
        records
            .try_reserve_exact(count)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        for record in fields.chunks_exact(12) {
            records.push(record.try_into().unwrap());
        }
        Ok(Self { records, next })
    }

    fn nested(&self, data: &[u8], order: Order, id: u16) -> ResultOf<Self> {
        let Some(entry) = self
            .records
            .iter()
            .find(|entry| order.word(&entry[..2]) == id)
        else {
            return Ok(Self::default());
        };
        if order.word(&entry[2..]) != LONG || order.long(&entry[4..]) != 1 {
            return Err(STATUS_GENERIC_ERROR);
        }
        Self::parse(data, order, order.long(&entry[8..]))
    }

    fn set(&mut self, entry: [u8; 12]) -> ResultOf<()> {
        if let Some(slot) = self.records.iter_mut().find(|r| r[..2] == entry[..2]) {
            *slot = entry;
        } else {
            self.records
                .try_reserve(1)
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            self.records.push(entry);
        }
        Ok(())
    }

    fn apply_properties(
        &mut self,
        data: &mut Vec<u8>,
        order: Order,
        props: &Properties,
        format: [u8; 16],
    ) -> ResultOf<bool> {
        let mut exif = None;
        let mut gps = None;
        let mut changed = false;
        for p in props.selected(format) {
            let Some(group) = group(p, format) else {
                continue;
            };
            let directory = match group {
                Group::Root => &mut *self,
                Group::Exif => {
                    if exif.is_none() {
                        exif = Some(self.nested(data, order, 0x8769)?);
                    }
                    exif.as_mut().unwrap()
                }
                Group::Gps => {
                    if gps.is_none() {
                        gps = Some(self.nested(data, order, 0x8825)?);
                    }
                    gps.as_mut().unwrap()
                }
            };
            directory.set(order.encode_field(data, p)?)?;
            changed = true;
        }
        if changed {
            for (id, directory) in [(0x8769, exif), (0x8825, gps)] {
                if let Some(sub) = directory {
                    let position = sub.write(data, order)?;
                    self.set(order.entry(id, LONG, 1, order.l(position as u32)))?;
                }
            }
        }
        Ok(changed)
    }

    fn write(mut self, dst: &mut Vec<u8>, order: Order) -> ResultOf<usize> {
        align(dst)?;
        let start = dst.len();
        let n = u16::try_from(self.records.len()).map_err(|_| STATUS_INVALID_PARAMETER)?;
        reserve(dst, 6 + 12 * self.records.len())?;
        self.records.sort_unstable_by_key(|entry| order.word(entry));
        dst.extend_from_slice(&order.w(n));
        for entry in self.records {
            dst.extend_from_slice(&entry);
        }
        dst.extend_from_slice(&order.l(self.next));
        Ok(start)
    }
}

// One TIFF strip. The default layout follows Wine 12.0-rc2
// dlls/windowscodecs/libtiff.c indexed encoding layout. Copyright (C)
// 2010 Vincent Povirk for CodeWeavers, 2016 Dmitry Timoshkov and the
// Wine authors, LGPL-2.1-or-later.
pub(in super::super) fn indexed_tiff(
    size: [u32; 2],
    depth: u32,
    mut pixels: Vec<u8>,
    colors: &[u32],
    dpi: [f64; 2],
    props: &Properties,
    compression: u16,
) -> ResultOf<Vec<u8>> {
    let [width, height] = size;
    if !matches!(depth, 1 | 4 | 8) || width == 0 || height == 0 || colors.is_empty() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let stride = min_row_bytes(width, depth).ok_or(STATUS_OUT_OF_MEMORY)?;
    if stride.checked_mul(height as usize) != Some(pixels.len()) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // Compress the packed indices before writing the byte count or offsets.
    pixels = strip::compress(pixels, stride, compression)?;
    let len = pixels.len();
    let order = Order { big: false };
    let count = 1usize << depth;
    // Header, even strip alignment, three 16-bit planes and two rationals.
    reserve(&mut pixels, 8 + 1 + count * 6 + 16)?;
    pixels.resize(len + 8, 0);
    pixels.copy_within(..len, 8);
    pixels[..8].copy_from_slice(b"II\x2a\0\0\0\0\0");
    align(&mut pixels)?;
    let map = pixels.len() as u32;
    for shift in [16, 8, 0] {
        for i in 0..count {
            let channel = (colors.get(i).copied().unwrap_or(0) >> shift) as u8;
            // Fill the whole 16-bit range, retaining the exact high byte
            // WIC reads while keeping 255 white for other TIFF readers.
            pixels.extend_from_slice(&[channel, channel]);
        }
    }
    let mut root = Directory::default();
    for (tag, value) in [
        (258, depth),
        (259, u32::from(compression)),
        (262, 3),
        (277, 1),
        (284, 1),
        (296, 2),
    ] {
        root.set(order.entry(tag, SHORT, 1, order.l(value)))?;
    }
    for (tag, value) in [
        (256, width),
        (257, height),
        (273, 8),
        (278, height),
        (279, len as u32),
    ] {
        root.set(order.entry(tag, LONG, 1, order.l(value)))?;
    }
    root.set(order.entry(320, SHORT, 3 * count as u32, order.l(map)))?;
    for (id, value) in [(282, dpi[0]), (283, dpi[1])] {
        if !value.is_finite() || !(1.0 / u32::MAX as f64..=u32::MAX as f64).contains(&value) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        // TIFF stores pixels per inch as a UINT/UINT fraction.
        // A finite REAL is a binary fraction. Reduce common powers of
        // two so ordinary fractional DPI remains an exact small ratio.
        let (mut numerator, mut denominator) = (value, 1u32);
        while numerator.fract() != 0.0
            && numerator * 2.0 <= u32::MAX as f64
            && denominator <= u32::MAX / 2
        {
            numerator *= 2.0;
            denominator *= 2;
        }
        let numerator = numerator.round() as u32;
        root.set(order.entry(id, RATIONAL, 1, order.l(pixels.len() as u32)))?;
        pixels.extend_from_slice(&order.l(numerator));
        pixels.extend_from_slice(&order.l(denominator));
    }
    root.apply_properties(&mut pixels, order, props, IMAGE_FORMAT_TIFF)?;
    let position = root.write(&mut pixels, order)?;
    pixels[4..8].copy_from_slice(&order.l(position as u32));
    Ok(pixels)
}

pub(in super::super) fn check_tiff_compression(
    data: &[u8],
    count: usize,
    expected: u16,
) -> ResultOf<()> {
    let order = Order {
        big: match data.get(..4) {
            Some(b"II\x2a\0") => false,
            Some(b"MM\0\x2a") => true,
            _ => return Err(STATUS_GENERIC_ERROR),
        },
    };
    let mut link = order.long(data.get(4..8).ok_or(STATUS_GENERIC_ERROR)?);
    for _ in 0..count {
        let dir = Directory::parse(data, order, link)?;
        let compression = dir
            .records
            .iter()
            .find(|entry| order.word(entry.as_slice()) == 259);
        let actual = if let Some(entry) = compression {
            if order.word(&entry[2..]) != SHORT || order.long(&entry[4..]) != 1 {
                return Err(STATUS_GENERIC_ERROR);
            }
            order.word(&entry[8..])
        } else {
            1
        };
        if actual != expected {
            return Err(STATUS_GENERIC_ERROR);
        }
        link = dir.next;
    }
    if link != 0 {
        return Err(STATUS_GENERIC_ERROR);
    }
    Ok(())
}

// Append replacement directories, preserving every original offset into the
// image data. Only the previous page's link (or header offset) changes.
fn tiff(data: &mut Vec<u8>, frames: &[EncodingFrame], format: [u8; 16]) -> ResultOf<()> {
    let big = match data.get(..4) {
        Some(b"II\x2a\0") => false,
        Some(b"MM\0\x2a") => true,
        _ => return Err(STATUS_GENERIC_ERROR),
    };
    let order = Order { big };
    let mut link = 4;
    for frame in frames {
        let offset = order.long(data.get(link..link + 4).ok_or(STATUS_GENERIC_ERROR)?);
        let mut root = Directory::parse(data, order, offset)?;
        if root.apply_properties(data, order, &frame.properties, format)? {
            let position = root.write(data, order)?;
            data[link..link + 4].copy_from_slice(&order.l(position as u32));
            link = data.len() - 4;
        } else {
            link = offset as usize + 2 + root.records.len() * 12;
        }
    }
    Ok(())
}

fn has_tiff_tags(frames: &[EncodingFrame], format: [u8; 16]) -> bool {
    frames.iter().any(|frame| {
        frame
            .properties
            .selected(format)
            .any(|p| group(p, format).is_some())
    })
}

fn jpeg_segment(out: &mut Vec<u8>, id: u8, prefix: &[u8], data: &[u8]) -> ResultOf<()> {
    let len = u16::try_from(2 + prefix.len() + data.len()).map_err(|_| STATUS_INVALID_PARAMETER)?;
    push(out, &[0xff, id])?;
    push(out, &len.to_be_bytes())?;
    push(out, prefix)?;
    push(out, data)
}

fn jpeg(out: &mut Vec<u8>, frames: &[EncodingFrame]) -> ResultOf<()> {
    let props = &frames[0].properties;
    let comment = props
        .field(IMAGE_FORMAT_JPEG, USER_COMMENT, ASCII)
        .and_then(text);
    let exif = has_tiff_tags(frames, IMAGE_FORMAT_JPEG);
    if !exif && comment.is_none() {
        return Ok(());
    }
    let mut result = Vec::new();
    let mut src = out.strip_prefix(b"\xff\xd8").ok_or(STATUS_GENERIC_ERROR)?;
    push(&mut result, b"\xff\xd8")?;
    let mut has_exif = false;
    loop {
        let record = src;
        if take(&mut src, 1) != Some(&[0xff][..]) {
            return Err(STATUS_GENERIC_ERROR);
        }
        while src.first() == Some(&0xff) {
            take(&mut src, 1).ok_or(STATUS_GENERIC_ERROR)?;
        }
        let marker = take(&mut src, 1).ok_or(STATUS_GENERIC_ERROR)?[0];
        if marker == 0xda {
            if exif && !has_exif {
                let mut tags = b"II\x2a\0\x08\0\0\0\0\0\0\0\0\0".to_vec();
                tiff(&mut tags, frames, IMAGE_FORMAT_JPEG)?;
                jpeg_segment(&mut result, 0xe1, b"Exif\0\0", &tags)?;
            }
            if let Some(comment) = comment {
                jpeg_segment(&mut result, 0xfe, &[], comment)?;
            }
            push(&mut result, record)?;
            break;
        }
        let size = take(&mut src, 2).ok_or(STATUS_GENERIC_ERROR)?;
        let len = u16::from_be_bytes([size[0], size[1]])
            .checked_sub(2)
            .ok_or(STATUS_GENERIC_ERROR)?;
        let data = take(&mut src, len as usize).ok_or(STATUS_GENERIC_ERROR)?;
        if exif && marker == 0xe1 && !has_exif && data.starts_with(b"Exif\0\0") {
            let mut tags = Vec::new();
            push(&mut tags, &data[6..])?;
            tiff(&mut tags, frames, IMAGE_FORMAT_JPEG)?;
            jpeg_segment(&mut result, 0xe1, b"Exif\0\0", &tags)?;
            has_exif = true;
        } else if !(marker == 0xfe && comment.is_some()) {
            push(&mut result, &record[..record.len() - src.len()])?;
        }
    }
    *out = result;
    Ok(())
}

pub(super) fn write(
    out: &mut Vec<u8>,
    frames: &[EncodingFrame],
    codec: &CodecDesc,
) -> ResultOf<()> {
    let first = frames.first().ok_or(STATUS_INVALID_PARAMETER)?;
    if out.len() > MAX_OWNED_BYTES {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    match codec.format_id {
        IMAGE_FORMAT_PNG => png(out, &first.properties),
        IMAGE_FORMAT_GIF => gif(out, frames.len(), |i| frames.get(i).map(|f| &f.properties)),
        IMAGE_FORMAT_JPEG => jpeg(out, frames),
        IMAGE_FORMAT_TIFF if has_tiff_tags(frames, IMAGE_FORMAT_TIFF) => {
            let mut data = Vec::new();
            push(&mut data, out)?;
            tiff(&mut data, frames, IMAGE_FORMAT_TIFF)?;
            *out = data;
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod tests {
    use super::*;

    fn page(rgb: [u8; 3], items: &[(u16, u16, &[u8])]) -> EncodingFrame {
        let mut properties = Properties::default();
        for &(id, kind, data) in items {
            let mut item = [0u8; HEADER];
            item[..4].copy_from_slice(&u32::from(id).to_le_bytes());
            item[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
            item[8..10].copy_from_slice(&kind.to_le_bytes());
            item[16..24].copy_from_slice(&(data.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                unsafe { properties.set(IMAGE_FORMAT_MEMORY_BMP, item.as_ptr()) },
                STATUS_OK
            );
        }
        let [r, g, b] = rgb;
        EncodingFrame {
            width: 4,
            height: 3,
            format: PIXEL_FORMAT_32BPP_ARGB,
            rgba: [r, g, b, 255].repeat(12),
            xres: 96.0,
            yres: 96.0,
            properties,
        }
    }

    fn codec(format: [u8; 16]) -> &'static CodecDesc {
        BUILTIN_CODECS
            .iter()
            .find(|codec| codec.format_id == format)
            .unwrap()
    }

    fn encode(frames: &[EncodingFrame], format: [u8; 16]) -> Vec<u8> {
        let mut data = Vec::new();
        assert!(apple_imageio::encode_frames(
            &mut data,
            frames,
            codec(format),
            None
        ));
        let mut patched = data.clone();
        postencode(&mut patched, frames, codec(format)).unwrap();
        for i in 0..frames.len() as u32 {
            let before = apple_imageio::decode_frame(&data, i).unwrap();
            let after = apple_imageio::decode_frame(&patched, i).unwrap();
            // Editing resolution metadata may change the decoded DPI.
            assert_eq!(
                (
                    before.width,
                    before.height,
                    before.format,
                    before.raw_format,
                    before.count
                ),
                (
                    after.width,
                    after.height,
                    after.format,
                    after.raw_format,
                    after.count
                ),
            );
            assert_eq!(before.pixels, after.pixels);
        }
        patched
    }

    #[test]
    fn png_chromaticities_use_the_requested_rationals_without_pixel_changes() {
        let ratios = |denominator: u32| {
            SRGB_CHROMATICITIES
                .into_iter()
                .flat_map(|v| [v / (100_000 / denominator), denominator])
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>()
        };
        let values = ratios(10_000);
        let make = |v: &[u8]| {
            page(
                [12, 45, 67],
                &[(0x013e, RATIONAL, &v[..16]), (0x013f, RATIONAL, &v[16..])],
            )
        };
        let data = encode(&[make(&values)], IMAGE_FORMAT_PNG);
        let p = Properties::from_bytes(&data, IMAGE_FORMAT_PNG, 0);
        let scaled = ratios(100_000);
        assert_eq!(
            p.field(IMAGE_FORMAT_PNG, 0x013e, RATIONAL),
            Some(&scaled[..16])
        );
        assert_eq!(
            p.field(IMAGE_FORMAT_PNG, 0x013f, RATIONAL),
            Some(&scaled[16..])
        );
        assert_eq!(data.windows(4).filter(|w| *w == b"cHRM").count(), 1);
        let mut malformed = values.clone();
        malformed[4..8].fill(0);
        let mut collinear = values.clone();
        collinear.copy_within(16..32, 32);
        let mut dst = data.clone();
        for invalid in [
            make(&malformed),
            make(&collinear),
            page([0; 3], &[(0x013e, RATIONAL, &values[..16])]),
            page([0; 3], &[(0x5113, SHORT, &[1, 0])]),
        ] {
            assert_eq!(
                png(&mut dst, &invalid.properties),
                Err(STATUS_INVALID_PARAMETER)
            );
            assert_eq!(dst, data);
        }
    }

    #[test]
    fn png_histogram_scales_large_frequencies_and_keeps_rare_colors() {
        let mut props = page([0; 3], &[(0x5113, SHORT, &[1, 0, 1, 0, 1, 0])]).properties;
        props.raw_format = IMAGE_FORMAT_PNG;
        Arc::make_mut(&mut props.items)[0].edited = false;
        assert_eq!(
            png_histogram(&props, Some(&[0, 1, 1_000_000]))
                .unwrap()
                .unwrap(),
            [0, 0, 0, 1, 255, 255]
        );
        assert_eq!(
            png_histogram(&props, Some(&[5, 2])).unwrap().unwrap(),
            [0, 5, 0, 2]
        );
    }

    #[test]
    fn png_round_trip_keeps_text_time_resolution_and_image_data() {
        let frame = page(
            [12, 45, 67],
            &[
                (0x132, ASCII, b"2026:04:17 08:15:30\0"),
                (0x320, ASCII, b"Test title\0"),
                (0x5111, LONG, &3780u32.to_le_bytes()),
                (0x5112, LONG, &4000u32.to_le_bytes()),
                (USER_COMMENT, ASCII, b"test comment\0"),
            ],
        );
        let data = encode(&[frame], IMAGE_FORMAT_PNG);
        let p = Properties::from_bytes(&data, IMAGE_FORMAT_PNG, 0);
        assert_eq!(
            p.field(IMAGE_FORMAT_PNG, 0x132, ASCII).unwrap(),
            b"2026:04:17 08:15:30\0"
        );
        assert_eq!(
            p.field(IMAGE_FORMAT_PNG, 0x320, ASCII).unwrap(),
            b"Test title\0"
        );
        assert_eq!(
            p.field(IMAGE_FORMAT_PNG, USER_COMMENT, ASCII).unwrap(),
            b"test comment\0"
        );
        assert_eq!(
            p.field(IMAGE_FORMAT_PNG, 0x5111, LONG).unwrap(),
            3780u32.to_le_bytes()
        );
        assert_eq!(
            p.field(IMAGE_FORMAT_PNG, 0x5112, LONG).unwrap(),
            4000u32.to_le_bytes()
        );
        assert_eq!(crc32(b"IEND"), 0xae42_6082);
    }

    #[test]
    fn jpeg_round_trip_keeps_exif_gps_comment_and_quantization() {
        let time = [1, 0, 0, 0, 250, 0, 0, 0];
        let lat = [
            40, 0, 0, 0, 1, 0, 0, 0, 45, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0,
        ];
        let frame = page(
            [74, 25, 90],
            &[
                (0x010f, ASCII, b"Camera\0"),
                (0x829a, RATIONAL, &time),
                (1, ASCII, b"N\0"),
                (2, RATIONAL, &lat),
                (USER_COMMENT, ASCII, b"stored in COM\0"),
            ],
        );
        let data = encode(&[frame], IMAGE_FORMAT_JPEG);
        let p = Properties::from_bytes(&data, IMAGE_FORMAT_JPEG, 0);
        assert_eq!(
            p.field(IMAGE_FORMAT_JPEG, 0x010f, ASCII).unwrap(),
            b"Camera\0"
        );
        assert_eq!(p.field(IMAGE_FORMAT_JPEG, 0x829a, RATIONAL).unwrap(), time);
        assert_eq!(p.field(IMAGE_FORMAT_JPEG, 2, RATIONAL).unwrap(), lat);
        assert_eq!(
            p.field(IMAGE_FORMAT_JPEG, USER_COMMENT, ASCII).unwrap(),
            b"stored in COM\0"
        );
        assert_eq!(
            p.field(IMAGE_FORMAT_JPEG, 0x5091, SHORT).unwrap().len(),
            128
        );
        // Unedited source metadata is not implicitly copied across formats.
        assert!(p.field(IMAGE_FORMAT_PNG, USER_COMMENT, ASCII).is_none());
    }

    #[test]
    fn arbitrary_small_ids_do_not_create_invalid_gps_references() {
        let frame = page(
            [74, 25, 90],
            &[
                (0x010f, ASCII, b"Camera\0"),
                (1, ASCII, b"arbitrary text\0"),
                (3, ASCII, b"N\0"),
                (10, ASCII, b"1\0"),
                (14, ASCII, b"K\0"),
                (29, ASCII, b"not-a-date\0"),
            ],
        );
        assert!(frame.properties.item(1).is_some());
        let data = encode(&[frame], IMAGE_FORMAT_JPEG);
        let props = Properties::from_bytes(&data, IMAGE_FORMAT_JPEG, 0);
        assert!(props.item(0x010f).is_some());
        assert!(props.item(0x8825).is_none());
        for id in [1, 3, 10, 14, 29] {
            assert!(props.item(id).is_none());
        }
    }

    #[test]
    fn tiff_pages_keep_separate_metadata_and_original_strip_offsets() {
        let first = page(
            [255, 10, 45],
            &[
                (0x13b, ASCII, b"first\0"),
                (0x111, LONG, &u32::MAX.to_le_bytes()),
            ],
        );
        let second = page(
            [40, 255, 30],
            &[
                (0x13b, ASCII, b"second\0"),
                (0x11a, RATIONAL, &[72, 0, 0, 0, 1, 0, 0, 0]),
            ],
        );
        let data = encode(&[first, second], IMAGE_FORMAT_TIFF);
        let a = Properties::from_bytes(&data, IMAGE_FORMAT_TIFF, 0);
        let b = Properties::from_bytes(&data, IMAGE_FORMAT_TIFF, 1);
        assert_eq!(
            a.field(IMAGE_FORMAT_TIFF, 0x13b, ASCII).unwrap(),
            b"first\0"
        );
        assert_eq!(
            b.field(IMAGE_FORMAT_TIFF, 0x13b, ASCII).unwrap(),
            b"second\0"
        );
        assert_eq!(
            b.field(IMAGE_FORMAT_TIFF, 0x11a, RATIONAL).unwrap(),
            [72, 0, 0, 0, 1, 0, 0, 0]
        );
        assert_ne!(
            a.item(0x111).unwrap().data.as_slice(),
            u32::MAX.to_le_bytes()
        );
    }

    #[test]
    fn gif_round_trip_keeps_frame_controls_and_multiblock_comment() {
        let comment = vec![b'Q'; 420];
        let first = page(
            [200, 40, 30],
            &[
                (FRAME_DELAY, LONG, &[15, 0, 0, 0, 30, 0, 0, 0]),
                (LOOP_COUNT, SHORT, &[3, 0]),
                (USER_COMMENT, ASCII, &comment),
            ],
        );
        let second = page([30, 40, 200], &[]);
        let data = encode(&[first, second], IMAGE_FORMAT_GIF);
        let p = Properties::from_bytes(&data, IMAGE_FORMAT_GIF, 0);
        assert_eq!(
            p.field(IMAGE_FORMAT_GIF, FRAME_DELAY, LONG).unwrap(),
            [15, 0, 0, 0, 30, 0, 0, 0]
        );
        assert_eq!(
            p.field(IMAGE_FORMAT_GIF, LOOP_COUNT, SHORT).unwrap(),
            [3, 0]
        );
        assert_eq!(
            text(p.field(IMAGE_FORMAT_GIF, USER_COMMENT, ASCII).unwrap()).unwrap(),
            comment
        );
    }

    #[test]
    fn oversized_jpeg_comment_rejects_without_partial_output() {
        let frames = [page(
            [15, 35, 55],
            &[(USER_COMMENT, ASCII, &vec![b'z'; 65536])],
        )];
        let mut data = Vec::new();
        let codec = codec(IMAGE_FORMAT_JPEG);
        assert!(apple_imageio::encode_frames(
            &mut data, &frames, codec, None
        ));
        let original = data.clone();
        assert_eq!(
            postencode(&mut data, &frames, codec),
            Err(STATUS_INVALID_PARAMETER)
        );
        assert_eq!(data, original);
    }
}
