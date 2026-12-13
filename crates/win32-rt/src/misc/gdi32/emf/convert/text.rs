//! Win16 LOGFONT and META_EXTTEXTOUT use legacy code pages. Encode the
//! face name in the system ACP and text in the selected font's code page.
//! Byte displacements for a multibyte character sum to the Unicode value.

use super::*;
use crate::kernel32::string::{encode_utf16_to_cp, resolve_cp};

fn units(bytes: &[u8]) -> Vec<u16> {
    bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect()
}

fn encode(cp: u32, units: &[u16]) -> ResultCode<Vec<u8>> {
    let (bytes, substituted) = encode_utf16_to_cp(cp, units, None)?;
    if substituted {
        Err(UNSUPPORTED)
    } else {
        Ok(bytes)
    }
}

impl Writer {
    pub(super) fn font(&mut self, id: u32, font: &[u8]) -> ResultCode<()> {
        let mut fields = [0; 5];
        for (i, f) in fields.iter_mut().enumerate() {
            *f = signed(dword(font, i * 4))?;
        }
        let mut data = [0; 40];
        data[..8].copy_from_slice(&font[20..28]);
        let face = units(&font[28..92]);
        let n = face.iter().position(|&u| u == 0).unwrap_or(face.len());
        let bytes = encode(resolve_cp(0), &face[..n])?;
        if bytes.len() > 31 {
            return Err(UNSUPPORTED);
        }
        data[8..8 + bytes.len()].copy_from_slice(&bytes);
        self.font_pages
            .insert(id, gdi::font_extensions::code_page(font[23]));
        self.emit(0x02fb, &fields, &data)
    }

    pub(super) fn text(&mut self, kind: u32, rec: &[u8]) -> ResultCode<()> {
        if rec.len() < 76 {
            return Err(BAD);
        }
        let n = dword(rec, 44) as usize;
        let start = dword(rec, 48) as usize;
        let flags = word(dword(rec, 52))?;
        let advances = dword(rec, 72) as usize;
        if flags & 16 != 0 || n > u16::MAX as usize {
            return Err(UNSUPPORTED);
        }
        if n > 0 && start < 76 || advances != 0 && advances < 76 {
            return Err(BAD);
        }
        let stride = if flags & 0x2000 != 0 { 2 } else { 1 };
        let width = if kind == 84 { 2 } else { 1 };
        let raw = rec.get(start..start + width * n).ok_or(BAD)?;

        let (mut data, spans) = if kind == 84 {
            let wide = units(raw);
            let data = encode(self.page, &wide)?;
            let block = unsafe { gdi::text::AnsiBlock::decode(self.page, &data, advances != 0) }?;
            if block.units != wide {
                return Err(UNSUPPORTED);
            }
            (data, block.spans)
        } else {
            (raw.to_vec(), Vec::new())
        };
        let count = u16::try_from(data.len()).map_err(|_| UNSUPPORTED)?;
        let mut fields = vec![
            signed(dword(rec, 40))?,
            signed(dword(rec, 36))?,
            count,
            flags,
        ];
        if flags & 6 != 0 {
            for at in (56..72).step_by(4) {
                fields.push(signed(dword(rec, at))?);
            }
        }
        if data.len() & 1 != 0 {
            data.push(0);
        }
        if advances != 0 {
            let dx = rec.get(advances..advances + n * stride * 4).ok_or(BAD)?;
            let mut pending = [0i32; 2];
            for (i, values) in dx.chunks_exact(4 * stride).enumerate() {
                for axis in 0..stride {
                    pending[axis] = pending[axis]
                        .checked_add(dword(values, axis * 4) as i32)
                        .ok_or(UNSUPPORTED)?;
                }
                let bytes = spans.get(i).copied().unwrap_or(1) as usize;
                if bytes == 0 {
                    continue;
                }
                for v in &pending[..stride] {
                    data.extend(signed(*v as u32)?.to_le_bytes());
                }
                data.resize(data.len() + 2 * stride * (bytes - 1), 0);
                pending = [0; 2];
            }
        }
        self.emit(0x0a32, &fields, &data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win16_font_and_dbcs_displacements_survive_save_restore() {
        let mut w = Writer::new(3);
        let mut lf = [0u8; 104];
        lf[8] = 1;
        lf[12..16].copy_from_slice(&(-16i32).to_le_bytes());
        lf[35] = 128; // SHIFTJIS_CHARSET
        lf[40] = b'A';
        w.command(82, &lf).unwrap();
        assert_eq!(w.page, resolve_cp(0));
        assert_eq!(&w.bytes[22..26], &[0xfb, 2, 0xf0, 0xff]);
        w.command(37, &lf).unwrap();
        assert_eq!(w.page, 932);
        w.command(33, &[]).unwrap();
        lf[8] = 2;
        lf[35] = 0;
        w.command(82, &lf).unwrap();
        w.command(37, &lf).unwrap();
        assert_eq!(w.page, 1252);
        lf[8..12].copy_from_slice(&(-1i32).to_le_bytes());
        w.command(34, &lf).unwrap();
        assert_eq!(w.page, 932);
        let mut rec = [0u8; 88];
        rec[44] = 2;
        rec[48] = 76;
        rec[72] = 80;
        rec[76..80].copy_from_slice(&[0x42, 0x30, b'A', 0]); // hiragana A + ASCII A
        rec[80] = 12;
        rec[84] = 7;
        let before = w.bytes.len();
        w.command(84, &rec).unwrap();
        assert_eq!(
            &w.bytes[before + 14..],
            &[0x82, 0xa0, 65, 0, 12, 0, 0, 0, 7, 0]
        );
        rec[72] = 84;
        assert_eq!(w.command(84, &rec), Err(BAD));
        rec[52] = 16;
        assert_eq!(w.command(84, &rec), Err(UNSUPPORTED));
    }
}
