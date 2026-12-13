//! MS-OXMSG §§2.1–2.4. Work only on the caller's IStorage. Strings have
//! no terminator on disk but their recorded sizes include one.
use super::*;
use crate::misc::combase::interface::method;
use crate::misc::coml2::STATSTG;
use std::collections::BTreeSet;

const PROPERTIES: &str = "__properties_version1.0";
const NAMED: &str = "__nameid_version1.0";
const STGM_READ_EXCLUSIVE: u32 = 0x10;
const STGM_CREATE_EXCLUSIVE: u32 = 0x1012;
const STGM_TRANSACTED: u32 = 0x10000;
const MISSING: HRESULT = 0x8003_0002u32 as i32;
const EXISTS: HRESULT = 0x8003_0050u32 as i32;
const BAD_VALUE: HRESULT = 0x8004_0301u32 as i32;

unsafe fn child(storage: LPVOID, name: &str, slot: usize, mode: u32) -> Result<ComPtr> {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut child = ptr::null_mut();
    let p = ptr::addr_of_mut!(child) as u64;
    let n = wide.as_ptr() as u64;
    let m = mode as u64;
    match slot {
        3 | 5 => v::call(storage, slot, &[n, m, 0, 0, p])?,
        4 => v::call(storage, slot, &[n, 0, m, 0, p])?,
        _ => return Err(E_INVALIDARG),
    };
    method(child, 2)?;
    ComPtr::from_raw(child).ok_or(E_POINTER)
}

unsafe fn read(storage: LPVOID, name: &str) -> Result<Vec<u8>> {
    let stream = child(storage, name, 4, STGM_READ_EXCLUSIVE)?;
    v::read_stream(stream.as_ptr())
}

unsafe fn write(storage: LPVOID, name: &str, bytes: &[u8]) -> Result<()> {
    let stream = child(storage, name, 3, STGM_CREATE_EXCLUSIVE)?;
    if !bytes.is_empty() {
        v::write_stream(stream.as_ptr(), bytes)?;
    }
    Ok(())
}

fn stream_name(tag: u32) -> String {
    format!("__substg1.0_{tag:08X}")
}

fn terminator(tag: u32) -> usize {
    match prop_type(tag) {
        PT_STRING8 => 1,
        PT_UNICODE => 2,
        _ => 0,
    }
}

fn inline_size(tag: u32) -> Result<Option<usize>> {
    if prop_id(tag) >= 0x8000 || matches!(prop_type(tag), PT_ERROR | PT_OBJECT) {
        return Err(MAPI_E_NO_SUPPORT);
    }
    Ok(v::fixed(prop_type(tag))?.filter(|n| *n <= 8))
}

fn dword(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn parse(raw: &[u8], mut value: impl FnMut(u32) -> Result<Vec<u8>>) -> Result<Properties> {
    if raw.len() < 32 || raw.len() % 16 != 0 || (raw.len() - 32) / 16 > 65535 {
        return Err(v::CORRUPT);
    }
    if raw[16..24] != [0; 8] {
        return Err(MAPI_E_NO_SUPPORT);
    }
    let mut props = Properties::new();
    let mut total = raw.len();
    for entry in raw[32..].chunks_exact(16) {
        let tag = dword(entry);
        let flags = dword(&entry[4..]) & 7;
        let bytes = if let Some(n) = inline_size(tag)? {
            entry[8..8 + n].to_vec()
        } else {
            let n = dword(&entry[8..]) as usize;
            let end = terminator(tag);
            total += n;
            if total > v::LIMIT {
                return Err(E_OUTOFMEMORY);
            }
            let mut bytes = value(tag)?;
            if end != 0 && bytes.is_empty() {
                return Err(BAD_VALUE);
            }
            if n != bytes.len() + end {
                return Err(v::CORRUPT);
            }
            bytes.resize(n, 0);
            bytes
        };
        let property = Property::new(tag, bytes)?;
        if props
            .insert(prop_id(tag), Item { flags, property })
            .is_some()
        {
            return Err(v::CORRUPT);
        }
    }
    Ok(props)
}

struct Image {
    properties: Vec<u8>,
    streams: BTreeMap<u32, Vec<u8>>,
}

fn serialize(props: &Properties) -> Result<Image> {
    let mut body = vec![0u8; 32 + 16 * props.len()];
    let mut total = body.len();
    let mut streams = BTreeMap::new();
    for (i, item) in props.values().enumerate() {
        let property = &item.property;
        let tag = property.tag;
        let record = &mut body[32 + 16 * i..][..16];
        record[..4].copy_from_slice(&tag.to_le_bytes());
        record[4..8].copy_from_slice(&item.flags.to_le_bytes());
        if let Some(n) = inline_size(tag)? {
            record[8..8 + n].copy_from_slice(&property.data);
        } else {
            let n = property.data.len();
            let end = terminator(tag);
            if n == end && end != 0 {
                return Err(BAD_VALUE);
            }
            total += n;
            if total > v::LIMIT {
                return Err(E_OUTOFMEMORY);
            }
            record[8..12].copy_from_slice(&(n as u32).to_le_bytes());
            streams.insert(tag, property.data[..n - end].to_vec());
        }
    }
    Ok(Image {
        properties: body,
        streams,
    })
}

pub(super) unsafe fn load(storage: LPVOID) -> Result<State> {
    let mut stat = STATSTG::default();
    v::call(storage, 17, &[ptr::addr_of_mut!(stat) as u64, 1])?;
    let writable = match stat.grf_mode & 3 {
        0 => false,
        2 if stat.grf_mode & STGM_TRANSACTED != 0 => true,
        _ => return Err(E_INVALIDARG),
    };
    let properties = match read(storage, PROPERTIES) {
        Ok(data) => parse(&data, |tag| read(storage, &stream_name(tag)))?,
        Err(MISSING) if writable => Properties::new(),
        Err(e) => return Err(e),
    };
    let streams = properties
        .values()
        .filter_map(|i| {
            let t = i.property.tag;
            inline_size(t).ok()?.is_none().then_some(t)
        })
        .collect();
    Ok(State {
        properties,
        streams,
        writable,
        saving: false,
    })
}

pub(super) unsafe fn save(
    storage: LPVOID,
    props: &Properties,
    previous: &BTreeSet<u32>,
    commit: bool,
) -> Result<BTreeSet<u32>> {
    let image = serialize(props)?;
    // Top-level MSG requires a mapping substorage even when all properties
    // have ordinary IDs. Preserve any existing mappings.
    match child(storage, NAMED, 5, 0x12) {
        Ok(mapping) => {
            for tag in [0x0002_0102, 0x0003_0102, 0x0004_0102] {
                write(mapping.as_ptr(), &stream_name(tag), &[])?;
            }
        }
        Err(EXISTS) => (),
        Err(e) => return Err(e),
    }
    for (&tag, bytes) in &image.streams {
        write(storage, &stream_name(tag), bytes)?;
    }
    for &tag in previous {
        if image.streams.contains_key(&tag) {
            continue;
        }
        let wide: Vec<u16> = stream_name(tag).encode_utf16().chain([0]).collect();
        match v::call(storage, 12, &[wide.as_ptr() as u64]) {
            Ok(_) | Err(MISSING) => (),
            Err(e) => return Err(e),
        }
    }
    write(storage, PROPERTIES, &image.properties)?;
    if commit {
        v::call(storage, 9, &[0])?;
    }
    Ok(image.streams.into_keys().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msg_streams_have_exact_sizes_and_persisted_attributes() {
        let mut props = Properties::new();
        for p in [
            Property::new(0x0037_001e, b"abc\0".to_vec()).unwrap(),
            Property::new(0x1000_001f, vec![0x2a, 0x26, 0, 0]).unwrap(),
            Property::new(0x0e07_0003, 0x1234u32.to_le_bytes().to_vec()).unwrap(),
            Property::new(0x1009_0102, vec![0, 1, 0, 2]).unwrap(),
        ] {
            props.insert(
                prop_id(p.tag),
                Item {
                    flags: 6,
                    property: p,
                },
            );
        }
        let mut image = serialize(&props).unwrap();
        assert_eq!(image.properties.len(), 32 + 16 * 4);
        assert_eq!(
            &image.properties[32..48],
            &[0x1e, 0, 0x37, 0, 6, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(image.streams[&0x0037_001e], b"abc");
        assert_eq!(image.streams[&0x1000_001f], [0x2a, 0x26]);
        assert_eq!(
            parse(&image.properties, |tag| Ok(image.streams[&tag].clone())).unwrap(),
            props
        );
        image.properties[40] = 5;
        assert_eq!(
            parse(&image.properties, |tag| Ok(image.streams[&tag].clone())),
            Err(v::CORRUPT)
        );
        image.properties[20] = 1;
        assert_eq!(
            parse(&image.properties, |_| unreachable!()),
            Err(MAPI_E_NO_SUPPORT)
        );
    }
}
