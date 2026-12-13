// SPDX-License-Identifier: LGPL-2.1-or-later
// MSI stream encoding adapted from Wine 12.0-rc2 dlls/msi/{string.c,
// suminfo.c,msipriv.h}. Copyright 2002-2005 Mike McCormack, 2005 Aric
// Stewart, 2007 Robert Shearman, 2010 Hans Leidekker for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Shared encoders for the compound MSI database and MST transform writers.

use super::*;

// MSI strings use explicit lengths. IDT byte 21 denotes a literal NUL,
// even at the end of a field. MS-OLEPS 2.5 also permits explicitly supplied
// NULs in a CodePageString in addition to its mandatory terminator.
fn encoded(value: &str, codepage: u32) -> Option<Cow<'_, [u8]>> {
    if codepage == 0
        || codepage == crate::strings::ACP
        || (value.is_ascii() && (1250..=1258).contains(&codepage))
    {
        return Some(Cow::Borrowed(value.as_bytes()));
    }
    if codepage == 1200 {
        return Some(Cow::Owned(
            value.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        ));
    }
    let wide: Vec<_> = value.encode_utf16().collect();
    let (bytes, lossy) = string::encode_utf16_to_cp(codepage, &wide, None).ok()?;
    (!lossy).then_some(Cow::Owned(bytes))
}

// Assign stable one-based IDs before laying out the table streams. Larger
// pools need three-byte references, including for the first 65535 strings.
pub(in crate::misc::msi) struct StringPool {
    codepage: u32,
    ids: HashMap<Arc<str>, u32>,
    values: Vec<(Arc<str>, u16)>,
}

impl StringPool {
    pub(in crate::misc::msi) fn new(codepage: u32) -> Self {
        Self {
            codepage,
            ids: HashMap::new(),
            values: Vec::new(),
        }
    }

    pub(in crate::misc::msi) fn id(&self, value: &str) -> Option<u32> {
        if value.is_empty() {
            Some(0)
        } else {
            self.ids.get(value).copied()
        }
    }

    pub(in crate::misc::msi) fn intern(&mut self, value: &str) -> Option<u32> {
        if let Some(id) = self.id(value) {
            if id != 0 {
                let refs = &mut self.values[id as usize - 1].1;
                *refs = refs.saturating_add(1);
            }
            return Some(id);
        }
        if self.values.len() >= 0x00ff_ffff {
            return None;
        }
        let id = self.values.len() as u32 + 1;
        let value = Arc::<str>::from(value);
        self.ids.insert(Arc::clone(&value), id);
        self.values.push((value, 1));
        Some(id)
    }

    pub(in crate::misc::msi) fn width(&self) -> usize {
        // Wine's max_persistent count includes the null sentinel at id 0.
        if self.values.len() >= 0xffff {
            3
        } else {
            2
        }
    }

    pub(in crate::misc::msi) fn into_streams(self) -> Option<(Vec<u8>, Vec<u8>)> {
        if self.codepage != 1200 && !valid_codepage(self.codepage) {
            return None;
        }
        let header = self.codepage | if self.width() == 3 { 0x8000_0000 } else { 0 };
        let mut pool = header.to_le_bytes().to_vec();
        let mut data = Vec::new();
        for (value, refs) in self.values {
            let bytes = encoded(&value, self.codepage)?;
            let len = u32::try_from(bytes.len()).ok()?;
            if len == 0 {
                return None;
            }
            // An extended length follows a zero length and nonzero reference count.
            let short = u16::try_from(len).unwrap_or(0);
            pool.extend_from_slice(&short.to_le_bytes());
            pool.extend_from_slice(&refs.to_le_bytes());
            if short == 0 {
                pool.extend_from_slice(&len.to_le_bytes());
            }
            data.try_reserve(bytes.len()).ok()?;
            data.extend_from_slice(&bytes);
        }
        Some((pool, data))
    }
}

pub(in crate::misc::msi) fn column_flags(column: &MsiColumn) -> Option<u16> {
    let kind = *column.col_type.as_bytes().first()?;
    let width = column.col_type.get(1..)?.parse::<u8>().ok()?;
    let ty = match (kind.to_ascii_lowercase(), width) {
        (b'i', 2) => 0x0400,
        (b'i', 4) => 0,
        (b's', _) => 0x0c00,
        (b'l', _) => 0x0e00,
        (b'v', 0) if !column.is_key => 0x0800,
        _ => return None,
    };
    let nullable = if kind.is_ascii_uppercase() { 0x1000 } else { 0 };
    let key = if column.is_key { 0x2000 } else { 0 };
    Some(ty | 0x0100 | key | nullable | u16::from(width))
}

// MS-OLEPS property offsets are relative to the start of their section.
// PID_CODEPAGE is a VT_I2 even for unsigned code page numbers above 32767.
pub(in crate::misc::msi) fn encode_summary(props: &BTreeMap<u32, SummaryProp>) -> Option<Vec<u8>> {
    let codepage = match props.get(&1) {
        None => 0,
        Some(SummaryProp::Int(cp)) if (-32768..=65535).contains(cp) => u32::from(*cp as u16),
        _ => return None,
    };
    if codepage != 1200 && !valid_codepage(codepage) {
        return None;
    }
    let mut out = vec![0u8; 48];
    out[0..2].copy_from_slice(&0xfffeu16.to_le_bytes());
    out[4..8].copy_from_slice(&0x0002_0005u32.to_le_bytes());
    out[24..28].copy_from_slice(&1u32.to_le_bytes());
    out[28..44].copy_from_slice(&guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9").to_bytes());
    out[44..48].copy_from_slice(&48u32.to_le_bytes());
    let start = out.len();
    let count = u32::try_from(props.len()).ok()?;
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.resize(out.len() + props.len() * 8, 0);
    for (index, (&id, prop)) in props.iter().enumerate() {
        let pos = start + 8 + index * 8;
        let offset = u32::try_from(out.len() - start).ok()?;
        out[pos..pos + 4].copy_from_slice(&id.to_le_bytes());
        out[pos + 4..pos + 8].copy_from_slice(&offset.to_le_bytes());
        match (id, prop) {
            (1, SummaryProp::Int(_)) => {
                out.extend_from_slice(&2u32.to_le_bytes());
                out.extend_from_slice(&codepage.to_le_bytes());
            }
            (14..=16 | 19, SummaryProp::Int(n)) => {
                out.extend_from_slice(&3u32.to_le_bytes());
                out.extend_from_slice(&n.to_le_bytes());
            }
            (10..=13, SummaryProp::FileTime(ft)) => {
                out.extend_from_slice(&64u32.to_le_bytes());
                out.extend_from_slice(&ft.to_u64().to_le_bytes());
            }
            (2..=9 | 18, SummaryProp::Str(s)) => {
                let bytes = encoded(s, codepage)?;
                let unit = if codepage == 1200 { 2 } else { 1 };
                // MS-OLEPS 2.5 CodePageString counts bytes, even when the
                // code page makes VT_LPSTR carry UTF-16 with a two-byte NUL.
                let len = u32::try_from(bytes.len().checked_add(unit)?).ok()?;
                out.extend_from_slice(&30u32.to_le_bytes());
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(&bytes);
                out.resize((out.len() + unit).next_multiple_of(4), 0);
            }
            _ => return None,
        }
    }
    let size = u32::try_from(out.len() - start).ok()?;
    out[start..start + 4].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::super::super::compound;
    use super::*;

    #[test]
    fn string_pool_tracks_lengths_in_bytes_and_references_by_id() {
        let mut encoder = StringPool::new(1252);
        assert_eq!(encoder.intern(""), Some(0));
        assert_eq!(encoder.intern("café"), Some(1));
        let large = "x".repeat(0x1_0001);
        assert_eq!(encoder.intern(&large), Some(2));
        assert_eq!(encoder.intern("café"), Some(1));
        assert_eq!(encoder.id("absent"), None);
        let (pool, data) = encoder.into_streams().unwrap();
        assert_eq!(&pool, &[0xe4, 4, 0, 0, 4, 0, 2, 0, 0, 0, 1, 0, 1, 0, 1, 0]);
        assert_eq!(&data[..4], b"caf\xe9");
        assert_eq!(&data[4..], large.as_bytes());
        let mut invalid = StringPool::new(1252);
        invalid.intern("🍎").unwrap();
        assert!(invalid.into_streams().is_none());
    }

    #[test]
    fn counted_strings_distinguish_empty_and_embedded_null_fields() {
        for cp in [0, 1200, 1252, 65001] {
            let mut strings = StringPool::new(cp);
            for (id, value) in ["", "A", "A\0B", "A\0", "\0"].into_iter().enumerate() {
                assert_eq!(strings.intern(value), Some(id as u32));
            }
            let (pool, data) = strings.into_streams().unwrap();
            let decoded = compound::Strings::from_streams(&pool, &data).unwrap();
            assert_eq!(decoded.get(0), None);
            assert_eq!(decoded.get(1), Some("A"));
            assert_eq!(decoded.get(2), Some("A\0B"));
            assert_eq!(decoded.get(3), Some("A\0"));
            assert_eq!(decoded.get(4), Some("\0"));
        }
        assert!(compound::encode("A\0B", false).is_none());
    }

    #[test]
    fn large_pools_switch_to_three_byte_references_including_the_null_sentinel() {
        let mut encoder = StringPool::new(1252);
        for id in 1..0xffff {
            assert_eq!(encoder.intern(&id.to_string()), Some(id));
        }
        assert_eq!(encoder.width(), 2);
        assert_eq!(encoder.intern("width"), Some(0xffff));
        assert_eq!(encoder.width(), 3);
        assert_eq!(encoder.intern("highest"), Some(0x1_0000));
        let (pool, data) = encoder.into_streams().unwrap();
        assert_eq!(&pool[..4], &[0xe4, 4, 0, 0x80]);
        let bytes = compound::tests::fixture(
            compound::DATABASE,
            vec![
                ("_StringPool".into(), true, pool),
                ("_StringData".into(), true, data),
            ],
        );
        let storage = compound::Storage::open(&bytes).unwrap();
        let strings = compound::Strings::load(&storage).unwrap();
        assert_eq!(strings.width, 3);
        assert_eq!(strings.get(0), None);
        assert_eq!(strings.get(1), Some("1"));
        assert_eq!(strings.get(0xffff), Some("width"));
        assert_eq!(strings.get(0x1_0000), Some("highest"));
    }

    #[test]
    fn unicode_codepage_string_size_is_in_bytes_including_its_terminator() {
        let props = BTreeMap::from([(1, SummaryProp::Int(1200)), (2, SummaryProp::Str("漢字".into()))]);
        let bytes = encode_summary(&props).unwrap();
        assert_eq!(&bytes[80..88], &[30, 0, 0, 0, 6, 0, 0, 0]);
        assert_eq!(&bytes[88..96], &[0x22, 0x6f, 0x57, 0x5b, 0, 0, 0, 0]);
        let decoded = compound::summary(&bytes).unwrap();
        assert!(matches!(&decoded[&2], SummaryProp::Str(value) if value == "漢字"));
    }

    #[test]
    fn malformed_utf16_summary_strings_are_not_silently_shortened() {
        let props = BTreeMap::from([(1, SummaryProp::Int(1200)), (2, SummaryProp::Str("AB".into()))]);
        let bytes = encode_summary(&props).unwrap();
        for bad_size in [3u32, 4, 5, 40, u32::MAX] {
            let mut bad = bytes.clone();
            bad[84..88].copy_from_slice(&bad_size.to_le_bytes());
            // Odd byte counts, a missing terminator, and lengths extending
            // beyond this property must all invalidate the stream.
            assert!(compound::summary(&bad).is_none(), "size {bad_size}");
        }
        let mut invalid = bytes.clone();
        invalid[88..90].copy_from_slice(&0xd800u16.to_le_bytes());
        assert!(compound::summary(&invalid).is_none());
        let mut wide = bytes;
        wide[80..84].copy_from_slice(&31u32.to_le_bytes());
        wide[84..88].copy_from_slice(&3u32.to_le_bytes());
        let props = compound::summary(&wide).unwrap();
        assert!(matches!(&props[&2], SummaryProp::Str(value) if value == "AB"));
    }

    #[test]
    fn column_bits_round_trip_standard_persistent_types() {
        for bits in [0x0502, 0x1104, 0x0d00, 0x2d48, 0x1fff, 0x0900, 0x1900] {
            assert_eq!(column_flags(&compound::column("Col", bits).unwrap()), Some(bits));
        }
        let mut col = compound::column("Object", 0x0900).unwrap();
        col.is_key = true;
        assert_eq!(column_flags(&col), None);
    }

    #[test]
    fn summary_section_offsets_include_terminators_and_padding() {
        let props = BTreeMap::from([
            (1, SummaryProp::Int(1252)),
            (2, SummaryProp::Str("thé".into())),
            (11, SummaryProp::FileTime(FILETIME::from_u64(0x123456789abcdef))),
            (14, SummaryProp::Int(500)),
        ]);
        let bytes = encode_summary(&props).unwrap();
        assert_eq!(&bytes[48..56], &[80, 0, 0, 0, 4, 0, 0, 0]);
        assert_eq!(&bytes[88..96], &[2, 0, 0, 0, 0xe4, 4, 0, 0]);
        assert_eq!(&bytes[96..108], b"\x1e\0\0\0\x04\0\0\0th\xe9\0");
        assert_eq!(&bytes[112..120], &0x123456789abcdefu64.to_le_bytes());
        assert_eq!(&bytes[120..128], &[3, 0, 0, 0, 0xf4, 1, 0, 0]);
        assert!(encode_summary(&BTreeMap::from([(2, SummaryProp::Int(7))])).is_none());
    }
}
