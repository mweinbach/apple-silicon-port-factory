//! Read data-only EXE records. See Microsoft Learn SdbQueryDataExTagID,
//! TAG, and the published AppHelp declarations for the HSDB variants.
use super::*;
use crate::kernel32::memory::{inaccessible, read_terminated_text};

const DB_CORRUPT: u32 = 1358;
const MAX_BYTES: usize = 64 * 1024 * 1024;
type Api<T> = Result<T, u32>;

fn writable<T>(p: *mut T) -> bool {
    inaccessible(p as usize, std::mem::size_of::<T>(), true).is_none()
}

struct Data<'a> {
    tag: u32,
    kind: u32,
    bytes: &'a [u8],
}

impl PdbData {
    pub(super) fn named_tag(&self, parent: u32, wanted: u16, name_tag: u16, name: &str) -> u32 {
        let expected = name.to_lowercase();
        let mut item = self.first_child(parent);
        while item != 0 {
            if self.tag_at(item) == wanted
                && self
                    .find_child(item, name_tag)
                    .and_then(|s| self.read_string(s))
                    .is_some_and(|text| text.to_lowercase() == expected)
            {
                return item;
            }
            item = self.next_child(parent, item);
        }
        TAGID_NULL
    }

    fn data_entry(&self, tag: u32) -> Api<Data<'_>> {
        let ty = self.find_child(tag, TAG_VALUETYPE).ok_or(DB_CORRUPT)?;
        let kind = self.read_dword(ty, u32::MAX);
        let bytes = match kind {
            0 | 3 | 4 | 7 | 11 => {
                let key = match kind {
                    4 => TAG_DATA_DWORD,
                    11 => TAG_DATA_QWORD,
                    _ => TAG_DATA_BITS,
                };
                let field = self.find_child(tag, key).ok_or(DB_CORRUPT)?;
                let (off, size, _) = self.record_bounds(field).ok_or(DB_CORRUPT)?;
                let data = self.bytes.get(off..off + size).ok_or(DB_CORRUPT)?;
                if kind == 7 && (size % 2 != 0 || !data.ends_with(&[0; 4])) {
                    return Err(DB_CORRUPT);
                }
                data
            }
            1 => {
                let field = self.find_child(tag, TAG_DATA_STRING).ok_or(DB_CORRUPT)?;
                self.string_bytes(field).ok_or(DB_CORRUPT)?
            }
            _ => return Err(DB_CORRUPT),
        };
        Ok(Data { tag, kind, bytes })
    }

    fn data(&self, exe: u32, names: Option<&str>) -> Api<(u32, u32, Vec<u8>)> {
        if self.tag_at(exe) != TAG_EXE || !self.contains_record(exe) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut tags = Vec::new();
        let mut lookup = HashMap::new();
        let mut total = 0;
        let mut item = self.first_child(exe);
        while item != 0 {
            if self.tag_at(item) == TAG_DATA {
                let name = self
                    .find_child(item, TAG_NAME)
                    .and_then(|id| self.read_string(id))
                    .ok_or(DB_CORRUPT)?;
                total += name.len() + 32;
                if total > MAX_BYTES {
                    return Err(ERROR_NOT_ENOUGH_MEMORY);
                }
                tags.push(item);
                lookup.entry(name.to_lowercase()).or_insert(item);
            }
            item = self.next_child(exe, item);
        }
        if tags.is_empty() {
            return Err(DB_CORRUPT);
        }
        if let Some(names) = names {
            tags.clear();
            for name in names.split('\\') {
                if name.is_empty() {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                tags.push(*lookup.get(&name.to_lowercase()).ok_or(ERROR_NOT_FOUND)?);
            }
        }
        let first = self.data_entry(tags[0])?;
        if tags.len() == 1 {
            if first.bytes.len() > MAX_BYTES {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            return Ok((first.tag, first.kind, first.bytes.to_vec()));
        }
        // The SDK admits multi-string data. A heterogeneous set has no
        // unambiguous single registry type or buffer representation.
        let mut bytes = Vec::new();
        for tag in tags {
            let data = self.data_entry(tag)?;
            let source = match data.kind {
                1 => data.bytes,
                7 => &data.bytes[..data.bytes.len() - 2],
                _ => return Err(ERROR_INVALID_PARAMETER),
            };
            if source.len() + bytes.len() + 2 > MAX_BYTES {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            bytes.extend_from_slice(source);
        }
        bytes.extend([0, 0]);
        Ok((first.tag, 7, bytes))
    }
}

pub unsafe extern "win64" fn SdbFindFirstNamedTag(
    handle: HANDLE,
    parent: u32,
    wanted: u32,
    key: u32,
    name: LPCWSTR,
) -> u32 {
    let (Ok(target), Ok(key), Ok(name)) = (
        u16::try_from(wanted),
        u16::try_from(key),
        read_terminated_text(name as usize, true, 32768),
    ) else {
        return TAGID_NULL;
    };
    apphelp_state()
        .lock()
        .unwrap()
        .pdbs
        .get(&(handle as usize))
        .map_or(TAGID_NULL, |db| db.named_tag(parent, target, key, &name))
}

unsafe fn query(
    handle: HANDLE,
    reference: bool,
    exe: u32,
    name: LPCWSTR,
    kind: *mut u32,
    out: *mut u8,
    size: *mut u32,
    tag: *mut u32,
) -> Api<()> {
    if (!kind.is_null() && !writable(kind))
        || (!size.is_null() && !writable(size))
        || (!tag.is_null() && !writable(tag))
        || (out.is_null() && size.is_null())
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = if name.is_null() {
        None
    } else {
        Some(
            read_terminated_text(name as usize, true, 32768)
                .map_err(|_| ERROR_INVALID_PARAMETER)?,
        )
    };
    let (id, ty, bytes) = {
        let state = apphelp_state().lock().unwrap();
        let key = if reference {
            if exe & 0xf0000000 != 0 {
                return Err(ERROR_NOT_FOUND);
            }
            state
                .hsdbs
                .get(&(handle as usize))
                .ok_or(ERROR_INVALID_PARAMETER)?
                .main_pdb
        } else {
            handle as usize
        };
        state
            .pdbs
            .get(&key)
            .ok_or(ERROR_INVALID_PARAMETER)?
            .data(exe, name.as_deref())?
    };
    let n = bytes.len();
    if size.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let available = size.read_unaligned() as usize;
    if out.is_null() || available < n {
        size.write_unaligned(n as u32);
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    if inaccessible(out as usize, n, true).is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n);
    size.write_unaligned(n as u32);
    if !kind.is_null() {
        kind.write_unaligned(ty);
    }
    if !tag.is_null() {
        tag.write_unaligned(id);
    }
    Ok(())
}

pub unsafe extern "win64" fn SdbQueryDataExTagID(
    handle: HANDLE,
    exe: u32,
    name: LPCWSTR,
    kind: *mut u32,
    out: *mut u8,
    size: *mut u32,
    tag: *mut u32,
) -> u32 {
    if tag.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    query(handle, false, exe, name, kind, out, size, tag)
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn SdbQueryDataEx(
    handle: HANDLE,
    exe: u32,
    name: LPCWSTR,
    kind: *mut u32,
    out: *mut u8,
    size: *mut u32,
    tag: *mut u32,
) -> u32 {
    query(handle, true, exe, name, kind, out, size, tag)
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn SdbQueryData(
    handle: HANDLE,
    exe: u32,
    name: LPCWSTR,
    kind: *mut u32,
    out: *mut u8,
    size: *mut u32,
) -> u32 {
    query(
        handle,
        true,
        exe,
        name,
        kind,
        out,
        size,
        std::ptr::null_mut(),
    )
    .err()
    .unwrap_or(0)
}
