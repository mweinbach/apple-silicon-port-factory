//! Image metadata and Win64 PropertyItem marshalling. Adapted from Wine
//! 12.0-rc2 dlls/gdiplus/{image,tests/image}.c and include/gdiplusimaging.h,
//! copyright (C) 2007 Google (Evan Stade), 2012, 2016 Dmitry Timoshkov
//! and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32::guest_buffer;

type Handle = *mut c_void;
const PROPERTY_NOT_FOUND: GpStatus = 19;
const PROPERTY_NOT_SUPPORTED: GpStatus = 20;

// Win64 PropertyItem has DWORD id, DWORD length, WORD type, six padding
// bytes, and a pointer at offset 16. A caller can supply an unaligned buffer.
const HEADER: usize = 24;
const BYTE: u16 = 1;
const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const RATIONAL: u16 = 5;
const FRAME_DELAY: u16 = 0x5100;
const LOOP_COUNT: u16 = 0x5101;
const GLOBAL_PALETTE: u16 = 0x5102;
const INDEX_BACKGROUND: u16 = 0x5103;
const INDEX_TRANSPARENT: u16 = 0x5104;
const USER_COMMENT: u16 = 0x9286;
const PNG_TEXT: [(&[u8], u16); 7] = [
    (b"Title", 0x0320),
    (b"Author", 0x013b),
    (b"Description", 0x010e),
    (b"Copyright", 0x8298),
    (b"Software", 0x0131),
    (b"Source", 0x0110),
    (b"Comment", USER_COMMENT),
];

mod encode;
pub(super) use encode::{
    check_tiff_compression, crc32, gif_single as postencode_gif,
    indexed_tiff as encode_indexed_tiff, png as postencode_png,
    png_with_histogram as postencode_indexed_png,
};

pub(super) fn postencode(
    out: &mut Vec<u8>,
    frames: &[EncodingFrame],
    codec: &CodecDesc,
) -> Result<(), GpStatus> {
    encode::write(out, frames, codec)
}

fn unit_size(kind: u16) -> Option<usize> {
    // TIFF types include signed integers, signed rationals, float and double.
    match kind {
        BYTE | ASCII | 6 | 7 => Some(1),
        SHORT | 8 => Some(2),
        LONG | 9 | 11 => Some(4),
        RATIONAL | 10 | 12 => Some(8),
        _ => None,
    }
}

#[derive(Clone)]
struct Property {
    id: u32,
    kind: u16,
    data: Arc<Vec<u8>>,
    edited: bool,
}

impl Property {
    fn size(&self) -> usize {
        HEADER + self.data.len()
    }

    // The caller has validated the full output span, including all headers.
    unsafe fn write(&self, header: *mut u8, data: *mut u8) {
        header.cast::<u32>().write_unaligned(self.id);
        header
            .add(4)
            .cast::<u32>()
            .write_unaligned(self.data.len() as u32);
        header.add(8).cast::<u16>().write_unaligned(self.kind);
        header.add(16).cast::<*mut u8>().write_unaligned(data);
        std::ptr::copy_nonoverlapping(self.data.as_ptr(), data, self.data.len());
    }
}

#[derive(Clone, Default)]
pub(super) struct Properties {
    // Immutable payloads can be shared across image clones. Editing one
    // image only detaches the item list and the value being replaced.
    items: Arc<Vec<Property>>,
    bytes: usize,
    // Enumeration by FindFirst/NextImageItem is independent of property
    // edits. Keep original payloads in file order including duplicates.
    source: Arc<Vec<SourceItem>>,
    source_bytes: usize,
    raw_format: [u8; 16],
    source_frame: u32,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) enum TiffSamples<'a> {
    Gray { bits: u16, white_zero: bool },
    Indexed { bits: u16, map: &'a [u8] },
}

impl Properties {
    pub(super) fn from_bytes(bytes: &[u8], raw_format: [u8; 16], frame: u32) -> Self {
        let mut reader = MetadataReader::default();
        reader.properties.raw_format = raw_format;
        reader.properties.source_frame = frame;
        if bytes.len() <= MAX_OWNED_BYTES {
            match raw_format {
                IMAGE_FORMAT_TIFF => reader.tiff(bytes, frame),
                IMAGE_FORMAT_JPEG => reader.jpeg(bytes),
                IMAGE_FORMAT_PNG => reader.png(bytes),
                IMAGE_FORMAT_GIF => reader.gif(bytes),
                _ => None,
            };
        }
        reader.properties
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(super) fn tiff_samples(&self) -> Option<TiffSamples<'_>> {
        let word = |id, default| match self.item(id) {
            Some(p) if p.kind == SHORT => Some(u16::from_le_bytes(p.data[..].try_into().ok()?)),
            Some(_) => None,
            None => default,
        };
        // Single-sample strips only. Both BitsPerSample and SamplesPerPixel
        // default to one if omitted from a baseline TIFF directory.
        if self.raw_format != IMAGE_FORMAT_TIFF || word(0x0115, Some(1))? != 1 {
            return None;
        }
        let bits = word(0x0102, Some(1))?;
        match word(0x0106, None)? {
            kind @ (0 | 1) if matches!(bits, 1 | 8) => Some(TiffSamples::Gray {
                bits,
                white_zero: kind == 0,
            }),
            3 if matches!(bits, 1 | 2 | 4 | 8) => {
                let table = self.item(0x0140)?;
                (table.kind == SHORT && table.data.len() == (6usize << bits)).then_some(
                    TiffSamples::Indexed {
                        bits,
                        map: table.data.as_slice(),
                    },
                )
            }
            _ => None,
        }
    }

    fn item(&self, id: u32) -> Option<&Property> {
        self.items.iter().find(|item| item.id == id)
    }

    unsafe fn set(&mut self, format: [u8; 16], header: *const u8) -> GpStatus {
        if !guest_buffer(header, HEADER, false) {
            return STATUS_INVALID_PARAMETER;
        }
        let id = header.cast::<u32>().read_unaligned();
        let len = header.add(4).cast::<u32>().read_unaligned() as usize;
        let kind = header.add(8).cast::<u16>().read_unaligned();
        let src = header.add(16).cast::<*const u8>().read_unaligned();
        // GDI+ accepts in-memory edits on scan0 and BMP images as well.
        // An icon does not support a property collection.
        if format == frames::ICON {
            return PROPERTY_NOT_SUPPORTED;
        }
        if len == 0 || src.is_null() || !unit_size(kind).is_some_and(|n| len % n == 0) {
            return STATUS_INVALID_PARAMETER;
        }
        let index = self.items.iter().position(|item| item.id == id);
        let old_size = index.map_or(0, |i| self.items[i].size());
        let bytes = self.bytes - old_size + HEADER + len;
        if bytes + self.source_bytes > MAX_OWNED_BYTES {
            return STATUS_OUT_OF_MEMORY;
        }
        if !guest_buffer(src, len, false) {
            return STATUS_INVALID_PARAMETER;
        }
        let mut data = Vec::new();
        if data.try_reserve_exact(len).is_err() {
            return STATUS_OUT_OF_MEMORY;
        }
        std::ptr::copy_nonoverlapping(src, data.as_mut_ptr(), len);
        data.set_len(len);
        let value = Property {
            id,
            kind,
            data: Arc::new(data),
            edited: true,
        };
        let items = Arc::make_mut(&mut self.items);
        if let Some(i) = index {
            items[i] = value;
        } else {
            if items.try_reserve(1).is_err() {
                return STATUS_OUT_OF_MEMORY;
            }
            items.push(value);
        }
        self.bytes = bytes;
        STATUS_OK
    }
}

fn with_image(
    image: Handle,
    metafile_status: GpStatus,
    op: impl FnOnce(&mut GpImageObj) -> GpStatus,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_image(image) else {
        return if metafile::get(image).is_some() {
            metafile_status
        } else {
            STATUS_INVALID_PARAMETER
        };
    };
    let mut image = entry.lock().unwrap_or_else(|e| e.into_inner());
    op(&mut image)
}

pub unsafe extern "win64" fn GdipGetPropertyCount(image: Handle, count: *mut u32) -> GpStatus {
    let mut value = 0;
    let status = with_image(image, STATUS_OK, |image| {
        value = image.properties.items.len() as u32;
        STATUS_OK
    });
    if status != STATUS_OK {
        return status;
    }
    if !guest_buffer(count, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    count.write_unaligned(value);
    STATUS_OK
}

// Wine's test_image_properties expects a zero count for metafiles, but the
// individual and bulk queries return NotImplemented even for empty lists.
fn metafile_query(invalid: bool) -> GpStatus {
    if invalid {
        STATUS_INVALID_PARAMETER
    } else {
        STATUS_NOT_IMPLEMENTED
    }
}

pub unsafe extern "win64" fn GdipGetPropertyIdList(
    image: Handle,
    count: u32,
    ids: *mut u32,
) -> GpStatus {
    with_image(image, metafile_query(ids.is_null()), |image| {
        let items = &image.properties.items;
        if ids.is_null() || count as usize != items.len() || !guest_buffer(ids, items.len(), true) {
            return STATUS_INVALID_PARAMETER;
        }
        for (i, item) in items.iter().enumerate() {
            ids.add(i).write_unaligned(item.id);
        }
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPropertyItemSize(
    image: Handle,
    id: u32,
    size: *mut u32,
) -> GpStatus {
    with_image(image, metafile_query(size.is_null()), |image| {
        if !guest_buffer(size, 1, true) {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(item) = image.properties.item(id) else {
            return PROPERTY_NOT_FOUND;
        };
        size.write_unaligned(item.size() as u32);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPropertyItem(
    image: Handle,
    id: u32,
    size: u32,
    out: *mut u8,
) -> GpStatus {
    with_image(image, metafile_query(out.is_null()), |image| {
        if out.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(item) = image.properties.item(id) else {
            return PROPERTY_NOT_FOUND;
        };
        if size as usize != item.size() || !guest_buffer(out, item.size(), true) {
            return STATUS_INVALID_PARAMETER;
        }
        item.write(out, out.add(HEADER));
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipGetPropertySize(
    image: Handle,
    size: *mut u32,
    count: *mut u32,
) -> GpStatus {
    with_image(
        image,
        metafile_query(size.is_null() || count.is_null()),
        |image| {
            if !guest_buffer(size, 1, true) || !guest_buffer(count, 1, true) {
                return STATUS_INVALID_PARAMETER;
            }
            count.write_unaligned(image.properties.items.len() as u32);
            size.write_unaligned(image.properties.bytes as u32);
            STATUS_OK
        },
    )
}

pub unsafe extern "win64" fn GdipGetAllPropertyItems(
    image: Handle,
    size: u32,
    count: u32,
    out: *mut u8,
) -> GpStatus {
    with_image(image, metafile_query(out.is_null()), |image| {
        let properties = &image.properties;
        if out.is_null()
            || size as usize != properties.bytes
            || count as usize != properties.items.len()
            || !guest_buffer(out, properties.bytes, true)
        {
            return STATUS_INVALID_PARAMETER;
        }
        if count == 0 {
            return STATUS_GENERIC_ERROR;
        }
        // All headers precede the tightly packed payloads. A one-byte field
        // can therefore leave even a LONG or RATIONAL value unaligned.
        let mut data = out.add(HEADER * count as usize);
        for (i, item) in properties.items.iter().enumerate() {
            item.write(out.add(HEADER * i), data);
            data = data.add(item.data.len());
        }
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipSetPropertyItem(image: Handle, item: *const u8) -> GpStatus {
    with_image(
        image,
        if item.is_null() {
            STATUS_INVALID_PARAMETER
        } else {
            PROPERTY_NOT_SUPPORTED
        },
        |image| image.properties.set(image.raw_format, item),
    )
}

pub unsafe extern "win64" fn GdipRemovePropertyItem(image: Handle, id: u32) -> GpStatus {
    with_image(image, PROPERTY_NOT_SUPPORTED, |image| {
        let Properties { items, bytes, .. } = &mut image.properties;
        if items.is_empty() {
            return STATUS_GENERIC_ERROR;
        }
        let Some(i) = items.iter().position(|item| item.id == id) else {
            return PROPERTY_NOT_FOUND;
        };
        *bytes -= Arc::make_mut(items).remove(i).size();
        STATUS_OK
    })
}

// ImageItemData is a different Win64 structure from PropertyItem. Its
// 40 bytes hold Size, Position, Desc, DescSize, padding, Data, DataSize
// and Cookie. The cookie is an opaque, one-based index, never a host address.
const ITEM_SIZE: usize = 40;
const AFTER_HEADER: u32 = 0;
const AFTER_PALETTE: u32 = 1;
const AFTER_BITS: u32 = 2;

struct SourceItem {
    description: [u8; 11],
    position: u32,
    data: Vec<u8>,
}

enum SourceOp {
    First,
    Next,
    Read,
}

unsafe fn source_item(image: Handle, item: *mut u8, op: SourceOp) -> GpStatus {
    with_image(
        image,
        if item.is_null() {
            STATUS_INVALID_PARAMETER
        } else {
            PROPERTY_NOT_SUPPORTED
        },
        |image| {
            if !guest_buffer(item, ITEM_SIZE, false)
                || !guest_buffer(item, ITEM_SIZE, true)
                || item.cast::<u32>().read_unaligned() as usize != ITEM_SIZE
            {
                return STATUS_INVALID_PARAMETER;
            }
            let width = match image.raw_format {
                IMAGE_FORMAT_JPEG => 1,
                IMAGE_FORMAT_PNG => 4,
                IMAGE_FORMAT_GIF => 11,
                _ => return PROPERTY_NOT_SUPPORTED,
            };
            let desc = item.add(8).cast::<*mut u8>().read_unaligned();
            let desc_size = item.add(16).cast::<u32>();
            let data_size = item.add(32).cast::<u32>();
            let cookie = item.add(36).cast::<u32>();
            if desc.is_null() {
                return STATUS_INVALID_PARAMETER;
            }
            if (desc_size.read_unaligned() as usize) < width {
                desc_size.write_unaligned(width as u32);
                return STATUS_INSUFFICIENT_BUFFER;
            }
            let items = &image.properties.source;
            if matches!(op, SourceOp::Read) {
                if !guest_buffer(desc, width, false) {
                    return STATUS_INVALID_PARAMETER;
                }
                let mut description = [0; 11];
                std::ptr::copy_nonoverlapping(desc, description.as_mut_ptr(), width);
                let current = cookie.read_unaligned() as usize;
                let entry = if current == 0 {
                    // A direct description lookup is also valid before enumeration.
                    items.iter().find(|entry| entry.description == description)
                } else {
                    items
                        .get(current - 1)
                        .filter(|entry| entry.description == description)
                };
                let Some(entry) = entry else {
                    return PROPERTY_NOT_FOUND;
                };
                let data = item.add(24).cast::<*mut u8>().read_unaligned();
                let len = entry.data.len();
                if !data.is_null() {
                    if (data_size.read_unaligned() as usize) < len {
                        data_size.write_unaligned(len as u32);
                        return STATUS_INSUFFICIENT_BUFFER;
                    }
                    if !guest_buffer(data, len, true) {
                        return STATUS_INVALID_PARAMETER;
                    }
                    std::ptr::copy_nonoverlapping(entry.data.as_ptr(), data, len);
                }
                data_size.write_unaligned(len as u32);
                return STATUS_OK;
            }
            let index = if matches!(op, SourceOp::First) {
                0
            } else {
                let previous = cookie.read_unaligned() as usize;
                if previous == 0 {
                    return STATUS_INVALID_PARAMETER;
                }
                previous
            };
            let Some(entry) = items.get(index) else {
                return PROPERTY_NOT_FOUND;
            };
            if !guest_buffer(desc, width, true) {
                return STATUS_INVALID_PARAMETER;
            }
            std::ptr::copy_nonoverlapping(entry.description.as_ptr(), desc, width);
            item.add(4).cast::<u32>().write_unaligned(entry.position);
            desc_size.write_unaligned(width as u32);
            data_size.write_unaligned(entry.data.len() as u32);
            cookie.write_unaligned((index + 1) as u32);
            STATUS_OK
        },
    )
}

pub unsafe extern "win64" fn GdipFindFirstImageItem(image: Handle, item: *mut u8) -> GpStatus {
    source_item(image, item, SourceOp::First)
}

// Wine's .spec leaves this slot as a stub. The SDK and gdiplusflat.h
// declare the same two-pointer ABI for both Find operations.
pub unsafe extern "win64" fn GdipFindNextImageItem(image: Handle, item: *mut u8) -> GpStatus {
    source_item(image, item, SourceOp::Next)
}

pub unsafe extern "win64" fn GdipGetImageItemData(image: Handle, item: *mut u8) -> GpStatus {
    source_item(image, item, SourceOp::Read)
}

pub(super) fn take<'a>(bytes: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
    let result = bytes.get(..count)?;
    *bytes = &bytes[count..];
    Some(result)
}

#[derive(Default)]
struct MetadataReader {
    properties: Properties,
    seen: HashSet<u16>,
}

impl MetadataReader {
    fn source(&mut self, desc: &[u8], position: u32, payload: &[u8]) {
        let bytes =
            self.properties.source_bytes + std::mem::size_of::<SourceItem>() + payload.len();
        if desc.len() > 11 || bytes + self.properties.bytes > MAX_OWNED_BYTES {
            return;
        }
        // The reader owns the sole reference until decoding completes.
        let Some(items) = Arc::get_mut(&mut self.properties.source) else {
            return;
        };
        let mut data = Vec::new();
        if items.try_reserve(1).is_err() || data.try_reserve_exact(payload.len()).is_err() {
            return;
        }
        let mut description = [0; 11];
        description[..desc.len()].copy_from_slice(desc);
        data.extend_from_slice(payload);
        items.push(SourceItem {
            description,
            position,
            data,
        });
        self.properties.source_bytes = bytes;
    }

    // Only the first occurrence of each tag is exposed. Check the aggregate
    // before copying, since many TIFF tags can reference the same byte range.
    fn add(&mut self, id: u16, kind: u16, data: &[u8], big_endian: bool) {
        if self.seen.contains(&id) || data.is_empty() {
            return;
        }
        let nul = kind == ASCII && data.last() != Some(&0);
        let len = data.len() + usize::from(nul);
        let bytes = self.properties.bytes + HEADER + len;
        if bytes + self.properties.source_bytes > MAX_OWNED_BYTES {
            return;
        }
        let mut value = Vec::new();
        if value.try_reserve_exact(len).is_err() {
            return;
        }
        value.extend_from_slice(data);
        if nul {
            value.push(0);
        }
        if big_endian {
            swap_words(kind, &mut value);
        }
        let items = Arc::make_mut(&mut self.properties.items);
        if items.try_reserve(1).is_err() || self.seen.try_reserve(1).is_err() {
            return;
        }
        self.seen.insert(id);
        items.push(Property {
            id: u32::from(id),
            kind,
            data: Arc::new(value),
            edited: false,
        });
        self.properties.bytes = bytes;
    }

    fn gif(&mut self, mut src: &[u8]) -> Option<()> {
        let header = take(&mut src, 13)?;
        if !matches!(&header[..6], b"GIF87a" | b"GIF89a") {
            return None;
        }
        let palette = take(&mut src, gif_table_size(header[10]))?;
        let mut delays = Vec::new();
        let mut delay = 0;
        let mut loops = None;
        let mut comment = None;
        let mut transparent = None;
        loop {
            match take(&mut src, 1)?[0] {
                0x3b => break,
                0x2c => {
                    let descriptor = take(&mut src, 9)?;
                    take(&mut src, gif_table_size(descriptor[8]))?;
                    take(&mut src, 1)?; // LZW minimum code size
                    while gif_block(&mut src)?.is_some() {}
                    // Wine's tests show the last delay is retained when a
                    // subsequent frame omits the graphics control extension.
                    delays.try_reserve(4).ok()?;
                    delays.extend_from_slice(&u32::to_le_bytes(delay));
                }
                0x21 => {
                    let label = take(&mut src, 1)?[0];
                    let mut part = 0;
                    let mut app = None;
                    let mut payload = Vec::new();
                    while let Some(block) = gif_block(&mut src)? {
                        match (label, part) {
                            (0xf9, 0) if block.len() == 4 => {
                                delay = u16::from_le_bytes([block[1], block[2]]) as u32;
                                // The transparency property is always taken
                                // from frame zero, even on an active later frame.
                                if delays.is_empty() {
                                    transparent = (block[0] & 1 != 0).then_some(block[3]);
                                }
                            }
                            (0xff, 0) if block.len() == 11 => app = Some(block),
                            (0xff, _) if app.is_some() => {
                                payload.try_reserve(block.len()).ok()?;
                                payload.extend_from_slice(block);
                            }
                            (0xfe, _) if comment.is_none() => {
                                payload.try_reserve(block.len()).ok()?;
                                payload.extend_from_slice(block);
                            }
                            _ => {}
                        }
                        part += 1;
                    }
                    if let Some(name) = app {
                        let position = if delays.is_empty() {
                            AFTER_HEADER
                        } else {
                            AFTER_BITS
                        };
                        self.source(name, position, &payload);
                        if matches!(name, b"NETSCAPE2.0" | b"ANIMEXTS1.0")
                            && loops.is_none()
                            && payload.len() == 3
                            && payload[0] == 1
                        {
                            loops = Some([payload[1], payload[2]]);
                        }
                    } else if !payload.is_empty() {
                        comment = Some(payload);
                    }
                }
                _ => return None,
            }
        }
        if delays.is_empty() {
            return None;
        }
        self.add(FRAME_DELAY, LONG, &delays, false);
        if let Some(text) = comment {
            self.add(USER_COMMENT, ASCII, &text, false);
        }
        self.add(LOOP_COUNT, SHORT, &loops.unwrap_or([1, 0]), false);
        if !palette.is_empty() {
            self.add(GLOBAL_PALETTE, BYTE, palette, false);
            self.add(INDEX_BACKGROUND, BYTE, &header[11..12], false);
        }
        if let Some(index) = transparent {
            self.add(INDEX_TRANSPARENT, BYTE, &[index], false);
        }
        Some(())
    }

    fn tiff(&mut self, src: &[u8], frame: u32) -> Option<()> {
        let big = match src.get(..4)? {
            b"II\x2a\0" => false,
            b"MM\0\x2a" => true,
            _ => return None,
        };
        let word = |data: &[u8]| {
            let bytes = [data[0], data[1]];
            if big {
                u16::from_be_bytes(bytes)
            } else {
                u16::from_le_bytes(bytes)
            }
        };
        let dword = |data: &[u8]| {
            let bytes = [data[0], data[1], data[2], data[3]];
            if big {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            }
        };
        let directory = |offset: u32| {
            if offset < 8 {
                return None;
            }
            let mut cur = src.get(offset as usize..)?;
            let count = word(take(&mut cur, 2)?);
            let fields = take(&mut cur, usize::from(count) * 12)?;
            let next = cur.get(..4).map_or(0, dword);
            Some((fields, next))
        };
        let mut current = dword(src.get(4..8)?);
        let mut visited = HashSet::new();
        for _ in 0..frame {
            visited.try_reserve(1).ok()?;
            if !visited.insert(current) {
                return None;
            }
            current = directory(current)?.1;
        }
        if visited.contains(&current) {
            return None;
        }

        // Walk the selected page and at most its Exif and GPS subdirectories.
        // Never follow thumbnail chains or arbitrary recursive pointers.
        let mut directories = [current, 0, 0];
        for i in 0..directories.len() {
            let Some((fields, _)) = directory(directories[i]) else {
                continue;
            };
            for field in fields.chunks_exact(12) {
                let id = word(field);
                let kind = word(&field[2..]);
                let count = dword(&field[4..]) as usize;
                let Some(width) = unit_size(kind) else {
                    continue;
                };
                let Some(len) = count.checked_mul(width) else {
                    continue;
                };
                let data = if len <= 4 {
                    &field[8..8 + len]
                } else {
                    let offset = dword(&field[8..]) as usize;
                    let Some(data) = src.get(offset..).and_then(|tail| tail.get(..len)) else {
                        continue;
                    };
                    data
                };
                if i == 0 && kind == LONG && count == 1 {
                    match id {
                        0x8769 => directories[1] = dword(data),
                        0x8825 => directories[2] = dword(data),
                        _ => {}
                    }
                }
                self.add(id, kind, data, big);
            }
        }
        Some(())
    }

    fn jpeg(&mut self, src: &[u8]) -> Option<()> {
        let mut src = src.strip_prefix(b"\xff\xd8")?;
        let mut tables = [None, None];
        let mut exif = false;
        while !src.is_empty() {
            if take(&mut src, 1)?[0] != 0xff {
                break;
            }
            while src.first() == Some(&0xff) {
                take(&mut src, 1)?;
            }
            let marker = take(&mut src, 1)?[0];
            match marker {
                0xd9 | 0xda => break, // End of image or start of entropy data
                0x01 | 0xd0..=0xd8 => continue,
                _ => {}
            }
            let len = u16::from_be_bytes(take(&mut src, 2)?.try_into().ok()?);
            let mut segment = take(&mut src, usize::from(len.checked_sub(2)?))?;
            if matches!(marker, 0xe0..=0xef | 0xfe) {
                self.source(&[marker], AFTER_HEADER, segment);
            }
            match marker {
                0xe1 if !exif => {
                    if let Some(tiff) = segment.strip_prefix(b"Exif\0\0") {
                        exif = self.tiff(tiff, 0).is_some();
                    }
                }
                0xfe => self.add(USER_COMMENT, ASCII, segment, false),
                0xdb => {
                    while !segment.is_empty() {
                        let spec = take(&mut segment, 1)?[0];
                        let precision = match spec >> 4 {
                            0 => 1,
                            1 => 2,
                            _ => break,
                        };
                        let data = take(&mut segment, precision * 64)?;
                        if let Some(slot) = tables.get_mut(usize::from(spec & 15)) {
                            *slot = Some(jpeg_table(data, precision));
                        }
                    }
                }
                _ => {}
            }
        }
        // Both quantization tables are required by GDI+, even for a JPEG
        // using a single table. Do not invent a missing chrominance table.
        if let [Some(luma), Some(chroma)] = tables {
            self.add(0x5091, SHORT, &chroma, false);
            self.add(0x5090, SHORT, &luma, false);
        }
        Some(())
    }

    fn png(&mut self, src: &[u8]) -> Option<()> {
        let mut src = src.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
        let mut resolution = None;
        let mut position = AFTER_HEADER;
        let mut header = false;
        let mut exif = false;
        while !src.is_empty() {
            let len = u32::from_be_bytes(take(&mut src, 4)?.try_into().ok()?);
            let kind = take(&mut src, 4)?;
            let data = take(&mut src, len as usize)?;
            // CRC validation belongs to the image decoder.
            take(&mut src, 4)?;
            // Ancillary PNG chunk names begin with a lowercase letter.
            // Exclude APNG's compressed frame bytes from custom metadata.
            if kind[0].is_ascii_lowercase() && kind != b"fdAT" {
                self.source(kind, position, data);
            }
            match kind {
                b"IHDR" if len == 13 => header = true,
                b"PLTE" => position = AFTER_PALETTE,
                b"IDAT" => position = AFTER_BITS,
                b"IEND" => break,
                b"pHYs" if len == 9 && data[8] == 1 && resolution.is_none() => {
                    resolution = Some(&data[..8]);
                }
                b"tEXt" => {
                    let Some(i) = data.iter().position(|&c| c == 0) else {
                        continue;
                    };
                    if let Some(&(_, id)) = PNG_TEXT.iter().find(|(name, _)| *name == &data[..i]) {
                        self.add(id, ASCII, &data[i + 1..], false);
                    }
                }
                b"tIME" if len == 7 => {
                    let year = u16::from_be_bytes([data[0], data[1]]);
                    let date = format!(
                        "{year:04}:{:02}:{:02} {:02}:{:02}:{:02}",
                        data[2], data[3], data[4], data[5], data[6]
                    );
                    if date.len() == 19 {
                        self.add(0x0132, ASCII, date.as_bytes(), false);
                    }
                }
                b"gAMA" if len == 4 => {
                    let mut gamma = [0u8; 8];
                    gamma[..4].copy_from_slice(&100_000u32.to_be_bytes());
                    gamma[4..].copy_from_slice(data);
                    self.add(0x0301, RATIONAL, &gamma, true);
                }
                b"cHRM" if len == 32 => {
                    let mut values = [0u8; 64];
                    for (num, dst) in data.chunks_exact(4).zip(values.chunks_exact_mut(8)) {
                        dst[..4].copy_from_slice(num);
                        dst[4..].copy_from_slice(&100_000u32.to_be_bytes());
                    }
                    self.add(0x013e, RATIONAL, &values[..16], true);
                    self.add(0x013f, RATIONAL, &values[16..], true);
                }
                b"hIST" if len <= 512 && len % 2 == 0 => self.add(0x5113, SHORT, data, true),
                b"eXIf" if !exif => {
                    exif = self.tiff(data, 0).is_some();
                }
                _ => {}
            }
        }
        if header {
            // GDI+ exposes a metric unit and two zero counts when pHYs
            // doesn't specify a physical resolution.
            let counts = resolution.unwrap_or(&[0; 8]);
            self.add(0x5110, BYTE, &[1], false);
            self.add(0x5111, LONG, &counts[..4], true);
            self.add(0x5112, LONG, &counts[4..], true);
        }
        Some(())
    }
}

fn swap_words(kind: u16, value: &mut [u8]) {
    // A rational is two DWORDs, not a single eight-byte integer.
    let width = match kind {
        SHORT | 8 => 2,
        LONG | RATIONAL | 9..=11 => 4,
        12 => 8,
        _ => 1,
    };
    if width > 1 {
        for word in value.chunks_exact_mut(width) {
            word.reverse();
        }
    }
}

pub(super) fn gif_table_size(flags: u8) -> usize {
    if flags & 0x80 == 0 {
        0
    } else {
        6 << (flags & 7)
    }
}

pub(super) fn gif_block<'a>(src: &mut &'a [u8]) -> Option<Option<&'a [u8]>> {
    let len = take(src, 1)?[0];
    if len == 0 {
        Some(None)
    } else {
        Some(Some(take(src, usize::from(len))?))
    }
}

fn jpeg_table(data: &[u8], precision: usize) -> [u8; 128] {
    // DQT stores the coefficients in zigzag order. Materialize an 8x8
    // array of Win64 unsigned shorts in row order.
    const INDEX: [usize; 64] = [
        0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27,
        20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
        58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
    ];
    let mut table = [0; 128];
    for (i, src) in INDEX.into_iter().zip(data.chunks_exact(precision)) {
        table[2 * i] = src[precision - 1];
        if precision == 2 {
            table[2 * i + 1] = src[0];
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    // A two-frame, one-pixel GIF. Its first comment spans two data blocks.
    const GIF: &[u8] = b"GIF89a\x01\0\x01\0\x80\x01\0\xff\0\0\0\xff\0\
        \x21\xff\x0bNETSCAPE2.0\x03\x01\x07\0\0\
        \x21\xfe\x02ab\x01c\0\
        \x21\xf9\x04\x05\x0a\0\x01\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0\
        \x21\xf9\x04\x04\x14\0\0\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x4c\x01\0\x3b";

    fn value(p: &Properties, id: u32, kind: u16) -> &[u8] {
        let item = p.item(id).unwrap();
        assert_eq!(item.kind, kind);
        item.data.as_slice()
    }

    #[test]
    fn gif_reads_animation_properties_in_win64_order() {
        let p = Properties::from_bytes(GIF, IMAGE_FORMAT_GIF, 1);
        assert_eq!(
            p.items.iter().map(|v| v.id).collect::<Vec<_>>(),
            [0x5100, 0x9286, 0x5101, 0x5102, 0x5103, 0x5104]
        );
        assert_eq!(value(&p, 0x5100, LONG), [10, 0, 0, 0, 20, 0, 0, 0]);
        assert_eq!(value(&p, 0x9286, ASCII), b"abc\0");
        assert_eq!(value(&p, 0x5101, SHORT), [7, 0]);
        assert_eq!(value(&p, 0x5102, BYTE), [255, 0, 0, 0, 255, 0]);
        assert_eq!(value(&p, 0x5103, BYTE), [1]);
        assert_eq!(value(&p, 0x5104, BYTE), [1]);
        assert_eq!(p.bytes, HEADER * 6 + 22);
        assert_eq!(p.source.len(), 1);
        assert_eq!(&p.source[0].description, b"NETSCAPE2.0");
        assert_eq!(p.source[0].data, [1, 7, 0]);
        for len in 0..GIF.len() {
            assert!(Properties::from_bytes(&GIF[..len], IMAGE_FORMAT_GIF, 0)
                .items
                .is_empty());
        }
    }

    fn tiff() -> Vec<u8> {
        // A big-endian two-page directory chain, including an Exif sub-IFD.
        // The second page has a different orientation.
        let mut src = b"MM\0\x2a\0\0\0\x08".to_vec();
        for (fields, next) in [
            (
                &[(0x0112u16, SHORT, 1u32, 6u32 << 16), (0x8769, LONG, 1, 38)][..],
                56u32,
            ),
            (&[(0x920a, RATIONAL, 1, 74)][..], 0),
            (&[(0x0112, SHORT, 1, 3 << 16)][..], 0),
        ] {
            src.extend_from_slice(&(fields.len() as u16).to_be_bytes());
            for &(id, kind, count, data) in fields {
                src.extend_from_slice(&id.to_be_bytes());
                src.extend_from_slice(&kind.to_be_bytes());
                src.extend_from_slice(&count.to_be_bytes());
                src.extend_from_slice(&data.to_be_bytes());
            }
            src.extend_from_slice(&next.to_be_bytes());
        }
        src.extend_from_slice(&[0, 0, 1, 44, 0, 0, 0, 10]);
        src
    }

    #[test]
    fn tiff_follows_selected_page_and_only_in_range_subdirectories() {
        let mut src = tiff();
        let p = Properties::from_bytes(&src, IMAGE_FORMAT_TIFF, 0);
        assert_eq!(value(&p, 0x112, SHORT), [6, 0]);
        assert_eq!(value(&p, 0x920a, RATIONAL), [44, 1, 0, 0, 10, 0, 0, 0]);
        let p = Properties::from_bytes(&src, IMAGE_FORMAT_TIFF, 1);
        assert_eq!(value(&p, 0x112, SHORT), [3, 0]);
        assert_eq!(p.items.len(), 1);
        src[48..52].fill(0xff);
        src[34..38].copy_from_slice(&8u32.to_be_bytes());
        let p = Properties::from_bytes(&src, IMAGE_FORMAT_TIFF, 0);
        assert!(p.item(0x920a).is_none());
        assert_eq!(value(&p, 0x112, SHORT), [6, 0]);
        assert!(Properties::from_bytes(&src, IMAGE_FORMAT_TIFF, u32::MAX)
            .items
            .is_empty());
    }

    #[test]
    fn jpeg_reads_exif_comment_and_both_dqt_precisions() {
        let mut src = b"\xff\xd8\xff\xfe\x00\x05tag\xff\xe1".to_vec();
        let exif = tiff();
        src.extend_from_slice(&(8 + exif.len() as u16).to_be_bytes());
        src.extend_from_slice(b"Exif\0\0");
        src.extend_from_slice(&exif);
        src.extend_from_slice(b"\xff\xdb\0\xc4\0");
        src.extend(1..=64);
        src.push(0x11);
        for word in 0x101u16..=0x140 {
            src.extend_from_slice(&word.to_be_bytes());
        }
        src.extend_from_slice(b"\xff\xda");
        let p = Properties::from_bytes(&src, IMAGE_FORMAT_JPEG, 0);
        assert_eq!(value(&p, 0x9286, ASCII), b"tag\0");
        assert_eq!(value(&p, 0x112, SHORT), [6, 0]);
        assert_eq!(&value(&p, 0x5090, SHORT)[..8], [1, 0, 2, 0, 6, 0, 7, 0]);
        assert_eq!(&value(&p, 0x5091, SHORT)[16..20], [3, 1, 5, 1]);
        assert_eq!(p.items[p.items.len() - 1].id, 0x5090);
        assert_eq!(p.source.len(), 2);
        assert_eq!(p.source[0].description[0], 0xfe);
        assert_eq!(p.source[0].data, b"tag");
        assert_eq!(p.source[1].description[0], 0xe1);
        assert_eq!(&p.source[1].data[6..], exif);
    }

    #[test]
    fn png_text_units_and_rationals_are_converted_to_property_layout() {
        let mut src = b"\x89PNG\r\n\x1a\n".to_vec();
        for (name, data) in [
            (b"IHDR", &[0u8; 13][..]),
            (b"tEXt", b"Author\0writer"),
            (b"tEXt", b"Author\0duplicate"),
            (b"pHYs", b"\0\0\x0e\xc4\0\0\x03\xe8\x01"),
            (b"gAMA", b"\0\0\xb1\x8f"),
            (b"tIME", b"\x07\xea\x03\x09\x0b\x10\x23"),
            (b"IEND", &[]),
        ] {
            src.extend_from_slice(&(data.len() as u32).to_be_bytes());
            src.extend_from_slice(name);
            src.extend_from_slice(data);
            src.extend_from_slice(&[0; 4]);
        }
        let p = Properties::from_bytes(&src, IMAGE_FORMAT_PNG, 0);
        assert_eq!(p.items.len(), 6);
        assert_eq!(value(&p, 0x13b, ASCII), b"writer\0");
        assert_eq!(value(&p, 0x132, ASCII), b"2026:03:09 11:16:35\0");
        assert_eq!(
            value(&p, 0x301, RATIONAL),
            [0xa0, 0x86, 1, 0, 0x8f, 0xb1, 0, 0]
        );
        assert_eq!(value(&p, 0x5110, BYTE), [1]);
        assert_eq!(value(&p, 0x5111, LONG), 3780u32.to_le_bytes());
        assert_eq!(value(&p, 0x5112, LONG), 1000u32.to_le_bytes());
    }

    unsafe fn set_item(h: Handle, id: u32, kind: u16, data: &[u8]) -> GpStatus {
        let mut bytes = [0xcd; HEADER + 1];
        let item = bytes.as_mut_ptr().add(1);
        item.cast::<u32>().write_unaligned(id);
        item.add(4).cast::<u32>().write_unaligned(data.len() as u32);
        item.add(8).cast::<u16>().write_unaligned(kind);
        item.add(16)
            .cast::<*const u8>()
            .write_unaligned(data.as_ptr());
        GdipSetPropertyItem(h, item)
    }

    #[test]
    fn metadata_edits_are_owned_packed_and_independent_of_image_clones() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let (mut h, mut cloned) = (null_mut(), null_mut());
            assert_eq!(
                GdipCreateBitmapFromScan0(1, 1, 0, PIXEL_FORMAT_32BPP_ARGB, null_mut(), &mut h),
                STATUS_OK
            );
            let (mut size, mut count) = (99, 99);
            let mut output = [0xceu8; 64];
            let out = output.as_mut_ptr().add(1);
            assert_eq!(GdipGetPropertySize(h, &mut size, &mut count), STATUS_OK);
            assert_eq!((size, count), (0, 0));
            assert_eq!(GdipGetPropertyIdList(h, 0, &mut count), STATUS_OK);
            assert_eq!(
                GdipGetPropertyIdList(h, 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipGetAllPropertyItems(h, 0, 0, out), STATUS_GENERIC_ERROR);
            assert_eq!(GdipRemovePropertyItem(h, 42), STATUS_GENERIC_ERROR);
            assert_eq!(
                GdipGetPropertyItemSize(h, 42, &mut size),
                PROPERTY_NOT_FOUND
            );
            assert_eq!(GdipGetPropertyItem(h, 42, 0, out), PROPERTY_NOT_FOUND);
            assert_eq!(GdipSetPropertyItem(h, null()), STATUS_INVALID_PARAMETER);
            let mut text = *b"ok\0";
            assert_eq!(set_item(h, 0x9286, ASCII, &text), STATUS_OK);
            text.fill(0);
            assert_eq!(set_item(h, u32::MAX, LONG, &[1, 2, 3, 4]), STATUS_OK);
            assert_eq!(GdipGetPropertySize(h, &mut size, &mut count), STATUS_OK);
            assert_eq!((size, count), (55, 2));
            let mut ids = [0u32; 3];
            assert_eq!(
                GdipGetPropertyIdList(h, 3, ids.as_mut_ptr()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(ids, [0; 3]);
            assert_eq!(GdipGetPropertyIdList(h, 2, ids.as_mut_ptr()), STATUS_OK);
            assert_eq!(ids, [0x9286, u32::MAX, 0]);
            for (wrong_size, wrong_count) in [(54, 2), (56, 2), (55, 1)] {
                assert_eq!(
                    GdipGetAllPropertyItems(h, wrong_size, wrong_count, out),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(output, [0xce; 64]);
            }
            assert_eq!(GdipGetAllPropertyItems(h, size, count, out), STATUS_OK);
            for (i, id, kind, len, offset) in
                [(0, 0x9286, ASCII, 3, 48), (1, u32::MAX, LONG, 4, 51)]
            {
                let header = out.add(HEADER * i);
                assert_eq!(header.cast::<u32>().read_unaligned(), id);
                assert_eq!(header.add(4).cast::<u32>().read_unaligned(), len);
                assert_eq!(header.add(8).cast::<u16>().read_unaligned(), kind);
                assert_eq!(
                    header.add(16).cast::<*mut u8>().read_unaligned(),
                    out.add(offset)
                );
            }
            assert_eq!(&output[49..56], b"ok\0\x01\x02\x03\x04");
            assert_eq!((output[0], output[56]), (0xce, 0xce));

            assert_eq!(GdipCloneImage(h, &mut cloned), STATUS_OK);
            assert_eq!(set_item(h, 0x9286, ASCII, b"changed\0"), STATUS_OK);
            assert_eq!(set_item(h, 0x9286, SHORT, &[1]), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipRemovePropertyItem(h, u32::MAX), STATUS_OK);
            assert_eq!(GdipRemovePropertyItem(h, u32::MAX), PROPERTY_NOT_FOUND);
            assert_eq!(GdipGetPropertySize(h, &mut size, &mut count), STATUS_OK);
            assert_eq!((size, count), (32, 1));
            assert_eq!(GdipDisposeImage(h), STATUS_OK);
            assert_eq!(
                GdipGetPropertyCount(h, &mut count),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipGetPropertyCount(cloned, &mut count), STATUS_OK);
            assert_eq!(count, 2);
            assert_eq!(
                GdipGetPropertyItemSize(cloned, 0x9286, &mut size),
                STATUS_OK
            );
            assert_eq!(size, 27);
            assert_eq!(
                GdipGetPropertyItem(cloned, 0x9286, 28, out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipGetPropertyItem(cloned, 0x9286, 27, out), STATUS_OK);
            assert_eq!(
                out.add(16).cast::<*mut u8>().read_unaligned(),
                out.add(HEADER)
            );
            assert_eq!(&output[25..28], b"ok\0");
            assert_eq!(GdipDisposeImage(cloned), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn properties_are_registered_by_name_and_ordinal() {
        macro_rules! registered {
            ($ord:literal, $func:ident, $($ty:ty),+) => {{
                let f: unsafe extern "win64" fn($($ty),+) -> GpStatus = $func;
                assert_eq!(crate::lookup("gdiplus.dll", stringify!($func)), Some(f as *const ()));
                assert_eq!(crate::lookup_ordinal("gdiplus.dll", $ord), Some(f as *const ()));
            }};
        }
        registered!(230, GdipGetAllPropertyItems, Handle, u32, u32, *mut u8);
        registered!(357, GdipGetPropertyCount, Handle, *mut u32);
        registered!(358, GdipGetPropertyIdList, Handle, u32, *mut u32);
        registered!(359, GdipGetPropertyItem, Handle, u32, u32, *mut u8);
        registered!(360, GdipGetPropertyItemSize, Handle, u32, *mut u32);
        registered!(361, GdipGetPropertySize, Handle, *mut u32, *mut u32);
        registered!(456, GdipRemovePropertyItem, Handle, u32);
        registered!(563, GdipSetPropertyItem, Handle, *const u8);
        registered!(610, GdipFindFirstImageItem, Handle, *mut u8);
        registered!(611, GdipFindNextImageItem, Handle, *mut u8);
        registered!(612, GdipGetImageItemData, Handle, *mut u8);
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn decoded_gif_exposes_frame_delays_after_selecting_another_frame() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut h = null_mut();
            assert_eq!(frames::load(GIF.to_vec(), &mut h), STATUS_OK);
            let mut dimension = [0; 16];
            assert_eq!(
                GdipImageGetFrameDimensionsList(h, &mut dimension, 1),
                STATUS_OK
            );
            assert_eq!(GdipImageSelectActiveFrame(h, &dimension, 1), STATUS_OK);
            let mut data = [0u8; 32];
            assert_eq!(
                GdipGetPropertyItem(h, 0x5100, 32, data.as_mut_ptr()),
                STATUS_OK
            );
            assert_eq!(data[24..], [10, 0, 0, 0, 20, 0, 0, 0]);
            assert_eq!(GdipDisposeImage(h), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn decoded_png_enumerates_duplicate_raw_chunks_independently_of_property_edits() {
        // One indexed pixel with three private chunks. The duplicate raNd
        // identifier is present both before and after PLTE.
        const PNG: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x03, 0x00, 0x00,
            0x00, 0x28, 0xcb, 0x34, 0xbb, 0x00, 0x00, 0x00, 0x03, 0x72, 0x61, 0x4e, 0x64, 0x61,
            0x00, 0x62, 0x9c, 0x1d, 0xe5, 0x9c, 0x00, 0x00, 0x00, 0x03, 0x50, 0x4c, 0x54, 0x45,
            0xff, 0x00, 0x00, 0x19, 0xe2, 0x09, 0x37, 0x00, 0x00, 0x00, 0x02, 0x72, 0x61, 0x4e,
            0x64, 0x63, 0x64, 0x63, 0x60, 0x82, 0x43, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41,
            0x54, 0x78, 0x9c, 0x63, 0x60, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01, 0x48, 0xaf, 0xa4,
            0x71, 0x00, 0x00, 0x00, 0x01, 0x76, 0x65, 0x52, 0x73, 0x32, 0x1f, 0xb5, 0x64, 0x28,
            0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut h = null_mut();
            assert_eq!(frames::load(PNG.to_vec(), &mut h), STATUS_OK);
            assert_eq!(
                set_item(h, 0x132, ASCII, b"ignored by enumeration\0"),
                STATUS_OK
            );

            let mut header = [0u8; ITEM_SIZE + 2];
            let item = header.as_mut_ptr().add(1);
            let mut name = [0u8; 4];
            let mut data = [0xacu8; 4];
            let desc_size = item.add(16).cast::<u32>();
            let data_size = item.add(32).cast::<u32>();
            let out = item.add(24).cast::<*mut u8>();
            let position = item.add(4).cast::<u32>();
            let cookie = item.add(36).cast::<u32>();
            assert_eq!(GdipFindFirstImageItem(h, item), STATUS_INVALID_PARAMETER);
            item.cast::<u32>().write_unaligned(ITEM_SIZE as u32);
            item.add(8)
                .cast::<*mut u8>()
                .write_unaligned(name.as_mut_ptr());
            desc_size.write_unaligned(3);
            assert_eq!(GdipFindFirstImageItem(h, item), STATUS_INSUFFICIENT_BUFFER);
            assert_eq!(desc_size.read_unaligned(), 4);
            assert_eq!(GdipFindNextImageItem(h, item), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipFindFirstImageItem(h, item), STATUS_OK);
            assert_eq!(&name, b"raNd");
            assert_eq!(position.read_unaligned(), AFTER_HEADER);
            assert_eq!(data_size.read_unaligned(), 3);
            let first = cookie.read_unaligned();
            assert_ne!(first, 0);
            data_size.write_unaligned(0);
            assert_eq!(GdipGetImageItemData(h, item), STATUS_OK);
            assert_eq!(data_size.read_unaligned(), 3);
            data_size.write_unaligned(2);
            out.write_unaligned(data.as_mut_ptr());
            assert_eq!(GdipGetImageItemData(h, item), STATUS_INSUFFICIENT_BUFFER);
            assert_eq!(data, [0xac; 4]);
            assert_eq!(GdipGetImageItemData(h, item), STATUS_OK);
            assert_eq!(data, [b'a', 0, b'b', 0xac]);

            assert_eq!(GdipFindNextImageItem(h, item), STATUS_OK);
            assert_eq!(position.read_unaligned(), AFTER_PALETTE);
            assert_ne!(cookie.read_unaligned(), first);
            assert_eq!(&name, b"raNd");
            assert_eq!(GdipGetImageItemData(h, item), STATUS_OK);
            assert_eq!(&data[..2], b"cd");
            assert_eq!(GdipFindNextImageItem(h, item), STATUS_OK);
            assert_eq!(position.read_unaligned(), AFTER_BITS);
            assert_eq!(&name, b"veRs");
            assert_eq!(GdipFindNextImageItem(h, item), PROPERTY_NOT_FOUND);
            cookie.write_unaligned(0);
            // A description can also be used without a preceding Find call.
            assert_eq!(GdipGetImageItemData(h, item), STATUS_OK);
            assert_eq!(data[0], b'2');
            assert_eq!((header[0], header[ITEM_SIZE + 1]), (0, 0));
            assert_eq!(GdipDisposeImage(h), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
