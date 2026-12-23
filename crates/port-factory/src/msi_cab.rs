//! Minimal read-only MSI table & embedded MS-CAB extractor (backed by `ms-cfb`, system `libz`, and `lzxd`).
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::fs::File;
use std::io::Read;
use std::path::Path;

const LONG_STRING_REFS_BIT: u32 = 0x8000_0000;
const TABLE_PREFIX: char = '\u{4840}';
const ALPHABET: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._";

fn to_msi_b64(ch: char) -> Option<u32> {
    if !ch.is_ascii() {
        return None;
    }
    ALPHABET.iter().position(|&b| b == ch as u8).map(|i| i as u32)
}

pub(crate) fn encode_stream_name(name: &str, is_table: bool) -> String {
    let mut out = String::from("/");
    if is_table {
        out.push(TABLE_PREFIX);
    }
    let mut chars = name.chars().peekable();
    while let Some(c1) = chars.next() {
        if let Some(v1) = to_msi_b64(c1) {
            if let Some(v2) = chars.peek().copied().and_then(to_msi_b64) {
                out.push(char::from_u32(0x3800 + (v2 << 6) + v1).unwrap());
                chars.next();
            } else {
                out.push(char::from_u32(0x4800 + v1).unwrap());
            }
        } else {
            out.push(c1);
        }
    }
    out
}

fn decode_msi_bytes(codepage: u32, bytes: &[u8]) -> String {
    if codepage == 65001 || std::str::from_utf8(bytes).is_ok() {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    // Windows-1252 fallback (default MSI codepage 1252).
    const CP1252_80_9F: [char; 32] = [
        '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}',
        '\u{017D}', '\u{FFFD}', '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}',
        '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}',
        '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
    ];
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9f => CP1252_80_9F[(b - 0x80) as usize],
            other => char::from(other),
        })
        .collect()
}

fn rd_u16(d: &[u8], o: usize) -> Result<u16> {
    o.checked_add(2)
        .and_then(|e| d.get(o..e))
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| anyhow!("unexpected EOF reading u16 at 0x{o:x}"))
}

fn rd_u32(d: &[u8], o: usize) -> Result<u32> {
    o.checked_add(4)
        .and_then(|e| d.get(o..e))
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| anyhow!("unexpected EOF reading u32 at 0x{o:x}"))
}

#[derive(Clone, Copy)]
enum ColType {
    Int16,
    Int32,
    Str,
    Binary,
}

impl ColType {
    fn from_bits(bits: i32) -> Result<Self> {
        let size = (bits & 0xff) as usize;
        if (bits & !0x1000) == 0x0900 {
            Ok(Self::Binary)
        } else if (bits & 0x0800) != 0 {
            Ok(Self::Str)
        } else if size == 4 {
            Ok(if (bits & 0x0400) == 0 {
                Self::Int32
            } else {
                Self::Binary
            })
        } else if size <= 2 {
            Ok(Self::Int16)
        } else {
            bail!("unsupported MSI column type 0x{bits:x}");
        }
    }

    fn width(self, long_refs: bool) -> usize {
        match self {
            Self::Int16 | Self::Binary => 2,
            Self::Int32 => 4,
            Self::Str => if long_refs { 3 } else { 2 },
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Cell {
    Null,
    Int(i32),
    Str(String),
}

impl Cell {
    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn as_int(&self) -> Option<i32> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }
}

pub(crate) struct MsiPackage {
    cfb: ms_cfb::CompoundFile<File>,
    long_refs: bool,
    strings: Vec<String>,
    columns: Vec<(String, i32, String, ColType)>,
}

impl MsiPackage {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut cfb = ms_cfb::CompoundFile::open(
            File::open(path).with_context(|| format!("opening {}", path.display()))?,
        )
        .context("opening MSI compound file")?;
        let pool = read_cfb_stream(&mut cfb, "_StringPool", true)?;
        let data = read_cfb_stream(&mut cfb, "_StringData", true)?;
        let hdr = rd_u32(&pool, 0)?;
        let long_refs = (hdr & LONG_STRING_REFS_BIT) != 0;
        let codepage = hdr & !LONG_STRING_REFS_BIT;
        let mut pos = 4usize;
        let mut data_pos = 0usize;
        let mut strings = Vec::new();
        while pos + 4 <= pool.len() {
            let mut len = u32::from(rd_u16(&pool, pos)?);
            let refcount = rd_u16(&pool, pos + 2)?;
            pos += 4;
            if len == 0 && refcount > 0 {
                len = rd_u32(&pool, pos)?;
                pos += 4;
            }
            let end = data_pos
                .checked_add(len as usize)
                .filter(|&e| e <= data.len())
                .context("MSI _StringData out of bounds")?;
            strings.push(decode_msi_bytes(codepage, &data[data_pos..end]));
            data_pos = end;
        }
        let col_bytes = read_cfb_stream(&mut cfb, "_Columns", true)?;
        let col_schema = [ColType::Str, ColType::Int16, ColType::Str, ColType::Int16];
        let raw_cols = decode_table(&col_bytes, &col_schema, long_refs, &strings)?;
        let mut columns = Vec::with_capacity(raw_cols.len());
        for row in raw_cols {
            let table = row[0].as_str().context("null _Columns.Table")?.to_owned();
            let num = row[1].as_int().context("null _Columns.Number")?;
            let name = row[2].as_str().context("null _Columns.Name")?.to_owned();
            let ty = ColType::from_bits(row[3].as_int().context("null _Columns.Type")?)?;
            columns.push((table, num, name, ty));
        }
        Ok(Self {
            cfb,
            long_refs,
            strings,
            columns,
        })
    }

    pub(crate) fn select(&mut self, table: &str, wanted: &[&str]) -> Result<Vec<Vec<Cell>>> {
        let mut cols: Vec<(i32, &str, ColType)> = self
            .columns
            .iter()
            .filter(|(t, _, _, _)| t == table)
            .map(|(_, num, name, ty)| (*num, name.as_str(), *ty))
            .collect();
        ensure!(!cols.is_empty(), "MSI table {table} not found");
        cols.sort_by_key(|(num, _, _)| *num);
        let indices: Vec<usize> = wanted
            .iter()
            .map(|w| {
                cols.iter()
                    .position(|(_, name, _)| name == w)
                    .with_context(|| format!("MSI column {table}.{w} not found"))
            })
            .collect::<Result<_>>()?;
        let schema: Vec<ColType> = cols.iter().map(|(_, _, ty)| *ty).collect();
        let bytes = read_cfb_stream(&mut self.cfb, table, true)?;
        let rows = decode_table(&bytes, &schema, self.long_refs, &self.strings)?;
        Ok(rows
            .into_iter()
            .map(|row| indices.iter().map(|&i| row[i].clone()).collect())
            .collect())
    }

    pub(crate) fn read_stream(&mut self, name: &str) -> Result<Vec<u8>> {
        read_cfb_stream(&mut self.cfb, name, false)
    }
}

fn read_cfb_stream(
    cfb: &mut ms_cfb::CompoundFile<File>,
    name: &str,
    is_table: bool,
) -> Result<Vec<u8>> {
    let encoded = encode_stream_name(name, is_table);
    let mut stream = cfb
        .open_stream(&encoded)
        .with_context(|| format!("missing MSI stream {name}"))?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf)?;
    Ok(buf)
}

fn decode_table(
    data: &[u8],
    schema: &[ColType],
    long_refs: bool,
    strings: &[String],
) -> Result<Vec<Vec<Cell>>> {
    let row_width: usize = schema.iter().map(|c| c.width(long_refs)).sum();
    if row_width == 0 || data.is_empty() {
        return Ok(Vec::new());
    }
    let num_rows = data.len() / row_width;
    ensure!(
        num_rows <= 65_536 && num_rows * row_width == data.len(),
        "invalid MSI table stream size ({} bytes, row width {row_width})",
        data.len()
    );
    let mut rows = vec![vec![Cell::Null; schema.len()]; num_rows];
    let mut pos = 0usize;
    for (ci, &ty) in schema.iter().enumerate() {
        for row in &mut rows {
            row[ci] = match ty {
                ColType::Int16 => {
                    let v = rd_u16(data, pos)?;
                    pos += 2;
                    if v == 0 {
                        Cell::Null
                    } else {
                        Cell::Int((v ^ 0x8000) as i16 as i32)
                    }
                }
                ColType::Int32 => {
                    let v = rd_u32(data, pos)?;
                    pos += 4;
                    if v == 0 {
                        Cell::Null
                    } else {
                        Cell::Int((v ^ 0x8000_0000) as i32)
                    }
                }
                ColType::Str => {
                    let mut idx = u32::from(rd_u16(data, pos)?);
                    pos += 2;
                    if long_refs {
                        let hi = *data.get(pos).context("truncated MSI string ref")?;
                        idx |= u32::from(hi) << 16;
                        pos += 1;
                    }
                    if idx == 0 {
                        Cell::Null
                    } else {
                        let s = strings
                            .get((idx - 1) as usize)
                            .with_context(|| format!("MSI string ref {idx} out of bounds"))?;
                        Cell::Str(s.clone())
                    }
                }
                ColType::Binary => {
                    pos += 2;
                    Cell::Null
                }
            };
        }
    }
    Ok(rows)
}

fn cab_checksum(data: &[u8]) -> u32 {
    let mut csum = 0u32;
    let mut chunks = data.chunks_exact(4);
    for c in &mut chunks {
        csum ^= u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
    }
    let rem = chunks.remainder();
    let tail = match rem.len() {
        3 => (u32::from(rem[0]) << 16) | (u32::from(rem[1]) << 8) | u32::from(rem[2]),
        2 => (u32::from(rem[0]) << 8) | u32::from(rem[1]),
        1 => u32::from(rem[0]),
        _ => 0,
    };
    csum ^ tail
}

fn read_cstr<'a>(data: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let tail = data.get(*pos..).context("truncated CAB string")?;
    let nul = tail.iter().position(|&b| b == 0).context("unterminated CAB string")?;
    *pos += nul + 1;
    Ok(&tail[..nul])
}

/// Extract a single named member from an in-memory MS-CAB archive (None, MSZIP, or LZX).
pub(crate) fn extract_cab_file(cab: &[u8], wanted: &str, max_size: usize) -> Result<Vec<u8>> {
    ensure!(cab.len() >= 36 && &cab[0..4] == b"MSCF", "invalid CAB signature");
    let coff_files = rd_u32(cab, 16)? as usize;
    let num_folders = rd_u16(cab, 26)? as usize;
    let num_files = rd_u16(cab, 28)? as usize;
    let flags = rd_u16(cab, 30)?;
    let mut pos = 36usize;
    let (mut cb_folder, mut cb_data) = (0usize, 0usize);
    if flags & 0x0004 != 0 {
        let cb_header = rd_u16(cab, pos)? as usize;
        cb_folder = *cab.get(pos + 2).context("truncated CAB reserve")? as usize;
        cb_data = *cab.get(pos + 3).context("truncated CAB reserve")? as usize;
        pos = pos
            .checked_add(4 + cb_header)
            .filter(|&e| e <= cab.len())
            .context("CAB header reserve out of bounds")?;
    }
    if flags & 0x0001 != 0 {
        read_cstr(cab, &mut pos)?;
        read_cstr(cab, &mut pos)?;
    }
    if flags & 0x0002 != 0 {
        read_cstr(cab, &mut pos)?;
        read_cstr(cab, &mut pos)?;
    }
    let mut folders = Vec::with_capacity(num_folders.min(1024));
    for _ in 0..num_folders {
        let start = rd_u32(cab, pos)? as usize;
        let blocks = rd_u16(cab, pos + 4)? as usize;
        let ctype = rd_u16(cab, pos + 6)?;
        pos = pos
            .checked_add(8 + cb_folder)
            .filter(|&e| e <= cab.len())
            .context("CAB folder entry out of bounds")?;
        folders.push((start, blocks, ctype));
    }
    let mut fpos = coff_files;
    let mut target = None;
    for _ in 0..num_files {
        let cb_file = rd_u32(cab, fpos)? as usize;
        let uoff = rd_u32(cab, fpos + 4)? as usize;
        let ifolder = rd_u16(cab, fpos + 8)? as usize;
        let attribs = rd_u16(cab, fpos + 14)?;
        fpos += 16;
        let name_bytes = read_cstr(cab, &mut fpos)?;
        let name = decode_msi_bytes(if attribs & 0x0080 != 0 { 65001 } else { 1252 }, name_bytes);
        if name == wanted {
            target = Some((cb_file, uoff, ifolder));
            break;
        }
    }
    let (cb_file, uoff, ifolder) =
        target.with_context(|| format!("CAB member {wanted} not found"))?;
    ensure!(cb_file <= max_size, "CAB member {wanted} exceeds expected size ({cb_file})");
    let &(mut bpos, num_blocks, ctype) = folders
        .get(ifolder)
        .context("CAB member references invalid or multi-volume folder")?;
    let mut decoder = match ctype & 0x000f {
        0 => CabDecoder::None,
        1 => CabDecoder::MsZip(Vec::new()),
        3 => {
            let win = match (ctype >> 8) & 0x1f {
                15 => lzxd::WindowSize::KB32,
                16 => lzxd::WindowSize::KB64,
                17 => lzxd::WindowSize::KB128,
                18 => lzxd::WindowSize::KB256,
                19 => lzxd::WindowSize::KB512,
                20 => lzxd::WindowSize::MB1,
                21 => lzxd::WindowSize::MB2,
                22 => lzxd::WindowSize::MB4,
                23 => lzxd::WindowSize::MB8,
                24 => lzxd::WindowSize::MB16,
                25 => lzxd::WindowSize::MB32,
                other => bail!("unsupported CAB LZX window size {other}"),
            };
            CabDecoder::Lzx(Box::new(lzxd::Lzxd::new(win)))
        }
        other => bail!("unsupported CAB compression type {other}"),
    };
    let want_end = uoff.checked_add(cb_file).context("CAB member offset overflow")?;
    let mut out = Vec::with_capacity(cb_file);
    let mut folder_off = 0usize;
    for _ in 0..num_blocks {
        if out.len() == cb_file {
            break;
        }
        let csum = rd_u32(cab, bpos)?;
        let comp_len = rd_u16(cab, bpos + 4)? as usize;
        let uncomp_len = rd_u16(cab, bpos + 6)? as usize;
        let res_start = bpos + 8;
        let data_start = res_start
            .checked_add(cb_data)
            .context("CAB CFDATA reserve overflow")?;
        let data_end = data_start
            .checked_add(comp_len)
            .filter(|&e| e <= cab.len())
            .context("CAB CFDATA payload out of bounds")?;
        if csum != 0 {
            let actual =
                cab_checksum(&cab[res_start..data_end]) ^ (comp_len as u32 | ((uncomp_len as u32) << 16));
            ensure!(actual == csum, "CAB CFDATA checksum mismatch");
        }
        let block = decoder.decompress(&cab[data_start..data_end], uncomp_len)?;
        let block_end = folder_off + block.len();
        if block_end > uoff && folder_off < want_end {
            let lo = uoff.saturating_sub(folder_off);
            let hi = want_end.min(block_end) - folder_off;
            out.extend_from_slice(&block[lo..hi]);
        }
        folder_off = block_end;
        bpos = data_end;
    }
    ensure!(out.len() == cb_file, "truncated CAB folder for {wanted}");
    Ok(out)
}

enum CabDecoder {
    None,
    MsZip(Vec<u8>),
    Lzx(Box<lzxd::Lzxd>),
}

impl CabDecoder {
    fn decompress(&mut self, payload: &[u8], expected: usize) -> Result<Vec<u8>> {
        match self {
            Self::None => {
                ensure!(payload.len() == expected, "CAB uncompressed block size mismatch");
                Ok(payload.to_vec())
            }
            Self::MsZip(history) => {
                ensure!(
                    payload.len() >= 2 && &payload[0..2] == b"CK",
                    "missing MSZIP CK signature"
                );
                let out = crate::zlib::decompress_with_dict(
                    &payload[2..],
                    crate::zlib::RAW_WBITS,
                    history,
                    Some(expected + 1),
                )?;
                ensure!(out.len() == expected, "MSZIP block size mismatch");
                history.extend_from_slice(&out);
                if history.len() > 32 * 1024 {
                    let drop = history.len() - 32 * 1024;
                    history.drain(..drop);
                }
                Ok(out)
            }
            Self::Lzx(lzx) => lzx
                .decompress_next(payload, expected)
                .map(|s| s.to_vec())
                .map_err(|e| anyhow!("CAB LZX decompress failed: {e}")),
        }
    }
}

#[cfg(test)]
pub(crate) fn build_test_cab(files: &[(&str, &[u8])], mszip: bool) -> Result<Vec<u8>> {
    let mut folder = Vec::new();
    let mut file_entries = Vec::new();
    for &(name, data) in files {
        let uoff = folder.len() as u32;
        folder.extend_from_slice(data);
        file_entries.extend_from_slice(&(data.len() as u32).to_le_bytes());
        file_entries.extend_from_slice(&uoff.to_le_bytes());
        file_entries.extend_from_slice(&0u16.to_le_bytes()); // iFolder
        file_entries.extend_from_slice(&0u16.to_le_bytes()); // date
        file_entries.extend_from_slice(&0u16.to_le_bytes()); // time
        file_entries.extend_from_slice(&0x0080u16.to_le_bytes()); // _A_NAME_IS_UTF
        file_entries.extend_from_slice(name.as_bytes());
        file_entries.push(0);
    }
    let mut blocks = Vec::new();
    let mut num_blocks = 0u16;
    for chunk in folder.chunks(32 * 1024) {
        let payload = if mszip {
            let mut p = b"CK".to_vec();
            p.extend_from_slice(&crate::zlib::compress_raw(chunk)?);
            p
        } else {
            chunk.to_vec()
        };
        let csum = cab_checksum(&payload) ^ (payload.len() as u32 | ((chunk.len() as u32) << 16));
        blocks.extend_from_slice(&csum.to_le_bytes());
        blocks.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        blocks.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        blocks.extend_from_slice(&payload);
        num_blocks += 1;
    }
    let coff_files = 36u32 + 8;
    let coff_cab_start = coff_files + file_entries.len() as u32;
    let cb_cabinet = coff_cab_start + blocks.len() as u32;
    let mut out = Vec::with_capacity(cb_cabinet as usize);
    out.extend_from_slice(b"MSCF");
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&cb_cabinet.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&coff_files.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&[3, 1]); // minor, major
    out.extend_from_slice(&1u16.to_le_bytes()); // cFolders
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&0u16.to_le_bytes()); // setID
    out.extend_from_slice(&0u16.to_le_bytes()); // iCabinet
    out.extend_from_slice(&coff_cab_start.to_le_bytes());
    out.extend_from_slice(&num_blocks.to_le_bytes());
    out.extend_from_slice(&u16::from(mszip).to_le_bytes());
    out.extend_from_slice(&file_entries);
    out.extend_from_slice(&blocks);
    Ok(out)
}

#[cfg(test)]
pub(crate) fn build_test_msi(
    path: &Path,
    version: &str,
    entries: &[(i16, i16, &str, &str, &str, &[u8])],
    long_refs: bool,
) -> Result<()> {
    use std::io::Write;
    let mut pool: Vec<String> = Vec::new();
    let mut intern = |s: &str| -> u32 {
        if let Some(i) = pool.iter().position(|x| x == s) {
            return (i + 1) as u32;
        }
        pool.push(s.to_owned());
        pool.len() as u32
    };
    let push_ref = |buf: &mut Vec<u8>, idx: u32| {
        buf.extend_from_slice(&(idx as u16).to_le_bytes());
        if long_refs {
            buf.push((idx >> 16) as u8);
        }
    };
    let push_i16 = |buf: &mut Vec<u8>, v: i16| {
        buf.extend_from_slice(&((v as u16) ^ 0x8000).to_le_bytes());
    };

    let col_defs: &[(&str, i16, &str, i16)] = &[
        ("Property", 1, "Property", 0x2840),
        ("Property", 2, "Value", 0x0840),
        ("File", 1, "File", 0x2840),
        ("File", 2, "FileName", 0x0840),
        ("File", 3, "Sequence", 0x0002),
        ("Media", 1, "DiskId", 0x2002),
        ("Media", 2, "LastSequence", 0x0002),
        ("Media", 3, "Cabinet", 0x0840),
    ];
    let col_t: Vec<u32> = col_defs.iter().map(|c| intern(c.0)).collect();
    let col_n: Vec<u32> = col_defs.iter().map(|c| intern(c.2)).collect();
    let mut cols_buf = Vec::new();
    for i in col_t { push_ref(&mut cols_buf, i); }
    for c in col_defs { push_i16(&mut cols_buf, c.1); }
    for i in col_n { push_ref(&mut cols_buf, i); }
    for c in col_defs { push_i16(&mut cols_buf, c.3); }

    let mut prop_buf = Vec::new();
    let pk = intern("ProductVersion");
    let pv = intern(version);
    push_ref(&mut prop_buf, pk);
    push_ref(&mut prop_buf, pv);

    let f_keys: Vec<u32> = entries.iter().map(|e| intern(e.3)).collect();
    let f_names: Vec<u32> = entries.iter().map(|e| intern(e.2)).collect();
    let mut file_buf = Vec::new();
    for i in f_keys { push_ref(&mut file_buf, i); }
    for i in f_names { push_ref(&mut file_buf, i); }
    for e in entries { push_i16(&mut file_buf, e.1); }

    let m_cabs: Vec<u32> = entries.iter().map(|e| intern(e.4)).collect();
    let mut media_buf = Vec::new();
    for e in entries { push_i16(&mut media_buf, e.0); }
    for e in entries { push_i16(&mut media_buf, e.1); }
    for i in m_cabs { push_ref(&mut media_buf, i); }

    let mut sp = Vec::new();
    let mut sd = Vec::new();
    let hdr = 1252u32 | if long_refs { LONG_STRING_REFS_BIT } else { 0 };
    sp.extend_from_slice(&hdr.to_le_bytes());
    for s in &pool {
        sp.extend_from_slice(&(s.len() as u16).to_le_bytes());
        sp.extend_from_slice(&1u16.to_le_bytes());
        sd.extend_from_slice(s.as_bytes());
    }

    let mut cfb = ms_cfb::CompoundFile::create(File::create_new(path)?)?;
    for (name, bytes) in [
        ("_StringPool", &sp),
        ("_StringData", &sd),
        ("_Columns", &cols_buf),
        ("Property", &prop_buf),
        ("File", &file_buf),
        ("Media", &media_buf),
    ] {
        cfb.create_stream(&encode_stream_name(name, true))?.write_all(bytes)?;
    }
    for &(_, _, _, key, stream, bytes) in entries {
        if let Some(sname) = stream.strip_prefix('#') {
            let cab = build_test_cab(&[(key, bytes)], true)?;
            cfb.create_stream(&encode_stream_name(sname, false))?.write_all(&cab)?;
        }
    }
    cfb.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_common::TempDirGuard;

    #[test]
    fn cab_extracts_multiblock_mszip_uncompressed_and_rejects_bad_checksum() -> Result<()> {
        let big: Vec<u8> = (0..70_000u32).map(|i| ((i * 31) ^ (i >> 5)) as u8).collect();
        for mszip in [false, true] {
            let cab = build_test_cab(&[("first", b"hello"), ("second", &big)], mszip)?;
            assert_eq!(extract_cab_file(&cab, "first", 16)?, b"hello");
            assert_eq!(extract_cab_file(&cab, "second", big.len())?, big);
        }
        let mut corrupt = build_test_cab(&[("a", b"check")], true)?;
        let last = corrupt.len() - 1;
        corrupt[last] ^= 0xff;
        assert!(extract_cab_file(&corrupt, "a", 16).is_err());

        let tmp = TempDirGuard::create_private("msi-longref")?;
        let msi = tmp.path().join("long.msi");
        build_test_msi(&msi, "9.9.9", &[(1, 1, "a.dll", "k", "#c", b"ok")], true)?;
        let mut pkg = MsiPackage::open(&msi)?;
        let rows = pkg.select("Property", &["Property", "Value"])?;
        assert_eq!(rows[0][0].as_str(), Some("ProductVersion"));
        assert_eq!(rows[0][1].as_str(), Some("9.9.9"));
        Ok(())
    }
}
