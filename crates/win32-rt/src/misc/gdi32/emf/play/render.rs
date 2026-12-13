//! Variable-sized EMF records are bounded to their own nSize before
//! being passed to GDI. Offsets in EMRTEXT and DIB records are relative
//! to the record, not to the file.
use super::*;

fn require(ok: bool) -> Checked<()> {
    if ok {
        Ok(())
    } else {
        Err(0)
    }
}

unsafe fn poly(hdc: usize, kind: u32, r: Record<'_>) -> Checked<()> {
    let short = kind >= 85;
    let op = match kind {
        85..=91 => kind - 83,
        92 => 56,
        _ => kind,
    };
    let pieces = if matches!(op, 7 | 8) {
        r.u(24)? as usize
    } else {
        0
    };
    let total = r.u(if matches!(op, 7 | 8) { 28 } else { 24 })? as usize;
    if total == 0 || total > 1_048_576 || pieces > total {
        return Err(BAD);
    }
    let mut counts = Vec::new();
    let start = if matches!(op, 7 | 8) {
        if pieces == 0 {
            return Err(BAD);
        }
        let raw = r.data(32, pieces * 4)?;
        counts.try_reserve_exact(pieces).map_err(|_| NO_MEMORY)?;
        for chunk in raw.chunks_exact(4) {
            counts.push(dword(chunk, 0));
        }
        if counts.iter().map(|&x| x as usize).sum::<usize>() != total {
            return Err(BAD);
        }
        32 + pieces * 4
    } else {
        28
    };
    let stride = if short { 4 } else { 8 };
    let raw = r.data(start, total * stride)?;
    let mut points = Vec::new();
    points.try_reserve_exact(total).map_err(|_| NO_MEMORY)?;
    for p in raw.chunks_exact(stride) {
        let point = if short {
            POINT {
                x: i16::from_le_bytes([p[0], p[1]]) as i32,
                y: i16::from_le_bytes([p[2], p[3]]) as i32,
            }
        } else {
            POINT {
                x: dword(p, 0) as i32,
                y: dword(p, 4) as i32,
            }
        };
        points.push(point);
    }
    let ptr = points.as_ptr();
    let ok = match op {
        2 => gdi::PolyBezier(hdc, ptr, total as u32),
        3 => gdi::Polygon(hdc, ptr, total as i32),
        4 => gdi::Polyline(hdc, ptr, total as i32),
        5 => gdi::PolyBezierTo(hdc, ptr, total as u32),
        6 => gdi::PolylineTo(hdc, ptr, total as u32),
        7 => gdi::PolyPolyline(hdc, ptr, counts.as_ptr(), pieces as u32),
        8 => gdi::PolyPolygon(hdc, ptr, counts.as_ptr().cast(), pieces as i32),
        56 => gdi::PolyDraw(
            hdc,
            ptr,
            r.data(start + total * stride, total)?.as_ptr(),
            total as u32,
        ),
        _ => return Err(BAD),
    };
    require(ok != FALSE)
}

unsafe fn text(dc: usize, kind: u32, r: Record<'_>) -> Checked<()> {
    let wide = matches!(kind, 84 | 97);
    let poly = matches!(kind, 96 | 97);
    let fields = if poly { 40 } else { 36 };
    let count = if poly { r.u(36)? as usize } else { 1 };
    if count > 16384 {
        return Err(BAD);
    }
    r.data(fields, count * 40)?;
    for i in 0..count {
        let at = fields + 40 * i;
        let n = r.u(at + 8)? as usize;
        let start = r.u(at + 12)? as usize;
        let flags = r.u(at + 16)?;
        let dx = r.u(at + 36)? as usize;
        if n > 1_048_576 || (n != 0 && start < fields + count * 40) {
            return Err(BAD);
        }
        let rect = r.data(at + 20, 16)?.as_ptr().cast::<GdiRect>();
        let s = r
            .data(start, n * if wide || flags & 16 != 0 { 2 } else { 1 })?
            .as_ptr();
        let advances = if dx == 0 {
            null()
        } else {
            if dx < fields + count * 40 {
                return Err(BAD);
            }
            r.data(dx, n * if flags & 0x2000 != 0 { 8 } else { 4 })?
                .as_ptr()
                .cast()
        };
        let (x, y) = (r.i(at)?, r.i(at + 4)?);
        let ok = if wide {
            gdi::ExtTextOutW(dc, x, y, flags, rect, s.cast(), n as u32, advances)
        } else {
            gdi::ExtTextOutA(dc, x, y, flags, rect, s.cast(), n as u32, advances)
        };
        require(ok != FALSE)?;
    }
    Ok(())
}

unsafe fn region(t: Table, kind: u32, r: Record<'_>) -> Checked<()> {
    let dc = t.hdc;
    let (at, n) = if kind == 75 {
        (16, r.u(8)?)
    } else {
        (
            match kind {
                71 => 32,
                72 => 40,
                _ => 28,
            },
            r.u(24)?,
        )
    };
    let brush = if matches!(kind, 71 | 72) {
        t.object(r.u(28)?)?
    } else {
        0
    };
    let (w, h) = if kind == 72 {
        (r.i(32)?, r.i(36)?)
    } else {
        (0, 0)
    };
    let mode = if kind == 75 { r.i(12)? } else { 0 };
    if kind == 75 && n == 0 {
        return require(gdi::ExtSelectClipRgn(dc, 0, mode) != 0);
    }
    if n < 32 {
        return Err(BAD);
    }
    let data = r.data(at, n as usize)?;
    let region = gdi::ExtCreateRegion(null(), n, data.as_ptr());
    if region == 0 {
        return Err(0);
    }
    let ok = match kind {
        71 => gdi::FillRgn(dc, region, brush),
        72 => gdi::FrameRgn(dc, region, brush, w, h),
        73 => gdi::InvertRgn(dc, region),
        74 => gdi::PaintRgn(dc, region),
        _ => gdi::ExtSelectClipRgn(dc, region, mode),
    };
    let error = crate::teb::last_error();
    gdi::DeleteObject(region);
    crate::teb::set_last_error(error);
    require(ok != 0)
}

unsafe fn dib(dc: usize, kind: u32, r: Record<'_>) -> Checked<()> {
    let (info, size, bits, n) = (r.u(48)? as usize, r.u(52)?, r.u(56)? as usize, r.u(60)?);
    let usage = r.u(64)?;
    let first = if kind == 80 { 76 } else { 80 };
    if info < first || bits < first || size < 12 || n == 0 {
        return Err(BAD);
    }
    let bmi = r.data(info, size as usize)?.as_ptr();
    let pixels = r.data(bits, n as usize)?.as_ptr();
    let scans = if kind == 80 { Some(r.u(72)?) } else { None };
    if !gdi::dib::dib_transfer_range(bmi, usage, size, n, scans) {
        return Err(BAD);
    }
    let length = if kind == 80 {
        gdi::SetDIBitsToDevice(
            dc,
            r.i(24)?,
            r.i(28)?,
            r.u(40)?,
            r.u(44)?,
            r.i(32)?,
            r.i(36)?,
            r.u(68)?,
            r.u(72)?,
            pixels,
            bmi,
            usage,
        )
    } else {
        gdi::StretchDIBits(
            dc,
            r.i(24)?,
            r.i(28)?,
            r.i(72)?,
            r.i(76)?,
            r.i(32)?,
            r.i(36)?,
            r.i(40)?,
            r.i(44)?,
            pixels,
            bmi,
            usage,
            r.u(68)?,
        )
    };
    require(length != 0 && length != -1)
}

unsafe fn ext_pen(table: Table, r: Record<'_>) -> Checked<()> {
    let (style, width, brush, color, hatch, n) =
        (r.u(28)?, r.u(32)?, r.u(36)?, r.u(40)?, r.u(44)?, r.u(48)?);
    if brush > 2 || r.u(16)? != 0 || r.u(24)? != 0 {
        return Err(UNSUPPORTED);
    }
    let logbrush = [brush, color, hatch, 0u32];
    let styles = r.data(52, n as usize * 4)?.as_ptr().cast();
    table.create(r.u(8)?, || {
        gdi::ExtCreatePen(style, width, logbrush.as_ptr().cast(), n, styles)
    })
}

unsafe fn arc(dc: usize, kind: u32, r: Record<'_>) -> Checked<()> {
    let (l, t, x, y) = (r.i(8)?, r.i(12)?, r.i(16)?, r.i(20)?);
    let (sx, sy, ex, ey) = (r.i(24)?, r.i(28)?, r.i(32)?, r.i(36)?);
    let ok = match kind {
        45 => gdi::Arc(dc, l, t, x, y, sx, sy, ex, ey),
        46 => gdi::Chord(dc, l, t, x, y, sx, sy, ex, ey),
        47 => gdi::Pie(dc, l, t, x, y, sx, sy, ex, ey),
        _ => gdi::ArcTo(dc, l, t, x, y, sx, sy, ex, ey),
    };
    require(ok != FALSE)
}

pub(super) unsafe fn apply(t: Table, r: Record<'_>) -> Checked<()> {
    let dc = t.hdc;
    let kind = r.u(0)?;
    let ok = match kind {
        1 => {
            r.data(0, 88)?;
            true
        }
        14 => {
            r.data(0, 20)?;
            true
        }
        2..=8 | 56 | 85..=92 => return poly(dc, kind, r),
        9..=12 | 17 | 31 | 32 | 35 | 36 => return mapping::apply(t, kind, r),
        13 => gdi::SetBrushOrgEx(dc, r.i(8)?, r.i(12)?, null_mut()) != FALSE,
        15 => gdi::SetPixel(dc, r.i(8)?, r.i(12)?, r.u(16)?) != gdi::CLR_INVALID,
        16 => gdi::SetMapperFlags(dc, r.u(8)?) != u32::MAX,
        18 => gdi::SetBkMode(dc, r.i(8)?) != 0,
        19 => gdi::SetPolyFillMode(dc, r.i(8)?) != 0,
        20 => gdi::SetROP2(dc, r.i(8)?) != 0,
        21 => gdi::SetStretchBltMode(dc, r.i(8)?) != 0,
        22 => gdi::SetTextAlign(dc, r.u(8)?) != u32::MAX,
        23 => gdi::SetColorAdjustment(dc, r.data(8, 24)?.as_ptr()) != FALSE,
        24 => gdi::SetTextColor(dc, r.u(8)?) != gdi::CLR_INVALID,
        25 => gdi::SetBkColor(dc, r.u(8)?) != gdi::CLR_INVALID,
        26 => gdi::OffsetClipRgn(dc, r.i(8)?, r.i(12)?) != 0,
        27 => gdi::MoveToEx(dc, r.i(8)?, r.i(12)?, null_mut()) != FALSE,
        28 => gdi::SetMetaRgn(dc) != 0,
        29 => gdi::ExcludeClipRect(dc, r.i(8)?, r.i(12)?, r.i(16)?, r.i(20)?) != 0,
        30 => gdi::IntersectClipRect(dc, r.i(8)?, r.i(12)?, r.i(16)?, r.i(20)?) != 0,
        33 => return t.save(),
        34 => return t.restore(r.i(8)?),
        37 => {
            let h = t.object(r.u(8)?)?;
            if !matches!(gdi::GetObjectType(h), 1 | 2 | 6 | 11) {
                return Err(BAD);
            }
            gdi::SelectObject(dc, h) != 0
        }
        38 => {
            let pen = r.data(12, 16)?.as_ptr();
            return t.create(r.u(8)?, || gdi::CreatePenIndirect(pen));
        }
        39 => {
            let brush = [r.u(12)?, r.u(16)?, r.u(20)?, 0];
            if brush[0] > 2 {
                return Err(UNSUPPORTED);
            }
            return t.create(r.u(8)?, || gdi::CreateBrushIndirect(brush.as_ptr().cast()));
        }
        40 => return t.delete(r.u(8)?),
        41 => gdi::AngleArc(dc, r.i(8)?, r.i(12)?, r.u(16)?, r.f(20)?, r.f(24)?) != FALSE,
        42 => gdi::Ellipse(dc, r.i(8)?, r.i(12)?, r.i(16)?, r.i(20)?) != FALSE,
        43 => gdi::Rectangle(dc, r.i(8)?, r.i(12)?, r.i(16)?, r.i(20)?) != FALSE,
        44 => {
            gdi::RoundRect(
                dc,
                r.i(8)?,
                r.i(12)?,
                r.i(16)?,
                r.i(20)?,
                r.i(24)?,
                r.i(28)?,
            ) != FALSE
        }
        45..=47 | 55 => return arc(dc, kind, r),
        48 => gdi::SelectPalette(dc, t.object(r.u(8)?)?, FALSE) != 0,
        49 => {
            let n = (r.u(12)? >> 16) as usize;
            let palette = r.data(12, 4 + n * 4)?.as_ptr();
            return t.create(r.u(8)?, || gdi::CreatePalette(palette));
        }
        50 => {
            let n = r.u(16)?;
            let entries = r.data(20, n as usize * 4)?.as_ptr();
            gdi::SetPaletteEntries(t.object(r.u(8)?)?, r.u(12)?, n, entries) == n
        }
        51 => gdi::ResizePalette(t.object(r.u(8)?)?, r.u(12)?) != FALSE,
        52 => gdi::RealizePalette(dc) != u32::MAX,

        53 => gdi::ExtFloodFill(dc, r.i(8)?, r.i(12)?, r.u(16)?, r.u(20)?) != FALSE,
        54 => gdi::LineTo(dc, r.i(8)?, r.i(12)?) != FALSE,
        57 => gdi::SetArcDirection(dc, r.i(8)?) != 0,
        58 => gdi::SetMiterLimit(dc, r.f(8)?, null_mut()) != FALSE,
        59 => gdi::BeginPath(dc) != FALSE,
        60 => gdi::EndPath(dc) != FALSE,
        61 => gdi::CloseFigure(dc) != FALSE,
        62 => gdi::FillPath(dc) != FALSE,
        63 => gdi::StrokeAndFillPath(dc) != FALSE,
        64 => gdi::StrokePath(dc) != FALSE,
        65 => gdi::FlattenPath(dc) != FALSE,
        66 => gdi::WidenPath(dc) != FALSE,
        67 => gdi::SelectClipPath(dc, r.i(8)?) != FALSE,
        68 => gdi::AbortPath(dc) != FALSE,
        70 => {
            let n = r.u(8)?;
            let data = r.data(12, n as usize)?;
            // Comments have no GDI drawing operation. Preserve their
            // payload when playing into another EMF recorder.
            if gdi::GetObjectType(dc) == 12 || gdi::GdiIsMetaPrintDC(dc) != FALSE {
                gdi::GdiComment(dc, n, data.as_ptr()) != FALSE
            } else {
                true
            }
        }
        71..=75 => return region(t, kind, r),
        76 if gdi::is_pattern_only_rop(r.u(40)?) => {
            r.data(0, 100)?;
            gdi::PatBlt(dc, r.i(24)?, r.i(28)?, r.i(32)?, r.i(36)?, r.u(40)?) != FALSE
        }
        76 | 77 | 114 | 116 => return bitmap(dc, kind, r),
        80 | 81 => return dib(dc, kind, r),
        82 => {
            let font = r.data(12, 92)?.as_ptr();
            return t.create(r.u(8)?, || gdi::CreateFontIndirectW(font));
        }
        83 | 84 | 96 | 97 => return text(dc, kind, r),
        95 => return ext_pen(t, r),
        98 => gdi::SetICMMode(dc, r.i(8)?) != 0,
        105 | 106 => {
            let code = r.i(8)?;
            let n = r.i(12)?;
            let data = r.data(16, n as usize)?.as_ptr();
            if kind == 105 {
                gdi::DrawEscape(dc, code, n, data) > 0
            } else {
                gdi::ExtEscape(dc, code, n, data, 0, null_mut()) > 0
            }
        }
        115 => gdi::SetLayout(dc, r.u(8)?) != u32::MAX,
        118 => {
            let (n, items, mode) = (r.u(24)?, r.u(28)?, r.u(32)?);
            let size = n as usize * 16;
            let vertices = r.data(36, size)?.as_ptr();
            let mesh = r
                .data(36 + size, items as usize * if mode == 2 { 12 } else { 8 })?
                .as_ptr()
                .cast();
            gdi::GdiGradientFill(dc, vertices, n, mesh, items, mode) != FALSE
        }
        120 => gdi::SetTextJustification(dc, r.i(8)?, r.i(12)?) != FALSE,
        _ => {
            log::debug!("PlayEnhMetaFileRecord: unsupported EMR {kind}");
            return Err(UNSUPPORTED);
        }
    };
    require(ok)
}

// Snapshot an EMR source into an independent DIB section, including the
// fourth channel of a 32-bit BI_RGB bitmap. Converting via a compatible
// DDB would discard the alpha bytes needed for EMR_ALPHABLEND.
unsafe fn bitmap(dc: usize, kind: u32, r: Record<'_>) -> Checked<()> {
    let fixed = if kind == 76 { 100 } else { 108 };
    let (x, y, w, h) = (r.i(24)?, r.i(28)?, r.i(32)?, r.i(36)?);
    let op = r.u(40)?;
    let (sx, sy) = (r.i(44)?, r.i(48)?);
    let (sw, sh) = if kind == 76 {
        (w, h)
    } else {
        (r.i(100)?, r.i(104)?)
    };
    let transform = r.matrix(52)?;
    let background = r.u(76)?;
    let usage = r.u(80)?;
    let (off_info, cb_info) = (r.u(84)? as usize, r.u(88)? as usize);
    let (off_bits, cb_bits) = (r.u(92)? as usize, r.u(96)? as usize);
    if off_info < fixed || off_bits < fixed || cb_info < 12 || cb_bits == 0 {
        return Err(BAD);
    }
    let info = r.data(off_info, cb_info)?;
    let bits = r.data(off_bits, cb_bits)?;
    let layout = gdi::dib::Layout::parse(info.as_ptr(), usage, info.len()).ok_or(BAD)?;
    let bytes = layout.stride.checked_mul(layout.height).ok_or(BAD)?;
    if bytes > bits.len() || bytes > LIMIT {
        return Err(BAD);
    }
    let mut pixels = null_mut();
    let image = gdi::CreateDIBSection(dc, info.as_ptr(), usage, &mut pixels, null_mut(), 0);
    if image == 0 {
        return Err(0);
    }
    std::ptr::copy_nonoverlapping(bits.as_ptr(), pixels.cast::<u8>(), bytes);

    let src = gdi::CreateCompatibleDC(0);
    let old = if src != 0 {
        gdi::SelectObject(src, image)
    } else {
        0
    };
    let ok = old != 0
        && gdi::SetGraphicsMode(src, gdi::GM_ADVANCED) != 0
        && gdi::SetWorldTransform(src, &transform) != FALSE
        && {
            gdi::SetBkColor(src, background);
            (match kind {
                76 => gdi::BitBlt(dc, x, y, w, h, src, sx, sy, op),
                77 => gdi::StretchBlt(dc, x, y, w, h, src, sx, sy, sw, sh, op),
                114 => gdi::GdiAlphaBlend(dc, x, y, w, h, src, sx, sy, sw, sh, op),
                116 => gdi::GdiTransparentBlt(dc, x, y, w, h, src, sx, sy, sw, sh, op),
                _ => FALSE,
            }) != FALSE
        };
    let error = crate::teb::last_error();
    if old != 0 {
        gdi::SelectObject(src, old);
    }
    if src != 0 {
        gdi::DeleteDC(src);
    }
    gdi::DeleteObject(image);
    crate::teb::set_last_error(error);
    require(ok)
}
