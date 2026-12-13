//! IMimeHeaderTable over the same ordered header rows as IMimePropertySet.
//! IDL and vtable layout adapted from Wine 12.0-rc2 include/mimeole.idl,
//! Copyright 2007 Robert Shearman for CodeWeavers, LGPL-2.1-or-later.
//! Microsoft Learn's IMimeHeaderTable, HEADERROWINFO and IMimeEnumHeaderRows
//! specify row order, offsets, duplicate headers, flags and enumeration.

use super::*;
use crate::kernel32::memory::inaccessible;
use crate::types::E_FAIL;
use std::mem::size_of;
use std::sync::MutexGuard;

pub(super) mod batch;
mod enumeration;
pub(super) mod metadata;
pub(super) mod stream;

pub(super) use enumeration::{free_properties, free_rows, properties as enumerate_properties};

pub(super) const IID_IMimeHeaderTable: Guid = guid("fd853cd1-7f86-11d0-8252-00c04fd85ab4");
const IID_IPersistStream: Guid = guid("00000109-0000-0000-c000-000000000046");
const HTF_NAMEINDATA: DWORD = 1;
const HTF_ENUMHANDLESONLY: DWORD = 2;
const MIME_E_INVALID_ITEM_FLAGS: HRESULT = 0x800cce07u32 as HRESULT;

fn next_handle() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
enum Value {
    // Keep original octets when editing a raw header table. A high-level
    // property lookup applies MIME charset conversion only when requested.
    Wire(Vec<u8>),
    Text(String),
}

#[derive(Clone)]
struct Row {
    handle: usize,
    number: DWORD,
    name: String,
    space: bool,
    value: Value,
    attrs: metadata::Attributes,
}

impl Row {
    fn matches(&self, filter: Option<&str>) -> bool {
        filter.is_none_or(|name| self.name.eq_ignore_ascii_case(name))
    }

    fn plain(&self) -> Result<String, HRESULT> {
        match &self.value {
            Value::Wire(bytes) => headers::decode_property(bytes),
            Value::Text(text) => Ok(text.clone()),
        }
    }

    fn wire(&self, charset: usize, include_name: bool) -> Result<Vec<u8>, HRESULT> {
        let mut bytes = Vec::new();
        if include_name {
            bytes.extend_from_slice(self.name.as_bytes());
            bytes.push(b':');
            if self.space {
                bytes.push(b' ');
            }
        }
        match &self.value {
            Value::Wire(raw) => bytes.extend_from_slice(raw),
            Value::Text(text) => bytes.extend_from_slice(
                headers::encode_property_as(
                    text,
                    self.attrs.charset.unwrap_or(charset) as HCHARSET,
                    self.attrs.encoding,
                )?
                .as_bytes(),
            ),
        }
        Ok(bytes)
    }
}

#[derive(Default)]
pub(super) struct Rows {
    items: Vec<Row>,
    pub(super) revision: u64,
    pub(super) base: u64,
}

impl Rows {
    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    pub(super) fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub(super) fn detached(&self) -> Self {
        let mut items = self.items.clone();
        for row in &mut items {
            row.handle = next_handle();
        }
        Self {
            items,
            revision: 0,
            base: self.base,
        }
    }

    pub(super) fn clear(&mut self) {
        self.items.clear();
        self.base = 0;
        self.changed();
    }

    pub(super) fn remove(&mut self, name: &str) -> bool {
        let len = self.items.len();
        self.items.retain(|row| !row.matches(Some(name)));
        let removed = len != self.items.len();
        if removed {
            self.changed();
        }
        removed
    }

    fn push(&mut self, name: String, value: Value, space: bool) -> usize {
        let handle = next_handle();
        let number = self
            .items
            .last()
            .map_or(1, |last| last.number.saturating_add(1));
        self.items.push(Row {
            name,
            handle,
            number,
            space,
            value,
            attrs: metadata::Attributes::default(),
        });
        self.changed();
        handle
    }

    pub(super) fn put(&mut self, name: String, value: String, append: bool) {
        self.put_typed(name, value, append, VT_LPSTR, 0);
    }

    pub(super) fn put_typed(
        &mut self,
        name: String,
        value: String,
        append: bool,
        kind: u16,
        number: DWORD,
    ) {
        if !append {
            if let Some(first) = self.items.iter().position(|r| r.matches(Some(&name))) {
                let handle = self.items[first].handle;
                self.items[first].value = Value::Text(value);
                self.items[first].attrs.kind = kind;
                self.items
                    .retain(|row| row.handle == handle || !row.matches(Some(&name)));
                self.changed();
                return;
            }
        }
        self.push(name, Value::Text(value), true);
        let row = self.items.last_mut().unwrap();
        row.attrs.kind = kind;
        if number != 0 {
            row.number = number;
            self.items.sort_by_key(|row| row.number);
        }
    }

    pub(super) fn first(&self, key: &str) -> Result<Option<String>, HRESULT> {
        self.items
            .iter()
            .find(|r| r.matches(Some(key)))
            .map(Row::plain)
            .transpose()
    }

    pub(super) fn property(&self, key: &str, vector: bool) -> Result<properties::Header, HRESULT> {
        let mut rows = self.items.iter().filter(|r| r.matches(Some(key)));
        let row = rows.next().ok_or(MIME_E_NOT_FOUND)?;
        let mut header = properties::Header::new(
            row.name.clone(),
            row.plain()?,
            row.attrs.charset,
            row.attrs.encoding,
        );
        if vector {
            for row in rows {
                header
                    .values
                    .push((row.plain()?, row.attrs.charset, row.attrs.encoding));
            }
        }
        Ok(header)
    }

    fn index(&self, handle: HANDLE) -> Option<usize> {
        self.items.iter().position(|r| r.handle == handle as usize)
    }
}

struct Table {
    body: *mut ComObj<MimeBodyInner>,
}

impl Drop for Table {
    fn drop(&mut self) {
        unsafe {
            ComObj::release(self.body);
        }
    }
}

impl Table {
    fn state(&self) -> MutexGuard<'_, MimeBodyState> {
        unsafe {
            (*self.body)
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        }
    }
}

type Object = *mut ComObj<Table>;

pub(super) fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), true).is_none()
}

fn filter(name: LPCSTR) -> Result<Option<String>, HRESULT> {
    if name.is_null() {
        return Ok(None);
    }
    let data = headers::read_raw(name)?;
    valid_name(&data).map(Some)
}

fn valid_name(data: &[u8]) -> Result<String, HRESULT> {
    if data.is_empty() || !data.iter().all(|b| b.is_ascii_graphic() && *b != b':') {
        return Err(MIME_E_INVALID_HEADER_NAME);
    }
    String::from_utf8(data.to_vec()).map_err(|_| MIME_E_INVALID_HEADER_NAME)
}

fn split_row(data: &[u8]) -> Result<(String, bool, &[u8]), HRESULT> {
    let colon = data
        .iter()
        .position(|&b| b == b':')
        .ok_or(MIME_E_INVALID_HEADER_NAME)?;
    let name = valid_name(&data[..colon])?;
    let rest = &data[colon + 1..];
    let space = rest.first() == Some(&b' ');
    Ok((name, space, &rest[usize::from(space)..]))
}

// A row cannot smuggle a second field into the serialized message. A
// folded continuation must begin with SP or HTAB.
fn checked_value(data: &[u8]) -> Result<(), HRESULT> {
    let mut bytes = data.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\r' if bytes.next() == Some(b'\n') && matches!(bytes.peek(), Some(b' ' | b'\t')) => {}
            b'\r' | b'\n' | 0 => return Err(E_INVALIDARG),
            _ => {}
        }
    }
    Ok(())
}

struct Input {
    name: Option<String>,
    space: bool,
    data: Vec<u8>,
}

unsafe fn capture(flags: DWORD, input: LPCSTR, count: ULONG) -> Result<Input, HRESULT> {
    if flags & !HTF_NAMEINDATA != 0 {
        return Err(MIME_E_INVALID_ITEM_FLAGS);
    }
    let bytes = if count == 0 {
        &[][..]
    } else {
        if input.is_null() || inaccessible(input as usize, count as usize, false).is_some() {
            return Err(E_INVALIDARG);
        }
        std::slice::from_raw_parts(input, count as usize)
    };
    let (name, space, data) = if flags & HTF_NAMEINDATA != 0 {
        let (name, space, data) = split_row(bytes)?;
        (Some(name), space, data)
    } else {
        (None, true, bytes)
    };
    checked_value(data)?;
    let mut copy = Vec::new();
    copy.try_reserve_exact(data.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    copy.extend_from_slice(data);
    Ok(Input {
        name,
        space,
        data: copy,
    })
}

unsafe extern "win64" fn query(this: Object, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[IID_IPersist, IID_IPersistStream, IID_IMimeHeaderTable],
    )
}

unsafe extern "win64" fn class_id(_this: Object, out: *mut Guid) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    // The runtime exposes a factory, but has no registered activatable
    // CLSID for the table. Its interface ID is not a class identifier.
    log::warn!("inetcomm IMimeHeaderTable::GetClassID has no registered class");
    E_NOTIMPL
}

unsafe extern "win64" fn dirty(this: Object) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    body_is_dirty((*this).inner.body)
}

#[repr(C)]
struct FindHeader {
    name: LPCSTR,
    cursor: DWORD,
}

unsafe fn find(this: Object, find: *mut FindHeader, out: *mut HANDLE, first: bool) -> HRESULT {
    if this.is_null() || !writable(find) || !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    let name = match filter(ptr::addr_of!((*find).name).read_unaligned()) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let cursor = ptr::addr_of_mut!((*find).cursor);
    let start = if first {
        0
    } else {
        cursor.read_unaligned() as usize
    };
    let state = (*this).inner.state();
    for (i, row) in state.props.items.iter().enumerate().skip(start) {
        if row.matches(name.as_deref()) {
            cursor.write_unaligned((i + 1) as DWORD);
            out.write_unaligned(row.handle as HANDLE);
            return S_OK;
        }
    }
    cursor.write_unaligned(state.props.items.len() as DWORD);
    MIME_E_NOT_FOUND
}

unsafe extern "win64" fn find_first(
    this: Object,
    key: *mut FindHeader,
    out: *mut HANDLE,
) -> HRESULT {
    find(this, key, out, true)
}

unsafe extern "win64" fn find_next(
    this: Object,
    key: *mut FindHeader,
    out: *mut HANDLE,
) -> HRESULT {
    find(this, key, out, false)
}

unsafe extern "win64" fn count(this: Object, name: LPCSTR, out: *mut ULONG) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    let filter = match filter(name) {
        Ok(filter) => filter,
        Err(hr) => return hr,
    };
    let state = (*this).inner.state();
    let size = state
        .props
        .items
        .iter()
        .filter(|r| r.matches(filter.as_deref()))
        .count();
    out.write_unaligned(size as ULONG);
    S_OK
}

unsafe extern "win64" fn append(
    this: Object,
    name: LPCSTR,
    flags: DWORD,
    data: LPCSTR,
    len: ULONG,
    row: *mut HANDLE,
) -> HRESULT {
    if this.is_null() || (!row.is_null() && !writable(row)) {
        return E_INVALIDARG;
    }
    let input = match capture(flags, data, len) {
        Ok(input) => input,
        Err(hr) => return hr,
    };
    let name = match input.name {
        Some(name) => name,
        None => match filter(name) {
            Ok(Some(name)) => name,
            Ok(None) => return E_INVALIDARG,
            Err(hr) => return hr,
        },
    };
    let mut state = (*this).inner.state();
    if let Err(hr) = state.membership.check_write() {
        return hr;
    }
    let handle = state.props.push(name, Value::Wire(input.data), input.space);
    state.dirty = true;
    if !row.is_null() {
        row.write_unaligned(handle as HANDLE);
    }
    S_OK
}

unsafe extern "win64" fn delete(this: Object, handle: HANDLE) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut state = (*this).inner.state();
    if let Err(hr) = state.membership.check_write() {
        return hr;
    }
    let Some(i) = state.props.index(handle) else {
        return MIME_E_INVALID_HANDLE;
    };
    state.props.items.remove(i);
    state.props.changed();
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn get(
    this: Object,
    handle: HANDLE,
    flags: DWORD,
    out: *mut LPSTR,
    len: *mut ULONG,
) -> HRESULT {
    if this.is_null() || !writable(out) || (!len.is_null() && !writable(len)) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    if flags & !HTF_NAMEINDATA != 0 {
        return MIME_E_INVALID_ITEM_FLAGS;
    }
    let bytes = {
        let state = (*this).inner.state();
        let Some(i) = state.props.index(handle) else {
            return MIME_E_INVALID_HANDLE;
        };
        match state.props.items[i].wire(state.charset, flags & HTF_NAMEINDATA != 0) {
            Ok(bytes) => bytes,
            Err(hr) => return hr,
        }
    };
    let Ok(count) = ULONG::try_from(bytes.len()) else {
        return E_OUTOFMEMORY;
    };
    let owned = match headers::owned_bytes(&bytes) {
        Ok(owned) => owned,
        Err(hr) => return hr,
    };
    if !len.is_null() {
        len.write_unaligned(count);
    }
    out.write_unaligned(owned);
    S_OK
}

unsafe extern "win64" fn set(
    this: Object,
    handle: HANDLE,
    flags: DWORD,
    data: LPCSTR,
    len: ULONG,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let input = match capture(flags, data, len) {
        Ok(input) => input,
        Err(hr) => return hr,
    };
    let mut state = (*this).inner.state();
    if let Err(hr) = state.membership.check_write() {
        return hr;
    }
    let Some(i) = state.props.index(handle) else {
        return MIME_E_INVALID_HANDLE;
    };
    let row = &mut state.props.items[i];
    if let Some(name) = input.name {
        row.name = name;
        row.space = input.space;
    }
    row.value = Value::Wire(input.data);
    row.attrs = metadata::Attributes::default();
    state.props.changed();
    state.dirty = true;
    S_OK
}

#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
struct RowInfo {
    number: DWORD,
    start: ULONG,
    colon: ULONG,
    end: ULONG,
}

unsafe extern "win64" fn info(this: Object, handle: HANDLE, out: *mut RowInfo) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    let state = (*this).inner.state();
    let mut start = state.props.base;
    for row in &state.props.items {
        let bytes = match row.wire(state.charset, true) {
            Ok(bytes) => bytes,
            Err(hr) => return hr,
        };
        let Some(end) = start.checked_add(bytes.len() as u64 + 2) else {
            return E_FAIL;
        };
        if row.handle == handle as usize {
            if end > ULONG::MAX as u64 {
                return E_FAIL;
            }
            out.write_unaligned(RowInfo {
                number: row.number,
                start: start as ULONG,
                colon: (start + row.name.len() as u64) as ULONG,
                end: end as ULONG,
            });
            return S_OK;
        }
        start = end;
    }
    MIME_E_INVALID_HANDLE
}

unsafe extern "win64" fn number(this: Object, handle: HANDLE, number: DWORD) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut state = (*this).inner.state();
    if let Err(hr) = state.membership.check_write() {
        return hr;
    }
    let Some(i) = state.props.index(handle) else {
        return MIME_E_INVALID_HANDLE;
    };
    state.props.items[i].number = number;
    state.props.items.sort_by_key(|r| r.number);
    state.props.changed();
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn clone_table(this: Object, out: *mut LPVOID) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    let (rows, charset, dirty) = {
        let state = (*this).inner.state();
        (state.props.detached(), state.charset, state.dirty)
    };
    let body = new_mime_body_obj(0);
    {
        let mut state = (*body)
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.props = rows;
        state.charset = charset;
        state.dirty = dirty;
    }
    out.write_unaligned(owned(body));
    S_OK
}

unsafe extern "win64" fn bind(this: Object, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    if read_guid(iid) == Some(IID_IMimeHeaderTable) {
        return query(this, iid, out);
    }
    body_qi((*this).inner.body, iid, out)
}

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Table> as *const () as usize,
            com_release::<Table> as *const () as usize,
            class_id as *const () as usize,
            dirty as *const () as usize,
            stream::load as *const () as usize,
            stream::save as *const () as usize,
            stream::size as *const () as usize,
            find_first as *const () as usize,
            find_next as *const () as usize,
            count as *const () as usize,
            append as *const () as usize,
            delete as *const () as usize,
            get as *const () as usize,
            set as *const () as usize,
            info as *const () as usize,
            number as *const () as usize,
            enumeration::enumerate as *const () as usize,
            clone_table as *const () as usize,
            bind as *const () as usize,
        ]
    })
}

fn owned(body: *mut ComObj<MimeBodyInner>) -> LPVOID {
    ComObj::new(vtable(), Table { body }).cast()
}

pub(super) unsafe fn from_body(body: *mut ComObj<MimeBodyInner>, out: *mut LPVOID) -> HRESULT {
    if body.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    ComObj::add_ref(body);
    out.write_unaligned(owned(body));
    S_OK
}

pub unsafe extern "win64" fn MimeOleCreateHeaderTable(out: *mut LPVOID) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(owned(new_mime_body_obj(0)));
    S_OK
}

#[cfg(test)]
mod tests;
