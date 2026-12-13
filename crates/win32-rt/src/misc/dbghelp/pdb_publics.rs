//! PSI and GSI indexes from local MSF 7.0 PDBs. The DBI and hash table
//! layouts are adapted from Wine 12.0-rc2 dlls/dbghelp/pdb.c and
//! include/wine/mscvpdb.h. Copyright 1996 Eric Youngdale, 1999-2000
//! Ulrich Weigand, 2004-2009 Eric Pouech and 2004-2025 Eric Pouech for
//! CodeWeavers. LGPL-2.1-or-later.
//!
//! The public symbol stream indexes records in another stream. Check both
//! indexes against actual record boundaries before resolving section-relative
//! addresses. No address is derived from process memory or an assumed base.

use super::super::source_lines::Maps;
use super::{read_le_u16, read_le_u32, MsfFile};
use crate::types::err;

pub(super) const BAD_PDB: u32 = err::ERROR_BAD_EXE_FORMAT;
const MAX_SYMBOLS: usize = 1 << 20;
pub(super) const MAX_NAMES: usize = 64 << 20;
const MAX_NAME: usize = 2000;
const NO_STREAM: u16 = 0xffff;
const S_PUB32: u16 = 0x110e;
const PUBLIC_HEADER: usize = 28;
const HASH_HEADER: usize = 16;
const BITMAP_SIZE: usize = 129 * 4;

type Result<T> = std::result::Result<T, u32>;
type Public = (String, u32, u32);
type Sections = Vec<(u32, u32)>;

pub(super) fn word(data: &[u8], at: usize) -> Result<u16> {
    read_le_u16(data, at).ok_or(BAD_PDB)
}

pub(super) fn dword(data: &[u8], at: usize) -> Result<u32> {
    read_le_u32(data, at).ok_or(BAD_PDB)
}

pub(super) fn stream(msf: &MsfFile<'_>, index: u16, limit: usize) -> Result<Vec<u8>> {
    let (len, _) = msf.streams.get(index as usize).ok_or(BAD_PDB)?;
    if *len > limit {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    msf.read_stream(index as usize).ok_or(BAD_PDB)
}

fn debug_header(dbi: &[u8]) -> Result<&[u8]> {
    let mut start = 64usize;
    for field in [24, 28, 32, 36, 40, 52] {
        start = start.checked_add(dword(dbi, field)? as usize).ok_or(BAD_PDB)?;
    }
    let len = dword(dbi, 48)? as usize;
    let debug = dbi.get(start..start + len).ok_or(BAD_PDB)?;
    if debug.len() % 2 != 0 {
        return Err(BAD_PDB);
    }
    Ok(debug)
}

fn debug_stream(debug: &[u8], slot: usize) -> Option<u16> {
    read_le_u16(debug, slot * 2).filter(|&n| !matches!(n, 0 | NO_STREAM))
}

fn sections(msf: &MsfFile<'_>, index: u16) -> Result<Sections> {
    if index < 4 {
        return Err(BAD_PDB);
    }
    let headers = stream(msf, index, 96 * 40)?;
    if headers.is_empty() || headers.len() % 40 != 0 {
        return Err(BAD_PDB);
    }
    let mut result = Vec::new();
    let mut end = 0;
    for header in headers.chunks_exact(40) {
        let base = dword(header, 12)?;
        let size = dword(header, 8)?.max(dword(header, 16)?);
        if size != 0 {
            if base == 0 || base < end {
                return Err(BAD_PDB);
            }
            end = base.checked_add(size).ok_or(BAD_PDB)?;
        }
        result.push((base, size));
    }
    Ok(result)
}

/// Microsoft IDiaAddressMap::set_addressMap and set_imageHeaders describe
/// two layouts, each with its own section table. PDB segment offsets use
/// the original layout. An image address needs a confirming reverse map.
struct Remap {
    maps: Maps,
    image: Sections,
}

impl Remap {
    fn open(msf: &MsfFile<'_>, debug: &[u8], reserved: [u16; 3]) -> Result<Option<(Sections, Self)>> {
        let [Some(to), Some(from), Some(image), Some(original)] =
            [3, 4, 5, 10].map(|slot| debug_stream(debug, slot))
        else {
            return Ok(None);
        };
        let indices = [to, from, image, original];
        for (position, &i) in indices.iter().enumerate() {
            if i < 4 || reserved.contains(&i) || indices[..position].contains(&i) {
                return Ok(None);
            }
        }
        for i in [to, from] {
            if msf.streams.get(i as usize).is_none_or(|(bytes, _)| *bytes > 32 << 20) {
                return Ok(None);
            }
        }
        let original = sections(msf, original)?;
        let mut image = sections(msf, image)?;
        image.retain(|&(_, size)| size != 0);
        let Some((_, Some(maps))) = Maps::sections(msf, debug, &[]) else { return Ok(None) };
        Ok(Some((original, Self { maps, image })))
    }

    fn address(&self, start: u32, size: u32) -> Option<u32> {
        // Preserve the declared size. A split or folded procedure must
        // never acquire a contiguous range (or locals) at the destination.
        let span = self.maps.translate_range(start, start.checked_add(size)?)?;
        let i = self.image.partition_point(|&(base, _)| base <= span.start);
        let &(base, length) = self.image.get(i.checked_sub(1)?)?;
        (span.end <= base.checked_add(length)?).then_some(span.start)
    }
}

fn public_offsets(psi: &[u8]) -> Result<Vec<u32>> {
    let hash_len = dword(psi, 0)? as usize;
    let map_len = dword(psi, 4)? as usize;
    let map_start = PUBLIC_HEADER + hash_len;
    let hash = psi.get(PUBLIC_HEADER..map_start).ok_or(BAD_PDB)?;
    let map_end = map_start + map_len;
    let map = psi.get(map_start..map_end).ok_or(BAD_PDB)?;
    let thunk_end = map_end + dword(psi, 8)? as usize * 4;
    if psi.len() != thunk_end && psi.len() != thunk_end + dword(psi, 24)? as usize * 8 {
        return Err(BAD_PDB);
    }
    // Both PSI indexes must reference exactly the same record boundaries.
    let names = hash_offsets(hash)?;
    if map_len != names.len() * 4 {
        return Err(BAD_PDB);
    }
    let mut by_address = Vec::with_capacity(names.len());
    for i in 0..names.len() {
        by_address.push(dword(map, i * 4)?);
    }
    by_address.sort_unstable();
    if names != by_address {
        return Err(BAD_PDB);
    }
    Ok(names)
}

// Both GSI and PSI have a serialized DBI hash index. Its record offsets
// are one-based, whereas the public address map is zero-based.
fn hash_offsets(hash: &[u8]) -> Result<Vec<u32>> {
    let records = dword(hash, 8)? as usize;
    let buckets = dword(hash, 12)? as usize;
    let count = records / 8;
    if dword(hash, 0)? != u32::MAX
        || dword(hash, 4)? != 0xeffe_0000 + 19990810
        || count > MAX_SYMBOLS
        || records != count * 8
        || HASH_HEADER + records + buckets != hash.len()
    {
        return Err(BAD_PDB);
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let first = HASH_HEADER + records;
    let bitmap = hash.get(first..first + BITMAP_SIZE).ok_or(BAD_PDB)?;
    let used: usize = bitmap.iter().map(|v| v.count_ones() as usize).sum();
    if used == 0 || buckets != BITMAP_SIZE + used * 4 {
        return Err(BAD_PDB);
    }
    let mut previous = 0;
    for i in 0..used {
        // DBI uses the in-memory stride (12) for bucket offsets but packs
        // each serialized hash record into 8 bytes.
        let start = dword(hash, first + BITMAP_SIZE + i * 4)? as usize;
        if start % 12 != 0 || start >= count * 12 || (i == 0 && start != 0) || (i != 0 && start <= previous) {
            return Err(BAD_PDB);
        }
        previous = start;
    }
    let mut names = Vec::with_capacity(count);
    for i in 0..count {
        names.push(dword(hash, HASH_HEADER + i * 8)?.checked_sub(1).ok_or(BAD_PDB)?);
    }
    names.sort_unstable();
    if names.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(BAD_PDB);
    }
    Ok(names)
}

pub(super) fn name(record: &[u8], start: usize) -> Result<Option<&str>> {
    let bytes = record.get(start..).ok_or(BAD_PDB)?;
    let end = bytes.iter().position(|&b| b == 0).ok_or(BAD_PDB)?;
    if end == 0 {
        return Err(BAD_PDB);
    }
    if end > MAX_NAME {
        return Ok(None);
    }
    std::str::from_utf8(&bytes[..end]).map(Some).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
}

// The public and global hashes share one DBI symbol-record stream. Read
// it and the section map only once, even when both indexes are present.
pub(super) struct Index {
    pub(super) dbi: Vec<u8>,
    sections: Sections,
    remap: Option<Remap>,
    records: Vec<u8>,
    publics: Vec<u32>,
    globals: Vec<u32>,
    image_size: u32,
}

impl Index {
    pub(super) fn open(
        msf: &MsfFile<'_>,
        image_size: u32,
        want_publics: bool,
        want_globals: bool,
    ) -> Result<Option<Self>> {
        if !want_publics && !want_globals {
            return Ok(None);
        }
        let dbi = stream(msf, 3, 32 << 20)?;
        let debug = debug_header(&dbi)?;
        let gsi = word(&dbi, 12)?;
        let psi = word(&dbi, 16)?;
        let shared = word(&dbi, 20)?;
        let read = |index: u16, wanted: bool, decode: fn(&[u8]) -> Result<Vec<u32>>| {
            if !wanted || matches!(index, 0 | NO_STREAM) {
                return Ok(Vec::new());
            }
            if index < 4 || index == shared || gsi == psi {
                return Err(BAD_PDB);
            }
            let data = stream(msf, index, 32 << 20)?;
            if data.is_empty() {
                return Ok(Vec::new());
            }
            decode(&data)
        };
        let publics = read(psi, want_publics, public_offsets)?;
        let globals = read(gsi, want_globals, hash_offsets)?;
        if publics.is_empty() && globals.is_empty() {
            return Ok(None);
        }
        if word(&dbi, 58)? != 0x8664 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        if shared < 4 || shared == NO_STREAM {
            return Err(BAD_PDB);
        }
        let (sections, remap) = if [3, 4, 10].iter().any(|&slot| debug_stream(debug, slot).is_some()) {
            let Some((sections, remap)) = Remap::open(msf, debug, [gsi, psi, shared])? else {
                log::warn!("dbghelp!SymLoadModuleEx skipped incomplete or ambiguous PDB address maps");
                return Ok(None);
            };
            (sections, Some(remap))
        } else {
            let headers = debug_stream(debug, 5).ok_or(err::ERROR_NOT_SUPPORTED)?;
            if [gsi, psi, shared].contains(&headers) {
                return Err(BAD_PDB);
            }
            (sections(msf, headers)?, None)
        };
        let records = stream(msf, shared, 128 << 20)?;
        Ok(Some(Self { dbi, sections, remap, records, publics, globals, image_size }))
    }

    pub(super) fn reserved(&self, index: u16) -> Result<bool> {
        let debug = debug_header(&self.dbi)?;
        Ok([12, 16, 20].iter().any(|&at| word(&self.dbi, at) == Ok(index))
            || [3, 4, 5, 10].iter().any(|&slot| debug_stream(debug, slot) == Some(index)))
    }

    fn original(&self, segment: u16, displacement: u32, size: u32) -> Result<u32> {
        let section = segment.checked_sub(1).ok_or(BAD_PDB)?;
        let &(base, span) = self.sections.get(section as usize).ok_or(BAD_PDB)?;
        if displacement >= span || size > span - displacement {
            return Err(BAD_PDB);
        }
        base.checked_add(displacement).ok_or(BAD_PDB)
    }

    // Reverse OMAP entries identify a canonical public address, but do
    // not establish that its procedure is the sole owner of a frame.
    // Apply the same uniqueness test as inline scopes. Build its interval
    // index lazily, once per PDB, only if a typed procedure is reachable.
    pub(super) fn scope_filter(&self, budget: usize) -> impl Fn(u16, u32, u32) -> bool + '_ {
        let intervals = std::cell::OnceCell::new();
        move |segment, displacement, size| {
            let Some(remap) = self.remap.as_ref() else { return true };
            let Some(unique) = intervals.get_or_init(|| remap.maps.inline_mapper(budget)) else {
                return false;
            };
            let Ok(start) = self.original(segment, displacement, size) else { return false };
            let Some(end) = start.checked_add(size) else { return false };
            unique(start..end).is_some()
        }
    }

    pub(super) fn address(&self, segment: u16, displacement: u32, size: u32) -> Result<Option<u32>> {
        let original = self.original(segment, displacement, size)?;
        let rva = if let Some(remap) = &self.remap {
            let Some(mapped) = remap.address(original, size) else { return Ok(None) };
            mapped
        } else {
            original
        };
        // A caller can request a module shorter than the original image.
        Ok((rva < self.image_size && size <= self.image_size - rva).then_some(rva))
    }

    fn visit<'a>(&'a self, indices: &[u32], mut visitor: impl FnMut(&'a [u8]) -> Result<()>) -> Result<()> {
        if indices.last().is_some_and(|&off| off as usize >= self.records.len()) {
            return Err(BAD_PDB);
        }
        // Walk intervening records too. A forged offset into the middle of
        // another record must not be interpreted as a symbol.
        let mut pos = 0;
        for &offset in indices {
            loop {
                if pos > offset as usize {
                    return Err(BAD_PDB);
                }
                let len = word(&self.records, pos)? as usize + 2;
                if len < 4 || len % 4 != 0 {
                    return Err(BAD_PDB);
                }
                let bytes = self.records.get(pos..pos + len).ok_or(BAD_PDB)?;
                pos += len;
                if pos - len == offset as usize {
                    visitor(bytes)?;
                    break;
                }
            }
        }
        Ok(())
    }

    pub(super) fn globals<'a>(&'a self, visitor: impl FnMut(&'a [u8]) -> Result<()>) -> Result<()> {
        self.visit(&self.globals, visitor)
    }

    pub(super) fn publics(&self) -> Result<Vec<Public>> {
        let mut result = Vec::new();
        let mut remaining = MAX_NAMES;
        self.visit(&self.publics, |record| {
            if word(record, 2)? != S_PUB32 {
                return Err(BAD_PDB);
            }
            let flags = dword(record, 4)?;
            if flags & !0xf != 0 {
                return Err(BAD_PDB);
            }
            let rva = self.address(word(record, 12)?, dword(record, 8)?, 1)?;
            let name = name(record, 14)?;
            if let (Some(name), Some(rva)) = (name, rva) {
                if flags & 8 == 0 {
                    remaining = remaining.checked_sub(name.len()).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
                    result.push((name.to_owned(), rva, flags));
                }
            }
            Ok(())
        })?;
        Ok(result)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const BLOCK: usize = 1024;
    const DBI: usize = 4 * BLOCK;
    const PSI: usize = 5 * BLOCK;
    const RECORDS: usize = 6 * BLOCK;
    const HEADERS: usize = 7 * BLOCK;
    const HASH: usize = PSI + PUBLIC_HEADER;
    const HASH_LEN: usize = HASH_HEADER + 2 * 8 + BITMAP_SIZE + 2 * 4;
    const MAP: usize = HASH + HASH_LEN;

    fn put(buf: &mut [u8], at: usize, value: u32) {
        buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn short(buf: &mut [u8], at: usize, value: u16) {
        buf[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    // Public data and code in one section, deliberately indexed in a
    // different order. This MSF has no TPI or private C13 line tables.
    pub fn fixture() -> Vec<u8> {
        let mut b = vec![0; BLOCK * 8];
        b[..32].copy_from_slice(super::super::MSF7_MAGIC);
        put(&mut b, 32, BLOCK as u32);
        put(&mut b, 40, 8);
        put(&mut b, 44, 13 * 4);
        put(&mut b, 52, 1);
        put(&mut b, BLOCK, 2);
        let dir = [7, 0, 28, 0, 76, (PUBLIC_HEADER + HASH_LEN + 8) as u32, 48, 40, 3, 4, 5, 6, 7];
        for (i, v) in dir.into_iter().enumerate() {
            put(&mut b, 2 * BLOCK + 4 * i, v);
        }
        put(&mut b, 3 * BLOCK, 20000404);
        put(&mut b, 3 * BLOCK + 8, 7);
        b[3 * BLOCK + 12..3 * BLOCK + 28].fill(0x51);
        put(&mut b, DBI, u32::MAX);
        put(&mut b, DBI + 4, 19990903);
        put(&mut b, DBI + 8, 7);
        short(&mut b, DBI + 16, 4);
        short(&mut b, DBI + 20, 5);
        put(&mut b, DBI + 48, 12);
        short(&mut b, DBI + 58, 0x8664);
        b[DBI + 64..DBI + 74].fill(0xff);
        short(&mut b, DBI + 74, 6);
        put(&mut b, HEADERS + 8, 0x600);
        put(&mut b, HEADERS + 12, 0x1000);
        put(&mut b, HEADERS + 16, 0x600);
        put(&mut b, PSI, HASH_LEN as u32);
        put(&mut b, PSI + 4, 8);
        put(&mut b, HASH, u32::MAX);
        put(&mut b, HASH + 4, 0xeffe_0000 + 19990810);
        put(&mut b, HASH + 8, 16);
        put(&mut b, HASH + 12, BITMAP_SIZE as u32 + 8);
        put(&mut b, HASH + 16, 1);
        put(&mut b, HASH + 20, 1);
        put(&mut b, HASH + 24, 29);
        put(&mut b, HASH + 28, 1);
        put(&mut b, HASH + 32, 3);
        put(&mut b, MAP - 4, 12);
        put(&mut b, MAP, 28);
        put(&mut b, MAP + 4, 0);

        short(&mut b, RECORDS, 26);
        short(&mut b, RECORDS + 2, S_PUB32);
        put(&mut b, RECORDS + 8, 0x258);
        short(&mut b, RECORDS + 12, 1);
        b[RECORDS + 14..RECORDS + 24].copy_from_slice(b"SharedData");
        short(&mut b, RECORDS + 28, 18);
        short(&mut b, RECORDS + 30, S_PUB32);
        put(&mut b, RECORDS + 32, 2);
        put(&mut b, RECORDS + 36, 0x240);
        short(&mut b, RECORDS + 40, 1);
        b[RECORDS + 42..RECORDS + 46].copy_from_slice(b"Echo");
        b
    }

    fn symbols(data: &[u8], size: u32) -> Result<Vec<Public>> {
        Index::open(&MsfFile::parse(data).unwrap(), size, true, false)?
            .map_or_else(|| Ok(Vec::new()), |index| index.publics())
    }

    #[test]
    fn public_index_uses_section_rvas_and_distinguishes_code_and_data() {
        let data = fixture();
        assert_eq!(
            symbols(&data, 0x2000).unwrap(),
            [("SharedData".into(), 0x1258, 0), ("Echo".into(), 0x1240, 2)]
        );
        assert_eq!(symbols(&data, 0x1258).unwrap(), [("Echo".into(), 0x1240, 2)]);
    }

    #[test]
    fn invalid_hash_address_and_record_offsets_are_rejected() {
        for at in [
            PSI,
            PSI + 4,
            HASH + 4,
            HASH + 8,
            HASH + 12,
            HASH + 16,
            HASH + 32,
            MAP - 4,
            MAP,
            RECORDS,
            RECORDS + 4,
            RECORDS + 8,
            RECORDS + 12,
            HEADERS + 12,
            DBI + 24,
            DBI + 48,
        ] {
            let mut data = fixture();
            put(&mut data, at, u32::MAX);
            assert!(symbols(&data, 0x2000).is_err(), "accepted malformed PDB field at {at}");
        }
        let mut fake = fixture();
        put(&mut fake, HASH + 24, 25);
        put(&mut fake, MAP, 24);
        assert_eq!(symbols(&fake, 0x2000), Err(BAD_PDB));
        let mut omap = fixture();
        short(&mut omap, DBI + 72, 6);
        assert_eq!(symbols(&omap, 0x2000), Ok(Vec::new()));
    }
}
