// Ported from Wine 11.23 dlls/mf3216/ (LGPL-2.1-or-later)
//! `mf3216.dll`: 32-bit Enhanced Metafile (EMF) <-> 16-bit Windows Metafile (WMF)
//! binary converter (`ConvertEmfToWmf`, `ConvertEnhMetaFileToMetaFile16`,
//! `ConvertMetaFile16To32`, `Mf3216DllInitialize`).

#![allow(non_camel_case_types, non_snake_case)]

use crate::teb::set_last_error;
use crate::types::err::{ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER};
use crate::types::{BOOL, DWORD, LPVOID, TRUE};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// EMF record types (<wingdi.h>)
const EMR_HEADER: u32 = 1;
const EMR_POLYGON: u32 = 3;
const EMR_POLYLINE: u32 = 4;
const EMR_SETWINDOWEXTEX: u32 = 9;
const EMR_SETWINDOWORGEX: u32 = 10;
const EMR_SETVIEWPORTEXTEX: u32 = 11;
const EMR_SETVIEWPORTORGEX: u32 = 12;
const EMR_EOF: u32 = 14;
const EMR_SETMAPMODE: u32 = 17;
const EMR_SETBKMODE: u32 = 18;
const EMR_SETPOLYFILLMODE: u32 = 19;
const EMR_SETROP2: u32 = 20;
const EMR_SETSTRETCHBLTMODE: u32 = 21;
const EMR_SETTEXTALIGN: u32 = 22;
const EMR_SETTEXTCOLOR: u32 = 24;
const EMR_SETBKCOLOR: u32 = 25;
const EMR_MOVETOEX: u32 = 27;
const EMR_SAVEDC: u32 = 33;
const EMR_RESTOREDC: u32 = 34;
const EMR_ELLIPSE: u32 = 42;
const EMR_RECTANGLE: u32 = 43;
const EMR_ROUNDRECT: u32 = 44;
const EMR_LINETO: u32 = 54;
const EMR_POLYGON16: u32 = 86;
const EMR_POLYLINE16: u32 = 87;

const ENHMETA_SIGNATURE: u32 = 0x464D_4520; // " EMF"
const EMF_HEADER_MIN_SIZE: usize = 88;
const EMF_HEADER_STD_SIZE: usize = 108;

// WMF record functions (<wingdi.h>)
const META_EOF: u16 = 0x0000;
const META_SETBKCOLOR: u16 = 0x0201;
const META_SETBKMODE: u16 = 0x0102;
const META_SETMAPMODE: u16 = 0x0103;
const META_SETROP2: u16 = 0x0104;
const META_SETPOLYFILLMODE: u16 = 0x0106;
const META_SETSTRETCHBLTMODE: u16 = 0x0107;
const META_SETTEXTCOLOR: u16 = 0x0209;
const META_SETWINDOWORG: u16 = 0x020B;
const META_SETWINDOWEXT: u16 = 0x020C;
const META_SETVIEWPORTORG: u16 = 0x020D;
const META_SETVIEWPORTEXT: u16 = 0x020E;
const META_LINETO: u16 = 0x0213;
const META_MOVETO: u16 = 0x0214;
const META_ELLIPSE: u16 = 0x0418;
const META_RECTANGLE: u16 = 0x041B;
const META_ROUNDRECT: u16 = 0x061C;
const META_SAVEDC: u16 = 0x001E;
const META_POLYGON: u16 = 0x0324;
const META_POLYLINE: u16 = 0x0325;
const META_RESTOREDC: u16 = 0x0127;
const META_SETTEXTALIGN: u16 = 0x012E;

const WMF_HEADER_SIZE: usize = 18; // 9 WORDs
const WMF_VERSION_300: u16 = 0x0300;
const WMF_MEMORY_METAFILE: u16 = 1;

#[inline]
fn rd_u16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn rd_i16(b: &[u8], off: usize) -> Option<i16> {
    rd_u16(b, off).map(|v| v as i16)
}

#[inline]
fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn rd_i32(b: &[u8], off: usize) -> Option<i32> {
    rd_u32(b, off).map(|v| v as i32)
}

#[inline]
fn clamp_i16(v: i32) -> i16 {
    v.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

fn push_wmf_record(out: &mut Vec<u8>, max_rec_words: &mut u32, func: u16, params: &[u16]) {
    let words = (3 + params.len()) as u32;
    if words > *max_rec_words {
        *max_rec_words = words;
    }
    out.extend_from_slice(&words.to_le_bytes());
    out.extend_from_slice(&func.to_le_bytes());
    for &p in params {
        out.extend_from_slice(&p.to_le_bytes());
    }
}

fn push_emf_record(out: &mut Vec<u8>, rec_count: &mut u32, rec_type: u32, payload: &[u8]) {
    let pad = (4 - (payload.len() & 3)) & 3;
    let total = (8 + payload.len() + pad) as u32;
    out.extend_from_slice(&rec_type.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(payload);
    for _ in 0..pad {
        out.push(0);
    }
    *rec_count += 1;
}

/// Convert a 32-bit Enhanced Metafile (EMF) binary stream into a 16-bit Windows Metafile (WMF).
fn convert_emf_bytes_to_wmf(emf: &[u8], map_mode: i32) -> Option<Vec<u8>> {
    if emf.len() < EMF_HEADER_MIN_SIZE {
        return None;
    }
    let rec_type = rd_u32(emf, 0)?;
    let hdr_size = rd_u32(emf, 4)? as usize;
    let sig = rd_u32(emf, 40)?;
    if rec_type != EMR_HEADER || hdr_size < EMF_HEADER_MIN_SIZE || hdr_size > emf.len() || sig != ENHMETA_SIGNATURE {
        return None;
    }

    let mut wmf = vec![0u8; WMF_HEADER_SIZE];
    let mut max_rec_words = 3u32;

    if map_mode > 0 {
        push_wmf_record(&mut wmf, &mut max_rec_words, META_SETMAPMODE, &[map_mode as u16]);
    }

    let mut off = hdr_size;
    while off + 8 <= emf.len() {
        let etype = rd_u32(emf, off)?;
        let esize = rd_u32(emf, off + 4)? as usize;
        if esize < 8 || (esize & 3) != 0 || off + esize > emf.len() {
            break;
        }
        let rec = &emf[off..off + esize];
        off += esize;

        match etype {
            EMR_EOF => break,
            EMR_SETMAPMODE if rec.len() >= 12 => {
                let mm = rd_u32(rec, 8)? as u16;
                push_wmf_record(&mut wmf, &mut max_rec_words, META_SETMAPMODE, &[mm]);
            }
            EMR_SETBKMODE if rec.len() >= 12 => {
                let m = rd_u32(rec, 8)? as u16;
                push_wmf_record(&mut wmf, &mut max_rec_words, META_SETBKMODE, &[m]);
            }
            EMR_SETPOLYFILLMODE if rec.len() >= 12 => {
                let m = rd_u32(rec, 8)? as u16;
                push_wmf_record(&mut wmf, &mut max_rec_words, META_SETPOLYFILLMODE, &[m]);
            }
            EMR_SETROP2 if rec.len() >= 12 => {
                let m = rd_u32(rec, 8)? as u16;
                push_wmf_record(&mut wmf, &mut max_rec_words, META_SETROP2, &[m]);
            }
            EMR_SETSTRETCHBLTMODE if rec.len() >= 12 => {
                let m = rd_u32(rec, 8)? as u16;
                push_wmf_record(&mut wmf, &mut max_rec_words, META_SETSTRETCHBLTMODE, &[m]);
            }
            EMR_SETTEXTALIGN if rec.len() >= 12 => {
                let m = rd_u32(rec, 8)? as u16;
                push_wmf_record(&mut wmf, &mut max_rec_words, META_SETTEXTALIGN, &[m]);
            }
            EMR_SETBKCOLOR if rec.len() >= 12 => {
                let c = rd_u32(rec, 8)?;
                push_wmf_record(
                    &mut wmf,
                    &mut max_rec_words,
                    META_SETBKCOLOR,
                    &[(c & 0xFFFF) as u16, (c >> 16) as u16],
                );
            }
            EMR_SETTEXTCOLOR if rec.len() >= 12 => {
                let c = rd_u32(rec, 8)?;
                push_wmf_record(
                    &mut wmf,
                    &mut max_rec_words,
                    META_SETTEXTCOLOR,
                    &[(c & 0xFFFF) as u16, (c >> 16) as u16],
                );
            }
            EMR_SETWINDOWORGEX | EMR_SETWINDOWEXTEX | EMR_SETVIEWPORTORGEX
            | EMR_SETVIEWPORTEXTEX | EMR_MOVETOEX | EMR_LINETO
                if rec.len() >= 16 =>
            {
                let x = clamp_i16(rd_i32(rec, 8)?) as u16;
                let y = clamp_i16(rd_i32(rec, 12)?) as u16;
                let func = match etype {
                    EMR_SETWINDOWORGEX => META_SETWINDOWORG,
                    EMR_SETWINDOWEXTEX => META_SETWINDOWEXT,
                    EMR_SETVIEWPORTORGEX => META_SETVIEWPORTORG,
                    EMR_SETVIEWPORTEXTEX => META_SETVIEWPORTEXT,
                    EMR_MOVETOEX => META_MOVETO,
                    _ => META_LINETO,
                };
                // WMF stores (y, x) in reverse parameter order.
                push_wmf_record(&mut wmf, &mut max_rec_words, func, &[y, x]);
            }
            EMR_RECTANGLE | EMR_ELLIPSE if rec.len() >= 24 => {
                let l = clamp_i16(rd_i32(rec, 8)?) as u16;
                let t = clamp_i16(rd_i32(rec, 12)?) as u16;
                let r = clamp_i16(rd_i32(rec, 16)?) as u16;
                let b = clamp_i16(rd_i32(rec, 20)?) as u16;
                let func = if etype == EMR_RECTANGLE {
                    META_RECTANGLE
                } else {
                    META_ELLIPSE
                };
                push_wmf_record(&mut wmf, &mut max_rec_words, func, &[b, r, t, l]);
            }
            EMR_ROUNDRECT if rec.len() >= 32 => {
                let l = clamp_i16(rd_i32(rec, 8)?) as u16;
                let t = clamp_i16(rd_i32(rec, 12)?) as u16;
                let r = clamp_i16(rd_i32(rec, 16)?) as u16;
                let b = clamp_i16(rd_i32(rec, 20)?) as u16;
                let cw = clamp_i16(rd_i32(rec, 24)?) as u16;
                let ch = clamp_i16(rd_i32(rec, 28)?) as u16;
                push_wmf_record(&mut wmf, &mut max_rec_words, META_ROUNDRECT, &[ch, cw, b, r, t, l]);
            }
            EMR_SAVEDC => {
                push_wmf_record(&mut wmf, &mut max_rec_words, META_SAVEDC, &[]);
            }
            EMR_RESTOREDC if rec.len() >= 12 => {
                let rel = clamp_i16(rd_i32(rec, 8)?) as u16;
                push_wmf_record(&mut wmf, &mut max_rec_words, META_RESTOREDC, &[rel]);
            }
            EMR_POLYGON | EMR_POLYLINE if rec.len() >= 28 => {
                // Header(8) + rclBounds(16) + cptl(4) + POINTL[cptl](8 each)
                let count = rd_u32(rec, 24)? as usize;
                if count <= 16384 && rec.len() >= 28 + count * 8 {
                    let mut params = Vec::with_capacity(1 + count * 2);
                    params.push(count as u16);
                    for i in 0..count {
                        let px = clamp_i16(rd_i32(rec, 28 + i * 8)?) as u16;
                        let py = clamp_i16(rd_i32(rec, 28 + i * 8 + 4)?) as u16;
                        params.push(px);
                        params.push(py);
                    }
                    let func = if etype == EMR_POLYGON { META_POLYGON } else { META_POLYLINE };
                    push_wmf_record(&mut wmf, &mut max_rec_words, func, &params);
                }
            }
            EMR_POLYGON16 | EMR_POLYLINE16 if rec.len() >= 28 => {
                // Header(8) + rclBounds(16) + cpts(4) + POINTS[cpts](4 each)
                let count = rd_u32(rec, 24)? as usize;
                if count <= 16384 && rec.len() >= 28 + count * 4 {
                    let mut params = Vec::with_capacity(1 + count * 2);
                    params.push(count as u16);
                    for i in 0..count {
                        params.push(rd_u16(rec, 28 + i * 4)?);
                        params.push(rd_u16(rec, 28 + i * 4 + 2)?);
                    }
                    let func = if etype == EMR_POLYGON16 { META_POLYGON } else { META_POLYLINE };
                    push_wmf_record(&mut wmf, &mut max_rec_words, func, &params);
                }
            }
            _ => {}
        }
    }

    // Terminate with META_EOF (rdSize = 3 WORDs, rdFunction = 0x0000).
    push_wmf_record(&mut wmf, &mut max_rec_words, META_EOF, &[]);

    // Finalize 18-byte METAHEADER
    let total_words = (wmf.len() / 2) as u32;
    wmf[0..2].copy_from_slice(&WMF_MEMORY_METAFILE.to_le_bytes()); // mtType
    wmf[2..4].copy_from_slice(&9u16.to_le_bytes()); // mtHeaderSize (9 words)
    wmf[4..6].copy_from_slice(&WMF_VERSION_300.to_le_bytes()); // mtVersion
    wmf[6..10].copy_from_slice(&total_words.to_le_bytes()); // mtSize
    wmf[10..12].copy_from_slice(&0u16.to_le_bytes()); // mtNoObjects
    wmf[12..16].copy_from_slice(&max_rec_words.to_le_bytes()); // mtMaxRecord
    wmf[16..18].copy_from_slice(&0u16.to_le_bytes()); // mtNoParameters

    Some(wmf)
}

/// Convert a 16-bit Windows Metafile (WMF) binary stream into a 32-bit Enhanced Metafile (EMF).
fn convert_wmf_bytes_to_emf(wmf: &[u8]) -> Option<Vec<u8>> {
    if wmf.len() < WMF_HEADER_SIZE {
        return None;
    }
    let mt_type = rd_u16(wmf, 0)?;
    let mt_hdr_size = rd_u16(wmf, 2)? as usize;
    let mt_ver = rd_u16(wmf, 4)?;
    if !(mt_type == 1 || mt_type == 2) || mt_hdr_size < 9 || (mt_ver != 0x0100 && mt_ver != 0x0300) {
        return None;
    }
    let hdr_bytes = mt_hdr_size * 2;
    if hdr_bytes > wmf.len() {
        return None;
    }

    let mut emf = vec![0u8; EMF_HEADER_STD_SIZE];
    let mut rec_count = 1u32; // EMR_HEADER is record #1
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut track_pt = |x: i32, y: i32| {
        if x < min_x { min_x = x; }
        if y < min_y { min_y = y; }
        if x > max_x { max_x = x; }
        if y > max_y { max_y = y; }
    };

    let mut off = hdr_bytes;
    while off + 6 <= wmf.len() {
        let rd_size_words = rd_u32(wmf, off)? as usize;
        let rd_func = rd_u16(wmf, off + 4)?;
        let rec_bytes = rd_size_words.saturating_mul(2);
        if rd_size_words < 3 || off + rec_bytes > wmf.len() {
            break;
        }
        let params = &wmf[off + 6..off + rec_bytes];
        off += rec_bytes;

        if rd_func == META_EOF {
            break;
        }
        match rd_func {
            META_SETMAPMODE | META_SETBKMODE | META_SETPOLYFILLMODE | META_SETROP2
            | META_SETSTRETCHBLTMODE | META_SETTEXTALIGN
                if params.len() >= 2 =>
            {
                let v = rd_u16(params, 0)? as u32;
                let etype = match rd_func {
                    META_SETMAPMODE => EMR_SETMAPMODE,
                    META_SETBKMODE => EMR_SETBKMODE,
                    META_SETPOLYFILLMODE => EMR_SETPOLYFILLMODE,
                    META_SETROP2 => EMR_SETROP2,
                    META_SETSTRETCHBLTMODE => EMR_SETSTRETCHBLTMODE,
                    _ => EMR_SETTEXTALIGN,
                };
                push_emf_record(&mut emf, &mut rec_count, etype, &v.to_le_bytes());
            }
            META_SETBKCOLOR | META_SETTEXTCOLOR if params.len() >= 4 => {
                let c = rd_u32(params, 0)?;
                let etype = if rd_func == META_SETBKCOLOR {
                    EMR_SETBKCOLOR
                } else {
                    EMR_SETTEXTCOLOR
                };
                push_emf_record(&mut emf, &mut rec_count, etype, &c.to_le_bytes());
            }
            META_SETWINDOWORG | META_SETWINDOWEXT | META_SETVIEWPORTORG | META_SETVIEWPORTEXT
            | META_MOVETO | META_LINETO
                if params.len() >= 4 =>
            {
                let y = rd_i16(params, 0)? as i32;
                let x = rd_i16(params, 2)? as i32;
                if rd_func == META_MOVETO || rd_func == META_LINETO {
                    track_pt(x, y);
                }
                let etype = match rd_func {
                    META_SETWINDOWORG => EMR_SETWINDOWORGEX,
                    META_SETWINDOWEXT => EMR_SETWINDOWEXTEX,
                    META_SETVIEWPORTORG => EMR_SETVIEWPORTORGEX,
                    META_SETVIEWPORTEXT => EMR_SETVIEWPORTEXTEX,
                    META_MOVETO => EMR_MOVETOEX,
                    _ => EMR_LINETO,
                };
                let mut payload = [0u8; 8];
                payload[0..4].copy_from_slice(&x.to_le_bytes());
                payload[4..8].copy_from_slice(&y.to_le_bytes());
                push_emf_record(&mut emf, &mut rec_count, etype, &payload);
            }
            META_RECTANGLE | META_ELLIPSE if params.len() >= 8 => {
                let b = rd_i16(params, 0)? as i32;
                let r = rd_i16(params, 2)? as i32;
                let t = rd_i16(params, 4)? as i32;
                let l = rd_i16(params, 6)? as i32;
                track_pt(l, t);
                track_pt(r, b);
                let mut payload = [0u8; 16];
                payload[0..4].copy_from_slice(&l.to_le_bytes());
                payload[4..8].copy_from_slice(&t.to_le_bytes());
                payload[8..12].copy_from_slice(&r.to_le_bytes());
                payload[12..16].copy_from_slice(&b.to_le_bytes());
                let etype = if rd_func == META_RECTANGLE { EMR_RECTANGLE } else { EMR_ELLIPSE };
                push_emf_record(&mut emf, &mut rec_count, etype, &payload);
            }
            META_ROUNDRECT if params.len() >= 12 => {
                let ch = rd_i16(params, 0)? as i32;
                let cw = rd_i16(params, 2)? as i32;
                let b = rd_i16(params, 4)? as i32;
                let r = rd_i16(params, 6)? as i32;
                let t = rd_i16(params, 8)? as i32;
                let l = rd_i16(params, 10)? as i32;
                track_pt(l, t);
                track_pt(r, b);
                let mut payload = [0u8; 24];
                payload[0..4].copy_from_slice(&l.to_le_bytes());
                payload[4..8].copy_from_slice(&t.to_le_bytes());
                payload[8..12].copy_from_slice(&r.to_le_bytes());
                payload[12..16].copy_from_slice(&b.to_le_bytes());
                payload[16..20].copy_from_slice(&cw.to_le_bytes());
                payload[20..24].copy_from_slice(&ch.to_le_bytes());
                push_emf_record(&mut emf, &mut rec_count, EMR_ROUNDRECT, &payload);
            }
            META_SAVEDC => {
                push_emf_record(&mut emf, &mut rec_count, EMR_SAVEDC, &[]);
            }
            META_RESTOREDC if params.len() >= 2 => {
                let rel = rd_i16(params, 0)? as i32;
                push_emf_record(&mut emf, &mut rec_count, EMR_RESTOREDC, &rel.to_le_bytes());
            }
            META_POLYGON | META_POLYLINE if params.len() >= 2 => {
                let count = rd_u16(params, 0)? as usize;
                if count <= 16384 && params.len() >= 2 + count * 4 {
                    let mut bx0 = i32::MAX;
                    let mut by0 = i32::MAX;
                    let mut bx1 = i32::MIN;
                    let mut by1 = i32::MIN;
                    for i in 0..count {
                        let px = rd_i16(params, 2 + i * 4)? as i32;
                        let py = rd_i16(params, 2 + i * 4 + 2)? as i32;
                        bx0 = bx0.min(px);
                        by0 = by0.min(py);
                        bx1 = bx1.max(px);
                        by1 = by1.max(py);
                        track_pt(px, py);
                    }
                    if count == 0 {
                        bx0 = 0; by0 = 0; bx1 = 0; by1 = 0;
                    }
                    let mut payload = Vec::with_capacity(20 + count * 4);
                    payload.extend_from_slice(&bx0.to_le_bytes());
                    payload.extend_from_slice(&by0.to_le_bytes());
                    payload.extend_from_slice(&bx1.to_le_bytes());
                    payload.extend_from_slice(&by1.to_le_bytes());
                    payload.extend_from_slice(&(count as u32).to_le_bytes());
                    payload.extend_from_slice(&params[2..2 + count * 4]);
                    let etype = if rd_func == META_POLYGON { EMR_POLYGON16 } else { EMR_POLYLINE16 };
                    push_emf_record(&mut emf, &mut rec_count, etype, &payload);
                }
            }
            _ => {}
        }
    }

    // Append EMR_EOF (20 bytes: iType=14, nSize=20, nPalEntries=0, offPalEntries=16, nSizeLast=20)
    let mut eof_payload = [0u8; 12];
    eof_payload[0..4].copy_from_slice(&0u32.to_le_bytes()); // nPalEntries
    eof_payload[4..8].copy_from_slice(&16u32.to_le_bytes()); // offPalEntries
    eof_payload[8..12].copy_from_slice(&20u32.to_le_bytes()); // nSizeLast
    push_emf_record(&mut emf, &mut rec_count, EMR_EOF, &eof_payload);

    // Finalize 108-byte ENHMETAHEADER
    if min_x > max_x {
        min_x = 0; min_y = 0; max_x = 0; max_y = 0;
    }
    let total_bytes = emf.len() as u32;
    emf[0..4].copy_from_slice(&EMR_HEADER.to_le_bytes());
    emf[4..8].copy_from_slice(&(EMF_HEADER_STD_SIZE as u32).to_le_bytes());
    // rclBounds
    emf[8..12].copy_from_slice(&min_x.to_le_bytes());
    emf[12..16].copy_from_slice(&min_y.to_le_bytes());
    emf[16..20].copy_from_slice(&max_x.to_le_bytes());
    emf[20..24].copy_from_slice(&max_y.to_le_bytes());
    // rclFrame (0.01mm units; approximate 96 DPI: ~26 units/px)
    emf[24..28].copy_from_slice(&(min_x.saturating_mul(26)).to_le_bytes());
    emf[28..32].copy_from_slice(&(min_y.saturating_mul(26)).to_le_bytes());
    emf[32..36].copy_from_slice(&(max_x.saturating_mul(26)).to_le_bytes());
    emf[36..40].copy_from_slice(&(max_y.saturating_mul(26)).to_le_bytes());
    emf[40..44].copy_from_slice(&ENHMETA_SIGNATURE.to_le_bytes());
    emf[44..48].copy_from_slice(&0x0001_0000u32.to_le_bytes()); // nVersion
    emf[48..52].copy_from_slice(&total_bytes.to_le_bytes()); // nBytes
    emf[52..56].copy_from_slice(&rec_count.to_le_bytes()); // nRecords
    emf[56..58].copy_from_slice(&1u16.to_le_bytes()); // nHandles (slot 0 reserved)
    // szlDevice (1024 x 768) & szlMillimeters (271 x 203)
    emf[72..76].copy_from_slice(&1024i32.to_le_bytes());
    emf[76..80].copy_from_slice(&768i32.to_le_bytes());
    emf[80..84].copy_from_slice(&271i32.to_le_bytes());
    emf[84..88].copy_from_slice(&203i32.to_le_bytes());
    // szlMicrometers (271000 x 203000)
    emf[100..104].copy_from_slice(&271_000i32.to_le_bytes());
    emf[104..108].copy_from_slice(&203_000i32.to_le_bytes());

    Some(emf)
}

pub unsafe extern "win64" fn ConvertEmfToWmf(
    p_emf_bits: *const u8,
    cb_wmf: DWORD,
    p_wmf_bits: *mut u8,
    map_mode: i32,
    _hdc_ref: usize,
    _flags: DWORD,
) -> DWORD {
    if p_emf_bits.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    // Read nBytes from ENHMETAHEADER @ offset 48 (first verify minimal 88-byte header).
    let mut hdr_buf = [0u8; EMF_HEADER_MIN_SIZE];
    std::ptr::copy_nonoverlapping(p_emf_bits, hdr_buf.as_mut_ptr(), EMF_HEADER_MIN_SIZE);
    let rec_type = u32::from_le_bytes(hdr_buf[0..4].try_into().unwrap());
    let sig = u32::from_le_bytes(hdr_buf[40..44].try_into().unwrap());
    let n_bytes = u32::from_le_bytes(hdr_buf[48..52].try_into().unwrap()) as usize;
    if rec_type != EMR_HEADER || sig != ENHMETA_SIGNATURE || n_bytes < EMF_HEADER_MIN_SIZE || n_bytes > 64 * 1024 * 1024 {
        set_last_error(ERROR_INVALID_DATA);
        return 0;
    }

    let mut emf_copy = vec![0u8; n_bytes];
    std::ptr::copy_nonoverlapping(p_emf_bits, emf_copy.as_mut_ptr(), n_bytes);
    let Some(wmf) = convert_emf_bytes_to_wmf(&emf_copy, map_mode) else {
        set_last_error(ERROR_INVALID_DATA);
        return 0;
    };

    if p_wmf_bits.is_null() {
        return wmf.len() as DWORD;
    }
    if (cb_wmf as usize) < wmf.len() {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(wmf.as_ptr(), p_wmf_bits, wmf.len());
    wmf.len() as DWORD
}

pub unsafe extern "win64" fn ConvertEnhMetaFileToMetaFile16(
    p_emf_bits: *const u8,
    cb_wmf: DWORD,
    p_wmf_bits: *mut u8,
    map_mode: i32,
    hdc_ref: usize,
    flags: DWORD,
) -> DWORD {
    ConvertEmfToWmf(p_emf_bits, cb_wmf, p_wmf_bits, map_mode, hdc_ref, flags)
}

pub unsafe extern "win64" fn ConvertMetaFile16To32(
    cb_wmf: DWORD,
    p_wmf_bits: *const u8,
    cb_emf: DWORD,
    p_emf_bits: *mut u8,
    _hdc_ref: usize,
    _flags: DWORD,
) -> DWORD {
    if p_wmf_bits.is_null() || (cb_wmf as usize) < WMF_HEADER_SIZE || cb_wmf > 64 * 1024 * 1024 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut wmf_copy = vec![0u8; cb_wmf as usize];
    std::ptr::copy_nonoverlapping(p_wmf_bits, wmf_copy.as_mut_ptr(), cb_wmf as usize);
    let Some(emf) = convert_wmf_bytes_to_emf(&wmf_copy) else {
        set_last_error(ERROR_INVALID_DATA);
        return 0;
    };

    if p_emf_bits.is_null() || cb_emf == 0 {
        return emf.len() as DWORD;
    }
    if (cb_emf as usize) < emf.len() {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(emf.as_ptr(), p_emf_bits, emf.len());
    emf.len() as DWORD
}

pub unsafe extern "win64" fn Mf3216DllInitialize(
    _h_inst: usize,
    _reason: DWORD,
    _reserved: LPVOID,
) -> BOOL {
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_sample_wmf() -> Vec<u8> {
        let mut wmf = vec![0u8; WMF_HEADER_SIZE];
        let mut max_w = 3u32;
        push_wmf_record(&mut wmf, &mut max_w, META_SETMAPMODE, &[8 /* MM_ANISOTROPIC */]);
        push_wmf_record(&mut wmf, &mut max_w, META_SETWINDOWORG, &[0, 0]);
        push_wmf_record(&mut wmf, &mut max_w, META_SETWINDOWEXT, &[100, 200]);
        push_wmf_record(&mut wmf, &mut max_w, META_RECTANGLE, &[80, 150, 10, 20]);
        push_wmf_record(&mut wmf, &mut max_w, META_MOVETO, &[5, 10]);
        push_wmf_record(&mut wmf, &mut max_w, META_LINETO, &[50, 60]);
        push_wmf_record(&mut wmf, &mut max_w, META_EOF, &[]);
        let words = (wmf.len() / 2) as u32;
        wmf[0..2].copy_from_slice(&WMF_MEMORY_METAFILE.to_le_bytes());
        wmf[2..4].copy_from_slice(&9u16.to_le_bytes());
        wmf[4..6].copy_from_slice(&WMF_VERSION_300.to_le_bytes());
        wmf[6..10].copy_from_slice(&words.to_le_bytes());
        wmf[12..16].copy_from_slice(&max_w.to_le_bytes());
        wmf
    }

    #[test]
    fn exports_present_in_mf3216_table() {
        for sym in [
            "ConvertEmfToWmf",
            "ConvertEnhMetaFileToMetaFile16",
            "ConvertMetaFile16To32",
            "Mf3216DllInitialize",
        ] {
            assert!(
                crate::lookup("mf3216.dll", sym).is_some(),
                "missing mf3216.dll!{sym}"
            );
        }
    }

    #[test]
    fn wmf_to_emf_to_wmf_roundtrip() {
        unsafe {
            assert_eq!(Mf3216DllInitialize(0, 1, std::ptr::null_mut()), TRUE);
            assert_eq!(ConvertEmfToWmf(std::ptr::null(), 0, std::ptr::null_mut(), 0, 0, 0), 0);
            assert_eq!(ConvertMetaFile16To32(0, std::ptr::null(), 0, std::ptr::null_mut(), 0, 0), 0);

            let wmf_in = build_sample_wmf();
            let emf_len = ConvertMetaFile16To32(
                wmf_in.len() as u32,
                wmf_in.as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
                0,
            );
            assert!(emf_len >= EMF_HEADER_STD_SIZE as u32 + 20);

            let mut emf_buf = vec![0u8; emf_len as usize];
            let written_emf = ConvertMetaFile16To32(
                wmf_in.len() as u32,
                wmf_in.as_ptr(),
                emf_len,
                emf_buf.as_mut_ptr(),
                0,
                0,
            );
            assert_eq!(written_emf, emf_len);
            assert_eq!(u32::from_le_bytes(emf_buf[0..4].try_into().unwrap()), EMR_HEADER);
            assert_eq!(u32::from_le_bytes(emf_buf[40..44].try_into().unwrap()), ENHMETA_SIGNATURE);
            assert_eq!(u32::from_le_bytes(emf_buf[48..52].try_into().unwrap()), emf_len);

            // Convert EMF back to WMF via ConvertEnhMetaFileToMetaFile16
            let wmf_out_len = ConvertEnhMetaFileToMetaFile16(
                emf_buf.as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
                0,
                0,
            );
            assert!(wmf_out_len >= WMF_HEADER_SIZE as u32 + 6);

            // Buffer too small returns 0
            let mut tiny = [0u8; 4];
            assert_eq!(
                ConvertEmfToWmf(emf_buf.as_ptr(), 4, tiny.as_mut_ptr(), 0, 0, 0),
                0
            );

            let mut wmf_out = vec![0u8; wmf_out_len as usize];
            let written_wmf = ConvertEmfToWmf(
                emf_buf.as_ptr(),
                wmf_out_len,
                wmf_out.as_mut_ptr(),
                0,
                0,
                0,
            );
            assert_eq!(written_wmf, wmf_out_len);
            assert_eq!(u16::from_le_bytes(wmf_out[0..2].try_into().unwrap()), WMF_MEMORY_METAFILE);
            assert_eq!(u16::from_le_bytes(wmf_out[4..6].try_into().unwrap()), WMF_VERSION_300);
            assert_eq!(
                u32::from_le_bytes(wmf_out[6..10].try_into().unwrap()) as usize * 2,
                wmf_out.len()
            );
        }
    }
}
