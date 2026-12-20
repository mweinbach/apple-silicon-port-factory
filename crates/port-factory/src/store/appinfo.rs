//! Steam appcache v27–29. Skip unrequested records without loading the whole cache.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, Read, Seek, SeekFrom};

fn u32le(input: &mut impl Read) -> Option<u32> {
    let mut b = [0; 4];
    input.read_exact(&mut b).ok()?;
    Some(u32::from_le_bytes(b))
}
fn cstr<'a>(data: &mut &'a [u8]) -> Option<&'a str> {
    let n = data.iter().position(|&b| b == 0)?;
    let text = std::str::from_utf8(&data[..n]).ok()?;
    *data = &data[n + 1..];
    Some(text)
}
fn map(data: &mut &[u8], table: Option<&[&str]>, depth: u8) -> Option<Value> {
    if depth > 32 {
        return None;
    }
    let mut out = json!({});
    loop {
        let (&ty, rest) = data.split_first()?;
        *data = rest;
        if ty == 8 {
            return Some(out);
        }
        let key = if let Some(t) = table {
            *t.get(u32le(data)? as usize)?
        } else {
            cstr(data)?
        };
        out[key] = match ty {
            0 => map(data, table, depth + 1)?,
            1 => json!(cstr(data)?),
            2 => json!(u32le(data)?.to_string()),
            3 | 4 | 6 => {
                *data = data.get(4..)?;
                continue;
            }
            5 => {
                while !data.starts_with(&[0, 0]) {
                    *data = data.get(2..)?;
                }
                *data = data.get(2..)?;
                continue;
            }
            7 => {
                let (b, rest) = data.split_at_checked(8)?;
                *data = rest;
                json!(u64::from_le_bytes(b.try_into().ok()?).to_string())
            }
            _ => return None,
        };
    }
}
pub fn read_apps(
    root: &Path,
    ids: &BTreeSet<u32>,
    common_only: bool,
) -> Option<BTreeMap<u32, Value>> {
    if ids.is_empty() {
        return None;
    }
    let mut file = BufReader::new(fs::File::open(root.join("appcache/appinfo.vdf")).ok()?);
    let magic = u32le(&mut file)?;
    u32le(&mut file)?;
    let header = match magic {
        0x07564427 => 40,
        0x07564428 | 0x07564429 => 60,
        _ => return None,
    };
    let mut strings = Vec::new();
    let table = if magic == 0x07564429 {
        let mut b = [0; 8];
        file.read_exact(&mut b).ok()?;
        file.seek(SeekFrom::Start(u64::from_le_bytes(b))).ok()?;
        let n = u32le(&mut file)? as usize;
        file.by_ref()
            .take(32 << 20)
            .read_to_end(&mut strings)
            .ok()?;
        file.seek(SeekFrom::Start(16)).ok()?;
        let mut bytes = &strings[..];
        let mut table = Vec::new();
        for _ in 0..n {
            table.push(cstr(&mut bytes)?);
        }
        Some(table)
    } else {
        None
    };
    let mut result = BTreeMap::new();
    while let Some(id) = u32le(&mut file) {
        if id == 0 {
            break;
        }
        let size = u32le(&mut file)? as usize;
        if !ids.contains(&id) || size < header || size > 16 << 20 {
            file.seek_relative(size as i64).ok()?;
            continue;
        }
        file.seek_relative(header as i64).ok()?;
        let mut data = vec![0; size - header];
        file.read_exact(&mut data).ok()?;
        if let Some(mut v) = map(&mut &data[..], table.as_deref(), 0) {
            let app = &mut v["appinfo"];
            result.insert(
                id,
                if common_only {
                    app["common"].take()
                } else {
                    app.take()
                },
            );
        }
        if result.len() == ids.len() {
            break;
        }
    }
    Some(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn app_cache_names() {
        let temp = temp().unwrap();
        let dir = temp.path().join("appcache");
        fs::create_dir(&dir).unwrap();
        let payload = b"\x00appinfo\0\x00common\0\x01name\0Example\0\x08\x08\x08";
        let mut data = Vec::new();
        for n in [0x07564428u32, 1, 98765, 60 + payload.len() as u32] {
            data.extend(n.to_le_bytes());
        }
        data.extend([0; 60]);
        data.extend(payload);
        fs::write(dir.join("appinfo.vdf"), data).unwrap();
        assert_eq!(
            read_apps(temp.path(), &BTreeSet::from([98765]), true).unwrap()[&98765]["name"],
            "Example"
        );
    }
}
