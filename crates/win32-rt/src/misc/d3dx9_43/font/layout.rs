// SPDX-License-Identifier: LGPL-2.1-or-later
// Layout and clipping based on Wine 12.0-rc2 dlls/d3dx9_36/font.c and
// tests/core.c, Copyright 2008-2009 Tony Wasserka. See LICENSE-LGPL-2.1.

use super::super::sprite::D3DXCreateSprite;
use super::*;

const CENTER: u32 = 0x1;
const RIGHT: u32 = 0x2;
const VCENTER: u32 = 0x4;
const BOTTOM: u32 = 0x8;
const WORDBREAK: u32 = 0x10;
const SINGLELINE: u32 = 0x20;
const NOCLIP: u32 = 0x100;
const CALCRECT: u32 = 0x400;

struct Line {
    range: std::ops::Range<usize>,
    width: i64,
}

fn space(ch: u16) -> bool {
    ch == 32 || ch == 9
}

fn lines(units: &[u16], widths: &[i32], limit: i64, flags: u32) -> Vec<Line> {
    let mut lines = Vec::new();
    let wrap = flags & SINGLELINE == 0 && flags & WORDBREAK != 0 && limit > 0;
    let mut start = 0;
    while start < units.len() {
        let mut end = start;
        let mut width = 0;
        let mut previous = None;
        let next = loop {
            if end == units.len() || units[end] == 10 {
                break end + 1;
            }
            let after = width + i64::from(widths[end]);
            if space(units[end]) {
                previous = Some((end, width));
            }
            if wrap && end > start && after > limit {
                if let Some((index, w)) = previous.filter(|x| x.0 > start) {
                    end = index;
                    width = w;
                    break end + 1;
                }
                break end;
            }
            width = after;
            end += 1;
        };
        lines.push(Line {
            range: start..end,
            width,
        });
        start = next;
    }
    lines
}

fn aligned(from: i32, to: i32, size: i64, center: bool, far: bool) -> i64 {
    let (from, to) = (i64::from(from), i64::from(to));
    if center {
        from + (to - from - size) / 2
    } else if far {
        to - size
    } else {
        from
    }
}

fn clip(src: &mut RECT, mut x: i64, mut y: i64, bounds: Option<RECT>) -> Option<[f32; 3]> {
    if let Some(b) = bounds {
        let x2 = x + i64::from(src.right - src.left);
        let y2 = y + i64::from(src.bottom - src.top);
        if x >= b.right as i64 || y >= b.bottom as i64 || x2 <= b.left as i64 || y2 <= b.top as i64
        {
            return None;
        }
        let left = (i64::from(b.left) - x).max(0);
        let top = (i64::from(b.top) - y).max(0);
        src.left += left as i32;
        src.top += top as i32;
        src.right -= (x2 - i64::from(b.right)).max(0) as i32;
        src.bottom -= (y2 - i64::from(b.bottom)).max(0) as i32;
        if src.right <= src.left || src.bottom <= src.top {
            return None;
        }
        x += left;
        y += top;
    }
    Some([x as f32, y as f32, 0.])
}

unsafe fn render(
    font: &Font,
    sprite: Object,
    mut units: Vec<u16>,
    out: *mut RECT,
    mut flags: u32,
    color: u32,
) -> Hr<i32> {
    if units.is_empty() {
        return Ok(0);
    }
    let mut rect = if out.is_null() {
        flags |= NOCLIP;
        RECT::default()
    } else {
        checked_range(out, 1, flags & CALCRECT != 0)?;
        out.read_unaligned()
    };
    units.retain(|&u| u != 13 && (u != 10 || flags & SINGLELINE == 0));
    let indices = glyphs(font, &units)?;
    let mut widths = vec![0i32; indices.len()];
    if !indices.is_empty()
        && gdi::GetCharWidthI(
            font.context.dc,
            0,
            indices.len() as u32,
            indices.as_ptr(),
            widths.as_mut_ptr(),
        ) == 0
    {
        return Err(D3DXERR_INVALIDDATA);
    }
    let lines = lines(
        &units,
        &widths,
        i64::from(rect.right) - i64::from(rect.left),
        flags,
    );
    let line_height = i64::from(font.metrics.tmHeight);
    let total = line_height * lines.len() as i64;
    let mut y = aligned(
        rect.top,
        rect.bottom,
        total,
        flags & VCENTER != 0,
        flags & BOTTOM != 0,
    );
    let to_long = |n: i64| n.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    if flags & CALCRECT != 0 {
        let width = lines.iter().map(|l| l.width).max().unwrap_or(0);
        let x = aligned(
            rect.left,
            rect.right,
            width,
            flags & CENTER != 0,
            flags & RIGHT != 0,
        );
        rect = RECT {
            left: to_long(x),
            right: to_long(x + width),
            top: to_long(y),
            bottom: to_long(y + total),
        };
        if !out.is_null() {
            out.write_unaligned(rect);
        }
        return Ok(to_long(total));
    }
    let local = sprite.is_null();
    let target = if local {
        let mut raw = null_mut();
        let hr = D3DXCreateSprite(font.device.ptr(), &mut raw);
        if hr < 0 {
            return Err(hr);
        }
        let target = Interface::adopt(raw)?;
        target.request(8, [0x10])?;
        target
    } else {
        Interface::retain(sprite)?
    };
    let bounds = (flags & NOCLIP == 0).then_some(rect);
    let result = font.atlas.edit(|cache| {
        for line in lines {
            let mut x = aligned(
                rect.left,
                rect.right,
                line.width,
                flags & CENTER != 0,
                flags & RIGHT != 0,
            );
            for i in line.range {
                let glyph = cache.get(font, indices[i])?;
                if let Some(texture) = glyph.texture {
                    let mut src = glyph.rect;
                    if let Some(position) = clip(
                        &mut src,
                        x + glyph.cell.x as i64,
                        y + glyph.cell.y as i64,
                        bounds,
                    ) {
                        target.request(
                            9,
                            [
                                texture as u64,
                                &src as *const _ as u64,
                                0,
                                position.as_ptr() as u64,
                                color as u64,
                            ],
                        )?;
                    }
                }
                x += i64::from(widths[i]);
            }
            y += line_height;
            if bounds.is_some_and(|b| y >= b.bottom as i64) {
                break;
            }
        }
        Ok(to_long(y - i64::from(rect.top)))
    });
    if local {
        let end = target.request(11, []);
        if result.is_ok() {
            end?;
        }
    }
    result
}

pub(super) unsafe extern "win64" fn draw<const W: bool>(
    this: This,
    sprite: Object,
    ptr: *const u8,
    count: i32,
    rect: *mut RECT,
    flags: u32,
    color: u32,
) -> i32 {
    text::<W>(ptr, count)
        .and_then(|units| render(ComObj::inner(this), sprite, units, rect, flags, color))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrapped_text_advances_even_when_one_character_overflows() {
        let units: Vec<_> = "a bc\nx".encode_utf16().collect();
        let result = lines(&units, &[5; 6], 9, WORDBREAK);
        assert_eq!(
            result.iter().map(|l| l.range.clone()).collect::<Vec<_>>(),
            [0..1, 2..3, 3..4, 5..6]
        );
        let mut src = RECT {
            left: 16,
            top: 16,
            right: 26,
            bottom: 26,
        };
        let bounds = RECT {
            left: 1,
            top: 2,
            right: 6,
            bottom: 8,
        };
        assert_eq!(clip(&mut src, 0, 0, Some(bounds)), Some([1., 2., 0.]));
        assert_eq!(
            src,
            RECT {
                left: 17,
                top: 18,
                right: 22,
                bottom: 24
            }
        );
    }
}
