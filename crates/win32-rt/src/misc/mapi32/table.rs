//! ITableData and IMAPITable views (mapiutil.h and mapidefs.h). Keep
//! the provider's row order separate from the cursor and projection of
//! each view. Guest allocator and release calls run outside table locks.
use super::values::{self as v, out, Allocators, Property, Result};
use super::*;
use std::collections::BTreeSet;
use std::sync::Arc;

mod view;

const IID_DATA: Guid = guid("00020316-0000-0000-c000-000000000046");
const IID_TABLE: Guid = guid("00020301-0000-0000-c000-000000000046");
const BAD_COLUMN: HRESULT = 0x8004_0118u32 as i32;
const COLLISION: HRESULT = 0x8004_0604u32 as i32;
const INVALID_BOOKMARK: HRESULT = 0x8004_0405u32 as i32;
const DYNAMIC: u32 = 2;
const KEYSET: u32 = 1;

type Row = Arc<Vec<Property>>;
type Rows = Vec<Row>;
type This = *mut ComObj<Table>;

struct Table {
    alloc: Allocators,
    kind: u32,
    key: u32,
    columns: Vec<u32>,
    rows: Mutex<Rows>,
}

impl Drop for Table {
    fn drop(&mut self) {
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

fn find(row: &Row, tag: u32) -> Option<&Property> {
    row.iter().find(|v| v.matches(tag))
}

fn index(rows: &[Row], key: &Property) -> Option<usize> {
    rows.iter().position(|r| find(r, key.tag) == Some(key))
}

fn validate_columns(columns: &[u32]) -> Result<()> {
    for &tag in columns {
        if tag == PT_NULL {
            continue;
        }
        if matches!(prop_id(tag), 0 | 0xffff) {
            return Err(BAD_COLUMN);
        }
        if prop_type(tag) != PT_UNSPECIFIED {
            v::fixed(prop_type(tag))?;
        }
    }
    Ok(())
}

impl Table {
    fn rows(&self) -> std::sync::MutexGuard<'_, Rows> {
        self.rows.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe fn capture(&self, row: *const SRow) -> Result<Row> {
        if !mailbox::readable(row) {
            return Err(E_INVALIDARG);
        }
        let row = ptr::read_unaligned(row);
        let values = Property::array(row.lpProps, row.cValues)?;
        let mut ids = BTreeSet::new();
        if values.iter().any(|p| !ids.insert(prop_id(p.tag)))
            || !values.iter().any(|p| p.tag == self.key)
        {
            return Err(BAD_COLUMN);
        }
        Ok(Arc::new(values))
    }

    unsafe fn capture_many(&self, set: *const SRowSet) -> Result<Rows> {
        if !validation::readable(set as usize, 8) {
            return Err(E_INVALIDARG);
        }
        let n = ptr::read_unaligned(set.cast::<u32>()) as usize;
        if n > 65535 || !validation::readable(set as usize, 8 + n * size_of::<SRow>()) {
            return Err(E_INVALIDARG);
        }
        let rows = set.cast::<u8>().add(8).cast::<SRow>();
        let mut values = Vec::with_capacity(n);
        let mut bytes = 0;
        for i in 0..n {
            let row = self.capture(rows.add(i))?;
            bytes += row
                .iter()
                .map(|v| v.data.len() + size_of::<SPropValue>())
                .sum::<usize>();
            if bytes > v::LIMIT {
                return Err(E_OUTOFMEMORY);
            }
            values.push(row);
        }
        Ok(values)
    }

    unsafe fn key_value(&self, p: *const SPropValue) -> Result<Property> {
        if !mailbox::readable(p) {
            return Err(E_INVALIDARG);
        }
        let v = ptr::read_unaligned(p);
        if v.ulPropTag != self.key {
            return Err(BAD_COLUMN);
        }
        Property::capture(v)
    }

    fn upsert(&self, input: Rows) {
        let mut rows = self.rows();
        for row in input {
            if let Some(i) = index(&rows, find(&row, self.key).unwrap()) {
                rows[i] = row;
            } else {
                rows.push(row);
            }
        }
    }

    unsafe fn owned_row(&self, row: &Row) -> Result<*mut SRow> {
        let buf = self.alloc.allocate(size_of::<SRow>())?;
        let values = buf
            .more(size_of::<SPropValue>() * row.len())?
            .cast::<SPropValue>();
        for (i, value) in row.iter().enumerate() {
            ptr::write_unaligned(values.add(i), buf.copy(value)?);
        }
        ptr::write_unaligned(
            buf.p.cast::<SRow>(),
            SRow {
                ulAdrEntryPad: 0,
                cValues: row.len() as u32,
                lpProps: values,
            },
        );
        Ok(buf.into_raw().cast())
    }
}

unsafe fn qi<T>(
    this: *mut ComObj<T>,
    iid: *const Guid,
    result: *mut LPVOID,
    expected: Guid,
) -> HRESULT {
    if !out(result) {
        return E_POINTER;
    }
    write_null_out(result);
    if !mailbox::readable(iid) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(iid);
    if id != IID_IUnknown && id != expected {
        return E_NOINTERFACE;
    }
    if ComObj::ref_count(this) == 0 {
        return MAPI_E_NOT_FOUND;
    }
    ComObj::add_ref(this);
    ptr::write_unaligned(result, this.cast());
    S_OK
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, result: *mut LPVOID) -> HRESULT {
    qi(this, iid, result, IID_DATA)
}
unsafe extern "win64" fn add_ref(this: This) -> u32 {
    ComObj::add_ref(this)
}
unsafe extern "win64" fn release(this: This) -> u32 {
    ComObj::release(this)
}

unsafe extern "win64" fn modify(this: This, input: *const SRow) -> HRESULT {
    let table = ComObj::inner(this);
    let row = match table.capture(input) {
        Ok(v) => v,
        Err(e) => return e,
    };
    table.upsert(vec![row]);
    S_OK
}

unsafe extern "win64" fn delete(this: This, key: *const SPropValue) -> HRESULT {
    let table = ComObj::inner(this);
    let key = match table.key_value(key) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut rows = table.rows();
    let Some(i) = index(&rows, &key) else {
        return MAPI_E_NOT_FOUND;
    };
    rows.remove(i);
    S_OK
}

unsafe extern "win64" fn query_row(
    this: This,
    key: *const SPropValue,
    result: *mut *mut SRow,
    number: *mut u32,
) -> HRESULT {
    if !out(result) || (!number.is_null() && !out(number)) {
        return E_INVALIDARG;
    }
    let table = ComObj::inner(this);
    let key = match table.key_value(key) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let (i, row) = {
        let rows = table.rows();
        let Some(i) = index(&rows, &key) else {
            return MAPI_E_NOT_FOUND;
        };
        (i, rows[i].clone())
    };
    let copy = match table.owned_row(&row) {
        Ok(v) => v,
        Err(e) => return e,
    };
    ptr::write_unaligned(result, copy);
    if !number.is_null() {
        ptr::write_unaligned(number, i as u32);
    }
    S_OK
}

unsafe extern "win64" fn enumerate(this: This, i: u32, result: *mut *mut SRow) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    let table = ComObj::inner(this);
    let row = table.rows().get(i as usize).cloned();
    let Some(row) = row else {
        write_null_out(result);
        return S_OK;
    };
    let copy = match table.owned_row(&row) {
        Ok(v) => v,
        Err(e) => return e,
    };
    ptr::write_unaligned(result, copy);
    S_OK
}

unsafe extern "win64" fn notify(
    _this: This,
    _flags: u32,
    _count: u32,
    _props: *const SPropValue,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn insert(this: This, number: u32, input: *const SRow) -> HRESULT {
    let table = ComObj::inner(this);
    let row = match table.capture(input) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut rows = table.rows();
    if index(&rows, find(&row, table.key).unwrap()).is_some() {
        return COLLISION;
    }
    let at = (number as usize).min(rows.len());
    rows.insert(at, row);
    S_OK
}

unsafe extern "win64" fn modify_many(this: This, flags: u32, input: *const SRowSet) -> HRESULT {
    if flags != 0 {
        return E_INVALIDARG;
    }
    let table = ComObj::inner(this);
    let rows = match table.capture_many(input) {
        Ok(v) => v,
        Err(e) => return e,
    };
    table.upsert(rows);
    S_OK
}

unsafe extern "win64" fn delete_many(
    this: This,
    flags: u32,
    input: *const SRowSet,
    deleted: *mut u32,
) -> HRESULT {
    if flags & !1 != 0 || (!deleted.is_null() && !out(deleted)) {
        return E_INVALIDARG;
    }
    let table = ComObj::inner(this);
    let pending = if flags == 1 {
        Vec::new()
    } else {
        match table.capture_many(input) {
            Ok(v) => v,
            Err(e) => return e,
        }
    };
    let mut rows = table.rows();
    let before = rows.len();
    if flags == 1 {
        rows.clear();
    } else {
        let keys: BTreeSet<_> = pending
            .iter()
            .filter_map(|r| find(r, table.key))
            .map(|p| &p.data)
            .collect();
        rows.retain(|r| !keys.contains(&find(r, table.key).unwrap().data));
    }
    if !deleted.is_null() {
        ptr::write_unaligned(deleted, (before - rows.len()) as u32);
    }
    S_OK
}

fn vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            view::create as *const () as usize,
            modify as *const () as usize,
            delete as *const () as usize,
            query_row as *const () as usize,
            enumerate as *const () as usize,
            notify as *const () as usize,
            insert as *const () as usize,
            modify_many as *const () as usize,
            delete_many as *const () as usize,
        ]
    })
}

pub(crate) unsafe extern "win64" fn CreateTable(
    iid: *const Guid,
    alloc: LPVOID,
    more: LPVOID,
    free: LPVOID,
    reserved: LPVOID,
    kind: u32,
    key: u32,
    columns: *const SPropTagArray,
    result: *mut LPVOID,
) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    write_null_out(result);
    if !iid.is_null() {
        if !mailbox::readable(iid) {
            return E_INVALIDARG;
        }
        if ptr::read_unaligned(iid) != IID_DATA {
            return E_NOINTERFACE;
        }
    }
    if !reserved.is_null() || kind > DYNAMIC {
        return E_INVALIDARG;
    }
    let alloc = match Allocators::new(alloc, more, free) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let columns = match v::tags(columns) {
        Ok(c) => c,
        Err(e) => return e,
    };
    if let Err(e) = validate_columns(&columns) {
        return e;
    }
    if !columns.contains(&key) || matches!(prop_type(key), PT_UNSPECIFIED | PT_ERROR | PT_NULL) {
        return BAD_COLUMN;
    }
    let object = ComObj::new(
        vtable(),
        Table {
            alloc,
            kind,
            key,
            columns,
            rows: Mutex::new(Vec::new()),
        },
    );
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    ptr::write_unaligned(result, object.cast());
    S_OK
}
