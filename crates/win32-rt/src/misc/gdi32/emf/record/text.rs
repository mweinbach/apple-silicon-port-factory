//! EMR_EXTTEXTOUTW, based on Wine dlls/gdi32/emfdc.c (see parent).
//! The text provider has already expanded ANSI spans and computed UTF-16
//! advances. Keep one advance per code unit, with paired values for ETO_PDY.
//! The offString and offDx fields are byte offsets from the EMR header.

use super::*;
use crate::misc::gdi32::GM_COMPATIBLE;

const OPAQUE: u32 = 2;
const CLIPPED: u32 = 4;
const PDY: u32 = 0x2000;

fn region(rect: GdiRect) -> [i32; 4] {
    [rect.left, rect.top, rect.right, rect.bottom]
}

fn dimensions(
    dc: &DcState,
    origin: POINT,
    positions: &[POINT],
    height: i32,
    ascent: i32,
    flags: u32,
    rectangle: Option<GdiRect>,
) -> [i32; 4] {
    if dc.recording() {
        return EMPTY;
    }
    let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    if positions.len() > 1 {
        let total = *positions.last().unwrap();
        let fraction = match dc.text_align & 6 {
            2 => 1,
            6 => 2,
            _ => 0,
        };
        let mut origin = if dc.text_align & 1 != 0 {
            dc.current_pos
        } else {
            origin
        };
        if fraction != 0 {
            origin.x = origin.x.saturating_sub(total.x / fraction);
            origin.y = origin.y.saturating_sub(total.y / fraction);
        }
        let offset = match dc.text_align & 24 {
            8 => height,
            24 => ascent,
            _ => 0,
        };
        origin.y = origin.y.saturating_sub(offset);
        for p in positions {
            let x = origin.x.saturating_add(p.x);
            let y = origin.y.saturating_add(p.y);
            for dy in [0, height] {
                let pt = dc.device_point(POINT {
                    x,
                    y: y.saturating_add(dy),
                });
                bounds[0] = bounds[0].min(pt.x);
                bounds[1] = bounds[1].min(pt.y);
                bounds[2] = bounds[2].max(pt.x);
                bounds[3] = bounds[3].max(pt.y);
            }
        }
    }

    if let Some(r) = rectangle {
        let a = dc.device_edge(POINT {
            x: r.left,
            y: r.top,
        });
        let b = dc.device_edge(POINT {
            x: r.right,
            y: r.bottom,
        });
        let l = a.x.min(b.x);
        let t = a.y.min(b.y);
        let r = a.x.max(b.x).saturating_sub(1);
        let b = a.y.max(b.y).saturating_sub(1);
        if flags & CLIPPED != 0 {
            bounds = [
                bounds[0].max(l),
                bounds[1].max(t),
                bounds[2].min(r),
                bounds[3].min(b),
            ];
        }
        if flags & OPAQUE != 0 {
            bounds = [
                bounds[0].min(l),
                bounds[1].min(t),
                bounds[2].max(r),
                bounds[3].max(b),
            ];
        }
    }
    if bounds[0] > bounds[2] || bounds[1] > bounds[3] {
        EMPTY
    } else {
        bounds
    }
}

impl Recorder {
    pub(in crate::misc::gdi32) fn text(
        &self,
        dc: &DcState,
        origin: POINT,
        flags: u32,
        rectangle: Option<GdiRect>,
        units: &[u16],
        positions: &[POINT],
        height: i32,
        ascent: i32,
    ) -> bool {
        if positions.len() != units.len() + 1 || (self.kind == 4 && flags & (PDY | 0x10) != 0) {
            fail(UNSUPPORTED);
            return false;
        }
        let bounds = dimensions(dc, origin, positions, height, ascent, flags, rectangle);
        let mut data = Vec::new();
        let size = (units.len() * 2).next_multiple_of(4);
        if data.try_reserve_exact(size + units.len() * 8).is_err() {
            fail(NO_MEMORY);
            return false;
        }
        for value in units {
            data.extend(value.to_le_bytes());
        }
        data.resize(size, 0);
        for pair in positions.windows(2) {
            data.extend(pair[1].x.saturating_sub(pair[0].x).to_le_bytes());
            if flags & PDY != 0 {
                data.extend(pair[1].y.saturating_sub(pair[0].y).to_le_bytes());
            }
        }

        let scale = |i: usize, viewport: i32, window: i32| {
            if dc.graphics_mode == GM_COMPATIBLE && window != 0 {
                (100.0 * self.mm[i] as f32 / self.device[i] as f32 * viewport as f32
                    / window as f32)
                    .to_bits()
            } else {
                0
            }
        };
        let [l, t, r, b] = rectangle.map_or(EMPTY, region);
        let [left, top, right, bottom] = bounds.map(|n| n as u32);
        let flags = if rectangle.is_some() {
            flags
        } else {
            flags & !(CLIPPED | OPAQUE)
        };
        self.write(
            84,
            &[
                left,
                top,
                right,
                bottom,
                dc.graphics_mode as u32,
                scale(0, dc.vport_ext.0, dc.wnd_ext.0),
                scale(1, dc.vport_ext.1, dc.wnd_ext.1),
                origin.x as u32,
                origin.y as u32,
                units.len() as u32,
                76,
                flags,
                l as u32,
                t as u32,
                r as u32,
                b as u32,
                76 + size as u32,
            ],
            &data,
            bounds,
        )
    }
}
