//! Instance-local databases survive detach and retain their schema and rows.
//! Page counts are a logical quota on the in-memory value store. There is no
//! EDB file or recovery log on the host filesystem.
use super::*;
use std::collections::HashSet;

const IN_USE: i32 = -1202;
const INVALID_PATH: i32 = -1217;
const INVALID_PAGES: i32 = -1205;
const ALREADY_ATTACHED: i32 = 1007;
const OUT_OF_SPACE: i32 = -1012;
const MIN_PAGES: u32 = 256;

#[derive(Clone)]
pub(super) struct Space {
    pub(super) page_size: u32,
    pub(super) max: u32,
    // Cumulative payload offsets (one per reserved page). A page holds up
    // to page_size bytes of row values, independently of the Rust indexes.
    ends: Arc<Vec<u64>>,
}

impl Space {
    fn new(page_size: u32, max: u32) -> Result<Self, i32> {
        if max != 0 && max < MIN_PAGES {
            return Err(INVALID_PAGES);
        }
        let mut space = Self {
            page_size,
            max,
            ends: Arc::new(Vec::new()),
        };
        space.grow(MIN_PAGES)?;
        Ok(space)
    }
    fn grow(&mut self, count: u32) -> Result<u32, i32> {
        if self.max != 0 && count > self.max {
            return Err(OUT_OF_SPACE);
        }
        // Keep the in-process page directory bounded even on overcommitting hosts.
        if count > 1 << 22 {
            return Err(JET_errOutOfMemory);
        }
        if count as usize > self.ends.len() {
            let pages = Arc::make_mut(&mut self.ends);
            pages
                .try_reserve_exact(count as usize - pages.len())
                .map_err(|_| JET_errOutOfMemory)?;
            for n in pages.len() + 1..=count as usize {
                pages.push(n as u64 * self.page_size as u64);
            }
        }
        Ok(self.ends.len() as u32)
    }

    fn set_max(&mut self, max: u32) -> Result<(), i32> {
        if max != 0 && (max as usize) < self.ends.len() {
            return Err(INVALID_PAGES);
        }
        self.max = max;
        Ok(())
    }
    pub(super) fn from_saved(page_size: u32, max: u32, reserved: u32) -> Result<Self, i32> {
        if !matches!(page_size, 2048 | 4096 | 8192 | 16384 | 32768) {
            return Err(JET_errInvalidParameter);
        }
        let mut space = Self::new(page_size, max)?;
        if reserved > MIN_PAGES {
            space.grow(reserved)?;
        }
        Ok(space)
    }

    pub(super) fn compact(&mut self, payload_bytes: u64) {
        let needed = (payload_bytes.div_ceil(self.page_size as u64) as u32).max(MIN_PAGES);
        let pages = Arc::make_mut(&mut self.ends);
        pages.clear();
        for n in 1..=needed as usize {
            pages.push(n as u64 * self.page_size as u64);
        }
    }

    pub(super) fn reserved(&self) -> u32 {
        self.ends.len() as u32
    }
    pub(super) fn used_pages(&self, bytes: u64) -> u32 {
        if bytes == 0 {
            0
        } else {
            (self.ends.partition_point(|&end| end < bytes) + 1) as u32
        }
    }
}

fn bytes(row: &JetRow) -> u64 {
    row.values().flatten().map(|v| v.len() as u64).sum()
}

impl JetDatabase {
    pub(super) fn payload_size(&self) -> u64 {
        self.tables
            .values()
            .flat_map(|table| table.records.values())
            .map(bytes)
            .sum()
    }

    pub(super) fn free_pages(&self) -> u32 {
        self.space
            .reserved()
            .saturating_sub(self.space.used_pages(self.payload_size()))
    }
}

impl EsentState {
    pub(super) fn reserve_payload(
        &mut self,
        sid: usize,
        tid: usize,
        additional: u64,
    ) -> Result<(), i32> {
        let dbid = self.cursor(sid, tid)?.dbid;
        if additional == 0 || dbid == 0 {
            return Ok(());
        }
        let db = self.database(sid, dbid)?;
        let total = db
            .payload_size()
            .checked_add(additional)
            .ok_or(OUT_OF_SPACE)?;
        if total > db.space.ends.last().copied().unwrap_or(0) {
            let required = u32::try_from(total.div_ceil(db.space.page_size as u64))
                .map_err(|_| OUT_OF_SPACE)?;
            self.database_mut(sid, dbid)?.space.grow(required)?;
        }
        Ok(())
    }

    pub(super) fn reserve_row(
        &mut self,
        sid: usize,
        tid: usize,
        id: u32,
        next: &JetRow,
    ) -> Result<(), i32> {
        let old = self.table(sid, tid)?.records.get(&id).map_or(0, bytes);
        self.reserve_payload(sid, tid, bytes(next).saturating_sub(old))
    }

    pub(super) fn in_use(&self, instance: usize, key: &str) -> bool {
        self.sessions
            .values()
            .any(|s| s.instance_id == instance && s.open_dbs.values().any(|k| k == key))
    }

    fn open_db_handle(&mut self, sid: usize, key: String, flags: u32) -> u32 {
        let id = self.next_dbid;
        self.next_dbid = id.wrapping_add(1).max(1);
        let s = self.sessions.get_mut(&sid).unwrap();
        s.open_dbs.insert(id, key);
        s.db_options.insert(id, flags);
        id
    }
}

pub(super) fn filename(ptr: *const u8, wide: bool) -> Result<String, i32> {
    crate::kernel32::memory::read_terminated_text(ptr as usize, wide, 4096)
        .ok()
        .filter(|p| !p.is_empty())
        .ok_or(INVALID_PATH)
}

pub(super) unsafe fn create(
    sid: usize,
    name: *const u8,
    max: u32,
    out: *mut u32,
    flags: u32,
    wide: bool,
) -> i32 {
    if !valid_array(out, 1, true) {
        return JET_errInvalidParameter;
    }
    if flags & !(0x200 | 8) != 0 {
        return JET_errInvalidGrbit;
    }
    let path = jet_try!(filename(name, wide));
    let key = path.to_ascii_uppercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let instance = jet_try!(st.session(sid)).instance_id;
    if jet_try!(st.catalog(sid)).contains_key(&key) {
        if flags & 0x200 == 0 {
            return JET_errDatabaseDuplicate;
        }
        if st.in_use(instance, &key) {
            return IN_USE;
        }
    }
    let page_size = st.instances[&instance]
        .params_num
        .get(&64)
        .or_else(|| st.global_params_num.get(&64))
        .copied()
        .unwrap_or(4096);
    if !matches!(page_size, 2048 | 4096 | 8192 | 16384 | 32768) {
        return JET_errInvalidParameter;
    }
    let space = jet_try!(Space::new(page_size as u32, max));
    jet_try!(st.catalog_mut(sid)).insert(
        key.clone(),
        JetDatabase {
            path,
            attached: true,
            read_only: false,
            tables: HashMap::new(),
            space,
        },
    );
    out.write_unaligned(st.open_db_handle(sid, key, 0));
    JET_errSuccess
}

pub(super) unsafe fn open(
    sid: usize,
    name: *const u8,
    out: *mut u32,
    flags: u32,
    wide: bool,
) -> i32 {
    if !valid_array(out, 1, true) {
        return JET_errInvalidParameter;
    }
    if flags & !3 != 0 {
        return JET_errInvalidGrbit;
    }
    let key = jet_try!(filename(name, wide)).to_ascii_uppercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let instance = jet_try!(st.session(sid)).instance_id;
    let Some(db) = jet_try!(st.catalog(sid)).get(&key).filter(|d| d.attached) else {
        return JET_errDatabaseNotFound;
    };
    for (&other, s) in &st.sessions {
        if other != sid && s.instance_id == instance {
            for (&id, k) in &s.open_dbs {
                if *k == key {
                    if s.db_options[&id] & 2 != 0 {
                        return -1207;
                    }
                    if flags & 2 != 0 {
                        return IN_USE;
                    }
                }
            }
        }
    }
    let read_only = db.read_only;
    out.write_unaligned(st.open_db_handle(sid, key, flags | u32::from(read_only)));
    if read_only && flags & 1 == 0 {
        1813
    } else {
        JET_errSuccess
    }
}

pub(super) fn attach(sid: usize, name: *const u8, max: u32, flags: u32, wide: bool) -> i32 {
    if flags & !1 != 0 {
        return JET_errInvalidGrbit;
    }
    let path = jet_try!(filename(name, wide));
    let key = path.to_ascii_uppercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if jet_try!(st.session(sid)).depth() > 0 {
        return JET_errInTransaction;
    }
    if !jet_try!(st.catalog(sid)).contains_key(&key) {
        let mut next_id = st.next_tableid;
        let Some(loaded) = storage::try_load_from_vfs(&path, &mut next_id) else {
            return JET_errFileNotFound;
        };
        let db = jet_try!(loaded);
        st.next_tableid = next_id;
        jet_try!(st.catalog_mut(sid)).insert(key.clone(), db);
    }
    let db = jet_try!(jet_try!(st.catalog(sid))
        .get(&key)
        .ok_or(JET_errFileNotFound));
    if db.attached {
        return ALREADY_ATTACHED;
    }
    let db = jet_try!(st.catalog_mut(sid)).get_mut(&key).unwrap();
    if max != 0 {
        jet_try!(db.space.set_max(max));
    }
    db.attached = true;
    db.read_only = flags & 1 != 0;
    JET_errSuccess
}

fn detach(sid: usize, name: *const u8, flags: u32, wide: bool) -> i32 {
    if flags & !3 != 0 {
        return JET_errInvalidGrbit;
    }
    if flags != 0 {
        return -1219;
    } // JET_errForceDetachNotAllowed
    let key = if name.is_null() {
        None
    } else {
        Some(jet_try!(filename(name, wide)).to_ascii_uppercase())
    };
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let s = jet_try!(st.session(sid));
    if s.depth() > 0 {
        return JET_errInTransaction;
    }
    let catalog = jet_try!(st.catalog(sid));
    if key
        .as_ref()
        .is_some_and(|k| !catalog.get(k).is_some_and(|db| db.attached))
    {
        return JET_errDatabaseNotFound;
    }
    if catalog.iter().any(|(k, d)| {
        d.attached && key.as_ref().is_none_or(|key| key == k) && st.in_use(s.instance_id, k)
    }) {
        return IN_USE;
    }
    for (k, db) in jet_try!(st.catalog_mut(sid)) {
        if key.as_ref().is_none_or(|key| key == k) {
            db.attached = false;
        }
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetDetachDatabase2A(sid: usize, name: *const u8, flags: u32) -> i32 {
    detach(sid, name, flags, false)
}
pub unsafe extern "win64" fn JetDetachDatabase2W(sid: usize, name: *const u16, flags: u32) -> i32 {
    detach(sid, name.cast(), flags, true)
}
pub use self::JetDetachDatabase2A as JetDetachDatabase2;

pub unsafe extern "win64" fn JetSetMaxDatabaseSize(
    sid: usize,
    dbid: u32,
    pages: u32,
    flags: u32,
) -> i32 {
    if flags != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    jet_try!(jet_try!(st.database_mut(sid, dbid)).space.set_max(pages));
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGetMaxDatabaseSize(
    sid: usize,
    dbid: u32,
    pages: *mut u32,
    flags: u32,
) -> i32 {
    if flags != 0 {
        return JET_errInvalidGrbit;
    }
    if !valid_array(pages, 1, true) {
        return JET_errInvalidParameter;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    pages.write_unaligned(jet_try!(st.database(sid, dbid)).space.max);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGrowDatabase(
    sid: usize,
    dbid: u32,
    pages: u32,
    actual: *mut u32,
) -> i32 {
    if !valid_array(actual, 1, true) {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = jet_try!(st.database_mut(sid, dbid));
    actual.write_unaligned(jet_try!(db.space.grow(pages)));
    JET_errSuccess
}

unsafe fn resize(sid: usize, name: *const u8, pages: u32, actual: *mut u32, wide: bool) -> i32 {
    if !valid_array(actual, 1, true) || pages < MIN_PAGES {
        return JET_errInvalidParameter;
    }
    let key = jet_try!(filename(name, wide)).to_ascii_uppercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let session = jet_try!(st.session(sid));
    if session.depth() != 0 {
        return JET_errInTransaction;
    }
    if st.in_use(session.instance_id, &key) {
        return IN_USE;
    }
    let db = jet_try!(jet_try!(st.catalog_mut(sid))
        .get_mut(&key)
        .ok_or(JET_errFileNotFound));
    if db.attached && db.read_only {
        return JET_errPermissionDenied;
    }
    actual.write_unaligned(jet_try!(db.space.grow(pages)));
    JET_errSuccess
}

pub unsafe extern "win64" fn JetSetDatabaseSizeA(
    sid: usize,
    name: *const u8,
    pages: u32,
    actual: *mut u32,
) -> i32 {
    resize(sid, name, pages, actual, false)
}
pub unsafe extern "win64" fn JetSetDatabaseSizeW(
    sid: usize,
    name: *const u16,
    pages: u32,
    actual: *mut u32,
) -> i32 {
    resize(sid, name.cast(), pages, actual, true)
}
pub use self::JetSetDatabaseSizeA as JetSetDatabaseSize;

unsafe fn file_info(name: *const u8, out: *mut c_void, cb: u32, level: u32, wide: bool) -> i32 {
    let key = jet_try!(filename(name, wide)).to_ascii_uppercase();
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut matches = st
        .instances
        .values()
        .filter_map(|inst| inst.databases.get(&key));
    let Some(db) = matches.next() else {
        return JET_errFileNotFound;
    };
    if matches.next().is_some() {
        return JET_errDatabaseDuplicate;
    }
    match level {
        15 => jet_info_out(out, cb, u32::from(db.attached)),
        17 => jet_info_out(out, cb, db.space.page_size),
        19 => jet_info_out(out, cb, 1u32),
        _ => JET_errFeatureNotAvailable,
    }
}

pub unsafe extern "win64" fn JetGetDatabaseFileInfoA(
    name: *const u8,
    out: *mut c_void,
    cb: u32,
    level: u32,
) -> i32 {
    file_info(name, out, cb, level, false)
}
pub unsafe extern "win64" fn JetGetDatabaseFileInfoW(
    name: *const u16,
    out: *mut c_void,
    cb: u32,
    level: u32,
) -> i32 {
    file_info(name.cast(), out, cb, level, true)
}
pub use self::JetGetDatabaseFileInfoA as JetGetDatabaseFileInfo;

fn buffers() -> &'static Mutex<HashSet<usize>> {
    static OWNED: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    OWNED.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(super) unsafe fn release(ptr: *mut c_void) -> i32 {
    if !ptr.is_null() {
        if !buffers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(ptr as usize))
        {
            return JET_errInvalidParameter;
        }
        libc::free(ptr);
    }
    JET_errSuccess
}

fn text_z(value: &str, wide: bool) -> Vec<u8> {
    if wide {
        value
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        value.bytes().chain([0]).collect()
    }
}

// One allocation owns the JET_INSTANCE_INFO array, all three arrays of
// per-database pointers and all strings. The allocation outlives JetTerm.
pub(super) unsafe fn instance_array(
    count: *mut u32,
    out: *mut *mut c_void,
    wide: bool,
    instances: &[(usize, String, Vec<String>)],
) -> i32 {
    if !valid_array(count, 1, true) || !valid_array(out, 1, true) {
        return JET_errInvalidParameter;
    }
    if instances.is_empty() {
        count.write_unaligned(0);
        out.write_unaligned(std::ptr::null_mut());
        return JET_errSuccess;
    }
    let mut all = Vec::new();
    let mut names = Vec::new();
    let mut pointers = instances.len() * 6;
    for (id, name, files) in instances {
        let instance_name = if name.is_empty() {
            None
        } else {
            let n = names.len();
            names.extend(text_z(name, wide));
            Some(n)
        };
        let mut offsets = Vec::new();
        for path in files {
            offsets.push(names.len());
            names.extend(text_z(path, wide));
        }
        pointers += files.len() * 3;
        all.push((*id, instance_name, offsets));
    }
    let size = jet_try!(pointers
        .checked_mul(8)
        .and_then(|n| n.checked_add(names.len()))
        .ok_or(JET_errOutOfMemory));
    let data = libc::calloc(1, size).cast::<usize>();
    if data.is_null() {
        return JET_errOutOfMemory;
    }
    let strings = data.add(pointers).cast::<u8>();
    std::ptr::copy_nonoverlapping(names.as_ptr(), strings, names.len());
    let mut arrays = data.add(instances.len() * 6);
    for (i, (id, name, paths)) in all.into_iter().enumerate() {
        let fields = data.add(i * 6);
        fields.write_unaligned(id);
        if let Some(offset) = name {
            fields.add(1).write_unaligned(strings.add(offset) as usize);
        }
        fields.add(2).write_unaligned(paths.len());
        if !paths.is_empty() {
            for j in 0..3 {
                fields
                    .add(3 + j)
                    .write_unaligned(arrays.add(j * paths.len()) as usize);
            }
            for (i, &offset) in paths.iter().enumerate() {
                arrays.add(i).write_unaligned(strings.add(offset) as usize);
            }
            // Display names and legacy streaming file names are optional.
            arrays = arrays.add(3 * paths.len());
        }
    }
    buffers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(data as usize);
    out.write_unaligned(data.cast());
    count.write_unaligned(instances.len() as u32);
    JET_errSuccess
}

pub(super) fn active_instances(st: &EsentState) -> Vec<(usize, String, Vec<String>)> {
    let mut instances: Vec<_> = st
        .instances
        .iter()
        .filter(|(_, inst)| inst.initialized)
        .map(|(&id, inst)| {
            let mut paths: Vec<_> = inst
                .databases
                .values()
                .filter(|db| db.attached)
                .map(|db| db.path.clone())
                .collect();
            paths.sort();
            (id, inst.name.clone(), paths)
        })
        .collect();
    instances.sort_by_key(|(id, _, _)| *id);
    instances
}

unsafe fn instance_info(count: *mut u32, out: *mut *mut c_void, wide: bool) -> i32 {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let active = active_instances(&st);
    drop(st);
    instance_array(count, out, wide, &active)
}

pub unsafe extern "win64" fn JetGetInstanceInfoA(count: *mut u32, out: *mut *mut c_void) -> i32 {
    instance_info(count, out, false)
}
pub unsafe extern "win64" fn JetGetInstanceInfoW(count: *mut u32, out: *mut *mut c_void) -> i32 {
    instance_info(count, out, true)
}
pub use self::JetGetInstanceInfoA as JetGetInstanceInfo;
