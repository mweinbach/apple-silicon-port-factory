//! IMAGE_RESOURCE_DIRECTORY native file representation. Named children
//! precede integer IDs at each level. Directory and string locations are
//! relative to the root, while data payloads use image-relative RVAs.
use super::image::{dword, put16, put32, word, BAD, LARGE, UNSUPPORTED};
use std::collections::{BTreeMap, BTreeSet};

const TAG: u32 = 0x8000_0000;
pub(super) const LIMIT: usize = 64 * 1024 * 1024;
const MAX_ROWS: usize = 65535;

#[derive(PartialEq, Eq, PartialOrd, Ord, Debug, Clone)]
pub(super) enum Key {
    Text(Vec<u16>),
    Id(u16),
}

impl Key {
    fn text(&self) -> bool {
        matches!(self, Self::Text(_))
    }
    fn weight(&self) -> usize {
        if let Self::Text(units) = self {
            units.len() * 2
        } else {
            0
        }
    }
}

#[derive(PartialEq, Eq, Debug)]
struct Data {
    codepage: u32,
    reserved: u32,
    bytes: Vec<u8>,
}
type Languages = BTreeMap<u16, Data>;
type Names = BTreeMap<Key, Languages>;

#[derive(Default, Debug)]
pub(super) struct Tree {
    kinds: BTreeMap<Key, Names>,
    bytes: usize,
    rows: usize,
}

struct Reader<'a> {
    raw: &'a [u8],
    seen: BTreeSet<usize>,
    remaining: usize,
    names: usize,
}

impl Reader<'_> {
    fn directory(&mut self, at: usize) -> Result<Vec<(Key, u32)>, u32> {
        if !self.seen.insert(at) {
            return Err(BAD);
        }
        let named = word(self.raw, at + 12)? as usize;
        let n = named + word(self.raw, at + 14)? as usize;
        self.remaining = self.remaining.checked_sub(n).ok_or(LARGE)?;
        if at + 16 + n * 8 > self.raw.len() {
            return Err(BAD);
        }
        let mut entries = Vec::with_capacity(n);

        for i in 0..n {
            let entry = at + 16 + i * 8;
            let id = dword(self.raw, entry)?;
            if (id & TAG != 0) != (i < named) {
                return Err(BAD);
            }
            let key = if id & TAG != 0 {
                let pos = (id & !TAG) as usize;
                let len = word(self.raw, pos)? as usize;
                self.names = self.names.checked_sub(2 * len).ok_or(LARGE)?;
                let bytes = self.raw.get(pos + 2..pos + 2 + 2 * len).ok_or(BAD)?;
                Key::Text(
                    bytes
                        .chunks_exact(2)
                        .map(|b| u16::from_le_bytes([b[0], b[1]]))
                        .collect(),
                )
            } else {
                Key::Id(u16::try_from(id).map_err(|_| BAD)?)
            };
            entries.push((key, dword(self.raw, entry + 4)?));
        }
        Ok(entries)
    }
}

fn subdirectory(value: u32) -> Result<usize, u32> {
    if value & TAG == 0 {
        return Err(BAD);
    }
    Ok((value & !TAG) as usize)
}

impl Tree {
    pub(super) fn parse(raw: &[u8], rva: u32) -> Result<Self, u32> {
        if raw.len() > LIMIT {
            return Err(LARGE);
        }
        let mut reader = Reader {
            raw,
            seen: BTreeSet::new(),
            remaining: MAX_ROWS * 3,
            names: LIMIT,
        };
        let mut tree = Tree::default();
        for (kind, sub) in reader.directory(0)? {
            if kind == Key::Text(vec![77, 85, 73]) {
                return Err(UNSUPPORTED);
            } // MUI policy
            let mut names = Names::new();
            for (name, sub) in reader.directory(subdirectory(sub)?)? {
                let mut languages = Languages::new();
                for (lang, offset) in reader.directory(subdirectory(sub)?)? {
                    let Key::Id(id) = lang else { return Err(BAD) };
                    if offset & TAG != 0 {
                        return Err(BAD);
                    }
                    let pos = offset as usize;
                    let data = dword(raw, pos)?;
                    let len = dword(raw, pos + 4)? as usize;
                    let start = if len == 0 {
                        0
                    } else {
                        data.checked_sub(rva).ok_or(BAD)? as usize
                    };

                    tree.rows += 1;
                    tree.bytes += len;
                    if tree.bytes > LIMIT || tree.rows > MAX_ROWS {
                        return Err(LARGE);
                    }
                    let data = Data {
                        bytes: raw.get(start..start + len).ok_or(BAD)?.to_vec(),
                        codepage: dword(raw, pos + 8)?,
                        reserved: dword(raw, pos + 12)?,
                    };
                    if languages.insert(id, data).is_some() {
                        return Err(BAD);
                    }
                }
                if names.insert(name, languages).is_some() {
                    return Err(BAD);
                }
            }
            if tree.kinds.insert(kind, names).is_some() {
                return Err(BAD);
            }
        }
        tree.bytes += LIMIT - reader.names;
        if tree.bytes > LIMIT {
            return Err(LARGE);
        }
        Ok(tree)
    }

    pub(super) fn same_entries(&self, other: &Tree) -> bool {
        self.kinds == other.kinds
    }
    pub(super) fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    pub(super) fn edit(
        &mut self,
        kind: Key,
        name: Key,
        id: u16,
        bytes: Option<Vec<u8>>,
    ) -> Result<(), u32> {
        if kind == Key::Text(vec![77, 85, 73]) {
            return Err(UNSUPPORTED);
        }
        let Some(bytes) = bytes else {
            let names = self.kinds.get_mut(&kind).ok_or(1813u32)?;
            let languages = names.get_mut(&name).ok_or(1814u32)?;
            let old = languages.remove(&id).ok_or(1815u32)?;
            self.bytes -= old.bytes.len();
            self.rows -= 1;
            if languages.is_empty() {
                names.remove(&name);
                self.bytes -= name.weight();
            }
            if names.is_empty() {
                self.kinds.remove(&kind);
                self.bytes -= kind.weight();
            }
            return Ok(());
        };
        let names = self.kinds.get(&kind);
        let languages = names.and_then(|v| v.get(&name));
        let previous = languages.and_then(|v| v.get(&id));
        let count = self.rows + usize::from(previous.is_none());
        let mut total = self.bytes - previous.map_or(0, |v| v.bytes.len()) + bytes.len();
        if names.is_none() {
            total += kind.weight();
        }
        if languages.is_none() {
            total += name.weight();
        }
        if total > LIMIT || count > MAX_ROWS {
            return Err(LARGE);
        }
        let value = Data {
            codepage: previous.map_or(0, |v| v.codepage),
            reserved: 0,
            bytes,
        };

        self.kinds
            .entry(kind)
            .or_default()
            .entry(name)
            .or_default()
            .insert(id, value);
        self.rows = count;
        self.bytes = total;
        Ok(())
    }

    pub(super) fn matching_keys(&self, kind: Key, name: Key, fold: fn(u16) -> u16) -> (Key, Key) {
        // Win32 lookups fold case. Preserve existing directory spelling.
        fn matching<T>(map: &BTreeMap<Key, T>, value: Key, fold: fn(u16) -> u16) -> Key {
            if let Key::Text(units) = &value {
                if let Some(k) = map.keys().find(|key| {
                    matches!(key,Key::Text(s)
                    if s.len()==units.len()&&s.iter().copied().map(fold).eq(units.iter().copied()))
                }) {
                    return k.clone();
                }
            }
            value
        }
        let kind = matching(&self.kinds, kind, fold);
        let name = match self.kinds.get(&kind) {
            Some(names) => matching(names, name, fold),
            None => name,
        };
        (kind, name)
    }

    pub(super) fn encode(&self, rva: u32) -> Result<Vec<u8>, u32> {
        let mut writer = Writer::default();
        let root = writer.directory(
            self.kinds.len(),
            self.kinds.keys().filter(|k| k.text()).count(),
        )?;
        for (i, (kind, names)) in self.kinds.iter().enumerate() {
            let entry = root + i * 8;
            writer.key(entry, kind);
            let nested =
                writer.directory(names.len(), names.keys().filter(|k| k.text()).count())?;
            put32(&mut writer.data, entry + 4, TAG | (nested - 16) as u32);
            for (j, (name, languages)) in names.iter().enumerate() {
                let key = nested + j * 8;
                writer.key(key, name);
                let level = writer.directory(languages.len(), 0)?;
                put32(&mut writer.data, key + 4, TAG | (level - 16) as u32);
                for (k, (&language, payload)) in languages.iter().enumerate() {
                    let leaf = level + k * 8;
                    put32(&mut writer.data, leaf, u32::from(language));
                    writer.leaves.push((leaf + 4, payload));
                }
            }
        }
        writer.finish(rva)
    }
}

#[derive(Default)]
struct Writer<'a> {
    data: Vec<u8>,
    strings: Vec<(usize, &'a [u16])>,
    leaves: Vec<(usize, &'a Data)>,
}

impl<'a> Writer<'a> {
    fn reserve(&mut self, len: usize) -> Result<usize, u32> {
        let pos = self.data.len();
        if pos + len > LIMIT {
            return Err(LARGE);
        }
        self.data.try_reserve(len).map_err(|_| LARGE)?;
        self.data.resize(pos + len, 0);
        Ok(pos)
    }
    fn directory(&mut self, total: usize, named: usize) -> Result<usize, u32> {
        if named > MAX_ROWS || total - named > MAX_ROWS {
            return Err(LARGE);
        }
        let offset = self.reserve(16 + 8 * total)?;
        put16(&mut self.data, offset + 12, named as u16);
        put16(&mut self.data, offset + 14, (total - named) as u16);
        Ok(offset + 16)
    }
    fn key(&mut self, entry: usize, key: &'a Key) {
        match key {
            Key::Id(id) => put32(&mut self.data, entry, u32::from(*id)),
            Key::Text(units) => self.strings.push((entry, units)),
        }
    }
    fn finish(mut self, rva: u32) -> Result<Vec<u8>, u32> {
        for (entry, name) in std::mem::take(&mut self.strings) {
            let pos = self.reserve(2 + 2 * name.len())?;
            put32(&mut self.data, entry, TAG | pos as u32);
            put16(
                &mut self.data,
                pos,
                u16::try_from(name.len()).map_err(|_| LARGE)?,
            );
            for (i, &unit) in name.iter().enumerate() {
                put16(&mut self.data, pos + 2 + i * 2, unit);
            }
        }
        self.reserve((4 - self.data.len() % 4) % 4)?;
        let headers = self.reserve(16 * self.leaves.len())?;
        for (i, (entry, value)) in std::mem::take(&mut self.leaves).into_iter().enumerate() {
            let leaf = headers + 16 * i;
            let payload = self.reserve((value.bytes.len() + 3) & !3)?;
            put32(&mut self.data, entry, leaf as u32);

            put32(
                &mut self.data,
                leaf,
                rva.checked_add(payload as u32).ok_or(BAD)?,
            );
            put32(&mut self.data, leaf + 4, value.bytes.len() as u32);
            put32(&mut self.data, leaf + 8, value.codepage);
            put32(&mut self.data, leaf + 12, value.reserved);
            self.data[payload..payload + value.bytes.len()].copy_from_slice(&value.bytes);
        }
        Ok(self.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_before_ids_non_ascii_multilingual_empty_and_delete() {
        let mut tree = Tree::default();
        let key = Key::Text("Ω".encode_utf16().collect());
        tree.edit(Key::Id(9), Key::Id(1), 7, Some(vec![4, 5, 6]))
            .unwrap();
        tree.edit(key.clone(), Key::Id(42), 9, Some(vec![0; 101]))
            .unwrap();
        tree.edit(key.clone(), Key::Id(42), 0, Some(vec![]))
            .unwrap();
        let bytes = tree.encode(0x2000).unwrap();
        assert_ne!(dword(&bytes, 16).unwrap() & TAG, 0);
        assert_eq!(dword(&bytes, 24), Ok(9));
        let mut round = Tree::parse(&bytes, 0x2000).unwrap();
        assert_eq!(round.kinds, tree.kinds);
        assert_eq!(round.edit(key.clone(), Key::Id(42), 5, None), Err(1815));
        round.edit(key.clone(), Key::Id(42), 9, None).unwrap();
        round.edit(key.clone(), Key::Id(42), 0, None).unwrap();
        assert!(!round.kinds.contains_key(&key));
        round.edit(Key::Id(9), Key::Id(1), 7, None).unwrap();
        assert!(round.is_empty());
        assert_eq!((round.rows, round.bytes), (0, 0));
    }

    #[test]
    fn matched_keys_preserve_original_case() {
        let mut tree = Tree::default();
        let text = |s: &str| Key::Text(s.encode_utf16().collect());
        tree.edit(text("Dialog"), text("A"), 0, Some(vec![1]))
            .unwrap();
        let pair = tree.matching_keys(text("DIALOG"), text("A"), |v| {
            if v < 128 {
                (v as u8).to_ascii_uppercase() as u16
            } else {
                v
            }
        });
        assert_eq!(pair, (text("Dialog"), text("A")));
    }

    #[test]
    fn rejects_cycles_and_truncated_tables() {
        let mut data = [0u8; 24];
        put16(&mut data, 14, 1);
        put32(&mut data, 20, TAG);
        assert_eq!(Tree::parse(&data, 0).unwrap_err(), BAD);
        assert_eq!(Tree::parse(&data[..23], 0).unwrap_err(), BAD);
    }
}
