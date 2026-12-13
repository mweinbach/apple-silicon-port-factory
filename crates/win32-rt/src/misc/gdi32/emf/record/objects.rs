//! Record DC stock colors as concrete pens/brushes. EMF collects each
//! distinct palette RGB in insertion order for the EOF palette table.
//! See Wine 12.0-rc2 dlls/gdi32/emfdc.c, attribution in the parent.

use super::*;
use crate::misc::gdi32::{DC_BRUSH, DC_PEN, DEFAULT_PALETTE};

impl Stream {
    pub(super) fn next_id(&self) -> Result<u32, u32> {
        let index = self.objects.len() + self.colors.len() + 1;
        if index >= u16::MAX as usize {
            return Err(NO_MEMORY);
        }
        Ok(index as u32)
    }

    fn select_color(&mut self, stock: u32, color: u32) -> Result<(), u32> {
        let key = (stock, color);
        let id = if let Some(&existing) = self.colors.get(&key) {
            existing
        } else {
            let id = self.next_id()?;
            self.colors.try_reserve(1).map_err(|_| NO_MEMORY)?;
            match stock {
                DC_BRUSH => self.add(39, &[id, 0, color, 0], &[])?,
                DC_PEN => self.add(38, &[id, 0, 1, 0, color], &[])?,
                _ => return Err(err::ERROR_INVALID_PARAMETER),
            }
            self.colors.insert(key, id);
            id
        };
        self.add(37, &[id], &[])
    }

    fn select_palette(&mut self, handle: usize, entries: &[u32]) -> Result<(), u32> {
        let id = if stock_index(handle) == Some(DEFAULT_PALETTE) {
            0x8000_0000 | DEFAULT_PALETTE
        } else if let Some(&existing) = self.objects.get(&handle) {
            existing
        } else {
            let n = entries.len().min(256);
            if n == 0 {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            let id = self.next_id()?;
            self.objects.try_reserve(1).map_err(|_| NO_MEMORY)?;
            self.palette.try_reserve(n).map_err(|_| NO_MEMORY)?;
            self.palette_seen.try_reserve(n).map_err(|_| NO_MEMORY)?;
            let mut fields = Vec::with_capacity(2 + n);
            fields.extend([id, 0x300 | (n as u32) << 16]);
            fields.extend(entries[..n].iter().map(|color| color & 0x00ff_ffff));
            self.add(49, &fields, &[])?;
            self.objects.insert(handle, id);
            for &color in &fields[2..] {
                if self.palette_seen.insert(color) {
                    self.palette.push(color);
                }
            }
            id
        };
        self.add(48, &[id], &[])
    }
}

impl Recorder {
    pub(in crate::misc::gdi32) fn select_color(&self, stock: u32, color: u32) -> bool {
        success(self.state.lock().unwrap().select_color(stock, color))
    }

    pub(in crate::misc::gdi32) fn select_palette(&self, handle: usize, entries: &[u32]) -> bool {
        success(self.state.lock().unwrap().select_palette(handle, entries))
    }
}

#[cfg(test)]
mod tests {
    use crate::misc::gdi32::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn palette_records_deduplicate_rgb_entries_and_retain_dc_colors() {
        unsafe {
            let meta = CreateEnhMetaFileW(0, null(), null(), null());
            let entries = [0x0003_0300u32, 0x01bb_aa00, 0x0400_00ff, 0x00bb_aa00];
            let palette = CreatePalette(entries.as_ptr().cast());
            let original = SelectPalette(meta, palette, FALSE);
            assert_eq!(original, GetStockObject(DEFAULT_PALETTE as i32));
            assert_eq!(RealizePalette(meta), 0);
            assert_eq!(SelectPalette(meta, original, FALSE), palette);
            assert_eq!(DeleteObject(palette), TRUE);
            assert_ne!(SelectObject(meta, GetStockObject(DC_BRUSH as i32)), 0);
            assert_eq!(SetDCBrushColor(meta, 0xaabbcc), 0xffffff);
            assert_eq!(SetDCPenColor(meta, 0x332211), 0);
            assert_ne!(SelectObject(meta, GetStockObject(DC_PEN as i32)), 0);
            assert_eq!(Rectangle(meta, 1, 2, 30, 25), TRUE);
            let file = CloseEnhMetaFile(meta);
            assert_ne!(file, 0);
            let mut data = [0xccu32; 3];
            assert_eq!(GetEnhMetaFilePaletteEntries(file, 0, null_mut()), 2);
            assert_eq!(
                GetEnhMetaFilePaletteEntries(file, 3, data.as_mut_ptr().cast()),
                2
            );
            assert_eq!(data, [0xbbaa00, 0xff, 0xcc]);
            let bytes = enhanced_metafile_bits(file).unwrap();
            let word = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            assert_eq!(word(56), 5);
            let mut at = word(4) as usize;
            let mut records = Vec::new();
            while at < bytes.len() {
                let kind = word(at);
                records.push(kind);
                match kind {
                    38 => assert_eq!(word(at + 24), 0x332211),
                    39 if word(at + 8) == 3 => assert_eq!(word(at + 16), 0xaabbcc),
                    14 => assert_eq!(word(bytes.len() - 4), 28),
                    _ => (),
                }
                at += word(at + 4) as usize;
            }
            assert_eq!(records, [49, 48, 52, 48, 39, 37, 39, 37, 38, 37, 43, 14]);
            let reference = CreateCompatibleDC(0);
            assert!(GetWinMetaFileBits(file, 0, null_mut(), 8, reference) > 24);
            assert_eq!(DeleteDC(reference), TRUE);
            assert_eq!(DeleteEnhMetaFile(file), TRUE);
        }
    }
}
