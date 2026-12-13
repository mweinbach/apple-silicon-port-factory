//! Documented SDB index declarations and exact DWORD-key lookup.
//! Index bodies are packed 12-byte pairs of an eight-byte key and a
//! four-byte tag identifier ("Shim Database (SDB) Files", Geoff Chappell).
use super::*;

pub(super) struct Index {
    target: u16,
    field: u16,
    unique: bool,
    active: bool,
    entries: Vec<(u64, u32)>,
    keys: std::collections::HashSet<u64>,
}

pub(super) fn string_key(bytes: &[u8]) -> Api<u64> {
    let mut key = [0u8; 8];
    for (byte, word) in key.iter_mut().zip(bytes.chunks_exact(2)) {
        let unit = u16::from_le_bytes([word[0], word[1]]);
        if unit == 0 {
            break;
        }
        // The standard byte-packed form is unambiguous for ASCII names.
        // Don't conflate extended characters by truncating a UTF-16 word.
        if unit > 0x7f {
            return Err(ERROR_NOT_SUPPORTED);
        }
        *byte = (unit as u8).to_ascii_uppercase();
    }
    Ok(u64::from_le_bytes(key))
}

pub unsafe extern "win64" fn SdbMakeIndexKeyFromString(name: LPCWSTR) -> u64 {
    result(read_terminated_bytes::<2>(name as usize, 1 << 20).and_then(|s| string_key(&s)))
}

impl Writer {
    pub(super) fn record_key(&mut self, field: u16, key: Option<u64>) -> Api<()> {
        let Some(&(target, tag_id)) = self.lists.last() else {
            return Ok(());
        };
        let Some(index) = self
            .indexes
            .iter_mut()
            .find(|i| i.active && i.target == target && i.field == field)
        else {
            return Ok(());
        };
        let key = key.ok_or(ERROR_NOT_SUPPORTED)?;
        checked_size(index.entries.len() * 12, 12)?;
        if index.unique && !index.keys.insert(key) {
            return Err(ERROR_ALREADY_EXISTS);
        }
        index.entries.push((key, tag_id));
        Ok(())
    }

    pub(super) fn commit(&mut self) -> Api<()> {
        if !self.lists.is_empty() || self.indexes.iter().any(|i| i.active) {
            return Err(ERROR_INVALID_DATA);
        }
        let mut indexes = Vec::new();
        for index in &mut self.indexes {
            index.entries.sort_unstable();
            let mut content = Vec::new();
            append(&mut content, TAG_INDEX_TAG, &index.target.to_le_bytes())?;
            append(&mut content, TAG_INDEX_KEY, &index.field.to_le_bytes())?;
            append(
                &mut content,
                TAG_INDEX_FLAGS,
                &u32::from(index.unique).to_le_bytes(),
            )?;
            let mut data = Vec::new();
            data.try_reserve_exact(index.entries.len() * 12)
                .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
            for &(key, id) in &index.entries {
                data.extend_from_slice(&key.to_le_bytes());
                data.extend_from_slice(&id.to_le_bytes());
            }
            append(&mut content, TAG_INDEX_BITS, &data)?;
            append(&mut indexes, TAG_INDEX, &content)?;
        }
        if !indexes.is_empty() {
            checked_size(self.body.len() + self.strings.len(), indexes.len() + 12)?;
            append(&mut self.body, TAG_INDEXES, &indexes)?;
        }
        self.committed = true;
        Ok(())
    }
}

pub unsafe extern "win64" fn SdbDeclareIndex(
    handle: HANDLE,
    target: u16,
    field: u16,
    count: u32,
    unique: BOOL,
    id: *mut u32,
) -> BOOL {
    boolean(edit(handle, |writer| {
        if inaccessible(id as usize, 4, true).is_some()
            || target & TAG_TYPE_MASK != TAG_TYPE_LIST
            || !matches!(
                field & TAG_TYPE_MASK,
                TAG_TYPE_DWORD
                    | TAG_TYPE_WORD
                    | TAG_TYPE_QWORD
                    | TAG_TYPE_STRINGREF
                    | TAG_TYPE_NULL
            )
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if writer.body.len() != SDB_HEADER_SIZE
            || writer
                .indexes
                .iter()
                .any(|i| i.target == target && i.field == field)
        {
            return Err(ERROR_ALREADY_EXISTS);
        }
        let n = count as usize;
        let prior: usize = writer.indexes.iter().map(|i| i.entries.capacity()).sum();
        checked_size(prior * 16, n * 16)?;
        if writer.indexes.len() >= 4096 {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(n)
            .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        let index = writer.indexes.len() as u32;
        writer.indexes.push(Index {
            target,
            field,
            unique: unique != FALSE,
            active: false,
            entries,
            keys: Default::default(),
        });
        id.write_unaligned(index);
        Ok(())
    }))
}

fn switch(handle: HANDLE, id: u32, active: bool) -> BOOL {
    boolean(edit(handle, |writer| {
        let index = writer
            .indexes
            .get_mut(id as usize)
            .ok_or(ERROR_INVALID_PARAMETER)?;
        if index.active == active {
            return Err(ERROR_INVALID_PARAMETER);
        }
        index.active = active;
        Ok(())
    }))
}
pub extern "win64" fn SdbStartIndexing(handle: HANDLE, id: u32) -> BOOL {
    switch(handle, id, true)
}
pub extern "win64" fn SdbStopIndexing(handle: HANDLE, id: u32) -> BOOL {
    switch(handle, id, false)
}
pub extern "win64" fn SdbCommitIndexes(handle: HANDLE) -> BOOL {
    boolean(edit(handle, Writer::commit))
}

struct Found<'a> {
    index: u32,
    flags: u32,
    data: &'a [u8],
}

impl PdbData {
    fn word_at(&self, parent: u32, tag: u16) -> Option<u16> {
        let id = self.find_child(parent, tag)?;
        let (offset, _, _) = self.record_bounds(id)?;
        le_u16(&self.bytes, offset)
    }

    fn index(&self, target: u16, key: u16) -> Option<Found<'_>> {
        let group = self.find_child(0, TAG_INDEXES)?;
        let mut current = self.first_child(group);
        while current != 0 {
            if self.tag_at(current) == TAG_INDEX
                && self.word_at(current, TAG_INDEX_TAG) == Some(target)
                && self.word_at(current, TAG_INDEX_KEY) == Some(key)
            {
                let bits = self.find_child(current, TAG_INDEX_BITS)?;
                let flags = self
                    .find_child(current, TAG_INDEX_FLAGS)
                    .map_or(0, |f| self.read_dword(f, 0));
                let (offset, len, _) = self.record_bounds(bits)?;
                if len % 12 != 0 || flags & !1 != 0 {
                    return None;
                }
                return Some(Found {
                    index: current,
                    flags,
                    data: self.bytes.get(offset..offset + len)?,
                });
            }
            current = self.next_child(group, current);
        }
        None
    }
}

pub unsafe extern "win64" fn SdbGetIndex(
    handle: HANDLE,
    target: u16,
    key: u16,
    flags: *mut u32,
) -> u32 {
    let state = apphelp_state().lock().unwrap();
    let Some(index) = state
        .pdbs
        .get(&(handle as usize))
        .and_then(|db| db.index(target, key))
    else {
        return TAGID_NULL;
    };
    if !flags.is_null() {
        if inaccessible(flags as usize, 4, true).is_some() {
            return TAGID_NULL;
        }
        flags.write_unaligned(index.flags);
    }
    index.index
}

pub unsafe extern "win64" fn SdbFindFirstDWORDIndexedTag(
    handle: HANDLE,
    target: u16,
    key: u16,
    value: u32,
    info: *mut u8,
) -> u32 {
    if key & TAG_TYPE_MASK != TAG_TYPE_DWORD || inaccessible(info as usize, 40, true).is_some() {
        return TAGID_NULL;
    }
    let state = apphelp_state().lock().unwrap();
    let Some(db) = state.pdbs.get(&(handle as usize)) else {
        return TAGID_NULL;
    };
    let Some(index) = db.index(target, key) else {
        return TAGID_NULL;
    };
    for (number, bytes) in index.data.chunks_exact(12).enumerate() {
        let hash = le_u64(bytes, 0).unwrap();
        if hash != u64::from(value) {
            continue;
        }
        let id = le_u32(bytes, 8).unwrap();
        // Verify the actual indexed field. A malformed or stale index must
        // not return an unrelated record simply because its key matches.
        if db.tag_at(id) != target
            || !db.contains_record(id)
            || !db
                .find_child(id, key)
                .is_some_and(|field| db.read_dword(field, !value) == value)
        {
            continue;
        }
        let mut output = [0u8; 40];
        output[0..4].copy_from_slice(&index.index.to_le_bytes());
        output[4..8].copy_from_slice(&id.to_le_bytes());
        if index.flags & 1 != 0 {
            output[8..12].copy_from_slice(&id.to_le_bytes());
        }
        output[12..14].copy_from_slice(&key.to_le_bytes());
        output[16..20].copy_from_slice(&(number as u32 + 1).to_le_bytes());
        output[20..24].copy_from_slice(&index.flags.to_le_bytes());
        output[24..32].copy_from_slice(&hash.to_le_bytes());
        output[32..36].copy_from_slice(&value.to_le_bytes());
        std::ptr::copy_nonoverlapping(output.as_ptr(), info, 40);
        return id;
    }
    TAGID_NULL
}
