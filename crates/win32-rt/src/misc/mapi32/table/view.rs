//! IMAPITable views support independent cursor movement, bookmarks,
//! projection, flat sort keys and simple restrictions.
use super::*;
use crate::misc::combase::interface::validate_function;
use std::cmp::Ordering as Cmp;

type Pointer = *mut ComObj<View>;

fn compare(left: &Property, right: &Property) -> Cmp {
    let a = left.borrowed();
    let b = right.borrowed();
    if prop_type(left.tag) != prop_type(right.tag) {
        return prop_type(left.tag).cmp(&prop_type(right.tag));
    }
    match prop_type(left.tag) {
        PT_BOOLEAN => a.u16_val().cmp(&b.u16_val()),
        PT_I2 => a.i2().cmp(&b.i2()),
        PT_LONG => a.i4().cmp(&b.i4()),
        PT_I8 | PT_CURRENCY => a.i8_val().cmp(&b.i8_val()),
        PT_SYSTIME => a.u8_val().cmp(&b.u8_val()),
        PT_DOUBLE | PT_APPTIME => a.f8().total_cmp(&b.f8()),
        PT_R4 => a.f4().total_cmp(&b.f4()),
        PT_UNICODE => {
            let units = |p: &[u8]| {
                p.chunks_exact(2)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .collect::<Vec<_>>()
            };
            units(&left.data).cmp(&units(&right.data))
        }
        _ => left.data.cmp(&right.data),
    }
}

fn relation(cmp: Cmp, op: u32) -> bool {
    match op {
        RELOP_LT => cmp.is_lt(),
        RELOP_LE => !cmp.is_gt(),
        RELOP_GT => cmp.is_gt(),
        RELOP_GE => !cmp.is_lt(),
        RELOP_EQ => cmp.is_eq(),
        RELOP_NE => !cmp.is_eq(),
        _ => false,
    }
}

#[derive(Clone)]
enum Filter {
    All,
    Exists(u32),
    Compare(u32, u32, Property),
    Mask(u32, bool, u32),
}

impl Filter {
    unsafe fn capture(raw: *const u8) -> Result<Self> {
        if raw.is_null() {
            return Ok(Self::All);
        }
        if !validation::readable(raw as usize, 32) {
            return Err(E_INVALIDARG);
        }
        let word = |n: usize| ptr::read_unaligned(raw.add(n).cast::<u32>());
        let arg = word(8);
        let tag = word(12);
        match word(0) {
            4 if arg <= RELOP_NE => {
                let p = ptr::read_unaligned(raw.add(16).cast::<*const SPropValue>());
                if !mailbox::readable(p) {
                    return Err(E_INVALIDARG);
                }
                let value = Property::capture(ptr::read_unaligned(p))?;
                if prop_type(value.tag) != prop_type(tag) {
                    return Err(E_INVALIDARG);
                }
                Ok(Self::Compare(tag, arg, value))
            }
            6 if arg <= 1 && prop_type(tag) == PT_LONG => Ok(Self::Mask(tag, arg == 1, word(16))),
            8 if arg == 0 && word(16) == 0 => Ok(Self::Exists(tag)),
            _ => Err(MAPI_E_NO_SUPPORT),
        }
    }
    fn accepts(&self, row: &Row) -> bool {
        match self {
            Self::All => true,
            Self::Exists(t) => find(row, *t).is_some(),
            Self::Compare(t, op, target) => {
                find(row, *t).is_some_and(|p| relation(compare(p, target), *op))
            }
            Self::Mask(t, nonzero, mask) => {
                find(row, *t).is_some_and(|p| (p.borrowed().u4() & *mask != 0) == *nonzero)
            }
        }
    }
}

type Order = Vec<(u32, u32)>;
unsafe fn sort_keys(raw: *const u32) -> Result<Order> {
    if raw.is_null() {
        return Ok(Vec::new());
    }
    if !validation::readable(raw as usize, 12) {
        return Err(E_INVALIDARG);
    }
    if ptr::read_unaligned(raw.add(1)) != 0 || ptr::read_unaligned(raw.add(2)) != 0 {
        return Err(MAPI_E_NO_SUPPORT);
    }
    let count = ptr::read_unaligned(raw) as usize;
    if count > 64 || !validation::readable(raw as usize, 12 + 8 * count) {
        return Err(E_INVALIDARG);
    }
    let mut keys = Vec::new();
    for i in 0..count {
        let tag = ptr::read_unaligned(raw.add(3 + i * 2));
        let direction = ptr::read_unaligned(raw.add(4 + i * 2));
        if direction > 1 {
            return Err(MAPI_E_NO_SUPPORT);
        }
        validate_columns(&[tag])?;
        keys.push((tag, direction));
    }
    Ok(keys)
}

struct Cursor {
    columns: Vec<u32>,
    order: Order,
    filter: Filter,
    position: usize,
    revision: u64,
    next: u32,
    bookmarks: HashMap<u32, usize>,
}
impl Cursor {
    fn move_to(&mut self, pos: usize) {
        self.position = pos;
        self.revision = self.revision.wrapping_add(1);
    }
    fn reset(&mut self) {
        self.move_to(0);
        self.bookmarks.clear();
    }
    fn start(&self, bookmark: u32, n: usize) -> Result<usize> {
        Ok(match bookmark {
            0 => 0,
            1 => self.position.min(n),
            2 => n,
            _ => self
                .bookmarks
                .get(&bookmark)
                .copied()
                .ok_or(INVALID_BOOKMARK)?
                .min(n),
        })
    }
}

struct View {
    table: This,
    snapshot: Rows,
    callback: usize,
    context: u32,
    cursor: Mutex<Cursor>,
}

impl View {
    fn cursor(&self) -> std::sync::MutexGuard<'_, Cursor> {
        self.cursor.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn table(&self) -> &Table {
        unsafe { ComObj::inner(self.table) }
    }
    fn rows(&self, c: &Cursor) -> Rows {
        let table = self.table();
        let mut rows = match table.kind {
            DYNAMIC => table.rows().clone(),
            KEYSET => {
                let live = table.rows();
                self.snapshot
                    .iter()
                    .filter_map(|r| index(&live, find(r, table.key)?).map(|i| live[i].clone()))
                    .collect()
            }
            _ => self.snapshot.clone(),
        };
        rows.retain(|r| c.filter.accepts(r));
        if !c.order.is_empty() {
            rows.sort_by(|a, b| {
                for &(tag, dir) in &c.order {
                    let order = match (find(a, tag), find(b, tag)) {
                        (Some(x), Some(y)) => compare(x, y),
                        (Some(_), None) => Cmp::Greater,
                        (None, Some(_)) => Cmp::Less,
                        (None, None) => Cmp::Equal,
                    };
                    if !order.is_eq() {
                        return if dir == 0 { order } else { order.reverse() };
                    }
                }
                Cmp::Equal
            });
        }
        rows
    }
}

pub(super) unsafe extern "win64" fn create(
    this: This,
    sort: *const u32,
    callback: LPVOID,
    context: u32,
    result: *mut LPVOID,
) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    if !callback.is_null() && validate_function(callback as usize).is_err() {
        return E_INVALIDARG;
    }
    let order = match sort_keys(sort) {
        Ok(k) => k,
        Err(e) => return e,
    };
    let table = ComObj::inner(this);
    let snapshot = if table.kind == DYNAMIC {
        Vec::new()
    } else {
        table.rows().clone()
    };
    let columns = table.columns.clone();
    ComObj::add_ref(this);
    let view = ComObj::new(
        view_table(),
        View {
            table: this,
            snapshot,
            callback: callback as usize,
            context,
            cursor: Mutex::new(Cursor {
                columns,
                order,
                filter: Filter::All,
                position: 0,
                revision: 0,
                next: 3,
                bookmarks: HashMap::new(),
            }),
        },
    );
    ptr::write_unaligned(result, view.cast());
    S_OK
}

unsafe extern "win64" fn query(this: Pointer, iid: *const Guid, result: *mut LPVOID) -> HRESULT {
    qi(this, iid, result, IID_TABLE)
}
unsafe extern "win64" fn add_ref(this: Pointer) -> u32 {
    (*this)
        .refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            if n == 0 {
                None
            } else {
                n.checked_add(1)
            }
        })
        .map_or(0, |n| n + 1)
}
unsafe extern "win64" fn release(this: Pointer) -> u32 {
    let Ok(old) = (*this)
        .refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
    else {
        return 0;
    };
    if old != 1 {
        return old - 1;
    }
    let view = ComObj::inner(this);
    if view.callback != 0 && validate_function(view.callback).is_ok() {
        crate::call_guest8(
            view.callback,
            view.context as u64,
            view.table as u64,
            this as u64,
            0,
            0,
            0,
            0,
            0,
        );
    }
    ComObj::release(view.table);
    drop(Box::from_raw(this));
    0
}

unsafe extern "win64" fn advise(
    _this: Pointer,
    _events: u32,
    _sink: LPVOID,
    _connection: *mut u32,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}
unsafe extern "win64" fn unadvise(_this: Pointer, _connection: u32) -> HRESULT {
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn status(this: Pointer, status: *mut u32, kind: *mut u32) -> HRESULT {
    if !out(status) || !out(kind) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(status, 0);
    ptr::write_unaligned(kind, ComObj::inner(this).table().kind);
    S_OK
}

unsafe extern "win64" fn set_columns(
    this: Pointer,
    tags: *const SPropTagArray,
    flags: u32,
) -> HRESULT {
    if flags & !3 != 0 {
        return E_INVALIDARG;
    }
    let tags = match v::tags(tags) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Err(e) = validate_columns(&tags) {
        return e;
    }
    let mut c = ComObj::inner(this).cursor();
    c.columns = tags;
    c.revision = c.revision.wrapping_add(1);
    S_OK
}
unsafe extern "win64" fn query_columns(
    this: Pointer,
    flags: u32,
    result: *mut *mut SPropTagArray,
) -> HRESULT {
    if flags & !1 != 0 || !out(result) {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    let columns = if flags == 1 {
        let mut columns = view.table().columns.clone();
        let mut unique: BTreeSet<_> = columns.iter().copied().collect();
        for row in view.rows(&view.cursor()) {
            for p in row.iter() {
                if unique.insert(p.tag) {
                    columns.push(p.tag);
                }
            }
        }
        columns
    } else {
        view.cursor().columns.clone()
    };
    let buf = match view.table().alloc.tag_array(&columns) {
        Ok(p) => p,
        Err(e) => return e,
    };
    ptr::write_unaligned(result, buf.into_raw().cast());
    S_OK
}
unsafe extern "win64" fn count(this: Pointer, flags: u32, result: *mut u32) -> HRESULT {
    if flags & !1 != 0 || !out(result) {
        return E_INVALIDARG;
    }
    let v = ComObj::inner(this);
    ptr::write_unaligned(result, v.rows(&v.cursor()).len() as u32);
    S_OK
}
unsafe extern "win64" fn seek(
    this: Pointer,
    bookmark: u32,
    delta: i32,
    moved: *mut i32,
) -> HRESULT {
    if !moved.is_null() && !out(moved) {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    let mut c = view.cursor();
    let len = view.rows(&c).len();
    let start = match c.start(bookmark, len) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let pos = start.saturating_add_signed(delta as isize).min(len);
    c.move_to(pos);
    if !moved.is_null() {
        ptr::write_unaligned(moved, (pos as isize - start as isize) as i32);
    }
    S_OK
}
unsafe extern "win64" fn seek_approx(this: Pointer, numerator: u32, denominator: u32) -> HRESULT {
    if denominator == 0 || numerator > denominator {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    let mut c = view.cursor();
    let len = view.rows(&c).len();
    c.move_to(len * numerator as usize / denominator as usize);
    S_OK
}
unsafe extern "win64" fn position(
    this: Pointer,
    pos: *mut u32,
    num: *mut u32,
    den: *mut u32,
) -> HRESULT {
    if !out(pos) || !out(num) || !out(den) {
        return E_INVALIDARG;
    }
    let v = ComObj::inner(this);
    let c = v.cursor();
    let len = v.rows(&c).len();
    let at = c.position.min(len) as u32;
    ptr::write_unaligned(pos, at);
    ptr::write_unaligned(num, at);
    ptr::write_unaligned(den, len as u32);
    S_OK
}
unsafe extern "win64" fn find_row(
    this: Pointer,
    raw: *const u8,
    origin: u32,
    flags: u32,
) -> HRESULT {
    if flags & !1 != 0 || raw.is_null() {
        return E_INVALIDARG;
    }
    let filter = match Filter::capture(raw) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let view = ComObj::inner(this);
    let mut c = view.cursor();
    let rows = view.rows(&c);
    let start = match c.start(origin, rows.len()) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let found = if flags == 1 {
        (0..start).rev().find(|&i| filter.accepts(&rows[i]))
    } else {
        (start..rows.len()).find(|&i| filter.accepts(&rows[i]))
    };
    let Some(i) = found else {
        return MAPI_E_NOT_FOUND;
    };
    c.move_to(i);
    S_OK
}
unsafe extern "win64" fn restrict(this: Pointer, raw: *const u8, flags: u32) -> HRESULT {
    if flags & !3 != 0 {
        return E_INVALIDARG;
    }
    let filter = match Filter::capture(raw) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut c = ComObj::inner(this).cursor();
    c.filter = filter;
    c.reset();
    S_OK
}
unsafe extern "win64" fn bookmark(this: Pointer, result: *mut u32) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    let mut c = ComObj::inner(this).cursor();
    let n = c.next;
    let Some(next) = n.checked_add(1) else {
        return E_OUTOFMEMORY;
    };
    c.next = next;
    let pos = c.position;
    c.bookmarks.insert(n, pos);
    ptr::write_unaligned(result, n);
    S_OK
}
unsafe extern "win64" fn free_bookmark(this: Pointer, bk: u32) -> HRESULT {
    if ComObj::inner(this).cursor().bookmarks.remove(&bk).is_some() {
        S_OK
    } else {
        INVALID_BOOKMARK
    }
}
unsafe extern "win64" fn sort(this: Pointer, keys: *const u32, flags: u32) -> HRESULT {
    if flags & !3 != 0 {
        return E_INVALIDARG;
    }
    let keys = match sort_keys(keys) {
        Ok(k) => k,
        Err(e) => return e,
    };
    let mut c = ComObj::inner(this).cursor();
    c.order = keys;
    c.reset();
    S_OK
}
unsafe extern "win64" fn get_order(this: Pointer, result: *mut LPVOID) -> HRESULT {
    if !out(result) {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    let order = view.cursor().order.clone();
    let buf = match view.table().alloc.allocate(12 + order.len() * 8) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let p = buf.p.cast::<u32>();
    ptr::write_unaligned(p, order.len() as u32);
    for (i, (t, d)) in order.into_iter().enumerate() {
        ptr::write_unaligned(p.add(3 + 2 * i), t);
        ptr::write_unaligned(p.add(4 + 2 * i), d);
    }
    ptr::write_unaligned(result, buf.into_raw());
    S_OK
}

unsafe fn materialize(
    table: &Table,
    rows: &[Row],
    columns: &[u32],
) -> Result<(v::Allocation, Vec<v::Allocation>)> {
    let bytes = rows
        .len()
        .checked_mul(size_of::<SRow>() + columns.len() * size_of::<SPropValue>())
        .ok_or(E_OUTOFMEMORY)?;
    if bytes > v::LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    let root = table.alloc.allocate(8 + size_of::<SRow>() * rows.len())?;
    ptr::write_unaligned(root.p.cast::<u32>(), rows.len() as u32);
    let output = root.p.cast::<u8>().add(8).cast::<SRow>();
    let mut children = Vec::with_capacity(rows.len());
    let mut total = bytes;
    for (i, row) in rows.iter().enumerate() {
        let child = table
            .alloc
            .allocate(size_of::<SPropValue>() * columns.len())?;
        let values = child.p.cast::<SPropValue>();
        for (j, &tag) in columns.iter().enumerate() {
            let value = if tag == PT_NULL {
                SPropValue {
                    ulPropTag: PT_NULL,
                    dwAlignPad: 0,
                    value: [0; 16],
                }
            } else if let Some(p) = find(row, tag) {
                total += p.data.len();
                if total > v::LIMIT {
                    return Err(E_OUTOFMEMORY);
                }
                child.copy(p)?
            } else {
                v::error_value(tag, MAPI_E_NOT_FOUND)
            };
            ptr::write_unaligned(values.add(j), value);
        }
        ptr::write_unaligned(
            output.add(i),
            SRow {
                ulAdrEntryPad: 0,
                cValues: columns.len() as u32,
                lpProps: values,
            },
        );
        children.push(child);
    }
    Ok((root, children))
}

unsafe extern "win64" fn query_rows(
    this: Pointer,
    requested: i32,
    flags: u32,
    result: *mut *mut SRowSet,
) -> HRESULT {
    if flags & !1 != 0 || !out(result) {
        return E_INVALIDARG;
    }
    let view = ComObj::inner(this);
    let (rows, columns, next, rev) = {
        let c = view.cursor();
        let rows = view.rows(&c);
        let start = c.position.min(rows.len());
        let next = start
            .saturating_add_signed(requested as isize)
            .min(rows.len());
        let values = if next < start {
            rows[next..start].iter().rev().cloned().collect()
        } else {
            rows[start..next].to_vec()
        };
        (values, c.columns.clone(), next, c.revision)
    };
    let (root, children) = match materialize(view.table(), &rows, &columns) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if flags == 0 {
        let mut c = view.cursor();
        if c.revision != rev {
            return 0x8004_010bu32 as i32;
        }
        c.move_to(next);
    }
    // FreeProws frees each lpProps independently, then the row-set root.
    for p in children {
        p.into_raw();
    }
    ptr::write_unaligned(result, root.into_raw().cast());
    S_OK
}
unsafe extern "win64" fn abort(_this: Pointer) -> HRESULT {
    MAPI_E_NO_SUPPORT
}
unsafe extern "win64" fn expand(
    _this: Pointer,
    _n: u32,
    _key: *const u8,
    _rows: u32,
    _flags: u32,
    _out: *mut LPVOID,
    _more: *mut u32,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}
unsafe extern "win64" fn collapse(
    _this: Pointer,
    _n: u32,
    _key: *const u8,
    _flags: u32,
    _count: *mut u32,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}
unsafe extern "win64" fn wait(
    _this: Pointer,
    flags: u32,
    _timeout: u32,
    result: *mut u32,
) -> HRESULT {
    if flags != 0 || !out(result) {
        return E_INVALIDARG;
    }
    // Changes run synchronously. No pending asynchronous operations.
    ptr::write_unaligned(result, 0);
    S_OK
}
unsafe extern "win64" fn get_collapse(
    _this: Pointer,
    _flags: u32,
    _n: u32,
    _key: *const u8,
    _len: *mut u32,
    _out: *mut LPVOID,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}
unsafe extern "win64" fn set_collapse(
    _this: Pointer,
    _flags: u32,
    _len: u32,
    _data: *const u8,
    _bookmark: *mut u32,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}

fn view_table() -> *const usize {
    static VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            query as *const () as usize,
            add_ref as *const () as usize,
            release as *const () as usize,
            iprop_get_last_error as *const () as usize,
            advise as *const () as usize,
            unadvise as *const () as usize,
            status as *const () as usize,
            set_columns as *const () as usize,
            query_columns as *const () as usize,
            count as *const () as usize,
            seek as *const () as usize,
            seek_approx as *const () as usize,
            position as *const () as usize,
            find_row as *const () as usize,
            restrict as *const () as usize,
            bookmark as *const () as usize,
            free_bookmark as *const () as usize,
            sort as *const () as usize,
            get_order as *const () as usize,
            query_rows as *const () as usize,
            abort as *const () as usize,
            expand as *const () as usize,
            collapse as *const () as usize,
            wait as *const () as usize,
            get_collapse as *const () as usize,
            set_collapse as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_and_snapshot_views_keep_separate_positions() {
        unsafe {
            const KEY: u32 = 0x3000_0003;
            const TEXT: u32 = 0x3001_001e;
            for kind in [0, KEYSET, DYNAMIC] {
                let mut data = ptr::null_mut();
                let cols = [2u32, KEY, TEXT];
                let make = |tag: u32, out: *mut LPVOID| {
                    CreateTable(
                        ptr::null(),
                        MAPIAllocateBuffer as *const () as LPVOID,
                        MAPIAllocateMore as *const () as LPVOID,
                        MAPIFreeBuffer as *const () as LPVOID,
                        ptr::null_mut(),
                        kind,
                        tag,
                        cols.as_ptr().cast(),
                        out,
                    )
                };
                assert_eq!(make(0x3003_0003, &mut data), BAD_COLUMN);
                assert!(data.is_null());
                assert_eq!(make(KEY, &mut data), S_OK);
                let table = data.cast();
                let put = |key: u32, text: &[u8]| {
                    let fields = [
                        Property::new(KEY, key.to_le_bytes().to_vec()).unwrap(),
                        Property::new(TEXT, text).unwrap(),
                    ];
                    let mut raw = fields.each_ref().map(Property::borrowed);
                    let row = SRow {
                        ulAdrEntryPad: 0,
                        cValues: 2,
                        lpProps: raw.as_mut_ptr(),
                    };
                    assert_eq!(modify(table, &row), S_OK);
                };
                put(2, b"second\0");
                put(1, b"first\0");
                let order = [1u32, 0, 0, KEY, 0];
                let mut iface = ptr::null_mut();
                assert_eq!(
                    create(table, order.as_ptr(), ptr::null_mut(), 0, &mut iface),
                    S_OK
                );
                let view = iface.cast();
                put(1, b"new\0");
                put(3, b"last\0");
                assert_eq!(super::super::release(table), 1);
                let mut n = 0;
                assert_eq!(count(view, 0, &mut n), S_OK);
                assert_eq!(n, if kind == DYNAMIC { 3 } else { 2 });
                let mut marker = 0;
                assert_eq!(bookmark(view, &mut marker), S_OK);
                let mut rows = ptr::null_mut();
                assert_eq!(query_rows(view, 1, 0, &mut rows), S_OK);
                let first = ptr::read_unaligned(rows).aRow[0];
                assert_eq!(ptr::read_unaligned(first.lpProps).u4(), 1);
                let s = ptr::read_unaligned(first.lpProps.add(1))
                    .ptr0()
                    .cast::<u8>();
                assert_eq!(
                    mailbox::ansi(s).unwrap(),
                    if kind == 0 {
                        b"first".as_slice()
                    } else {
                        b"new".as_slice()
                    }
                );
                MAPIFreeBuffer(first.lpProps.cast());
                MAPIFreeBuffer(rows.cast());
                let mut p = 0;
                let mut num = 0;
                let mut den = 0;
                assert_eq!(position(view, &mut p, &mut num, &mut den), S_OK);
                assert_eq!((p, num, den), (1, 1, n));
                assert_eq!(seek(view, marker, 0, ptr::null_mut()), S_OK);
                assert_eq!(free_bookmark(view, marker), S_OK);
                assert_eq!(seek(view, marker, 0, ptr::null_mut()), INVALID_BOOKMARK);
                assert_eq!(release(view), 0);
            }
        }
    }
}
