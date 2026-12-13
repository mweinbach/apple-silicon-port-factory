//! DrawEdge and the shared renderer for DrawThemeEdge. Edge colors and
//! diagonal geometry adapted from Wine 12.0-rc2 dlls/user32/uitools.c
//! (Copyright 1997 Dimitrie O. Paun and Bertho A. Stultiens) and
//! dlls/uxtheme/draw.c (Copyright 2003 Kevin Koltzau and 2021 Zhiyi Zhang
//! for CodeWeavers).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{paint::sys_color_pen, FillRect, GetSysColorBrush};
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::misc::gdi32::{self as gdi, POINT};
use crate::types::{BOOL, FALSE};
use crate::user32::RECT;

const LEFT: u32 = 1;
const TOP: u32 = 2;
const RIGHT: u32 = 4;
const BOTTOM: u32 = 8;
const DIAGONAL: u32 = 0x10;
const MIDDLE: u32 = 0x800;
const SOFT: u32 = 0x1000;
const ADJUST: u32 = 0x2000;
const FLAT: u32 = 0x4000;
const MONO: u32 = 0x8000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Color {
    System(i32),
    Theme(u32),
}

struct Object {
    handle: usize,
    owned: bool,
}

impl Drop for Object {
    fn drop(&mut self) {
        if self.owned && self.handle != 0 {
            unsafe {
                gdi::DeleteObject(self.handle);
            }
        }
    }
}

impl Color {
    unsafe fn object(self, pen: bool) -> Object {
        let handle = match self {
            Self::System(index) if pen => sys_color_pen(index),
            Self::System(index) => GetSysColorBrush(index),
            Self::Theme(color) if pen => gdi::CreatePen(0, 1, color),
            Self::Theme(color) => gdi::CreateSolidBrush(color),
        };
        Object {
            handle,
            owned: matches!(self, Self::Theme(_)),
        }
    }

    unsafe fn fill(self, dc: usize, rect: RECT) -> bool {
        if rect.left >= rect.right || rect.top >= rect.bottom {
            return true;
        }
        let brush = self.object(false);
        brush.handle != 0 && FillRect(dc, &rect, brush.handle) != FALSE
    }

    unsafe fn trace(self, dc: usize, points: &[POINT]) -> bool {
        let pen = self.object(true);
        let original_pen = gdi::SelectObject(dc, pen.handle);
        if original_pen == 0 {
            return false;
        }
        let result = if points.len() == 2 {
            gdi::Polyline(dc, points.as_ptr(), 2)
        } else {
            let brush = self.object(false);
            let original_brush = gdi::SelectObject(dc, brush.handle);
            if original_brush == 0 {
                FALSE
            } else {
                let result = gdi::Polygon(dc, points.as_ptr(), points.len() as i32);
                gdi::SelectObject(dc, original_brush);
                result
            }
        };
        gdi::SelectObject(dc, original_pen);
        result != FALSE
    }
}

// First member of each layer colors the top and left, second the bottom
// and right. A lone BDR_*INNER occupies the outermost pixel.
struct Edge {
    layers: [Option<[Color; 2]>; 2],
    middle: Option<Color>,
    inset: i32,
    valid: bool,
}

impl Edge {
    fn new(edge: u32, flags: u32, colors: [Option<u32>; 5]) -> Self {
        use Color::System;
        let [light, highlight, shadow, dark, face] = std::array::from_fn(|i| {
            colors[i].map_or(System([22, 20, 16, 21, 15][i]), Color::Theme)
        });
        let (outer, inner) = (edge & 3, edge & 12);
        let inset = i32::from(outer != 0) + i32::from(inner != 0);
        let mono = flags & MONO != 0;
        let plain = mono || flags & FLAT != 0;
        let valid = plain || (outer != 3 && inner != 12);
        let fill = if mono { System(5) } else { face };
        let layers = if plain {
            let border = if mono { System(6) } else { shadow };
            [
                (inset > 0).then_some([if outer == 0 { fill } else { border }; 2]),
                (inset == 2).then_some([fill; 2]),
            ]
        } else {
            let soft = flags & SOFT != 0;
            let inside = match inner {
                4 => Some([if soft { light } else { highlight }, shadow]),
                8 => Some([if soft { shadow } else { dark }, light]),
                _ => None,
            };
            let outside = match outer {
                0 => inside,
                1 => Some([if soft { highlight } else { light }, dark]),
                2 => Some([if soft { dark } else { shadow }, highlight]),
                _ => None,
            };
            [outside, if matches!(outer, 1 | 2) { inside } else { None }]
        };
        Self {
            layers,
            middle: (valid && flags & MIDDLE != 0).then_some(fill),
            inset,
            valid,
        }
    }

    fn inset_rect(rect: RECT, flags: u32, by: i32) -> RECT {
        let offset = |side| if flags & side != 0 { by } else { 0 };
        RECT::new(
            rect.left + offset(LEFT),
            rect.top + offset(TOP),
            rect.right - offset(RIGHT),
            rect.bottom - offset(BOTTOM),
        )
    }

    unsafe fn rectangular(&self, dc: usize, rect: RECT, flags: u32, content: RECT) -> bool {
        for (layer, pair) in self.layers.iter().enumerate() {
            let Some([lt, rb]) = pair else { continue };
            let r = Self::inset_rect(rect, flags, layer as i32);
            if r.left >= r.right || r.top >= r.bottom {
                break;
            }
            for (side, color, strip) in [
                (
                    TOP,
                    lt,
                    RECT {
                        bottom: r.top + 1,
                        ..r
                    },
                ),
                (
                    LEFT,
                    lt,
                    RECT {
                        right: r.left + 1,
                        ..r
                    },
                ),
                (
                    BOTTOM,
                    rb,
                    RECT {
                        top: r.bottom - 1,
                        ..r
                    },
                ),
                (
                    RIGHT,
                    rb,
                    RECT {
                        left: r.right - 1,
                        ..r
                    },
                ),
            ] {
                if flags & side != 0 && !color.fill(dc, strip) {
                    return false;
                }
            }
        }
        self.middle.is_none_or(|color| color.fill(dc, content))
    }

    unsafe fn diagonal(&self, dc: usize, rect: RECT, flags: u32) -> bool {
        let RECT {
            left: l,
            right: r,
            top: t,
            bottom: b,
        } = rect;
        let n = (r - l).min(b - t);
        let d = self.inset;
        let sides = flags & 15;
        let (x, y, u, v) = match sides {
            0 | 1 | 8 | 9 => (l - 1 + n, b - n, l - 1, b),
            3 | 12 => (l - 1 + n, t - 1 + n, l - 1, t - 1),
            _ => (l, b - 1, l + n, b - 1 - n),
        };
        let p = |x, y| POINT { x, y };
        let (a, z, fill) = match sides {
            0 | 1 | 8 | 9 => (
                p(x - 1, y),
                p(u, v - 1),
                [
                    p(x - d, y),
                    p(l, t),
                    p(u + 1, v - 1 - d),
                    p(u + 1, v - 1 - d),
                ],
            ),
            12 => (
                p(x - 1, y),
                p(u, v + 1),
                [
                    p(x - d, y),
                    p(l, b - 1),
                    p(u + 1, v + 1 + d),
                    p(u + 1, v + 1 + d),
                ],
            ),
            6 | 7 | 14 | 15 => (
                p(x + 1, y),
                p(u, v + 1),
                [
                    p(u - 1, v + 1 + d),
                    p(r - 1, t + d),
                    p(r - 1, b - 1),
                    p(x + d, y),
                ],
            ),
            3 => (
                p(x, y - 1),
                p(u + 1, v),
                [
                    p(u + 1 + d, v + 1),
                    p(r - 1, t),
                    p(r - 1, b - 1 - d),
                    p(x, y - d),
                ],
            ),
            2 | 10 | 11 => (
                p(x + 1, y - 1),
                p(u, v),
                [
                    p(u - 1, v + 1),
                    p(r - 1, t),
                    p(r - 1, b - 1 - d),
                    p(x + d, y - d),
                ],
            ),
            _ => (
                p(x, y),
                p(u - 1, v + 1),
                [
                    p(x, y),
                    p(l, t + d),
                    p(u - 1 - d, v + 1 + d),
                    p(u - 1 - d, v + 1 + d),
                ],
            ),
        };
        let index = usize::from(flags & BOTTOM != 0);
        let line = |pair: Option<[Color; 2]>, points: &[POINT]| {
            pair.is_none_or(|colors| colors[index].trace(dc, points))
        };
        line(self.layers[0], &[p(x, y), p(u, v)])
            && line(self.layers[1], &[a, z])
            && self.middle.is_none_or(|color| color.trace(dc, &fill))
    }
}

/// A conflicting raised/sunken pair returns FALSE even though the other
/// layer and BF_ADJUST may still take effect. None means rendering failed.
pub(crate) unsafe fn draw_edge(
    dc: usize,
    rect: RECT,
    edge: u32,
    flags: u32,
    colors: [Option<u32>; 5],
) -> Option<(BOOL, RECT)> {
    if gdi::GetCurrentObject(dc, 7) == 0
        || [rect.left, rect.top, rect.right, rect.bottom]
            .iter()
            .any(|v| !(i32::MIN + 3..=i32::MAX - 3).contains(v))
        || rect.right.checked_sub(rect.left).is_none()
        || rect.bottom.checked_sub(rect.top).is_none()
    {
        return None;
    }
    let style = Edge::new(edge, flags, colors);
    let content = Edge::inset_rect(rect, flags, style.inset);
    let ok = if rect.left >= rect.right || rect.top >= rect.bottom {
        true
    } else if flags & DIAGONAL != 0 {
        style.diagonal(dc, rect, flags)
    } else {
        style.rectangular(dc, rect, flags, content)
    };
    ok.then_some((style.valid as BOOL, content))
}

pub unsafe extern "win64" fn DrawEdge(dc: usize, rect: *mut RECT, edge: u32, flags: u32) -> BOOL {
    let mut bytes = [0u8; std::mem::size_of::<RECT>()];
    if !guest_io_accessible(rect as usize, bytes.len(), flags & ADJUST != 0)
        || read_guest_io_bytes(rect.cast(), &mut bytes).is_err()
    {
        return FALSE;
    }
    let input = bytes.as_ptr().cast::<RECT>().read_unaligned();
    let Some((result, content)) = draw_edge(dc, input, edge, flags, [None; 5]) else {
        return FALSE;
    };
    if flags & ADJUST != 0 {
        bytes.as_mut_ptr().cast::<RECT>().write_unaligned(content);
        if write_guest_io_bytes(rect.cast(), &bytes).is_err() {
            return FALSE;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::misc::GetSysColor;

    #[test]
    fn palette_respects_both_edge_layers_and_plain_modes() {
        use Color::System;
        let edge = |kind, flags| Edge::new(kind, flags, [None; 5]);
        assert_eq!(
            edge(5, 0).layers,
            [
                Some([System(22), System(21)]),
                Some([System(20), System(16)])
            ]
        );
        assert_eq!(
            edge(10, SOFT).layers,
            [
                Some([System(21), System(20)]),
                Some([System(16), System(22)])
            ]
        );
        assert_eq!(edge(4, 0).layers, [Some([System(20), System(16)]), None]);
        assert_eq!(
            edge(15, FLAT).layers,
            [Some([System(16); 2]), Some([System(15); 2])]
        );
        let mono = edge(15, MONO | FLAT | MIDDLE);
        assert!(mono.valid);
        assert_eq!(mono.layers, [Some([System(6); 2]), Some([System(5); 2])]);
        assert_eq!(mono.middle, Some(System(5)));
        assert!(!edge(15, SOFT).valid);
        assert_eq!(edge(15, MIDDLE).middle, None);
    }

    #[test]
    fn edge_adjustment_uses_unaligned_rect_and_preserves_dc_objects() {
        let draw: unsafe extern "win64" fn(usize, *mut RECT, u32, u32) -> BOOL = DrawEdge;
        assert_eq!(
            crate::lookup("user32.dll", "DrawEdge"),
            Some(draw as *const ())
        );
        unsafe {
            let dc = gdi::CreateCompatibleDC(0);
            let bitmap = gdi::CreateCompatibleBitmap(dc, 8, 8);
            gdi::SelectObject(dc, bitmap);
            let objects = || [1, 2, 7].map(|kind| gdi::GetCurrentObject(dc, kind));
            let original = objects();
            let mut bytes = [0xacu8; 18];
            let rect = bytes.as_mut_ptr().add(1).cast::<RECT>();
            let bounds = RECT::new(0, 0, 8, 8);
            rect.write_unaligned(bounds);
            assert_eq!(draw(0, rect, 5, ADJUST | 15), FALSE);
            assert_eq!(draw(dc, std::ptr::null_mut(), 5, ADJUST | 15), FALSE);
            assert_eq!(rect.read_unaligned(), bounds);
            assert_ne!(draw(dc, rect, 5, ADJUST | MIDDLE | 15), FALSE);
            assert_eq!(rect.read_unaligned(), RECT::new(2, 2, 6, 6));
            for (x, y, idx) in [(0, 2, 22), (2, 1, 20), (6, 3, 16), (4, 7, 21), (3, 3, 15)] {
                assert_eq!(gdi::GetPixel(dc, x, y), GetSysColor(idx));
            }
            assert_ne!(draw(dc, rect, 1, MONO | ADJUST | LEFT | BOTTOM), FALSE);
            assert_eq!(rect.read_unaligned(), RECT::new(3, 2, 6, 5));
            assert_eq!(gdi::GetPixel(dc, 2, 3), GetSysColor(6));
            // RECT.bottom is exclusive. Only y=5 belongs to this one-pixel edge.
            assert_eq!(gdi::GetPixel(dc, 4, 5), GetSysColor(6));
            assert_eq!(gdi::GetPixel(dc, 4, 4), GetSysColor(15));
            assert_eq!(draw(dc, rect, 3, ADJUST | TOP), FALSE);
            assert_eq!(rect.read_unaligned(), RECT::new(3, 3, 6, 5));
            rect.write_unaligned(bounds);
            assert_ne!(draw(dc, rect, 5, DIAGONAL | BOTTOM | LEFT), FALSE);
            assert_eq!(rect.read_unaligned(), bounds);
            assert_eq!(gdi::GetPixel(dc, 4, 3), GetSysColor(21));
            assert_eq!(gdi::GetPixel(dc, 4, 2), GetSysColor(16));
            assert_eq!((bytes[0], bytes[17]), (0xac, 0xac));
            assert_eq!(objects(), original);
            assert_ne!(gdi::DeleteDC(dc), FALSE);
            assert_ne!(gdi::DeleteObject(bitmap), FALSE);
        }
    }
}
