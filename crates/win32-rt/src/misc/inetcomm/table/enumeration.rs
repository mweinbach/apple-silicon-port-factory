//! IMimeEnumHeaderRows, IMimeEnumProperties and array ownership.
//! ABI adapted from Wine 12.0-rc2 include/mimeole.idl, Copyright 2007
//! Robert Shearman for CodeWeavers, LGPL-2.1-or-later.

use super::*;
use std::sync::Arc;

const IID_IMimeEnumHeaderRows: Guid = guid("c558834d-7f86-11d0-8252-00c04fd85ab4");

struct Entry {
    handle: usize,
    text: Option<(String, Vec<u8>)>,
}

const IID_IMimeEnumProperties: Guid = guid("fd853cee-7f86-11d0-8252-00c04fd85ab4");
const EPF_NONAME: DWORD = 1;

struct Property {
    handle: usize,
    id: DWORD,
    name: Option<String>,
}

#[repr(C)]
struct PropertyOutput {
    name: LPSTR,
    handle: HANDLE,
    id: DWORD,
}

#[derive(Clone)]
enum Snapshot {
    Rows(Arc<[Entry]>),
    Properties(Arc<[Property]>),
}

impl Snapshot {
    fn len(&self) -> usize {
        match self {
            Self::Rows(rows) => rows.len(),
            Self::Properties(props) => props.len(),
        }
    }

    fn item_size(&self) -> usize {
        match self {
            Self::Rows(_) => size_of::<Output>(),
            Self::Properties(_) => size_of::<PropertyOutput>(),
        }
    }

    unsafe fn write(&self, index: usize, addr: *mut u8) -> Result<(), HRESULT> {
        match self {
            Self::Rows(rows) => fill(&rows[index], addr.cast()),
            Self::Properties(props) => {
                let item = &props[index];
                let name = match &item.name {
                    Some(s) => headers::owned_bytes(s.as_bytes())?,
                    None => ptr::null_mut(),
                };
                let out = addr.cast::<PropertyOutput>();
                ptr::addr_of_mut!((*out).name).write_unaligned(name);
                ptr::addr_of_mut!((*out).handle).write_unaligned(item.handle as HANDLE);
                ptr::addr_of_mut!((*out).id).write_unaligned(item.id);
                Ok(())
            }
        }
    }
}

struct Enumerator {
    entries: Snapshot,
    cursor: Mutex<usize>,
}

type EnumObject = *mut ComObj<Enumerator>;

#[repr(C)]
struct Output {
    handle: HANDLE,
    name: LPSTR,
    data: LPSTR,
    len: ULONG,
    reserved: usize,
}

unsafe extern "win64" fn query(this: EnumObject, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let supported = match &(*this).inner.entries {
        Snapshot::Rows(_) => IID_IMimeEnumHeaderRows,
        Snapshot::Properties(_) => IID_IMimeEnumProperties,
    };
    qi_helper(this, iid, out, &[supported])
}

// Free individual IMalloc-owned strings even if the caller is retaining
// the array itself. This is also used to unwind a failed batch of Next.
pub(in super::super) unsafe extern "win64" fn free_rows(
    _this: LPVOID,
    count: ULONG,
    array: LPVOID,
    free_array: u8,
) -> HRESULT {
    if count != 0
        && (array.is_null()
            || inaccessible(array as usize, size_of::<Output>() * count as usize, true).is_some())
    {
        return E_INVALIDARG;
    }
    for index in 0..count as usize {
        let p = array.cast::<Output>().add(index);
        for field in [ptr::addr_of_mut!((*p).name), ptr::addr_of_mut!((*p).data)] {
            let value = field.read_unaligned();
            if !value.is_null() {
                CoTaskMemFree(value.cast());
                field.write_unaligned(ptr::null_mut());
            }
        }
    }
    if free_array != 0 {
        CoTaskMemFree(array);
    }
    S_OK
}

pub(in super::super) unsafe extern "win64" fn free_properties(
    _this: LPVOID,
    count: ULONG,
    array: LPVOID,
    free_array: u8,
) -> HRESULT {
    if count != 0
        && (array.is_null()
            || inaccessible(
                array as usize,
                count as usize * size_of::<PropertyOutput>(),
                true,
            )
            .is_some())
    {
        return E_INVALIDARG;
    }
    for index in 0..count as usize {
        let p = array.cast::<PropertyOutput>().add(index);
        let name = ptr::addr_of_mut!((*p).name);
        let string = name.read_unaligned();
        if !string.is_null() {
            CoTaskMemFree(string.cast());
            name.write_unaligned(ptr::null_mut());
        }
    }
    if free_array != 0 {
        CoTaskMemFree(array);
    }
    S_OK
}

unsafe fn fill(entry: &Entry, dst: *mut Output) -> Result<(), HRESULT> {
    let (name, data, len) = if let Some((name, data)) = &entry.text {
        let len = ULONG::try_from(data.len()).map_err(|_| E_OUTOFMEMORY)?;
        let owned_name = headers::owned_bytes(name.as_bytes())?;
        let owned_data = match headers::owned_bytes(data) {
            Ok(p) => p,
            Err(hr) => {
                CoTaskMemFree(owned_name.cast());
                return Err(hr);
            }
        };
        (owned_name, owned_data, len)
    } else {
        (ptr::null_mut(), ptr::null_mut(), 0)
    };
    ptr::addr_of_mut!((*dst).handle).write_unaligned(entry.handle as HANDLE);
    ptr::addr_of_mut!((*dst).name).write_unaligned(name);
    ptr::addr_of_mut!((*dst).data).write_unaligned(data);
    ptr::addr_of_mut!((*dst).len).write_unaligned(len);
    ptr::addr_of_mut!((*dst).reserved).write_unaligned(0);
    Ok(())
}

unsafe extern "win64" fn next(
    this: EnumObject,
    count: ULONG,
    out: *mut u8,
    fetched: *mut ULONG,
) -> HRESULT {
    if this.is_null() || (!fetched.is_null() && !writable(fetched)) || (count != 0 && out.is_null())
    {
        return E_INVALIDARG;
    }
    if !fetched.is_null() {
        fetched.write_unaligned(0);
    }
    let inner = &(*this).inner;
    let mut cursor = inner.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let length = (count as usize).min(inner.entries.len() - *cursor);
    let size = inner.entries.item_size();
    if length != 0 && inaccessible(out as usize, length * size, true).is_some() {
        return E_INVALIDARG;
    }
    for index in 0..length {
        if let Err(hr) = inner.entries.write(*cursor + index, out.add(index * size)) {
            let free = match &inner.entries {
                Snapshot::Rows(_) => free_rows,
                Snapshot::Properties(_) => free_properties,
            };
            free(ptr::null_mut(), index as ULONG, out.cast(), 0);
            return hr;
        }
    }
    *cursor += length;
    if !fetched.is_null() {
        fetched.write_unaligned(length as ULONG);
    }
    if length == count as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn skip(this: EnumObject, count: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = &(*this).inner;
    let mut cursor = inner.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let moved = (count as usize).min(inner.entries.len() - *cursor);
    *cursor += moved;
    if moved == count as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn reset(this: EnumObject) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *(*this)
        .inner
        .cursor
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn clone_enum(this: EnumObject, out: *mut LPVOID) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    let inner = &(*this).inner;
    let cursor = *inner.cursor.lock().unwrap_or_else(|e| e.into_inner());
    out.write_unaligned(new(inner.entries.clone(), cursor));
    S_OK
}

unsafe extern "win64" fn count(this: EnumObject, out: *mut ULONG) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    let entries = &(*this).inner.entries;
    out.write_unaligned(entries.len() as ULONG);
    S_OK
}

fn new(entries: Snapshot, position: usize) -> LPVOID {
    static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
    let table = register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Enumerator> as *const () as usize,
            com_release::<Enumerator> as *const () as usize,
            next as *const () as usize,
            skip as *const () as usize,
            reset as *const () as usize,
            clone_enum as *const () as usize,
            count as *const () as usize,
        ]
    });
    ComObj::new(
        table,
        Enumerator {
            entries,
            cursor: Mutex::new(position),
        },
    )
    .cast()
}

pub(super) unsafe extern "win64" fn enumerate(
    this: Object,
    name: LPCSTR,
    flags: DWORD,
    out: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    if flags & !HTF_ENUMHANDLESONLY != 0 {
        return MIME_E_INVALID_ITEM_FLAGS;
    }
    let filter = match filter(name) {
        Ok(filter) => filter,
        Err(hr) => return hr,
    };
    let mut entries = Vec::new();
    {
        let state = (*this).inner.state();
        for row in state
            .props
            .items
            .iter()
            .filter(|r| r.matches(filter.as_deref()))
        {
            let text = if flags & HTF_ENUMHANDLESONLY != 0 {
                None
            } else {
                match row.wire(state.charset, false) {
                    Ok(data) => Some((row.name.clone(), data)),
                    Err(hr) => return hr,
                }
            };
            entries.push(Entry {
                handle: row.handle,
                text,
            });
        }
    }
    out.write_unaligned(new(Snapshot::Rows(entries.into()), 0));
    S_OK
}

pub(in super::super) unsafe extern "win64" fn properties(
    this: *mut ComObj<MimeBodyInner>,
    flags: DWORD,
    out: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    if flags & !EPF_NONAME != 0 {
        return properties::MIME_E_INVALID_PROP_FLAGS;
    }
    let mut entries = Vec::new();
    {
        let state = (*this)
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if entries.try_reserve(state.props.items.len()).is_err() {
            return E_OUTOFMEMORY;
        }
        for row in &state.props.items {
            let (id, _) = match schema::definition(&row.name) {
                Ok(pair) => pair,
                Err(hr) => return hr,
            };
            entries.push(Property {
                handle: row.handle,
                id,
                name: (flags & EPF_NONAME == 0).then(|| row.name.clone()),
            });
        }
    }
    out.write_unaligned(new(Snapshot::Properties(entries.into()), 0));
    S_OK
}
