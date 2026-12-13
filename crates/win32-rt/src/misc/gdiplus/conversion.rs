//! GDI+ flat EMF-to-EMF+ conversion. Signatures and parameter validation
//! follow Wine 12.0-rc2 include/gdiplusflat.h, dlls/gdiplus/{metafile.c,
//! tests/metafile.c}, copyright (C) 2011 Vincent Povirk for CodeWeavers
//! and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The conversion itself uses the runtime's player and recorder. Microsoft
//! Learn, Metafile::ConvertToEmfPlus (gdiplusheaders.h), specifies that a
//! dual file retains the original EMF rendition and that the reference
//! graphics supplies the rendering settings for the EMF+ rendition.

use super::*;
use crate::misc::gdi32::{guest_buffer, CreateCompatibleDC, DeleteDC};
use metafile::{dword, next_record, plus_comment, EMR_EOF, EMR_GDICOMMENT, EMR_HEADER};
use std::ptr::{null, null_mut};

type Handle = *mut c_void;
type Converted<T> = Result<T, GpStatus>;

const EMF_PLUS_ONLY: u32 = 4;
const EMF_PLUS_DUAL: u32 = 5;
const INVALID: GpStatus = STATUS_INVALID_PARAMETER;
const MALFORMED: GpStatus = STATUS_GENERIC_ERROR;

enum Output {
    Memory,
    File(LPCWSTR),
    Stream(Handle),
}

fn check(status: GpStatus) -> Converted<()> {
    if status == STATUS_OK {
        Ok(())
    } else {
        Err(status)
    }
}

impl Output {
    fn valid(&self) -> bool {
        match *self {
            Self::Memory => true,
            Self::File(name) => !name.is_null(),
            Self::Stream(stream) => !stream.is_null(),
        }
    }

    // A failing or unsupported record must never open/truncate the output.
    // COM callbacks only see a staging buffer, never the image's record store.
    unsafe fn save(&self, bytes: &[u8]) -> Converted<()> {
        let stream = match *self {
            Self::Memory => return Ok(()),
            Self::File(name) => {
                let mut stream = null_mut();
                check(GdipCreateStreamOnFile(name, 0x4000_0000, &mut stream))?;
                stream
            }
            Self::Stream(stream) => stream,
        };
        let mut scratch = vec![0; bytes.len().min(64 * 1024)];
        let result = bytes.chunks(64 * 1024).try_for_each(|chunk| {
            scratch[..chunk.len()].copy_from_slice(chunk);
            streams::write_stream(stream, &scratch[..chunk.len()])
        });
        if matches!(self, Self::File(_)) {
            crate::com::com_call_release(stream);
        }
        result
    }
}

fn reference_state(graphics: Handle) -> Converted<state::GraphicsState> {
    let mut state = state::GraphicsState::default();
    check(state::with_graphics(graphics, |g| {
        state = g.state.clone();
        STATUS_OK
    }))?;
    // Preserve quality, compositing, interpolation, pixel offset and origin.
    // The source metafile supplies its own coordinate domain and frame.
    state.clip = None;
    state.world_transform = MATRIX_IDENTITY;
    state.page_scale = 1.0;
    state.page_unit = UNIT_PIXEL;
    Ok(state)
}

unsafe fn record(
    source: Handle,
    frame: GpRectF,
    settings: state::GraphicsState,
    description: LPCWSTR,
) -> Converted<Vec<u8>> {
    let right = frame.x + frame.width;
    let bottom = frame.y + frame.height;
    if !right.is_finite() || !bottom.is_finite() || right <= frame.x || bottom <= frame.y {
        return Err(INVALID);
    }
    let points = [
        GpPointF {
            x: frame.x,
            y: frame.y,
        },
        GpPointF {
            x: right,
            y: frame.y,
        },
        GpPointF {
            x: frame.x,
            y: bottom,
        },
    ];
    let dc = CreateCompatibleDC(0);
    if dc == 0 {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let mut temp = null_mut();
    let status = recording::GdipRecordMetafile(
        dc,
        EMF_PLUS_ONLY,
        &frame,
        UNIT_PIXEL,
        description,
        &mut temp,
    );
    DeleteDC(dc);
    check(status)?;
    let result = (|| {
        let mut target = null_mut();
        check(GdipGetImageGraphicsContext(temp, &mut target))?;
        let set = state::with_graphics(target, |g| {
            g.state = settings;
            STATUS_OK
        });
        let drawn = if set == STATUS_OK {
            enumerate::draw(target, source, points, frame, UNIT_PIXEL, null())
        } else {
            set
        };
        // Even on failure the recording context owns resources. Its private
        // partial recording is discarded without publishing an output handle.
        let closed = GdipDeleteGraphics(target);
        check(drawn)?;
        check(closed)?;
        let m = metafile::get(temp).ok_or(STATUS_WRONG_STATE)?;
        m.enhanced()
    })();
    let _ = metafile::dispose(temp);
    Arc::try_unwrap(result?).map_err(|_| STATUS_OBJECT_BUSY)
}

// Both inputs have passed metafile::decode. Validate their respective roles
// before joining them. In particular an EMF+ comment away from the first
// record cannot turn an ordinary EMF into nested GDI+ playback.
struct Layout {
    header: usize,
    eof: usize,
    plus_eof: Option<usize>,
}

fn layout(bytes: &[u8], plus: bool) -> Converted<Layout> {
    let (ty, header, mut rest) = next_record(bytes)?;
    if ty != EMR_HEADER || header.len() < 88 {
        return Err(MALFORMED);
    }
    let mut plus_eof = None;
    let mut groups = 0usize;
    while !rest.is_empty() {
        let at = bytes.len() - rest.len();
        let (ty, item, tail) = next_record(rest)?;
        rest = tail;
        if ty == EMR_EOF {
            if !rest.is_empty() || item.len() < 20 || plus != plus_eof.is_some() || groups != 0 {
                return Err(MALFORMED);
            }
            return Ok(Layout {
                header: header.len(),
                eof: at,
                plus_eof,
            });
        }
        if ty != EMR_GDICOMMENT {
            if plus {
                return Err(MALFORMED);
            }
            continue;
        }
        let comment = plus_comment(item)?;
        if plus {
            let data = comment.ok_or(MALFORMED)?;
            let kind = dword(data, 0)? & 0xffff;
            if at == header.len() && kind != 0x4001 {
                return Err(MALFORMED);
            }
            if plus_eof.is_some() {
                return Err(MALFORMED);
            }
            if kind == 0x4002 {
                plus_eof = Some(at);
            }
        } else if comment.is_some() {
            return Err(INVALID);
        } else {
            // Check for drawing-bearing public comments before recording.
            // The player forwards informational data into EMF+ comments.
            if let metafile::Comment::Metadata(data) = metafile::parse_comment(&item[8..])? {
                // Public group annotations can nest. Every opening group
                // must survive conversion together with its closing record.
                if data.starts_with(b"GDIC") {
                    match dword(data, 4)? {
                        2 => groups += 1,
                        3 => groups = groups.checked_sub(1).ok_or(MALFORMED)?,
                        _ => {}
                    }
                }
            }
        }
    }
    Err(MALFORMED)
}

fn combine(original: &[u8], src: Layout, mut plus: Vec<u8>, dual: bool) -> Converted<Vec<u8>> {
    let dst = layout(&plus, true)?;
    if dst.header < 108 {
        return Err(MALFORMED);
    }
    // Keep the source's physical frame and reference device. Its records
    // have been replayed in the same pixel coordinates. Keep the new
    // description, including any resulting change in EMR_HEADER size.
    plus[24..40].copy_from_slice(&original[24..40]);
    plus[72..88].copy_from_slice(&original[72..88]);
    for axis in 0..2 {
        let um = dword(original, 80 + 4 * axis)?
            .checked_mul(1000)
            .ok_or(MALFORMED)?;
        let off = 100 + 4 * axis;
        plus[off..off + 4].copy_from_slice(&um.to_le_bytes());
    }
    if !dual {
        return Ok(plus);
    }
    // Insert the original EMF body before the EMF+ end marker. A GDI reader
    // ignores the comment records while a GDI+ reader bypasses the alternate
    // rendering. Keep the original palette and variable-sized EMR_EOF.
    let marker = dst.plus_eof.ok_or(MALFORMED)?;
    let body = original.get(src.header..src.eof).ok_or(MALFORMED)?;
    let eof = original.get(src.eof..).ok_or(MALFORMED)?;
    let end = dst.eof + body.len() + eof.len();
    if end > MAX_OWNED_BYTES {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let records = dword(original, 52)?
        .checked_sub(2)
        .and_then(|n| n.checked_add(dword(&plus, 52).ok()?))
        .ok_or(MALFORMED)?;
    plus.try_reserve(end.saturating_sub(plus.len()))
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    plus.resize(end, 0);
    plus.copy_within(marker..dst.eof, marker + body.len());
    plus[marker..marker + body.len()].copy_from_slice(body);
    plus[dst.eof + body.len()..].copy_from_slice(eof);
    plus[8..24].copy_from_slice(&original[8..24]);
    plus[48..52].copy_from_slice(&(end as u32).to_le_bytes());
    plus[52..56].copy_from_slice(&records.to_le_bytes());
    plus[56..60].copy_from_slice(&original[56..60]);
    plus[68..72].copy_from_slice(&original[68..72]);
    plus[dst.header + 18] |= 1; // EMF+ Header.Flags.Dual
    Ok(plus)
}

// An EmfOnly recording can be converted while the caller is still drawing
// into its own reference graphics (Wine tests/metafile.c, test_converttoemfplus).
// Use a private, closed snapshot. It owns no reference to the caller's stream
// and is disposed before any destination stream can re-enter GDI+.
unsafe fn convert_source(
    source: Handle,
    settings: state::GraphicsState,
    kind: u32,
    description: LPCWSTR,
) -> Converted<Vec<u8>> {
    let m = metafile::get(source).ok_or(INVALID)?;
    if m.kind >= EMF_PLUS_ONLY {
        return Err(INVALID);
    }
    let Some(recorder) = &m.recorder else {
        return convert_ready(source, &m, settings, kind, description);
    };
    let data = recording::snapshot(recorder)?;
    let mut temp = null_mut();
    check(metafile::load(data, &mut temp))?;
    let converted = match metafile::get(temp) {
        Some(image) if image.kind == 3 => convert_ready(temp, &image, settings, kind, description),
        _ => Err(MALFORMED),
    };
    let _ = metafile::dispose(temp);
    converted
}

unsafe fn convert_ready(
    source: Handle,
    m: &metafile::Metafile,
    settings: state::GraphicsState,
    kind: u32,
    description: LPCWSTR,
) -> Converted<Vec<u8>> {
    let original = m.enhanced_for("GdipConvertToEmfPlus*")?;
    let src = layout(&original, false)?;
    let bounds = if m.kind == 2 {
        // A placeable WMF has a separate logical frame. The converted EMF
        // fallback's device coordinates are the domain of its vector records.
        metafile::enhanced_bounds(&original)?
    } else {
        m.bounds
    };
    let plus = record(source, bounds, settings, description)?;
    combine(&original, src, plus, kind == EMF_PLUS_DUAL)
}

unsafe fn convert(
    graphics: Handle,
    source: Handle,
    success: *mut BOOL,
    output: Output,
    kind: u32,
    description: LPCWSTR,
    result: *mut Handle,
) -> Converted<()> {
    if !is_initialized() {
        return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
    }
    // Even a one-byte overlap would allow the completion flag to
    // overwrite the only reference to the freshly published image.
    let outputs_valid = || {
        guest_buffer(result, 1, true)
            && (success.is_null()
                || guest_buffer(success, 1, true)
                    && (success.addr().saturating_add(size_of::<BOOL>()) <= result.addr()
                        || result.addr().saturating_add(size_of::<Handle>()) <= success.addr()))
    };
    if graphics.is_null()
        || source.is_null()
        || !output.valid()
        || !outputs_valid()
        || !matches!(kind, EMF_PLUS_ONLY | EMF_PLUS_DUAL)
    {
        return Err(INVALID);
    }
    result.write_unaligned(null_mut());
    if !success.is_null() {
        success.write_unaligned(0);
    }
    let reference = reference_state(graphics)?;
    let converted = convert_source(source, reference, kind, description)?;
    output.save(&converted)?;
    // A guest IStream can reenter GDI+, release mappings, or shut down.
    if !is_initialized() {
        return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
    }
    if !outputs_valid() {
        return Err(INVALID);
    }
    check(metafile::load(converted, result))?;
    if !success.is_null() {
        success.write_unaligned(1);
    }
    Ok(())
}

pub unsafe extern "win64" fn GdipConvertToEmfPlus(
    graphics: Handle,
    source: Handle,
    success: *mut BOOL,
    kind: u32,
    description: LPCWSTR,
    result: *mut Handle,
) -> GpStatus {
    convert(
        graphics,
        source,
        success,
        Output::Memory,
        kind,
        description,
        result,
    )
    .map_or_else(|e| e, |_| STATUS_OK)
}

pub unsafe extern "win64" fn GdipConvertToEmfPlusToFile(
    graphics: Handle,
    source: Handle,
    success: *mut BOOL,
    filename: LPCWSTR,
    kind: u32,
    description: LPCWSTR,
    result: *mut Handle,
) -> GpStatus {
    convert(
        graphics,
        source,
        success,
        Output::File(filename),
        kind,
        description,
        result,
    )
    .map_or_else(|e| e, |_| STATUS_OK)
}

pub unsafe extern "win64" fn GdipConvertToEmfPlusToStream(
    graphics: Handle,
    source: Handle,
    success: *mut BOOL,
    stream: Handle,
    kind: u32,
    description: LPCWSTR,
    result: *mut Handle,
) -> GpStatus {
    convert(
        graphics,
        source,
        success,
        Output::Stream(stream),
        kind,
        description,
        result,
    )
    .map_or_else(|e| e, |_| STATUS_OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(bytes: &mut [u8], offset: usize, n: u32) {
        bytes[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
    }

    fn file(body: &[u32], count: u32) -> Vec<u8> {
        let mut result = vec![0; 108];
        for (offset, value) in [
            (0, EMR_HEADER),
            (4, 108),
            (8, 2),
            (12, 3),
            (16, 11),
            (20, 12),
            (32, 254),
            (36, 254),
            (40, 0x464d4520),
            (44, 0x10000),
            (52, count + 2),
            (56, 2),
            (72, 1600),
            (76, 1600),
            (80, 254),
            (84, 254),
            (100, 254000),
            (104, 254000),
        ] {
            put(&mut result, offset, value);
        }
        result.extend(body.iter().copied().flat_map(u32::to_le_bytes));
        result.extend(
            [EMR_EOF, 20, 0, 16, 20]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        let size = result.len() as u32;
        put(&mut result, 48, size);
        result
    }

    fn rectangle() -> Vec<u8> {
        #[rustfmt::skip]
        let body = [
            37, 12, 0x80000008,      // stock NULL_PEN
            39, 24, 1, 0, 0x001130d4, 0,
            37, 12, 1,
            43, 24, 2, 3, 11, 12,
            37, 12, 0x80000000,
            40, 12, 1,
        ];
        file(&body, 6)
    }

    #[test]
    fn dual_keeps_alternate_records_header_counts_and_palette_eof() {
        let mut src = rectangle();
        let eof = src.len() - 20;
        src.truncate(eof);
        src.extend(
            [EMR_EOF, 24, 1, 16, 0x1234, 24]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        let size = src.len() as u32;
        put(&mut src, 48, size);
        put(&mut src, 68, 1);
        #[rustfmt::skip]
        let comments = [
            70, 44, 32, 0x2b464d45, 0x4001, 28, 16, 0xdbc01002, 1, 96, 96,
            70, 44, 32, 0x2b464d45, 0xc000400a, 28, 16, 0xffd43011, 1, 0x30002, 0xa000a,
            70, 28, 16, 0x2b464d45, 0x4002, 12, 0,
        ];
        let mut plus = file(&comments, 3);
        put(&mut plus, 56, 1);
        put(&mut plus, 68, 0);
        for (offset, value) in [
            (8, 0),
            (12, 0),
            (16, u32::MAX),
            (20, u32::MAX),
            (72, 960),
            (76, 960),
        ] {
            put(&mut plus, offset, value);
        }
        let hybrid = combine(&src, layout(&src, false).unwrap(), plus.clone(), true).unwrap();
        assert_eq!(dword(&hybrid, 48), Ok(hybrid.len() as u32));
        assert_eq!(dword(&hybrid, 52), Ok(11));
        assert_eq!(dword(&hybrid, 56), Ok(2));
        assert_eq!(dword(&hybrid, 68), Ok(1));
        assert_eq!(dword(&hybrid, 108 + 16), Ok(0x00014001));
        assert_eq!(&hybrid[8..40], &src[8..40]);
        assert_eq!(&hybrid[72..88], &src[72..88]);
        assert_eq!(&hybrid[108 + 88..108 + 88 + eof - 108], &src[108..eof]);
        assert_eq!(&hybrid[hybrid.len() - 24..], &src[eof..]);
        assert_eq!(metafile::enhanced_bounds(&hybrid).unwrap().width, 16.);
        let single = combine(&src, layout(&src, false).unwrap(), plus.clone(), false).unwrap();
        assert_eq!(dword(&single, 108 + 16), Ok(0x4001));
        assert_eq!(dword(&single, 52), Ok(5));
        assert_eq!(metafile::enhanced_bounds(&single).unwrap().height, 16.);
        assert_eq!(layout(&hybrid, false).err(), Some(INVALID));
        for n in 0..plus.len() {
            assert!(layout(&plus[..n], true).is_err(), "accepted {n} bytes");
        }
    }

    const GROUP_BEGIN: [u32; 11] = [70, 44, 32, 0x43494447, 2, 1, 2, 15, 16, 2, 65];
    const GROUP_END: [u32; 5] = [70, 20, 8, 0x43494447, 3];

    #[test]
    fn groups_validate_nested_boundaries_and_utf16_description_lengths() {
        let mut body = GROUP_BEGIN.to_vec();
        body.extend(GROUP_BEGIN);
        body.extend(GROUP_END);
        assert_eq!(layout(&file(&body, 3), false).err(), Some(MALFORMED));
        body.extend(GROUP_END);
        let mut paired = file(&body, 4);
        assert!(layout(&paired, false).is_ok());
        put(&mut paired, 144, 1); // Count excluding the terminator.
        assert!(layout(&paired, false).is_ok());
        put(&mut paired, 144, 3);
        assert_eq!(layout(&paired, false).err(), Some(MALFORMED));
        put(&mut paired, 144, 2);
        put(&mut paired, 148, 0x00420041);
        assert_eq!(layout(&paired, false).err(), Some(MALFORMED));
        assert_eq!(layout(&file(&GROUP_END, 1), false).err(), Some(MALFORMED));
        for item in [
            &[70, 20, 8, 0x43494447, 2][..], // No rectangle or description length.
            &[70, 24, 12, 0x43494447, 3, 0][..], // Unexpected ENDGROUP tail.
            &[70, 20, 4, 0x12345678, 0][..], // Padding is at most three bytes.
        ] {
            let bytes = file(item, 1);
            assert_eq!(
                metafile::parse_comment(&bytes[116..bytes.len() - 20]),
                Err(MALFORMED)
            );
        }
    }

    #[test]
    fn comment_validation_accepts_metadata_and_rejects_unsupported_draws() {
        for kind in [0x40, 0x80] {
            let data = file(&[70, 20, 8, 0x43494447, kind], 1);
            assert!(layout(&data, false).is_ok());
            assert_eq!(
                metafile::parse_comment(&data[116..128]),
                Ok(metafile::Comment::Metadata(&data[120..128]))
            );
        }
        let data = file(&[70, 16, 3, 0xaa332211], 1);
        assert_eq!(
            metafile::parse_comment(&data[116..124]),
            Ok(metafile::Comment::Metadata(&[0x11, 0x22, 0x33][..]))
        );
        assert!(layout(&data, false).is_ok());
        assert_eq!(metafile::parse_comment(&[4, 0, 0, 0, 1, 2]), Err(MALFORMED));
        assert_eq!(metafile::parse_comment(&[0; 8]), Err(MALFORMED));
        assert_eq!(
            metafile::parse_comment(&[0; 4]),
            Ok(metafile::Comment::Ignore)
        );
        for kind in [0x12345678, 0x40000005] {
            let data = file(&[70, 20, 8, 0x43494447, kind], 1);
            assert_eq!(layout(&data, false).err(), Some(STATUS_NOT_IMPLEMENTED));
        }
        let short = file(&[70, 20, 8, 0x43494447, 0x40000004], 1);
        assert_eq!(layout(&short, false).err(), Some(MALFORMED));
        let data = file(&[70, 20, 8, 0x43494447, 0x80000001], 1);
        assert_eq!(layout(&data, false).err(), Some(MALFORMED));
    }

    // Each entry starts on a DWORD boundary relative to the identifier.
    // A PostScript-only record exercises unsupported-format handling
    // without parsing the PostScript payload.
    fn multi(pictures: &[(u32, &[u8])]) -> Vec<u8> {
        let mut data = vec![0x43494447, 0x40000004, 0, 0, 16, 16, pictures.len() as u32];
        let mut offset = 28 + 16 * pictures.len();
        for &(signature, picture) in pictures {
            assert_eq!(picture.len() & 3, 0);
            data.extend([signature, 1, picture.len() as u32, offset as u32]);
            offset += picture.len();
        }
        let mut record = vec![EMR_GDICOMMENT, 12 + offset as u32, offset as u32];
        record.extend(data);
        for &(_, picture) in pictures {
            for bytes in picture.chunks_exact(4) {
                record.push(dword(bytes, 0).unwrap());
            }
        }
        file(&record, 1)
    }

    #[test]
    fn multiformat_selects_first_emf_checks_all_offsets_and_refuses_eps_only() {
        const EMF: u32 = 0x464d4520;
        const EPS: u32 = 0x46535045;
        let image = rectangle();
        let later = file(&[EMR_EOF, 20, 0, 16, 20], 1);
        let original = multi(&[(EPS, b"abcd"), (EMF, &image), (EMF, &later)]);
        assert!(layout(&original, false).is_ok());
        let mut bytes = original.clone();
        let start = 120;
        put(&mut bytes, start + 8, (-3i32) as u32);
        let payload = &bytes[116..bytes.len() - 20];
        let metafile::Comment::Picture { data, src, dst } =
            metafile::parse_comment(payload).unwrap()
        else {
            panic!("expected a nested picture");
        };
        assert_eq!(data, image);
        assert_eq!((src.x, src.y, src.width, src.height), (0., 0., 16., 16.));
        assert_eq!((dst.x, dst.y, dst.width, dst.height), (-3., 0., 19., 16.));
        let picture_at = 28 + 16 * 3 + 4;
        for (at, value) in [
            (16, 0),
            (24, 0),
            (24, u32::MAX),
            (36, 0),
            (40, 4),
            (52, 100),
            (56, 81),
            (68, u32::MAX),
            (72, 77),
            (picture_at, 2),
            (picture_at + 40, 0),
        ] {
            let mut bad = original.clone();
            put(&mut bad, start + at, value);
            assert_eq!(layout(&bad, false).err(), Some(MALFORMED), "field {at}");
        }
        let unsupported = multi(&[(EPS, b"abcd")]);
        assert_eq!(
            layout(&unsupported, false).err(),
            Some(STATUS_NOT_IMPLEMENTED)
        );
    }

    #[test]
    fn flat_conversions_are_registered_by_exact_ordinal() {
        let memory: unsafe extern "win64" fn(
            Handle,
            Handle,
            *mut BOOL,
            u32,
            LPCWSTR,
            *mut Handle,
        ) -> GpStatus = GdipConvertToEmfPlus;
        let file: unsafe extern "win64" fn(
            Handle,
            Handle,
            *mut BOOL,
            LPCWSTR,
            u32,
            LPCWSTR,
            *mut Handle,
        ) -> GpStatus = GdipConvertToEmfPlusToFile;
        let stream: unsafe extern "win64" fn(
            Handle,
            Handle,
            *mut BOOL,
            Handle,
            u32,
            LPCWSTR,
            *mut Handle,
        ) -> GpStatus = GdipConvertToEmfPlusToStream;
        for (ordinal, name, entry) in [
            (627, "GdipConvertToEmfPlus", memory as *const ()),
            (628, "GdipConvertToEmfPlusToFile", file as *const ()),
            (629, "GdipConvertToEmfPlusToStream", stream as *const ()),
        ] {
            assert_eq!(crate::lookup("gdiplus.dll", name), Some(entry));
            assert_eq!(crate::lookup_ordinal("gdiplus.dll", ordinal), Some(entry));
        }
    }

    struct Fixture {
        token: usize,
        source: Handle,
        bitmap: Handle,
        graphics: Handle,
    }

    impl Fixture {
        unsafe fn new() -> Self {
            let token = super::super::tests::start_gdiplus();
            let (mut source, mut bitmap, mut graphics) = (null_mut(), null_mut(), null_mut());
            assert_eq!(metafile::load(rectangle(), &mut source), STATUS_OK);
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    16,
                    16,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null_mut(),
                    &mut bitmap
                ),
                STATUS_OK
            );
            assert_eq!(
                GdipGetImageGraphicsContext(bitmap, &mut graphics),
                STATUS_OK
            );
            assert_eq!(GdipSetInterpolationMode(graphics, 5), STATUS_OK);
            Self {
                token,
                source,
                bitmap,
                graphics,
            }
        }

        unsafe fn check_pixels(&self, image: Handle) {
            assert_eq!(GdipGraphicsClear(self.graphics, 0xff234567), STATUS_OK);
            assert_eq!(
                GdipDrawImageRectI(self.graphics, image, 0, 0, 16, 16),
                STATUS_OK
            );
            let mut pixel = 0;
            assert_eq!(GdipBitmapGetPixel(self.bitmap, 8, 8, &mut pixel), STATUS_OK);
            assert_eq!(pixel, 0xffd43011);
            assert_eq!(GdipBitmapGetPixel(self.bitmap, 0, 0, &mut pixel), STATUS_OK);
            assert_eq!(pixel, 0xff234567);
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                GdipDeleteGraphics(self.graphics);
                GdipDisposeImage(self.bitmap);
                GdipDisposeImage(self.source);
                GdiplusShutdown(self.token);
            }
        }
    }

    #[test]
    fn records_replay_and_reference_settings_survive_conversion() {
        unsafe {
            let f = Fixture::new();
            f.check_pixels(f.source);
            let mut flag_buf = [0xacu8; 6];
            let success = flag_buf.as_mut_ptr().add(1).cast::<BOOL>();
            let mut result_buf = [0xacu8; 10];
            let result = result_buf.as_mut_ptr().add(1).cast::<Handle>();
            let desc = crate::strings::to_wide_z("test description");
            for kind in [4, 5] {
                assert_eq!(
                    GdipConvertToEmfPlus(
                        f.graphics,
                        f.source,
                        success,
                        kind,
                        desc.as_ptr(),
                        result
                    ),
                    STATUS_OK
                );
                assert_eq!(success.read_unaligned(), 1);
                let dst = result.read_unaligned();
                assert_ne!(dst, f.source);
                let m = metafile::get(dst).unwrap();
                assert_eq!(m.kind, kind);
                assert_eq!(
                    m.bounds,
                    GpRectF {
                        x: 0.,
                        y: 0.,
                        width: 16.,
                        height: 16.
                    }
                );
                let data = m.enhanced().unwrap();
                let pos = dword(&data, 64).unwrap() as usize;
                assert!(pos >= 108);
                let description: Vec<_> = desc.iter().copied().flat_map(u16::to_le_bytes).collect();
                assert_eq!(&data[pos..pos + description.len()], &description);
                let mut records = Vec::new();
                assert_eq!(
                    m.visit(|ty, flags, _| {
                        records.push((ty, flags));
                        true
                    }),
                    STATUS_OK
                );
                assert!(records.contains(&(0x4021, 5)));
                assert!(records.iter().any(|&(ty, _)| ty == 0x4014));
                assert_eq!(records.contains(&(43, 0)), kind == 5);
                f.check_pixels(dst);
                assert_eq!(
                    GdipConvertToEmfPlus(f.graphics, dst, success, kind, null(), result),
                    INVALID
                );
                assert_eq!(success.read_unaligned(), 0);
                assert!(result.read_unaligned().is_null());
                assert_eq!(GdipDisposeImage(dst), STATUS_OK);
            }
            assert_eq!(
                (flag_buf[0], flag_buf[5], result_buf[0], result_buf[9]),
                (0xac, 0xac, 0xac, 0xac)
            );
            assert_eq!(metafile::get(f.source).unwrap().kind, 3);
            let mut mode = -1;
            assert_eq!(GdipGetInterpolationMode(f.graphics, &mut mode), STATUS_OK);
            assert_eq!(mode, 5);
        }
    }

    #[test]
    fn converting_a_live_plain_recording_preserves_its_graphics_and_previous_snapshots() {
        unsafe {
            let f = Fixture::new();
            let dc = CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let frame = GpRectF {
                x: 0.,
                y: 0.,
                width: 16.,
                height: 16.,
            };
            let (mut source, mut g, mut brush) = (null_mut(), null_mut(), null_mut());
            assert_eq!(
                recording::GdipRecordMetafile(dc, 3, &frame, UNIT_PIXEL, null(), &mut source),
                STATUS_OK
            );
            assert_ne!(DeleteDC(dc), 0);
            assert_eq!(GdipGetImageGraphicsContext(source, &mut g), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(0xffd43011, &mut brush), STATUS_OK);

            let (mut empty, mut drawn) = (null_mut(), null_mut());
            assert_eq!(
                GdipConvertToEmfPlus(g, source, null_mut(), 4, null(), &mut empty),
                STATUS_OK
            );
            assert_eq!(metafile::get(empty).unwrap().kind, 4);
            assert!(metafile::get(source).unwrap().recorder.is_some());
            assert_eq!(GdipFillRectangleI(g, brush, 2, 3, 10, 10), STATUS_OK);
            let mut success = 0;
            assert_eq!(
                GdipConvertToEmfPlus(g, source, &mut success, 5, null(), &mut drawn),
                STATUS_OK
            );
            assert_eq!(success, 1);
            assert_eq!(metafile::get(drawn).unwrap().kind, 5);
            assert_eq!(GdipFillRectangleI(g, brush, 0, 0, 16, 16), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert!(metafile::get(source).unwrap().recorder.is_none());

            // Neither snapshot should reflect later drawing or finalization.
            assert_eq!(GdipGraphicsClear(f.graphics, 0xff234567), STATUS_OK);
            assert_eq!(
                GdipDrawImageRectI(f.graphics, empty, 0, 0, 16, 16),
                STATUS_OK
            );
            let mut pixel = 0;
            assert_eq!(GdipBitmapGetPixel(f.bitmap, 8, 8, &mut pixel), STATUS_OK);
            assert_eq!(pixel, 0xff234567);
            f.check_pixels(drawn);
            assert_eq!(
                GdipDrawImageRectI(f.graphics, source, 0, 0, 16, 16),
                STATUS_OK
            );
            assert_eq!(GdipBitmapGetPixel(f.bitmap, 1, 1, &mut pixel), STATUS_OK);
            assert_eq!(pixel, 0xffd43011);
            for h in [empty, drawn, source] {
                assert_eq!(GdipDisposeImage(h), STATUS_OK);
            }
        }
    }

    #[test]
    fn wmf_stretchdib_replays_before_and_after_emf_plus_conversion() {
        unsafe {
            let f = Fixture::new();
            #[rustfmt::skip]
            let words = [
                1u16,9,0x300,54,0,0,42,0,0, // METAHEADER
                42,0,0x0f43,0x0020,0x00cc,0,2,2,0,0,16,16,0,0, // META_STRETCHDIB
                40,0,2,0,2,0,1,32,0,0,16,0,0,0,0,0,0,0,0,0,
                0x3011,0x00d4,0x3011,0x00d4,0x3011,0x00d4,0x3011,0x00d4,
                3,0,0
            ];
            let bytes = words.into_iter().flat_map(u16::to_le_bytes).collect();
            let mut src = null_mut();
            assert_eq!(metafile::load(bytes, &mut src), STATUS_OK);
            let mut dst = null_mut();
            let mut success = 0;
            assert_eq!(
                GdipConvertToEmfPlus(f.graphics, src, &mut success, 5, null(), &mut dst),
                STATUS_OK
            );
            assert_eq!(success, 1);
            for image in [src, dst] {
                assert_eq!(GdipGraphicsClear(f.graphics, 0xff234567), STATUS_OK);
                assert_eq!(
                    GdipDrawImageRectI(f.graphics, image, 0, 0, 16, 16),
                    STATUS_OK
                );
                let mut pixel = 0;
                assert_eq!(GdipBitmapGetPixel(f.bitmap, 8, 8, &mut pixel), STATUS_OK);
                assert_eq!(pixel, 0xffd43011);
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
        }
    }

    #[test]
    fn wmf_bitmap16_stretch_keeps_top_down_rows_through_conversion() {
        unsafe {
            let f = Fixture::new();
            // GdipPlayMetafileRecord forces HALFTONE on the private DC for
            // EMR_BITBLT and EMR_STRETCHBLT (Wine gdiplus/metafile.c). Give
            // each color four identical scanlines so probes of the stretched
            // interior test row order independently of edge interpolation.
            let red = [0x3011, 0x11d4, 0xd430]; // two RGB(212, 48, 17) pixels
            let blue = [0x1ef1, 0xf113, 0x131e]; // two RGB(19, 30, 241) pixels
            #[rustfmt::skip]
            let mut standard = vec![
                1u16,9,0x300,54,0,0,42,0,0, // METAHEADER
                42,0,0x0b23,0x0020,0x00cc,8,2,0,0,16,16,0,0, // META_STRETCHBLT
                0,2,8,6,0x1801, // Bitmap16, WORD-aligned 24bpp rows
            ];
            for y in 0..8 {
                standard.extend_from_slice(if y < 4 { &red } else { &blue });
            }
            standard.extend_from_slice(&[3, 0, 0]);
            let mut old_stretch = standard.clone();
            old_stretch[22..27].copy_from_slice(&[2, 8, 6, 1, 24]);
            #[rustfmt::skip]
            let mut old_copy = vec![
                1u16,9,0x300,411,0,0,399,0,0,
                399,0,0x0922,0x00cc,0,0,16,16,0,0, // Short ROP, destination and source.
                16,16,48,1,24,
            ];
            for y in 0..16 {
                let color = if y < 8 { &red } else { &blue };
                for _ in 0..8 {
                    old_copy.extend_from_slice(color);
                }
            }
            old_copy.extend_from_slice(&[3, 0, 0]);
            for words in [&standard[..], &old_stretch, &old_copy] {
                assert_eq!(words.len(), words[3] as usize);
                let bytes = words.iter().copied().flat_map(u16::to_le_bytes).collect();
                let (mut src, mut dst) = (null_mut(), null_mut());
                assert_eq!(metafile::load(bytes, &mut src), STATUS_OK);
                let mut success = 0;
                assert_eq!(
                    GdipConvertToEmfPlus(f.graphics, src, &mut success, 4, null(), &mut dst),
                    STATUS_OK
                );
                assert_eq!(success, 1);
                for image in [src, dst] {
                    assert_eq!(GdipGraphicsClear(f.graphics, 0xff234567), STATUS_OK);
                    assert_eq!(
                        GdipDrawImageRectI(f.graphics, image, 0, 0, 16, 16),
                        STATUS_OK
                    );
                    for (y, expected) in [(3, 0xffd43011), (12, 0xff131ef1)] {
                        let mut pixel = 0;
                        assert_eq!(GdipBitmapGetPixel(f.bitmap, 8, y, &mut pixel), STATUS_OK);
                        assert_eq!(
                            pixel,
                            expected,
                            "WMF record {:04x}, converted={}, y={y}",
                            words[11],
                            image == dst
                        );
                    }
                    if words[11] == 0x0b23 {
                        // The caller requested nearest-neighbor. The private
                        // stretch DC overrides that setting. Across the two
                        // center rows, both colors contribute to y=8.
                        let mut pixel = 0;
                        assert_eq!(GdipBitmapGetPixel(f.bitmap, 8, 8, &mut pixel), STATUS_OK);
                        let [alpha, r, g, b] = pixel.to_be_bytes();
                        assert_eq!(alpha, 255);
                        assert!(
                            (20..212).contains(&r)
                                && (31..48).contains(&g)
                                && (18..241).contains(&b),
                            "expected both source rows, converted={}, got {pixel:#010x}",
                            image == dst
                        );
                    }
                    assert_eq!(GdipDisposeImage(image), STATUS_OK);
                }
            }
        }
    }

    #[test]
    fn emr_comment_alternate_image_replays_directly_and_in_both_plus_formats() {
        unsafe {
            let f = Fixture::new();
            let data = multi(&[(0x46535045, b"abcd"), (0x464d4520, &rectangle())]);
            let mut src = null_mut();
            assert_eq!(metafile::load(data, &mut src), STATUS_OK);
            f.check_pixels(src);
            for kind in [4, 5] {
                let mut image = null_mut();
                let mut success = 0;
                assert_eq!(
                    GdipConvertToEmfPlus(f.graphics, src, &mut success, kind, null(), &mut image),
                    STATUS_OK
                );
                assert_eq!(success, 1);
                f.check_pixels(image);
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
        }
    }

    #[test]
    fn conversion_preserves_private_comment_bytes_and_rejects_unknown_wmf_draws() {
        unsafe {
            let f = Fixture::new();
            let mut src = null_mut();
            let mut dst = null_mut();
            let mut success = 0;
            let mut body = GROUP_BEGIN.to_vec();
            body.extend([70, 20, 5, 0x11223344, 0xdeadbeef]);
            body.extend(GROUP_END);
            let data = file(&body, 3);
            assert_eq!(metafile::load(data, &mut src), STATUS_OK);
            for kind in [4, 5] {
                assert_eq!(
                    GdipConvertToEmfPlus(f.graphics, src, &mut success, kind, null(), &mut dst),
                    STATUS_OK
                );
                assert_eq!(success, 1);
                let mut comments = Vec::new();
                assert_eq!(
                    metafile::get(dst).unwrap().visit(|ty, _, bytes| {
                        if ty == 0x4003 {
                            comments.push(bytes.to_vec());
                        }
                        true
                    }),
                    STATUS_OK
                );
                let annotation = |record: &[u32]| {
                    record[3..]
                        .iter()
                        .copied()
                        .flat_map(u32::to_le_bytes)
                        .collect::<Vec<_>>()
                };
                assert_eq!(
                    comments,
                    [
                        annotation(&GROUP_BEGIN),
                        vec![0x44, 0x33, 0x22, 0x11, 0xef],
                        annotation(&GROUP_END),
                    ]
                );
                assert_eq!(GdipDisposeImage(dst), STATUS_OK);
            }
            assert_eq!(GdipDisposeImage(src), STATUS_OK);

            // A declared placeable frame can be queried before normalization.
            // Unknown WMF operations must still reject conversion atomically.
            let mut words = [
                0xcdd7u16, 0x9ac6, 0, 0, 0, 100, 100, 1440, 0, 0, 0, 1, 9, 0x300, 19, 0, 0, 7, 0,
                0, 7, 0, 0x0626, 0x7fff, 4, 3, 3, // Unsupported META_ESCAPE
                3, 0, 0,
            ];
            words[10] = words[..10].iter().fold(0, |a, b| a ^ b);
            let bytes = words.into_iter().flat_map(u16::to_le_bytes).collect();
            assert_eq!(metafile::load(bytes, &mut src), STATUS_OK);
            assert_eq!(
                GdipConvertToEmfPlus(f.graphics, src, &mut success, 4, null(), &mut dst),
                STATUS_NOT_IMPLEMENTED
            );
            assert!(dst.is_null());
            assert_eq!(success, 0);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
        }
    }

    #[test]
    fn conversion_outputs_may_be_unaligned_or_adjacent_but_must_not_overlap() {
        unsafe {
            let f = Fixture::new();
            let mut data = [0xacu8; 24];
            let result = data.as_mut_ptr().add(7).cast::<Handle>();
            for offset in [4, 7, 8, 13, 14] {
                let success = data.as_mut_ptr().add(offset).cast::<BOOL>();
                assert_eq!(
                    GdipConvertToEmfPlus(f.graphics, f.source, success, 4, null(), result),
                    INVALID
                );
                assert_eq!(data, [0xac; 24]);
            }
            for offset in [3, 15] {
                let success = data.as_mut_ptr().add(offset).cast::<BOOL>();
                assert_eq!(
                    GdipConvertToEmfPlus(f.graphics, f.source, success, 4, null(), result),
                    STATUS_OK
                );
                assert_eq!(success.read_unaligned(), 1);
                assert_eq!(GdipDisposeImage(result.read_unaligned()), STATUS_OK);
                assert_eq!((data[2], data[19]), (0xac, 0xac));
            }
        }
    }

    #[test]
    fn conversion_writes_owned_bytes_after_releasing_the_source_and_honors_short_writes() {
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct Sink {
            table: *const usize,
            source: Handle,
            result: *mut Handle,
            success: *mut BOOL,
            data: *mut u8,
            used: usize,
            capacity: usize,
            calls: u32,
            failure: u64,
            released: bool,
        }
        // Native call_guest8 receives the four IStream::Write arguments
        // followed by four empty integer slots. Reenter the image API
        // before accepting any bytes and fail only after a short write.
        unsafe extern "win64" fn write(
            object: u64,
            data: u64,
            request: u64,
            written: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let p = object as *mut Sink;
            let mut sink = p.read_unaligned();
            if sink.calls == 0 {
                sink.released = sink.result.read_unaligned().is_null()
                    && sink.success.read_unaligned() == 0
                    && GdipDisposeImage(sink.source) == STATUS_OK;
            } else if sink.failure != 0 {
                (written as *mut u32).write_unaligned(0);
                return sink.failure;
            }
            let n = (request as usize).min(4093).min(sink.capacity - sink.used);
            std::ptr::copy_nonoverlapping(data as *const u8, sink.data.add(sink.used), n);
            sink.used += n;
            sink.calls += 1;
            p.write_unaligned(sink);
            (written as *mut u32).write_unaligned(n as u32);
            0
        }
        unsafe {
            let f = Fixture::new();
            let table = [0, 0, 0, 0, write as *const () as usize];
            // Cross the staging buffer boundary inside one private comment.
            let count = 65_540;
            let mut body = vec![70, count + 12, count];
            body.extend((0..count / 4).map(|i| 0x6500_0000 + i));
            for (failure, expected) in [(0, STATUS_OK), (0x8007_000e, STATUS_OUT_OF_MEMORY)] {
                let mut src = null_mut();
                assert_eq!(metafile::load(file(&body, 1), &mut src), STATUS_OK);
                let mut result = src;
                let mut success = -1;
                let mut bytes = vec![0xac; 96 * 1024];
                let mut sink = Sink {
                    table: table.as_ptr(),
                    source: src,
                    result: &mut result,
                    success: &mut success,
                    data: bytes.as_mut_ptr(),
                    used: 0,
                    capacity: bytes.len(),
                    calls: 0,
                    failure,
                    released: false,
                };
                let stream = std::ptr::addr_of_mut!(sink).cast();
                assert_eq!(
                    GdipConvertToEmfPlusToStream(
                        f.graphics,
                        src,
                        sink.success,
                        stream,
                        4,
                        null(),
                        sink.result
                    ),
                    expected
                );
                assert!(sink.released && metafile::get(src).is_none());
                if expected == STATUS_OK {
                    assert!(sink.used > 65_536 && sink.calls > 16);
                    assert_eq!(success, 1);
                    let image = metafile::get(result).unwrap();
                    assert_eq!(&bytes[..sink.used], image.enhanced().unwrap().as_slice());
                    assert_eq!(GdipDisposeImage(result), STATUS_OK);
                } else {
                    assert_eq!((sink.used, sink.calls), (4093, 1));
                    assert!(result.is_null());
                    assert_eq!(success, 0);
                }
            }
        }
    }

    #[test]
    fn stream_file_and_rejected_record_leave_coherent_outputs() {
        unsafe {
            let f = Fixture::new();
            let (mut stream, mut dst) = (null_mut(), null_mut());
            assert_eq!(
                crate::misc::ole32::CreateStreamOnHGlobal(null_mut(), 1, &mut stream),
                0
            );
            assert_eq!(
                GdipConvertToEmfPlusToStream(
                    f.graphics,
                    f.source,
                    null_mut(),
                    stream,
                    4,
                    null(),
                    &mut dst
                ),
                STATUS_OK
            );
            let bytes = streams::read_stream(stream).unwrap();
            assert_eq!(crate::com::com_call_release(stream), 0);
            assert_eq!(&bytes, &*metafile::get(dst).unwrap().enhanced().unwrap());
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);

            let tag = format!("gdip-convert-{}-{}", std::process::id(), f.token);
            let dir = std::env::temp_dir().join(&tag);
            std::fs::create_dir(&dir).unwrap();
            let guest = format!("M:\\{tag}");
            crate::path::add_mount(&guest, &dir);
            let name = crate::strings::to_wide_z(&format!("{guest}\\graphics.emf"));
            let host = dir.join("graphics.emf");
            let mut success = 0;
            assert_eq!(
                GdipConvertToEmfPlusToFile(
                    f.graphics,
                    f.source,
                    &mut success,
                    name.as_ptr(),
                    5,
                    null(),
                    &mut dst
                ),
                STATUS_OK
            );
            assert_eq!(success, 1);
            let file_bytes = std::fs::read(&host).unwrap();
            assert_eq!(
                &file_bytes,
                &*metafile::get(dst).unwrap().enhanced().unwrap()
            );
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);

            let mut unsupported = null_mut();
            // A PostScript-only picture cannot be discarded as metadata.
            let data = multi(&[(0x46535045, b"abcd")]);
            assert_eq!(metafile::load(data, &mut unsupported), STATUS_OK);
            assert_eq!(
                GdipConvertToEmfPlusToFile(
                    f.graphics,
                    unsupported,
                    &mut success,
                    name.as_ptr(),
                    4,
                    null(),
                    &mut dst
                ),
                STATUS_NOT_IMPLEMENTED
            );
            assert_eq!(success, 0);
            assert!(dst.is_null());
            assert_eq!(std::fs::read(&host).unwrap(), file_bytes);
            assert_eq!(GdipDisposeImage(unsupported), STATUS_OK);
            std::fs::remove_file(host).unwrap();
            std::fs::remove_dir(dir).unwrap();

            for kind in [0, 3, 6] {
                assert_eq!(
                    GdipConvertToEmfPlus(f.graphics, f.source, null_mut(), kind, null(), &mut dst),
                    INVALID
                );
            }
            assert_eq!(
                GdipConvertToEmfPlus(null_mut(), f.source, null_mut(), 4, null(), &mut dst),
                INVALID
            );
            assert_eq!(
                GdipConvertToEmfPlus(f.graphics, null_mut(), null_mut(), 4, null(), &mut dst),
                INVALID
            );
            assert_eq!(
                GdipConvertToEmfPlus(f.graphics, f.source, null_mut(), 4, null(), null_mut()),
                INVALID
            );
            assert_eq!(
                GdipConvertToEmfPlusToStream(
                    f.graphics,
                    f.source,
                    null_mut(),
                    null_mut(),
                    4,
                    null(),
                    &mut dst
                ),
                INVALID
            );
            assert_eq!(
                GdipConvertToEmfPlusToFile(
                    f.graphics,
                    f.source,
                    null_mut(),
                    null(),
                    4,
                    null(),
                    &mut dst
                ),
                INVALID
            );
        }
    }
}
