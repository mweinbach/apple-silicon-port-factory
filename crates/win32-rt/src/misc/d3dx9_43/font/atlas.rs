// SPDX-License-Identifier: LGPL-2.1-or-later
// Glyph grid and metrics adapted from Wine 12.0-rc2 dlls/d3dx9_36/font.c
// and tests/core.c, Copyright 2008-2009 Tony Wasserka. See LICENSE-LGPL-2.1.

use super::super::{
    fill::TextureLevel,
    requirements::{create_prepared, Kind},
};
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Atlas {
    pages: Vec<Page>,
    items: HashMap<u16, Glyph>,
    size: usize,
}

struct Page {
    texture: Interface,
    edge: usize,
    cell: usize,
    levels: u32,
    occupied: usize,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Glyph {
    pub texture: Option<usize>,
    pub rect: RECT,
    pub cell: POINT,
}

fn morton(mut index: usize) -> (usize, usize) {
    let (mut x, mut y, mut bit) = (0, 0, 1);
    while index != 0 {
        if index & 1 != 0 {
            x |= bit;
        }
        if index & 2 != 0 {
            y |= bit;
        }
        bit <<= 1;
        index >>= 2;
    }
    (x, y)
}

fn layout(height: usize, requested: u32) -> (usize, usize, u32) {
    let cell = height.max(1).next_power_of_two();
    let edge = cell.max((cell * 16).min(256));
    let limit = cell.ilog2() + 1;
    (
        cell,
        edge,
        if requested == 0 {
            limit
        } else {
            requested.min(limit)
        },
    )
}

impl Atlas {
    unsafe fn page(&mut self, font: &Font, minimum: usize) -> Hr<&mut Page> {
        let (cell, edge, levels) = layout(font.metrics.tmHeight as usize, font.desc.params.mips);
        // Some bearings or the one-pixel transparent border can extend
        // beyond a standard cell. Allocate those glyphs in a wider grid.
        let cell = cell.max(minimum.next_power_of_two());
        let edge = edge.max(cell);
        if let Some(i) = self
            .pages
            .iter()
            .rposition(|p| p.cell == cell && p.occupied < (p.edge / p.cell).pow(2))
        {
            return Ok(&mut self.pages[i]);
        }
        if edge > 4096 {
            return Err(E_OUTOFMEMORY);
        }
        let size = (0..levels).map(|n| 4 * (edge >> n).pow(2)).sum::<usize>();
        if self.size + size > 256 * 1024 * 1024 {
            return Err(E_OUTOFMEMORY);
        }
        let mut raw = null_mut();
        create_prepared(
            font.device.ptr(),
            Kind::Texture,
            [edge as u32, edge as u32, 1, levels, 21],
            0,
            1,
            &mut raw,
        )?;
        let texture = Interface::adopt(raw)?;
        self.pages.push(Page {
            texture,
            edge,
            cell,
            levels,
            occupied: 0,
        });
        self.size += size;
        Ok(self.pages.last_mut().unwrap())
    }

    pub(super) unsafe fn get(&mut self, font: &Font, index: u16) -> Hr<Glyph> {
        if let Some(&glyph) = self.items.get(&index) {
            return Ok(glyph);
        }
        let (gm, data) = outline(font.context.dc, index, 0x86)?;
        let (w, h) = (gm.width as usize, gm.height as usize);
        let glyph = if data.is_empty() {
            Glyph::default()
        } else {
            let pitch = w.div_ceil(4) * 4;
            if pitch.checked_mul(h) != Some(data.len()) {
                return Err(D3DXERR_INVALIDDATA);
            }
            let page = self.page(font, w.max(h) + 2)?;
            let mut alpha = vec![0u8; page.cell * page.cell];
            for y in 0..h {
                for x in 0..w {
                    // GGO_GRAY8_BITMAP samples cover the inclusive range 0..64.
                    alpha[(1 + y) * page.cell + 1 + x] =
                        ((data[y * pitch + x] as u16 * 255 + 32) / 64) as u8;
                }
            }
            let (x, y) = page.put(alpha)?;
            Glyph {
                texture: Some(page.texture.ptr() as usize),
                rect: RECT {
                    left: x,
                    top: y,
                    right: x + w as i32 + 2,
                    bottom: y + h as i32 + 2,
                },
                cell: POINT {
                    x: gm.left.saturating_sub(1),
                    y: font
                        .metrics
                        .tmAscent
                        .saturating_sub(gm.top)
                        .saturating_sub(1),
                },
            }
        };
        self.items.insert(index, glyph);
        Ok(glyph)
    }
}

impl Page {
    unsafe fn put(&mut self, mut alpha: Vec<u8>) -> Hr<(i32, i32)> {
        let (col, row) = morton(self.occupied);
        let raw = self.texture.ptr();
        for level in 0..self.levels {
            let dim = self.edge >> level;
            let cell = self.cell >> level;
            let desc = TextureLevel::describe(raw, level)?;
            if desc.dimensions != [dim as u32; 2] || desc.layout.format.code != 21 {
                return Err(D3DXERR_INVALIDDATA);
            }
            desc.map(raw, level, false, |ptr, span, _| {
                for y in 0..cell {
                    let p = ptr
                        .add((row * cell + y) * span.pitch + col * cell * 4)
                        .cast::<u32>();
                    for x in 0..cell {
                        let coverage = alpha[y * cell + x] as u32;
                        p.add(x).write_unaligned((coverage << 24) | 0x00ff_ffff);
                    }
                }
                Ok(())
            })?;
            if level + 1 < self.levels {
                for y in 0..cell / 2 {
                    for x in 0..cell / 2 {
                        let a = y * 2 * cell + x * 2;
                        let sum = alpha[a] as u16
                            + alpha[a + 1] as u16
                            + alpha[a + cell] as u16
                            + alpha[a + cell + 1] as u16;
                        alpha[y * (cell / 2) + x] = ((sum + 2) / 4) as u8;
                    }
                }
            }
        }
        self.occupied += 1;
        Ok(((col * self.cell) as i32, (row * self.cell) as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_cell_layout_and_morton_order() {
        for (height, edge, levels) in [
            (2, 32, 2),
            (6, 128, 4),
            (10, 256, 5),
            (12, 256, 5),
            (72, 256, 8),
            (250, 256, 9),
            (258, 512, 10),
            (512, 512, 10),
        ] {
            let (_, size, count) = layout(height, 0);
            assert_eq!((size, count), (edge, levels));
        }
        assert_eq!(layout(12, 2), (16, 256, 2));
        assert_eq!(morton(3), (1, 1));
        assert_eq!(morton(4), (2, 0));
        assert_eq!(morton(255), (15, 15));
    }
}
