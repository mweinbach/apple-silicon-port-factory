//! Data-only SDB writer for new files under the guest temporary directory.
//! No database registration, compatibility policy or module loading. The
//! staged bytes become visible only after a successful close.
//! Microsoft Learn devnotes SdbCreateDatabase, SdbWrite*Tag, SdbDeclareIndex,
//! TAG, INDEXID and FIND_INFO. On-disk string-table offsets follow the
//! format described by Geoff Chappell, "Shim Database (SDB) Files".
use super::*;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes, read_terminated_text};
use crate::misc::setupapi::staged::Pending;

mod index;
use index::Index;
pub use index::*;

type Api<T> = Result<T, u32>;
const LIMIT: usize = 64 * 1024 * 1024;
const MAX_LIST_DEPTH: usize = 64;

fn writers() -> &'static Mutex<HashMap<usize, Writer>> {
    static WRITERS: OnceLock<Mutex<HashMap<usize, Writer>>> = OnceLock::new();
    WRITERS.get_or_init(Default::default)
}

struct Writer {
    destination: String,
    pending: Pending,
    body: Vec<u8>,
    lists: Vec<(u16, u32)>,
    strings: Vec<u8>,
    refs: HashMap<Vec<u8>, u32>,
    indexes: Vec<Index>,
    committed: bool,
}

fn checked_size(current: usize, additional: usize) -> Api<()> {
    if additional > LIMIT.saturating_sub(current) {
        Err(ERROR_NOT_ENOUGH_MEMORY)
    } else {
        Ok(())
    }
}

fn append(bytes: &mut Vec<u8>, tag: u16, data: &[u8]) -> Api<u32> {
    let size = match tag & TAG_TYPE_MASK {
        TAG_TYPE_NULL => 0,
        TAG_TYPE_BYTE => 1,
        TAG_TYPE_WORD => 2,
        TAG_TYPE_DWORD | TAG_TYPE_STRINGREF => 4,
        TAG_TYPE_QWORD => 8,
        TAG_TYPE_BINARY | TAG_TYPE_LIST | TAG_TYPE_STRING => data.len(),
        _ => return Err(ERROR_INVALID_DATA),
    };
    if size != data.len() {
        return Err(ERROR_INVALID_DATA);
    }
    let n = size
        + if tag & TAG_TYPE_MASK >= TAG_TYPE_LIST {
            6
        } else {
            2
        };
    checked_size(bytes.len(), n)?;
    bytes.try_reserve(n).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    let id = bytes.len() as u32;
    bytes.extend_from_slice(&tag.to_le_bytes());
    if tag & TAG_TYPE_MASK >= TAG_TYPE_LIST {
        bytes.extend_from_slice(&(size as u32).to_le_bytes());
    }
    bytes.extend_from_slice(data);
    Ok(id)
}

fn scratch_path(name: LPCWSTR, path_type: u32) -> Api<String> {
    if path_type > 1 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let raw =
        read_terminated_text(name as usize, true, 32768).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let path = if path_type == 1 {
        raw.strip_prefix(r"\??\").unwrap_or(&raw)
    } else {
        raw.as_str()
    };
    if path.is_empty() || path.starts_with(['\\', '/']) || path.contains('%') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let full = crate::path::absolute(path);
    let base = crate::kernel32::file::temp_dir();
    if !full
        .get(..base.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&base))
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    let host = crate::path::to_host(&full).ok_or(ERROR_PATH_NOT_FOUND)?;
    let root = crate::path::to_host(&base).ok_or(ERROR_PATH_NOT_FOUND)?;
    if !host.starts_with(&root) || host == root {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(full)
}

pub(super) fn create(name: LPCWSTR, path_type: u32) -> Api<HANDLE> {
    let path = scratch_path(name, path_type)?;
    let host = crate::path::to_host(&path).ok_or(ERROR_PATH_NOT_FOUND)?;
    if host.try_exists().map_err(|_| ERROR_ACCESS_DENIED)? {
        return Err(ERROR_FILE_EXISTS);
    }
    let pending = Pending::new(&path, "sdb.tmp")?;
    let mut writers = writers().lock().unwrap();
    if writers
        .values()
        .any(|w| w.destination.eq_ignore_ascii_case(&path))
    {
        return Err(ERROR_SHARING_VIOLATION);
    }
    let h = alloc_handle();
    writers.insert(
        h,
        Writer {
            destination: path,
            pending,
            body: PdbData::empty().bytes,
            lists: Vec::new(),
            strings: Vec::new(),
            refs: HashMap::new(),
            indexes: Vec::new(),
            committed: false,
        },
    );
    Ok(h as HANDLE)
}

pub(super) fn discard(handle: HANDLE) {
    let writer = writers().lock().unwrap().remove(&(handle as usize));
    drop(writer);
}

pub(super) fn finish(handle: HANDLE) -> Api<()> {
    let mut writer = writers()
        .lock()
        .unwrap()
        .remove(&(handle as usize))
        .ok_or(ERROR_INVALID_HANDLE)?;
    if !writer.lists.is_empty() {
        return Err(ERROR_INVALID_DATA);
    }
    if !writer.indexes.is_empty() && !writer.committed {
        writer.commit()?;
    }
    if !writer.strings.is_empty() {
        append(&mut writer.body, TAG_STRINGTABLE, &writer.strings)?;
    }
    writer.pending.write(&writer.body)?;
    writer.pending.publish(false)
}

fn edit<T>(handle: HANDLE, operation: impl FnOnce(&mut Writer) -> Api<T>) -> Api<T> {
    let mut guard = writers().lock().unwrap();
    let writer = guard
        .get_mut(&(handle as usize))
        .ok_or(ERROR_INVALID_HANDLE)?;
    if writer.committed {
        return Err(ERROR_ACCESS_DENIED);
    }
    operation(writer)
}

fn result<T: Default>(r: Api<T>) -> T {
    r.unwrap_or_else(|e| {
        set_last_error(e);
        T::default()
    })
}
fn boolean(r: Api<()>) -> BOOL {
    result(r.map(|_| TRUE))
}

impl Writer {
    fn scalar(&mut self, tag: u16, value: &[u8], key: Option<u64>) -> Api<()> {
        checked_size(self.body.len() + self.strings.len(), value.len() + 6)?;
        let saved = self.body.len();
        append(&mut self.body, tag, value)?;
        if let Err(code) = self.record_key(tag, key) {
            self.body.truncate(saved);
            return Err(code);
        }
        Ok(())
    }
    fn string(&mut self, tag: u16, value: Vec<u8>) -> Api<()> {
        let key = index::string_key(&value).ok();
        if let Some(reference) = self.refs.get(&value).copied() {
            return self.scalar(tag, &reference.to_le_bytes(), key);
        }
        checked_size(self.body.len() + self.strings.len(), value.len() + 18)?;
        let saved = self.strings.len();
        let reference = append(&mut self.strings, TAG_STRINGTABLE_ITEM, &value)? + 6;
        if let Err(e) = self.scalar(tag, &reference.to_le_bytes(), key) {
            self.strings.truncate(saved);
            return Err(e);
        }
        self.refs.insert(value, reference);
        Ok(())
    }
}

fn write(handle: HANDLE, tag: u16, kind: u16, data: &[u8], key: u64) -> BOOL {
    boolean(edit(handle, |writer| {
        if tag & TAG_TYPE_MASK != kind {
            return Err(ERROR_INVALID_PARAMETER);
        }
        writer.scalar(tag, data, Some(key))
    }))
}

pub extern "win64" fn SdbWriteNULLTag(handle: HANDLE, tag: u16) -> BOOL {
    write(handle, tag, TAG_TYPE_NULL, &[], 0)
}

pub extern "win64" fn SdbWriteBYTETag(handle: HANDLE, tag: u16, value: u8) -> BOOL {
    write(handle, tag, TAG_TYPE_BYTE, &[value], u64::from(value))
}

pub extern "win64" fn SdbWriteWORDTag(handle: HANDLE, tag: u16, value: u16) -> BOOL {
    write(
        handle,
        tag,
        TAG_TYPE_WORD,
        &value.to_le_bytes(),
        u64::from(value),
    )
}

pub extern "win64" fn SdbWriteDWORDTag(handle: HANDLE, tag: u16, value: u32) -> BOOL {
    write(
        handle,
        tag,
        TAG_TYPE_DWORD,
        &value.to_le_bytes(),
        u64::from(value),
    )
}

pub extern "win64" fn SdbWriteQWORDTag(handle: HANDLE, tag: u16, value: u64) -> BOOL {
    write(handle, tag, TAG_TYPE_QWORD, &value.to_le_bytes(), value)
}

pub unsafe extern "win64" fn SdbWriteBinaryTag(
    handle: HANDLE,
    tag: u16,
    data: *const u8,
    length: u32,
) -> BOOL {
    boolean(edit(handle, |writer| {
        if tag & TAG_TYPE_MASK != TAG_TYPE_BINARY {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let n = length as usize;
        checked_size(writer.body.len(), n)?;
        if data.is_null() || inaccessible(data as usize, n, false).is_some() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        writer.scalar(tag, std::slice::from_raw_parts(data, n), None)
    }))
}

pub unsafe extern "win64" fn SdbWriteBinaryTagFromFile(
    handle: HANDLE,
    tag: u16,
    name: LPCWSTR,
) -> BOOL {
    boolean((|| {
        if tag & TAG_TYPE_MASK != TAG_TYPE_BINARY {
            return Err(ERROR_INVALID_PARAMETER);
        }
        // Reading a file can block. No writer lock is held while doing I/O.
        edit(handle, |_| Ok(()))?;
        let path = scratch_path(name, 0)?;
        let bytes = super::guest_bytes(&path, LIMIT)?;
        edit(handle, |writer| writer.scalar(tag, &bytes, None))
    })())
}

pub unsafe extern "win64" fn SdbWriteStringTag(handle: HANDLE, tag: u16, name: LPCWSTR) -> BOOL {
    boolean(edit(handle, |writer| {
        if tag & TAG_TYPE_MASK != TAG_TYPE_STRINGREF {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut bytes = read_terminated_bytes::<2>(name as usize, 1 << 20)?;
        bytes.extend([0, 0]);
        writer.string(tag, bytes)
    }))
}

// Writes a TAG_TYPE_STRING record inline without interning into TAG_STRINGTABLE.
pub unsafe extern "win64" fn SdbWriteStringTagDirect(
    handle: HANDLE,
    tag: u16,
    data: LPCWSTR,
) -> BOOL {
    boolean(edit(handle, |writer| {
        if tag & TAG_TYPE_MASK != TAG_TYPE_STRING || tag == TAG_STRINGTABLE_ITEM {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut bytes = read_terminated_bytes::<2>(data as usize, 1 << 20)?;
        bytes.extend([0, 0]);
        let key = index::string_key(&bytes).ok();
        writer.scalar(tag, &bytes, key)
    }))
}

// A reference here is an offset within this writer's own string table.
// Only previously interned values can be referenced.
pub extern "win64" fn SdbWriteStringRefTag(handle: HANDLE, tag: u16, reference: u32) -> BOOL {
    boolean(edit(handle, |writer| {
        if tag & TAG_TYPE_MASK != TAG_TYPE_STRINGREF {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let (data, _) = writer
            .refs
            .iter()
            .find(|(_, id)| **id == reference)
            .ok_or(ERROR_INVALID_DATA)?;
        let key = index::string_key(data).ok();
        writer.scalar(tag, &reference.to_le_bytes(), key)
    }))
}

pub extern "win64" fn SdbBeginWriteListTag(handle: HANDLE, tag: u16) -> u32 {
    result(edit(handle, |writer| {
        if tag & TAG_TYPE_MASK != TAG_TYPE_LIST
            || matches!(tag, TAG_STRINGTABLE | TAG_INDEXES | TAG_INDEX)
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if writer.lists.len() >= MAX_LIST_DEPTH {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let id = append(&mut writer.body, tag, &[])?;
        writer.lists.push((tag, id));
        Ok(id)
    }))
}

pub extern "win64" fn SdbEndWriteListTag(handle: HANDLE, id: u32) -> BOOL {
    boolean(edit(handle, |writer| {
        if !writer.lists.last().is_some_and(|entry| entry.1 == id) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let at = id as usize + 2;
        let size = (writer.body.len() - (at + 4)) as u32;
        writer.body[at..at + 4].copy_from_slice(&size.to_le_bytes());
        writer.lists.pop();
        Ok(())
    }))
}

#[cfg(test)]
mod tests;
