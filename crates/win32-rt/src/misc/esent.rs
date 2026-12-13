// Export inventory: Wine 11.23 and Wine 12.0-rc2, dlls/esent/esent.spec
// (Wine project authors, LGPL-2.1-or-later). Wine only declares stub names
// for ESE. The in-memory implementations below follow Microsoft's ESE API
// reference and Extensible-Storage-Engine/dev/ese/published/inc/jethdr.w.
//! `esent.dll`: Windows Extensible Storage Engine (ESE / JET Blue) runtime.
//!
//! Provides real instance, session, transaction, database, table, column, and
//! cursor/record management (`JetCreateInstance*`, `JetInit*`, `JetTerm*`,
//! `JetBeginSession*`, `JetEndSession`, `JetGetVersion`,
//! `JetSetSystemParameter*`, `JetGetSystemParameter*`, `JetCreateDatabase*`,
//! `JetAttachDatabase*`, `JetOpenDatabase*`, `JetCloseDatabase`,
//! `JetCreateTable*`, `JetOpenTable*`, `JetCloseTable`, `JetAddColumn*`,
//! `JetPrepareUpdate`, `JetSetColumn`, `JetUpdate`, `JetRetrieveColumn`,
//! `JetMove`, `JetDelete`, `JetBeginTransaction*`, `JetCommitTransaction`,
//! `JetRollback`, etc.).

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use crate::strings::{
    read_ansi_z, read_wide_z, to_wide_z, write_ansi_bytes_out, write_ansi_z, write_wide_bytes_out,
    write_wide_z,
};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// JET types & error codes (esent.h)
// ---------------------------------------------------------------------------

pub type JET_ERR = i32;
pub type JET_INSTANCE = usize;
pub type JET_SESID = usize;
pub type JET_DBID = u32;
pub type JET_TABLEID = usize;
pub type JET_COLUMNID = u32;
pub type JET_GRBIT = u32;

pub const JET_instanceNil: JET_INSTANCE = usize::MAX;
pub const JET_sesidNil: JET_SESID = usize::MAX;
pub const JET_dbidNil: JET_DBID = u32::MAX;
pub const JET_tableidNil: JET_TABLEID = usize::MAX;

pub const JET_errSuccess: JET_ERR = 0;
pub const JET_wrnBufferTruncated: JET_ERR = 1006;
pub const JET_wrnColumnNull: JET_ERR = 1004;

pub const JET_errFeatureNotAvailable: JET_ERR = -1001;
pub const JET_errInvalidName: JET_ERR = -1002;
pub const JET_errInvalidGrbit: JET_ERR = -900;
pub const JET_errPermissionDenied: JET_ERR = -1809;
pub const JET_errQueryNotSupported: JET_ERR = -1034;
pub const JET_errBufferTooSmall: JET_ERR = -1038;
pub const JET_errInvalidBufferSize: JET_ERR = -1047;
pub const JET_errSesidTableIdMismatch: JET_ERR = -1114;
pub const JET_errInTransaction: JET_ERR = -1108;
pub const JET_errInvalidParameter: JET_ERR = -1003;
pub const JET_errInvalidSesid: JET_ERR = -1104;
pub const JET_errInvalidDatabaseId: JET_ERR = -1010;
pub const JET_errInvalidTableId: JET_ERR = -1310;
pub const JET_errInvalidInstance: JET_ERR = -1115;
pub const JET_errInstanceNameInUse: JET_ERR = -1086;
pub const JET_errAlreadyInitialized: JET_ERR = -1030;
pub const JET_errNotInitialized: JET_ERR = -1029;
pub const JET_errDatabaseDuplicate: JET_ERR = -1201;
pub const JET_errDatabaseNotFound: JET_ERR = -1203;
pub const JET_errTableDuplicate: JET_ERR = -1303;
pub const JET_errObjectNotFound: JET_ERR = -1305;
pub const JET_errColumnNotFound: JET_ERR = -1507;
pub const JET_errColumnDuplicate: JET_ERR = -1508;
pub const JET_errColumnTooBig: JET_ERR = -1506;
pub const JET_errNoCurrentRecord: JET_ERR = -1603;
pub const JET_errRecordNotFound: JET_ERR = -1601;
pub const JET_errAlreadyPrepared: JET_ERR = -1607;
pub const JET_errUpdateNotPrepared: JET_ERR = -1609;
pub const JET_errNotInTransaction: JET_ERR = -1054;
pub const JET_errFileNotFound: JET_ERR = -1811;

pub const JET_prepInsert: u32 = 0;
pub const JET_prepReplace: u32 = 2;
pub const JET_prepCancel: u32 = 3;
pub const JET_prepReplaceNoLock: u32 = 4;

pub const JET_MoveFirst: i32 = i32::MIN;
pub const JET_MovePrevious: i32 = -1;
pub const JET_MoveNext: i32 = 1;
pub const JET_MoveLast: i32 = i32::MAX;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct JET_COLUMNDEF {
    pub cbStruct: u32,
    pub columnid: JET_COLUMNID,
    pub coltyp: u32,
    pub wCountry: u16,
    pub langid: u16,
    pub cp: u16,
    pub wCollate: u16,
    pub cbMax: u32,
    pub grbit: JET_GRBIT,
}

// JET_COLUMNBASE_A/W have the same prefix as JET_COLUMNDEF. Their fixed
// name buffers are 256 characters each, independent of JET_cbNameMost.
#[repr(C)]
struct JetColumnBase<T> {
    def: JET_COLUMNDEF,
    table: [T; 256],
    column: [T; 256],
}

#[repr(C)]
struct JetObjectInfo {
    cb_struct: u32,
    objtyp: u32,
    dt_create: f64,
    dt_update: f64,
    grbit: u32,
    flags: u32,
    records: u32,
    pages: u32,
}

const _: () = {
    assert!(size_of::<JET_COLUMNDEF>() == 28);
    assert!(size_of::<JetColumnBase<u8>>() == 540);
    assert!(size_of::<JetColumnBase<u16>>() == 1052);
    assert!(size_of::<JetObjectInfo>() == 40);
};

// ---------------------------------------------------------------------------
// In-memory ESE engine state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct JetColumn {
    name: String,
    def: JET_COLUMNDEF,
    default_val: Option<Vec<u8>>,
}

#[derive(Clone)]
struct JetTable {
    name: String,
    next_col_id: JET_COLUMNID,
    columns: Vec<JetColumn>,
    records: Vec<BTreeMap<JET_COLUMNID, Vec<u8>>>,
}

impl JetTable {
    fn new(name: String) -> Self {
        Self {
            name,
            next_col_id: 1,
            columns: Vec::new(),
            records: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct JetDatabase {
    path: String,
    tables: HashMap<String, JetTable>, // lowercased name -> table
}

struct JetInstance {
    name: String,
    #[allow(dead_code)]
    display_name: String,
    initialized: bool,
    params_num: HashMap<u32, usize>,
    params_str: HashMap<u32, String>,
    databases: HashMap<String, JetDatabase>, // uppercased path -> db
}

struct JetSession {
    instance_id: JET_INSTANCE,
    tx_depth: u32,
    open_dbs: HashMap<JET_DBID, String>, // dbid -> uppercased path
    context: usize,
}

struct JetCursor {
    sesid: JET_SESID,
    dbid: JET_DBID,
    table_key: String,
    read_only: bool,
    opened_at: u32,
    pos: Option<usize>, // current record index
    pending_update: Option<(u32, BTreeMap<JET_COLUMNID, Vec<u8>>)>,
    search_key: Vec<u8>,
}

struct EsentState {
    next_instance: JET_INSTANCE,
    next_sesid: JET_SESID,
    next_dbid: JET_DBID,
    next_tableid: JET_TABLEID,
    default_instance: Option<JET_INSTANCE>,
    global_params_num: HashMap<u32, usize>,
    global_params_str: HashMap<u32, String>,
    instances: HashMap<JET_INSTANCE, JetInstance>,
    sessions: HashMap<JET_SESID, JetSession>,
    cursors: HashMap<JET_TABLEID, JetCursor>,
}

impl EsentState {
    fn new() -> Self {
        Self {
            next_instance: 0xE5E0_0001,
            next_sesid: 0xE5E1_0001,
            next_dbid: 1,
            next_tableid: 0xE5E2_0001,
            default_instance: None,
            global_params_num: HashMap::new(),
            global_params_str: HashMap::new(),
            instances: HashMap::new(),
            sessions: HashMap::new(),
            cursors: HashMap::new(),
        }
    }

    fn resolve_instance(&self, inst: JET_INSTANCE) -> Option<JET_INSTANCE> {
        if inst == 0 || inst == JET_instanceNil {
            self.default_instance
        } else if self.instances.contains_key(&inst) {
            Some(inst)
        } else {
            None
        }
    }

    fn session(&self, sesid: JET_SESID) -> Result<&JetSession, JET_ERR> {
        self.sessions.get(&sesid).ok_or(JET_errInvalidSesid)
    }

    fn database(&self, sesid: JET_SESID, dbid: JET_DBID) -> Result<&JetDatabase, JET_ERR> {
        let session = self.session(sesid)?;
        let key = session.open_dbs.get(&dbid).ok_or(JET_errInvalidDatabaseId)?;
        self.instances
            .get(&session.instance_id)
            .and_then(|instance| instance.databases.get(key))
            .ok_or(JET_errInvalidDatabaseId)
    }

    fn cursor(&self, sesid: JET_SESID, tableid: JET_TABLEID) -> Result<&JetCursor, JET_ERR> {
        self.session(sesid)?;
        let cursor = self.cursors.get(&tableid).ok_or(JET_errInvalidTableId)?;
        if cursor.sesid != sesid {
            return Err(JET_errSesidTableIdMismatch);
        }
        Ok(cursor)
    }

    fn table(&self, sesid: JET_SESID, tableid: JET_TABLEID) -> Result<&JetTable, JET_ERR> {
        let cursor = self.cursor(sesid, tableid)?;
        self.database(sesid, cursor.dbid)?
            .tables
            .get(&cursor.table_key)
            .ok_or(JET_errInvalidTableId)
    }

    fn table_mut(&mut self, sesid: JET_SESID, tableid: JET_TABLEID) -> Result<&mut JetTable, JET_ERR> {
        let cursor = self.cursor(sesid, tableid)?;
        if cursor.read_only {
            return Err(JET_errPermissionDenied);
        }
        let cursor = &self.cursors[&tableid];
        let session = &self.sessions[&sesid];
        let key = session.open_dbs.get(&cursor.dbid).ok_or(JET_errInvalidDatabaseId)?;
        self.instances
            .get_mut(&session.instance_id)
            .and_then(|instance| instance.databases.get_mut(key))
            .ok_or(JET_errInvalidDatabaseId)?
            .tables
            .get_mut(&cursor.table_key)
            .ok_or(JET_errInvalidTableId)
    }
}

fn esent_state() -> &'static Mutex<EsentState> {
    static STATE: OnceLock<Mutex<EsentState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(EsentState::new()))
}

// ---------------------------------------------------------------------------
// Instance & System Parameter APIs
// ---------------------------------------------------------------------------

fn create_instance_inner(
    name: String,
    display: String,
) -> Result<JET_INSTANCE, JET_ERR> {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if !name.is_empty()
        && st
            .instances
            .values()
            .any(|i| i.name.eq_ignore_ascii_case(&name))
    {
        return Err(JET_errInstanceNameInUse);
    }
    let id = st.next_instance;
    st.next_instance = st.next_instance.wrapping_add(1).max(1);
    st.instances.insert(
        id,
        JetInstance {
            name,
            display_name: display,
            initialized: false,
            params_num: HashMap::new(),
            params_str: HashMap::new(),
            databases: HashMap::new(),
        },
    );
    if st.default_instance.is_none() {
        st.default_instance = Some(id);
    }
    Ok(id)
}

pub unsafe extern "win64" fn JetCreateInstance2W(
    pinstance: *mut JET_INSTANCE,
    sz_instance_name: LPCWSTR,
    sz_display_name: LPCWSTR,
    _grbit: JET_GRBIT,
) -> JET_ERR {
    if pinstance.is_null() {
        return JET_errInvalidParameter;
    }
    let name = if sz_instance_name.is_null() {
        String::new()
    } else {
        read_wide_z(sz_instance_name, 1024)
    };
    let disp = if sz_display_name.is_null() {
        name.clone()
    } else {
        read_wide_z(sz_display_name, 1024)
    };
    match create_instance_inner(name, disp) {
        Ok(id) => {
            std::ptr::write_unaligned(pinstance, id);
            JET_errSuccess
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn JetCreateInstance2A(
    pinstance: *mut JET_INSTANCE,
    sz_instance_name: LPCSTR,
    sz_display_name: LPCSTR,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if pinstance.is_null() {
        return JET_errInvalidParameter;
    }
    let wn = (!sz_instance_name.is_null()).then(|| to_wide_z(&read_ansi_z(sz_instance_name, 1024)));
    let wd = (!sz_display_name.is_null()).then(|| to_wide_z(&read_ansi_z(sz_display_name, 1024)));
    JetCreateInstance2W(
        pinstance,
        wn.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        wd.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        grbit,
    )
}

pub unsafe extern "win64" fn JetCreateInstance2(
    pinstance: *mut JET_INSTANCE,
    sz_instance_name: LPCSTR,
    sz_display_name: LPCSTR,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetCreateInstance2A(pinstance, sz_instance_name, sz_display_name, grbit)
}

pub unsafe extern "win64" fn JetCreateInstanceW(
    pinstance: *mut JET_INSTANCE,
    sz_instance_name: LPCWSTR,
) -> JET_ERR {
    JetCreateInstance2W(pinstance, sz_instance_name, sz_instance_name, 0)
}

pub unsafe extern "win64" fn JetCreateInstanceA(
    pinstance: *mut JET_INSTANCE,
    sz_instance_name: LPCSTR,
) -> JET_ERR {
    JetCreateInstance2A(pinstance, sz_instance_name, sz_instance_name, 0)
}

pub unsafe extern "win64" fn JetCreateInstance(
    pinstance: *mut JET_INSTANCE,
    sz_instance_name: LPCSTR,
) -> JET_ERR {
    JetCreateInstanceA(pinstance, sz_instance_name)
}

pub unsafe extern "win64" fn JetInit3W(
    pinstance: *mut JET_INSTANCE,
    _prst_info: *mut c_void,
    _grbit: JET_GRBIT,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let req = if pinstance.is_null() {
        0
    } else {
        std::ptr::read_unaligned(pinstance)
    };
    let inst_id = if let Some(existing) = st.resolve_instance(req) {
        existing
    } else {
        let id = st.next_instance;
        st.next_instance = st.next_instance.wrapping_add(1).max(1);
        st.instances.insert(
            id,
            JetInstance {
                name: "default".to_string(),
                display_name: "default".to_string(),
                initialized: false,
                params_num: HashMap::new(),
                params_str: HashMap::new(),
                databases: HashMap::new(),
            },
        );
        st.default_instance = Some(id);
        id
    };
    if let Some(inst) = st.instances.get_mut(&inst_id) {
        inst.initialized = true;
    }
    if !pinstance.is_null() {
        std::ptr::write_unaligned(pinstance, inst_id);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetInit3A(
    pinstance: *mut JET_INSTANCE,
    prst_info: *mut c_void,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetInit3W(pinstance, prst_info, grbit)
}

pub unsafe extern "win64" fn JetInit3(
    pinstance: *mut JET_INSTANCE,
    prst_info: *mut c_void,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetInit3A(pinstance, prst_info, grbit)
}

pub unsafe extern "win64" fn JetInit2(
    pinstance: *mut JET_INSTANCE,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetInit3W(pinstance, std::ptr::null_mut(), grbit)
}

pub unsafe extern "win64" fn JetInit(pinstance: *mut JET_INSTANCE) -> JET_ERR {
    JetInit2(pinstance, 0)
}

pub unsafe extern "win64" fn JetTerm2(instance: JET_INSTANCE, _grbit: JET_GRBIT) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = st.resolve_instance(instance) else {
        return JET_errSuccess;
    };
    st.instances.remove(&id);
    let dead_sessions: Vec<JET_SESID> = st
        .sessions
        .iter()
        .filter(|(_, s)| s.instance_id == id)
        .map(|(&k, _)| k)
        .collect();
    for sid in &dead_sessions {
        st.sessions.remove(sid);
    }
    st.cursors.retain(|_, c| !dead_sessions.contains(&c.sesid));
    if st.default_instance == Some(id) {
        st.default_instance = st.instances.keys().next().copied();
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetTerm(instance: JET_INSTANCE) -> JET_ERR {
    JetTerm2(instance, 0)
}

pub unsafe extern "win64" fn JetSetSystemParameterW(
    pinstance: *mut JET_INSTANCE,
    _sesid: JET_SESID,
    paramid: u32,
    lparam: usize,
    sz_param: LPCWSTR,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let sval = (!sz_param.is_null()).then(|| read_wide_z(sz_param, 4096));
    let inst_id = if pinstance.is_null() {
        None
    } else {
        let raw = std::ptr::read_unaligned(pinstance);
        st.resolve_instance(raw)
    };
    if let Some(id) = inst_id {
        if let Some(inst) = st.instances.get_mut(&id) {
            inst.params_num.insert(paramid, lparam);
            if let Some(s) = sval {
                inst.params_str.insert(paramid, s);
            }
            return JET_errSuccess;
        }
    }
    st.global_params_num.insert(paramid, lparam);
    if let Some(s) = sval {
        st.global_params_str.insert(paramid, s);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetSetSystemParameterA(
    pinstance: *mut JET_INSTANCE,
    sesid: JET_SESID,
    paramid: u32,
    lparam: usize,
    sz_param: LPCSTR,
) -> JET_ERR {
    let ws = (!sz_param.is_null()).then(|| to_wide_z(&read_ansi_z(sz_param, 4096)));
    JetSetSystemParameterW(
        pinstance,
        sesid,
        paramid,
        lparam,
        ws.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
    )
}

pub unsafe extern "win64" fn JetSetSystemParameter(
    pinstance: *mut JET_INSTANCE,
    sesid: JET_SESID,
    paramid: u32,
    lparam: usize,
    sz_param: LPCSTR,
) -> JET_ERR {
    JetSetSystemParameterA(pinstance, sesid, paramid, lparam, sz_param)
}

pub unsafe extern "win64" fn JetGetSystemParameterW(
    instance: JET_INSTANCE,
    _sesid: JET_SESID,
    paramid: u32,
    plparam: *mut usize,
    sz_param: LPWSTR,
    cb_max: u32,
) -> JET_ERR {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let (nval, sval) = if let Some(id) = st.resolve_instance(instance) {
        let inst = &st.instances[&id];
        (
            inst.params_num
                .get(&paramid)
                .or_else(|| st.global_params_num.get(&paramid))
                .copied(),
            inst.params_str
                .get(&paramid)
                .or_else(|| st.global_params_str.get(&paramid))
                .cloned(),
        )
    } else {
        (
            st.global_params_num.get(&paramid).copied(),
            st.global_params_str.get(&paramid).cloned(),
        )
    };
    drop(st);
    if !plparam.is_null() {
        std::ptr::write_unaligned(plparam, nval.unwrap_or(0));
    }
    if !sz_param.is_null() && cb_max >= 2 {
        let s = sval.unwrap_or_default();
        write_wide_z(sz_param, (cb_max / 2) as usize, &s);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGetSystemParameterA(
    instance: JET_INSTANCE,
    _sesid: JET_SESID,
    paramid: u32,
    plparam: *mut usize,
    sz_param: LPSTR,
    cb_max: u32,
) -> JET_ERR {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let (nval, sval) = if let Some(id) = st.resolve_instance(instance) {
        let inst = &st.instances[&id];
        (
            inst.params_num
                .get(&paramid)
                .or_else(|| st.global_params_num.get(&paramid))
                .copied(),
            inst.params_str
                .get(&paramid)
                .or_else(|| st.global_params_str.get(&paramid))
                .cloned(),
        )
    } else {
        (
            st.global_params_num.get(&paramid).copied(),
            st.global_params_str.get(&paramid).cloned(),
        )
    };
    drop(st);
    if !plparam.is_null() {
        std::ptr::write_unaligned(plparam, nval.unwrap_or(0));
    }
    if !sz_param.is_null() && cb_max >= 1 {
        let s = sval.unwrap_or_default();
        write_ansi_z(sz_param, cb_max as usize, &s);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGetSystemParameter(
    instance: JET_INSTANCE,
    sesid: JET_SESID,
    paramid: u32,
    plparam: *mut usize,
    sz_param: LPSTR,
    cb_max: u32,
) -> JET_ERR {
    JetGetSystemParameterA(instance, sesid, paramid, plparam, sz_param, cb_max)
}

// ---------------------------------------------------------------------------
// Session, Version, and Transaction APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn JetBeginSessionW(
    instance: JET_INSTANCE,
    psesid: *mut JET_SESID,
    _sz_user_name: LPCWSTR,
    _sz_password: LPCWSTR,
) -> JET_ERR {
    if psesid.is_null() {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = st.resolve_instance(instance) else {
        return JET_errNotInitialized;
    };
    if !st.instances[&id].initialized {
        return JET_errNotInitialized;
    }
    let sid = st.next_sesid;
    st.next_sesid = st.next_sesid.wrapping_add(1).max(1);
    st.sessions.insert(
        sid,
        JetSession {
            instance_id: id,
            tx_depth: 0,
            open_dbs: HashMap::new(),
            context: 0,
        },
    );
    std::ptr::write_unaligned(psesid, sid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetBeginSessionA(
    instance: JET_INSTANCE,
    psesid: *mut JET_SESID,
    _sz_user_name: LPCSTR,
    _sz_password: LPCSTR,
) -> JET_ERR {
    JetBeginSessionW(instance, psesid, std::ptr::null(), std::ptr::null())
}

pub unsafe extern "win64" fn JetBeginSession(
    instance: JET_INSTANCE,
    psesid: *mut JET_SESID,
    sz_user_name: LPCSTR,
    sz_password: LPCSTR,
) -> JET_ERR {
    JetBeginSessionA(instance, psesid, sz_user_name, sz_password)
}

pub unsafe extern "win64" fn JetDupSession(
    sesid: JET_SESID,
    psesid: *mut JET_SESID,
) -> JET_ERR {
    if psesid.is_null() {
        return JET_errInvalidParameter;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst_id) = st.sessions.get(&sesid).map(|s| s.instance_id) else {
        return JET_errInvalidSesid;
    };
    let sid = st.next_sesid;
    st.next_sesid = st.next_sesid.wrapping_add(1).max(1);
    st.sessions.insert(
        sid,
        JetSession {
            instance_id: inst_id,
            tx_depth: 0,
            open_dbs: HashMap::new(),
            context: 0,
        },
    );
    std::ptr::write_unaligned(psesid, sid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetEndSession(sesid: JET_SESID, _grbit: JET_GRBIT) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.sessions.remove(&sesid).is_none() {
        return JET_errInvalidSesid;
    }
    st.cursors.retain(|_, c| c.sesid != sesid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetGetVersion(sesid: JET_SESID, pw_version: *mut u32) -> JET_ERR {
    if pw_version.is_null() {
        return JET_errInvalidParameter;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&sesid) {
        return JET_errInvalidSesid;
    }
    drop(st);
    // Windows 10/11 ESE version word (0x0500_0000 = JET Blue 5.x).
    std::ptr::write_unaligned(pw_version, 0x0500_0000);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetSetSessionContext(sesid: JET_SESID, context: usize) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.sessions.get_mut(&sesid) else {
        return JET_errInvalidSesid;
    };
    s.context = context;
    JET_errSuccess
}

pub unsafe extern "win64" fn JetResetSessionContext(sesid: JET_SESID) -> JET_ERR {
    JetSetSessionContext(sesid, 0)
}

pub unsafe extern "win64" fn JetBeginTransaction(sesid: JET_SESID) -> JET_ERR {
    JetBeginTransaction2(sesid, 0)
}

pub unsafe extern "win64" fn JetBeginTransaction2(sesid: JET_SESID, _grbit: JET_GRBIT) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.sessions.get_mut(&sesid) else {
        return JET_errInvalidSesid;
    };
    s.tx_depth += 1;
    JET_errSuccess
}

pub unsafe extern "win64" fn JetCommitTransaction(sesid: JET_SESID, _grbit: JET_GRBIT) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.sessions.get_mut(&sesid) else {
        return JET_errInvalidSesid;
    };
    if s.tx_depth == 0 {
        return JET_errNotInTransaction;
    }
    s.tx_depth -= 1;
    let depth = s.tx_depth;
    for c in st.cursors.values_mut().filter(|c| c.sesid == sesid) {
        c.opened_at = c.opened_at.min(depth);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetRollback(sesid: JET_SESID, grbit: JET_GRBIT) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.sessions.get_mut(&sesid) else {
        return JET_errInvalidSesid;
    };
    if s.tx_depth == 0 {
        return JET_errNotInTransaction;
    }
    s.tx_depth = if grbit & 1 != 0 { 0 } else { s.tx_depth - 1 }; // JET_bitRollbackAll
    let depth = s.tx_depth;
    st.cursors.retain(|_, c| c.sesid != sesid || c.opened_at <= depth);
    JET_errSuccess
}

// ---------------------------------------------------------------------------
// Database, Table, Column, and Record Cursor APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn JetCreateDatabase2W(
    sesid: JET_SESID,
    sz_filename: LPCWSTR,
    _cpg_db_size_max: u32,
    pdbid: *mut JET_DBID,
    _grbit: JET_GRBIT,
) -> JET_ERR {
    if sz_filename.is_null() || pdbid.is_null() {
        return JET_errInvalidParameter;
    }
    let path = read_wide_z(sz_filename, 4096);
    let key = path.to_ascii_uppercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst_id) = st.sessions.get(&sesid).map(|s| s.instance_id) else {
        return JET_errInvalidSesid;
    };
    let inst = st.instances.get_mut(&inst_id).unwrap();
    inst.databases.insert(
        key.clone(),
        JetDatabase {
            path,
            tables: HashMap::new(),
        },
    );
    let dbid = st.next_dbid;
    st.next_dbid = st.next_dbid.wrapping_add(1).max(1);
    st.sessions.get_mut(&sesid).unwrap().open_dbs.insert(dbid, key);
    std::ptr::write_unaligned(pdbid, dbid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetCreateDatabase2A(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
    cpg_db_size_max: u32,
    pdbid: *mut JET_DBID,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if sz_filename.is_null() {
        return JET_errInvalidParameter;
    }
    let w = to_wide_z(&read_ansi_z(sz_filename, 4096));
    JetCreateDatabase2W(sesid, w.as_ptr(), cpg_db_size_max, pdbid, grbit)
}

pub unsafe extern "win64" fn JetCreateDatabase2(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
    cpg_db_size_max: u32,
    pdbid: *mut JET_DBID,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetCreateDatabase2A(sesid, sz_filename, cpg_db_size_max, pdbid, grbit)
}

pub unsafe extern "win64" fn JetCreateDatabaseW(
    sesid: JET_SESID,
    sz_filename: LPCWSTR,
    _sz_connect: LPCWSTR,
    pdbid: *mut JET_DBID,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetCreateDatabase2W(sesid, sz_filename, 0, pdbid, grbit)
}

pub unsafe extern "win64" fn JetCreateDatabaseA(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
    _sz_connect: LPCSTR,
    pdbid: *mut JET_DBID,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetCreateDatabase2A(sesid, sz_filename, 0, pdbid, grbit)
}

pub unsafe extern "win64" fn JetCreateDatabase(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
    sz_connect: LPCSTR,
    pdbid: *mut JET_DBID,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetCreateDatabaseA(sesid, sz_filename, sz_connect, pdbid, grbit)
}

pub unsafe extern "win64" fn JetAttachDatabase2W(
    sesid: JET_SESID,
    sz_filename: LPCWSTR,
    _cpg_db_size_max: u32,
    _grbit: JET_GRBIT,
) -> JET_ERR {
    if sz_filename.is_null() {
        return JET_errInvalidParameter;
    }
    let path = read_wide_z(sz_filename, 4096);
    let key = path.to_ascii_uppercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst_id) = st.sessions.get(&sesid).map(|s| s.instance_id) else {
        return JET_errInvalidSesid;
    };
    let inst = st.instances.get_mut(&inst_id).unwrap();
    if !inst.databases.contains_key(&key) {
        return JET_errFileNotFound;
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetAttachDatabase2A(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
    cpg_db_size_max: u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if sz_filename.is_null() {
        return JET_errInvalidParameter;
    }
    let w = to_wide_z(&read_ansi_z(sz_filename, 4096));
    JetAttachDatabase2W(sesid, w.as_ptr(), cpg_db_size_max, grbit)
}

pub unsafe extern "win64" fn JetAttachDatabase2(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
    cpg_db_size_max: u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetAttachDatabase2A(sesid, sz_filename, cpg_db_size_max, grbit)
}

pub unsafe extern "win64" fn JetAttachDatabaseW(
    sesid: JET_SESID,
    sz_filename: LPCWSTR,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetAttachDatabase2W(sesid, sz_filename, 0, grbit)
}

pub unsafe extern "win64" fn JetAttachDatabaseA(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetAttachDatabase2A(sesid, sz_filename, 0, grbit)
}

pub unsafe extern "win64" fn JetAttachDatabase(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetAttachDatabaseA(sesid, sz_filename, grbit)
}

pub unsafe extern "win64" fn JetDetachDatabaseW(
    sesid: JET_SESID,
    sz_filename: LPCWSTR,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst_id) = st.sessions.get(&sesid).map(|s| s.instance_id) else {
        return JET_errInvalidSesid;
    };
    let inst = st.instances.get_mut(&inst_id).unwrap();
    if sz_filename.is_null() {
        inst.databases.clear();
    } else {
        let key = read_wide_z(sz_filename, 4096).to_ascii_uppercase();
        inst.databases.remove(&key);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetDetachDatabaseA(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
) -> JET_ERR {
    if sz_filename.is_null() {
        return JetDetachDatabaseW(sesid, std::ptr::null());
    }
    let w = to_wide_z(&read_ansi_z(sz_filename, 4096));
    JetDetachDatabaseW(sesid, w.as_ptr())
}

pub unsafe extern "win64" fn JetDetachDatabase(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
) -> JET_ERR {
    JetDetachDatabaseA(sesid, sz_filename)
}

pub unsafe extern "win64" fn JetOpenDatabaseW(
    sesid: JET_SESID,
    sz_filename: LPCWSTR,
    _sz_connect: LPCWSTR,
    pdbid: *mut JET_DBID,
    _grbit: JET_GRBIT,
) -> JET_ERR {
    if sz_filename.is_null() || pdbid.is_null() {
        return JET_errInvalidParameter;
    }
    let key = read_wide_z(sz_filename, 4096).to_ascii_uppercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst_id) = st.sessions.get(&sesid).map(|s| s.instance_id) else {
        return JET_errInvalidSesid;
    };
    if !st.instances[&inst_id].databases.contains_key(&key) {
        return JET_errDatabaseNotFound;
    }
    let dbid = st.next_dbid;
    st.next_dbid = st.next_dbid.wrapping_add(1).max(1);
    st.sessions.get_mut(&sesid).unwrap().open_dbs.insert(dbid, key);
    std::ptr::write_unaligned(pdbid, dbid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetOpenDatabaseA(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
    _sz_connect: LPCSTR,
    pdbid: *mut JET_DBID,
    grbit: JET_GRBIT,
) -> JET_ERR {
    if sz_filename.is_null() {
        return JET_errInvalidParameter;
    }
    let w = to_wide_z(&read_ansi_z(sz_filename, 4096));
    JetOpenDatabaseW(sesid, w.as_ptr(), std::ptr::null(), pdbid, grbit)
}

pub unsafe extern "win64" fn JetOpenDatabase(
    sesid: JET_SESID,
    sz_filename: LPCSTR,
    sz_connect: LPCSTR,
    pdbid: *mut JET_DBID,
    grbit: JET_GRBIT,
) -> JET_ERR {
    JetOpenDatabaseA(sesid, sz_filename, sz_connect, pdbid, grbit)
}

pub unsafe extern "win64" fn JetCloseDatabase(
    sesid: JET_SESID,
    dbid: JET_DBID,
    _grbit: JET_GRBIT,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.sessions.get_mut(&sesid) else {
        return JET_errInvalidSesid;
    };
    if s.open_dbs.remove(&dbid).is_none() {
        return JET_errInvalidDatabaseId;
    }
    st.cursors.retain(|_, c| c.sesid != sesid || c.dbid != dbid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetCreateTableW(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCWSTR,
    _l_pages: u32,
    _l_density: u32,
    ptableid: *mut JET_TABLEID,
) -> JET_ERR {
    if sz_table_name.is_null() || ptableid.is_null() {
        return JET_errInvalidParameter;
    }
    let tname = read_wide_z(sz_table_name, 1024);
    let tkey = tname.to_ascii_lowercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let (inst_id, db_key) = match st.sessions.get(&sesid) {
        Some(s) => match s.open_dbs.get(&dbid) {
            Some(k) => (s.instance_id, k.clone()),
            None => return JET_errInvalidDatabaseId,
        },
        None => return JET_errInvalidSesid,
    };
    let db = st
        .instances
        .get_mut(&inst_id)
        .and_then(|i| i.databases.get_mut(&db_key));
    let Some(db) = db else {
        return JET_errInvalidDatabaseId;
    };
    if db.tables.contains_key(&tkey) {
        return JET_errTableDuplicate;
    }
    db.tables.insert(tkey.clone(), JetTable::new(tname));
    let tid = st.next_tableid;
    st.next_tableid = st.next_tableid.wrapping_add(1).max(1);
    let opened_at = st.sessions[&sesid].tx_depth;
    st.cursors.insert(
        tid,
        JetCursor {
            sesid,
            dbid,
            table_key: tkey,
            read_only: false,
            opened_at,
            pos: None,
            pending_update: None,
            search_key: Vec::new(),
        },
    );
    std::ptr::write_unaligned(ptableid, tid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetCreateTableA(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCSTR,
    l_pages: u32,
    l_density: u32,
    ptableid: *mut JET_TABLEID,
) -> JET_ERR {
    if sz_table_name.is_null() {
        return JET_errInvalidParameter;
    }
    let w = to_wide_z(&read_ansi_z(sz_table_name, 1024));
    JetCreateTableW(sesid, dbid, w.as_ptr(), l_pages, l_density, ptableid)
}

pub unsafe extern "win64" fn JetCreateTable(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCSTR,
    l_pages: u32,
    l_density: u32,
    ptableid: *mut JET_TABLEID,
) -> JET_ERR {
    JetCreateTableA(sesid, dbid, sz_table_name, l_pages, l_density, ptableid)
}

pub unsafe extern "win64" fn JetOpenTableW(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCWSTR,
    _pv_parameters: *const c_void,
    _cb_parameters: u32,
    grbit: JET_GRBIT,
    ptableid: *mut JET_TABLEID,
) -> JET_ERR {
    if sz_table_name.is_null() || ptableid.is_null() {
        return JET_errInvalidParameter;
    }
    let tkey = read_wide_z(sz_table_name, 1024).to_ascii_lowercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let (inst_id, db_key) = match st.sessions.get(&sesid) {
        Some(s) => match s.open_dbs.get(&dbid) {
            Some(k) => (s.instance_id, k.clone()),
            None => return JET_errInvalidDatabaseId,
        },
        None => return JET_errInvalidSesid,
    };
    let has_rows = match st
        .instances
        .get(&inst_id)
        .and_then(|i| i.databases.get(&db_key))
        .and_then(|d| d.tables.get(&tkey))
    {
        Some(t) => !t.records.is_empty(),
        None => return JET_errObjectNotFound,
    };
    let tid = st.next_tableid;
    st.next_tableid = st.next_tableid.wrapping_add(1).max(1);
    let opened_at = st.sessions[&sesid].tx_depth;
    st.cursors.insert(
        tid,
        JetCursor {
            sesid,
            dbid,
            table_key: tkey,
            read_only: grbit & 4 != 0, // JET_bitTableReadOnly
            opened_at,
            pos: if has_rows { Some(0) } else { None },
            pending_update: None,
            search_key: Vec::new(),
        },
    );
    std::ptr::write_unaligned(ptableid, tid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetOpenTableA(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCSTR,
    pv_parameters: *const c_void,
    cb_parameters: u32,
    grbit: JET_GRBIT,
    ptableid: *mut JET_TABLEID,
) -> JET_ERR {
    if sz_table_name.is_null() {
        return JET_errInvalidParameter;
    }
    let w = to_wide_z(&read_ansi_z(sz_table_name, 1024));
    JetOpenTableW(sesid, dbid, w.as_ptr(), pv_parameters, cb_parameters, grbit, ptableid)
}

pub unsafe extern "win64" fn JetOpenTable(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCSTR,
    pv_parameters: *const c_void,
    cb_parameters: u32,
    grbit: JET_GRBIT,
    ptableid: *mut JET_TABLEID,
) -> JET_ERR {
    JetOpenTableA(sesid, dbid, sz_table_name, pv_parameters, cb_parameters, grbit, ptableid)
}

pub unsafe extern "win64" fn JetCloseTable(sesid: JET_SESID, tableid: JET_TABLEID) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(err) = st.cursor(sesid, tableid) {
        return err;
    }
    st.cursors.remove(&tableid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetDeleteTableW(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCWSTR,
) -> JET_ERR {
    if sz_table_name.is_null() {
        return JET_errInvalidParameter;
    }
    let tkey = read_wide_z(sz_table_name, 1024).to_ascii_lowercase();
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let (inst_id, db_key) = match st.sessions.get(&sesid) {
        Some(s) => match s.open_dbs.get(&dbid) {
            Some(k) => (s.instance_id, k.clone()),
            None => return JET_errInvalidDatabaseId,
        },
        None => return JET_errInvalidSesid,
    };
    let Some(db) = st
        .instances
        .get_mut(&inst_id)
        .and_then(|i| i.databases.get_mut(&db_key))
    else {
        return JET_errInvalidDatabaseId;
    };
    if db.tables.remove(&tkey).is_some() {
        JET_errSuccess
    } else {
        JET_errObjectNotFound
    }
}

pub unsafe extern "win64" fn JetDeleteTableA(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCSTR,
) -> JET_ERR {
    if sz_table_name.is_null() {
        return JET_errInvalidParameter;
    }
    let w = to_wide_z(&read_ansi_z(sz_table_name, 1024));
    JetDeleteTableW(sesid, dbid, w.as_ptr())
}

pub unsafe extern "win64" fn JetDeleteTable(
    sesid: JET_SESID,
    dbid: JET_DBID,
    sz_table_name: LPCSTR,
) -> JET_ERR {
    JetDeleteTableA(sesid, dbid, sz_table_name)
}

pub unsafe extern "win64" fn JetAddColumnW(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    sz_column_name: LPCWSTR,
    pcolumndef: *const JET_COLUMNDEF,
    pv_default: *const c_void,
    cb_default: u32,
    pcolumnid: *mut JET_COLUMNID,
) -> JET_ERR {
    if sz_column_name.is_null() || pcolumndef.is_null() {
        return JET_errInvalidParameter;
    }
    let cname = read_wide_z(sz_column_name, 1024);
    if pcolumndef.cast::<u32>().read_unaligned() != size_of::<JET_COLUMNDEF>() as u32 {
        return JET_errInvalidParameter;
    }
    let mut def = std::ptr::read_unaligned(pcolumndef);
    if cb_default > 0 && pv_default.is_null() {
        return JET_errInvalidParameter;
    }
    if cb_default > 65536 || (def.cbMax != 0 && cb_default > def.cbMax) {
        return JET_errColumnTooBig;
    }
    let default_val = if !pv_default.is_null() && cb_default > 0 {
        let mut v = vec![0u8; cb_default as usize];
        std::ptr::copy_nonoverlapping(pv_default as *const u8, v.as_mut_ptr(), v.len());
        Some(v)
    } else {
        None
    };
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let tbl = match st.table_mut(sesid, tableid) {
        Ok(tbl) => tbl,
        Err(err) => return err,
    };
    if tbl
        .columns
        .iter()
        .any(|c| c.name.eq_ignore_ascii_case(&cname))
    {
        return JET_errColumnDuplicate;
    }
    let cid = tbl.next_col_id;
    tbl.next_col_id += 1;
    def.columnid = cid;
    def.wCollate = 0;
    tbl.columns.push(JetColumn { name: cname, def, default_val });
    if !pcolumnid.is_null() {
        std::ptr::write_unaligned(pcolumnid, cid);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetAddColumnA(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    sz_column_name: LPCSTR,
    pcolumndef: *const JET_COLUMNDEF,
    pv_default: *const c_void,
    cb_default: u32,
    pcolumnid: *mut JET_COLUMNID,
) -> JET_ERR {
    if sz_column_name.is_null() {
        return JET_errInvalidParameter;
    }
    let w = to_wide_z(&read_ansi_z(sz_column_name, 1024));
    JetAddColumnW(sesid, tableid, w.as_ptr(), pcolumndef, pv_default, cb_default, pcolumnid)
}

pub unsafe extern "win64" fn JetAddColumn(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    sz_column_name: LPCSTR,
    pcolumndef: *const JET_COLUMNDEF,
    pv_default: *const c_void,
    cb_default: u32,
    pcolumnid: *mut JET_COLUMNID,
) -> JET_ERR {
    JetAddColumnA(sesid, tableid, sz_column_name, pcolumndef, pv_default, cb_default, pcolumnid)
}

// Metadata queries use byte counts, including for the W entry points.
// This engine maintains a clustered in-memory record list only. There
// are no backing database pages, template tables, or secondary indexes.
unsafe fn jet_name_out(dst: *mut c_void, cb: u32, name: &str, wide: bool) -> JET_ERR {
    if dst.is_null() {
        return JET_errInvalidParameter;
    }
    let (_, fits) = if wide {
        write_wide_bytes_out(dst.cast(), cb as usize, name)
    } else {
        write_ansi_bytes_out(dst.cast(), cb as usize, name)
    };
    if fits { JET_errSuccess } else { JET_errBufferTooSmall }
}

unsafe fn jet_info_out<T>(dst: *mut c_void, cb: u32, value: T) -> JET_ERR {
    if dst.is_null() {
        return JET_errInvalidParameter;
    }
    if (cb as usize) < size_of::<T>() {
        return JET_errInvalidBufferSize;
    }
    dst.cast::<T>().write_unaligned(value);
    JET_errSuccess
}

unsafe fn database_info(
    sesid: JET_SESID, dbid: JET_DBID, out: *mut c_void, cb: u32, level: u32, wide: bool,
) -> JET_ERR {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = match st.database(sesid, dbid) {
        Ok(db) => db,
        Err(JET_errInvalidDatabaseId) => return JET_errInvalidParameter,
        Err(err) => return err,
    };
    match level {
        0 => jet_name_out(out, cb, &db.path, wide), // JET_DbInfoFilename
        _ => JET_errFeatureNotAvailable,
    }
}

pub unsafe extern "win64" fn JetGetDatabaseInfoA(
    sesid: JET_SESID, dbid: JET_DBID, out: *mut c_void, cb: u32, level: u32,
) -> JET_ERR {
    database_info(sesid, dbid, out, cb, level, false)
}

pub unsafe extern "win64" fn JetGetDatabaseInfoW(
    sesid: JET_SESID, dbid: JET_DBID, out: *mut c_void, cb: u32, level: u32,
) -> JET_ERR {
    database_info(sesid, dbid, out, cb, level, true)
}

pub unsafe extern "win64" fn JetGetDatabaseInfo(
    sesid: JET_SESID, dbid: JET_DBID, out: *mut c_void, cb: u32, level: u32,
) -> JET_ERR {
    JetGetDatabaseInfoA(sesid, dbid, out, cb, level)
}

unsafe fn table_info(
    sesid: JET_SESID, tableid: JET_TABLEID, out: *mut c_void, cb: u32, level: u32, wide: bool,
) -> JET_ERR {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let tbl = match st.table(sesid, tableid) {
        Ok(tbl) => tbl,
        Err(err) => return err,
    };
    let c = &st.cursors[&tableid];
    match level {
        0 => jet_info_out(out, cb, JetObjectInfo {
            cb_struct: size_of::<JetObjectInfo>() as u32,
            objtyp: 1, // JET_objtypTable
            dt_create: 0.0, // Deprecated JET_DATESERIAL fields.
            dt_update: 0.0,
            grbit: u32::from(!c.read_only), // JET_bitTableInfoUpdatable
            flags: 0,
            records: tbl.records.len() as u32,
            pages: 0,
        }),
        1 => jet_name_out(out, cb, &tbl.name, wide), // JET_TblInfoName
        2 => jet_info_out(out, cb, [c.dbid, c.dbid]), // JET_TblInfoDbid
        4 => JET_errQueryNotSupported,
        12 => jet_name_out(out, cb, "", wide), // JET_TblInfoTemplateTableName
        _ => JET_errFeatureNotAvailable,
    }
}

pub unsafe extern "win64" fn JetGetTableInfoA(
    sesid: JET_SESID, tableid: JET_TABLEID, out: *mut c_void, cb: u32, level: u32,
) -> JET_ERR {
    table_info(sesid, tableid, out, cb, level, false)
}

pub unsafe extern "win64" fn JetGetTableInfoW(
    sesid: JET_SESID, tableid: JET_TABLEID, out: *mut c_void, cb: u32, level: u32,
) -> JET_ERR {
    table_info(sesid, tableid, out, cb, level, true)
}

pub unsafe extern "win64" fn JetGetTableInfo(
    sesid: JET_SESID, tableid: JET_TABLEID, out: *mut c_void, cb: u32, level: u32,
) -> JET_ERR {
    JetGetTableInfoA(sesid, tableid, out, cb, level)
}

unsafe fn column_info(
    table: &JetTable, column: *const u8, out: *mut c_void, cb: u32, level: u32, wide: bool,
) -> JET_ERR {
    // Info levels 6 and 8 reinterpret szColumnName as a pointer to an
    // integer. Never transcode these pointers through the A/W wrappers.
    if !matches!(level, 0 | 4 | 6 | 8) {
        return JET_errFeatureNotAvailable;
    }
    if column.is_null() || out.is_null() {
        return JET_errInvalidParameter;
    }
    let base = matches!(level, 4 | 8);
    let needed = match (base, wide) {
        (false, _) => size_of::<JET_COLUMNDEF>(),
        (true, false) => size_of::<JetColumnBase<u8>>(),
        (true, true) => size_of::<JetColumnBase<u16>>(),
    };
    if (cb as usize) < needed {
        return JET_errInvalidParameter;
    }
    let found = if matches!(level, 6 | 8) {
        let id = column.cast::<JET_COLUMNID>().read_unaligned();
        table.columns.iter().find(|c| c.def.columnid == id)
    } else {
        let name = if wide { read_wide_z(column.cast(), 1024) } else { read_ansi_z(column, 1024) };
        table.columns.iter().find(|c| c.name.eq_ignore_ascii_case(&name))
    };
    let Some(col) = found else {
        return JET_errColumnNotFound;
    };
    let mut def = col.def;
    def.cbStruct = needed as u32;
    if !base {
        return jet_info_out(out, cb, def);
    }
    if wide {
        let mut value = JetColumnBase { def, table: [0u16; 256], column: [0u16; 256] };
        if table.name.encode_utf16().count() >= 256 || col.name.encode_utf16().count() >= 256 {
            return JET_errInvalidName;
        }
        write_wide_z(value.table.as_mut_ptr(), 256, &table.name);
        write_wide_z(value.column.as_mut_ptr(), 256, &col.name);
        jet_info_out(out, cb, value)
    } else {
        let mut value = JetColumnBase { def, table: [0u8; 256], column: [0u8; 256] };
        if table.name.len() >= 256 || col.name.len() >= 256 {
            return JET_errInvalidName;
        }
        write_ansi_z(value.table.as_mut_ptr(), 256, &table.name);
        write_ansi_z(value.column.as_mut_ptr(), 256, &col.name);
        jet_info_out(out, cb, value)
    }
}

unsafe fn table_column_info(
    sesid: JET_SESID, tableid: JET_TABLEID, column: *const u8,
    out: *mut c_void, cb: u32, level: u32, wide: bool,
) -> JET_ERR {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.table(sesid, tableid) {
        Ok(tbl) => column_info(tbl, column, out, cb, level, wide),
        Err(err) => err,
    }
}

pub unsafe extern "win64" fn JetGetTableColumnInfoA(
    sesid: JET_SESID, tableid: JET_TABLEID, column: LPCSTR, out: *mut c_void, cb: u32, level: u32,
) -> JET_ERR {
    table_column_info(sesid, tableid, column, out, cb, level, false)
}

pub unsafe extern "win64" fn JetGetTableColumnInfoW(
    sesid: JET_SESID, tableid: JET_TABLEID, column: LPCWSTR, out: *mut c_void, cb: u32, level: u32,
) -> JET_ERR {
    table_column_info(sesid, tableid, column.cast(), out, cb, level, true)
}

pub unsafe extern "win64" fn JetGetTableColumnInfo(
    sesid: JET_SESID, tableid: JET_TABLEID, column: LPCSTR, out: *mut c_void, cb: u32, level: u32,
) -> JET_ERR {
    JetGetTableColumnInfoA(sesid, tableid, column, out, cb, level)
}

unsafe fn named_column_info(
    sesid: JET_SESID, dbid: JET_DBID, table: *const u8, column: *const u8,
    out: *mut c_void, cb: u32, level: u32, wide: bool,
) -> JET_ERR {
    if table.is_null() {
        return JET_errInvalidParameter;
    }
    let name = if wide { read_wide_z(table.cast(), 1024) } else { read_ansi_z(table, 1024) };
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = match st.database(sesid, dbid) {
        Ok(db) => db,
        Err(err) => return err,
    };
    match db.tables.get(&name.to_ascii_lowercase()) {
        Some(tbl) => column_info(tbl, column, out, cb, level, wide),
        None => JET_errObjectNotFound,
    }
}

pub unsafe extern "win64" fn JetGetColumnInfoA(
    sesid: JET_SESID, dbid: JET_DBID, table: LPCSTR, column: LPCSTR, out: *mut c_void,
    cb: u32, level: u32,
) -> JET_ERR {
    named_column_info(sesid, dbid, table, column, out, cb, level, false)
}

pub unsafe extern "win64" fn JetGetColumnInfoW(
    sesid: JET_SESID, dbid: JET_DBID, table: LPCWSTR, column: LPCWSTR, out: *mut c_void,
    cb: u32, level: u32,
) -> JET_ERR {
    named_column_info(sesid, dbid, table.cast(), column.cast(), out, cb, level, true)
}

pub unsafe extern "win64" fn JetGetColumnInfo(
    sesid: JET_SESID, dbid: JET_DBID, table: LPCSTR, column: LPCSTR, out: *mut c_void,
    cb: u32, level: u32,
) -> JET_ERR {
    JetGetColumnInfoA(sesid, dbid, table, column, out, cb, level)
}

pub unsafe extern "win64" fn JetDupCursor(
    sesid: JET_SESID, tableid: JET_TABLEID, out: *mut JET_TABLEID, grbit: JET_GRBIT,
) -> JET_ERR {
    if out.is_null() {
        return JET_errInvalidParameter;
    }
    if grbit != 0 {
        return JET_errInvalidGrbit;
    }
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = match st.table(sesid, tableid) {
        Ok(table) => table,
        Err(err) => return err,
    };
    let source = &st.cursors[&tableid];
    // The duplicate starts at the first row, with no prepared update or key.
    let cursor = JetCursor {
        sesid,
        dbid: source.dbid,
        table_key: source.table_key.clone(),
        read_only: source.read_only,
        opened_at: st.sessions[&sesid].tx_depth,
        pos: (!table.records.is_empty()).then_some(0),
        pending_update: None,
        search_key: Vec::new(),
    };
    let tid = st.next_tableid;
    st.next_tableid = tid.wrapping_add(1).max(1);
    st.cursors.insert(tid, cursor);
    out.write_unaligned(tid);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetIndexRecordCount(
    sesid: JET_SESID, tableid: JET_TABLEID, out: *mut u32, max: u32,
) -> JET_ERR {
    if out.is_null() {
        return JET_errInvalidParameter;
    }
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = match st.table(sesid, tableid) {
        Ok(table) => table,
        Err(err) => return err,
    };
    let count = match st.cursors[&tableid].pos {
        _ if table.records.is_empty() => 0,
        Some(pos) if pos < table.records.len() => table.records.len() - pos,
        _ => return JET_errNoCurrentRecord,
    };
    let limit = if max == 0 { u32::MAX } else { max };
    out.write_unaligned(count.min(limit as usize) as u32);
    JET_errSuccess
}

pub unsafe extern "win64" fn JetPrepareUpdate(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    prep: u32,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let cursor = match st.cursor(sesid, tableid) {
        Ok(c) => c,
        Err(err) => return err,
    };
    if prep == JET_prepCancel {
        if cursor.pending_update.is_none() {
            return JET_errUpdateNotPrepared;
        }
        st.cursors.get_mut(&tableid).unwrap().pending_update = None;
        return JET_errSuccess;
    }
    if cursor.read_only {
        return JET_errPermissionDenied;
    }
    if cursor.pending_update.is_some() {
        return JET_errAlreadyPrepared;
    }
    let tbl = match st.table(sesid, tableid) {
        Ok(t) => t,
        Err(err) => return err,
    };
    let initial = match prep {
        JET_prepInsert => tbl.columns.iter().filter_map(|col| {
            col.default_val.clone().map(|v| (col.def.columnid, v))
        }).collect(),
        JET_prepReplace | JET_prepReplaceNoLock => {
            let Some(existing) = cursor.pos.and_then(|pos| tbl.records.get(pos)) else {
                return JET_errNoCurrentRecord;
            };
            existing.clone()
        }
        _ => return JET_errInvalidParameter,
    };
    if let Some(c) = st.cursors.get_mut(&tableid) {
        c.pending_update = Some((prep, initial));
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetSetColumn(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    columnid: JET_COLUMNID,
    pv_data: *const c_void,
    cb_data: u32,
    _grbit: JET_GRBIT,
    _psetinfo: *const c_void,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = match st.table(sesid, tableid) {
        Ok(t) => t,
        Err(err) => return err,
    };
    let Some(col) = table.columns.iter().find(|c| c.def.columnid == columnid) else {
        return JET_errColumnNotFound;
    };
    if cb_data != 0 && pv_data.is_null() {
        return JET_errInvalidParameter;
    }
    if cb_data > 16 * 1024 * 1024 || (col.def.cbMax != 0 && cb_data > col.def.cbMax) {
        return JET_errColumnTooBig;
    }
    let c = st.cursors.get_mut(&tableid).unwrap();
    let Some((_, ref mut rec)) = c.pending_update else {
        return JET_errUpdateNotPrepared;
    };
    if pv_data.is_null() && cb_data == 0 {
        rec.remove(&columnid);
    } else if !pv_data.is_null() {
        let n = cb_data as usize;
        let mut buf = vec![0u8; n];
        if n > 0 {
            std::ptr::copy_nonoverlapping(pv_data as *const u8, buf.as_mut_ptr(), n);
        }
        rec.insert(columnid, buf);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetUpdate(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    pv_bookmark: *mut c_void,
    cb_bookmark: u32,
    pcb_actual: *mut u32,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(err) = st.cursor(sesid, tableid) {
        return err;
    }
    let (dbid, tkey, cur_pos, pending) = match st.cursors.get_mut(&tableid) {
        Some(c) => (c.dbid, c.table_key.clone(), c.pos, c.pending_update.take()),
        None => return JET_errInvalidTableId,
    };
    let Some((prep, rec)) = pending else {
        return JET_errUpdateNotPrepared;
    };
    let (inst_id, db_key) = match st.sessions.get(&sesid) {
        Some(s) => match s.open_dbs.get(&dbid) {
            Some(k) => (s.instance_id, k.clone()),
            None => return JET_errInvalidDatabaseId,
        },
        None => return JET_errInvalidSesid,
    };
    let Some(tbl) = st
        .instances
        .get_mut(&inst_id)
        .and_then(|i| i.databases.get_mut(&db_key))
        .and_then(|d| d.tables.get_mut(&tkey))
    else {
        return JET_errInvalidTableId;
    };
    let row_idx = if prep == JET_prepInsert {
        let idx = tbl.records.len();
        tbl.records.push(rec);
        idx
    } else if let Some(pos) = cur_pos {
        if pos < tbl.records.len() {
            tbl.records[pos] = rec;
            pos
        } else {
            return JET_errNoCurrentRecord;
        }
    } else {
        return JET_errNoCurrentRecord;
    };
    if let Some(c) = st.cursors.get_mut(&tableid) {
        c.pos = Some(row_idx);
    }
    let bm = (row_idx as u32).to_le_bytes();
    if !pcb_actual.is_null() {
        std::ptr::write_unaligned(pcb_actual, 4);
    }
    if !pv_bookmark.is_null() && cb_bookmark >= 4 {
        std::ptr::copy_nonoverlapping(bm.as_ptr(), pv_bookmark as *mut u8, 4);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetUpdate2(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    pv_bookmark: *mut c_void,
    cb_bookmark: u32,
    pcb_actual: *mut u32,
    _grbit: JET_GRBIT,
) -> JET_ERR {
    JetUpdate(sesid, tableid, pv_bookmark, cb_bookmark, pcb_actual)
}

pub unsafe extern "win64" fn JetRetrieveColumn(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    columnid: JET_COLUMNID,
    pv_data: *mut c_void,
    cb_data: u32,
    pcb_actual: *mut u32,
    _grbit: JET_GRBIT,
    _pretinfo: *mut c_void,
) -> JET_ERR {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    let table = match st.table(sesid, tableid) {
        Ok(t) => t,
        Err(err) => return err,
    };
    if !table.columns.iter().any(|c| c.def.columnid == columnid) {
        return JET_errColumnNotFound;
    }
    let Some(record) = st.cursors[&tableid].pos.and_then(|pos| table.records.get(pos)) else {
        return JET_errNoCurrentRecord;
    };
    if pv_data.is_null() && cb_data != 0 {
        return JET_errInvalidParameter;
    }
    let val = record.get(&columnid).cloned();
    drop(st);
    let Some(bytes) = val else {
        if !pcb_actual.is_null() {
            std::ptr::write_unaligned(pcb_actual, 0);
        }
        return JET_wrnColumnNull;
    };
    if !pcb_actual.is_null() {
        std::ptr::write_unaligned(pcb_actual, bytes.len() as u32);
    }
    let copy_n = bytes.len().min(cb_data as usize);
    if !pv_data.is_null() && copy_n > 0 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), pv_data as *mut u8, copy_n);
    }
    if copy_n < bytes.len() {
        JET_wrnBufferTruncated
    } else {
        JET_errSuccess
    }
}

pub unsafe extern "win64" fn JetMove(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    c_row: i32,
    _grbit: JET_GRBIT,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(err) = st.cursor(sesid, tableid) {
        return err;
    }
    let (dbid, tkey, cur_pos) = match st.cursors.get(&tableid) {
        Some(c) => (c.dbid, c.table_key.clone(), c.pos),
        None => return JET_errInvalidTableId,
    };
    let (inst_id, db_key) = match st.sessions.get(&sesid) {
        Some(s) => match s.open_dbs.get(&dbid) {
            Some(k) => (s.instance_id, k.clone()),
            None => return JET_errInvalidDatabaseId,
        },
        None => return JET_errInvalidSesid,
    };
    let row_count = match st
        .instances
        .get(&inst_id)
        .and_then(|i| i.databases.get(&db_key))
        .and_then(|d| d.tables.get(&tkey))
    {
        Some(t) => t.records.len(),
        None => return JET_errInvalidTableId,
    };
    if row_count == 0 {
        if let Some(c) = st.cursors.get_mut(&tableid) {
            c.pos = None;
        }
        return JET_errNoCurrentRecord;
    }
    let next: Option<usize> = match c_row {
        JET_MoveFirst => Some(0),
        JET_MoveLast => Some(row_count - 1),
        delta => {
            let base = cur_pos.unwrap_or(0) as i64;
            let target = base + (delta as i64);
            if target >= 0 && (target as usize) < row_count {
                Some(target as usize)
            } else {
                None
            }
        }
    };
    if let Some(c) = st.cursors.get_mut(&tableid) {
        c.pos = next;
    }
    if next.is_some() {
        JET_errSuccess
    } else {
        JET_errNoCurrentRecord
    }
}

pub unsafe extern "win64" fn JetDelete(sesid: JET_SESID, tableid: JET_TABLEID) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.cursor(sesid, tableid) {
        Ok(c) if c.read_only => return JET_errPermissionDenied,
        Err(err) => return err,
        _ => {}
    }
    let (dbid, tkey, cur_pos) = match st.cursors.get(&tableid) {
        Some(c) => (c.dbid, c.table_key.clone(), c.pos),
        None => return JET_errInvalidTableId,
    };
    let Some(pos) = cur_pos else {
        return JET_errNoCurrentRecord;
    };
    let (inst_id, db_key) = match st.sessions.get(&sesid) {
        Some(s) => match s.open_dbs.get(&dbid) {
            Some(k) => (s.instance_id, k.clone()),
            None => return JET_errInvalidDatabaseId,
        },
        None => return JET_errInvalidSesid,
    };
    let Some(tbl) = st
        .instances
        .get_mut(&inst_id)
        .and_then(|i| i.databases.get_mut(&db_key))
        .and_then(|d| d.tables.get_mut(&tkey))
    else {
        return JET_errInvalidTableId;
    };
    if pos >= tbl.records.len() {
        return JET_errNoCurrentRecord;
    }
    tbl.records.remove(pos);
    let new_len = tbl.records.len();
    if let Some(c) = st.cursors.get_mut(&tableid) {
        c.pos = if new_len == 0 {
            None
        } else {
            Some(pos.min(new_len - 1))
        };
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetMakeKey(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    pv_data: *const c_void,
    cb_data: u32,
    grbit: JET_GRBIT,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(err) = st.cursor(sesid, tableid) {
        return err;
    }
    let Some(c) = st.cursors.get_mut(&tableid) else {
        return JET_errInvalidTableId;
    };
    if (grbit & 1) != 0 {
        c.search_key.clear();
    }
    if !pv_data.is_null() && cb_data > 0 {
        let n = (cb_data as usize).min(4096);
        let start = c.search_key.len();
        c.search_key.resize(start + n, 0);
        std::ptr::copy_nonoverlapping(pv_data as *const u8, c.search_key[start..].as_mut_ptr(), n);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetSeek(
    sesid: JET_SESID,
    tableid: JET_TABLEID,
    _grbit: JET_GRBIT,
) -> JET_ERR {
    let mut st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(err) = st.cursor(sesid, tableid) {
        return err;
    }
    let (dbid, tkey, key) = match st.cursors.get(&tableid) {
        Some(c) => (c.dbid, c.table_key.clone(), c.search_key.clone()),
        None => return JET_errInvalidTableId,
    };
    let (inst_id, db_key) = match st.sessions.get(&sesid) {
        Some(s) => match s.open_dbs.get(&dbid) {
            Some(k) => (s.instance_id, k.clone()),
            None => return JET_errInvalidDatabaseId,
        },
        None => return JET_errInvalidSesid,
    };
    let found = st
        .instances
        .get(&inst_id)
        .and_then(|i| i.databases.get(&db_key))
        .and_then(|d| d.tables.get(&tkey))
        .and_then(|t| {
            t.records
                .iter()
                .position(|r| r.values().any(|v| v == &key))
        });
    if let Some(idx) = found {
        if let Some(c) = st.cursors.get_mut(&tableid) {
            c.pos = Some(idx);
        }
        JET_errSuccess
    } else {
        JET_errRecordNotFound
    }
}

pub unsafe extern "win64" fn JetFreeBuffer(pb_buf: *mut c_void) -> JET_ERR {
    if !pb_buf.is_null() {
        libc::free(pb_buf);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetIdle(
    sesid: JET_SESID,
    _grbit: JET_GRBIT,
) -> JET_ERR {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.sessions.contains_key(&sesid) {
        return JET_errInvalidSesid;
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetStopService() -> JET_ERR {
    JET_errSuccess
}

pub unsafe extern "win64" fn JetStopServiceInstance(instance: JET_INSTANCE) -> JET_ERR {
    let st = esent_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.resolve_instance(instance).is_none() {
        return JET_errInvalidInstance;
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetEnableMultiInstanceW(
    _psetsysparam: *const c_void,
    _csetsysparam: u32,
    pcsetsucceed: *mut u32,
) -> JET_ERR {
    if !pcsetsucceed.is_null() {
        std::ptr::write_unaligned(pcsetsucceed, 0);
    }
    JET_errSuccess
}

pub unsafe extern "win64" fn JetEnableMultiInstanceA(
    psetsysparam: *const c_void,
    csetsysparam: u32,
    pcsetsucceed: *mut u32,
) -> JET_ERR {
    JetEnableMultiInstanceW(psetsysparam, csetsysparam, pcsetsucceed)
}

pub unsafe extern "win64" fn JetEnableMultiInstance(
    psetsysparam: *const c_void,
    csetsysparam: u32,
    pcsetsucceed: *mut u32,
) -> JET_ERR {
    JetEnableMultiInstanceA(psetsysparam, csetsysparam, pcsetsucceed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esent_instance_session_table_record_lifecycle() {
        unsafe {
            let mut inst: JET_INSTANCE = JET_instanceNil;
            assert_eq!(JetCreateInstanceA(&mut inst, b"TestInst\0".as_ptr()), JET_errSuccess);
            assert_eq!(JetInit(&mut inst), JET_errSuccess);

            let mut sesid: JET_SESID = JET_sesidNil;
            assert_eq!(
                JetBeginSessionA(inst, &mut sesid, std::ptr::null(), std::ptr::null()),
                JET_errSuccess
            );

            let mut ver: u32 = 0;
            assert_eq!(JetGetVersion(sesid, &mut ver), JET_errSuccess);
            assert!(ver >= 0x0500_0000);

            assert_eq!(JetBeginTransaction(sesid), JET_errSuccess);

            let mut dbid: JET_DBID = JET_dbidNil;
            assert_eq!(
                JetCreateDatabaseA(sesid, b"C:\\Temp\\test.edb\0".as_ptr(), std::ptr::null(), &mut dbid, 0),
                JET_errSuccess
            );

            let mut tid: JET_TABLEID = JET_tableidNil;
            assert_eq!(
                JetCreateTableA(sesid, dbid, b"Settings\0".as_ptr(), 16, 80, &mut tid),
                JET_errSuccess
            );

            let coldef = JET_COLUMNDEF {
                cbStruct: std::mem::size_of::<JET_COLUMNDEF>() as u32,
                columnid: 0,
                coltyp: 4, // JET_coltypLong
                wCountry: 0,
                langid: 0,
                cp: 0,
                wCollate: 0,
                cbMax: 4,
                grbit: 0,
            };
            let mut col_id: JET_COLUMNID = 0;
            assert_eq!(
                JetAddColumnA(
                    sesid,
                    tid,
                    b"Value\0".as_ptr(),
                    &coldef,
                    std::ptr::null(),
                    0,
                    &mut col_id,
                ),
                JET_errSuccess
            );
            assert_ne!(col_id, 0);

            // Insert a row and retrieve it back
            assert_eq!(JetPrepareUpdate(sesid, tid, JET_prepInsert), JET_errSuccess);
            let val: u32 = 0xCAFE_BABE;
            assert_eq!(
                JetSetColumn(
                    sesid,
                    tid,
                    col_id,
                    &val as *const u32 as *const c_void,
                    4,
                    0,
                    std::ptr::null(),
                ),
                JET_errSuccess
            );
            assert_eq!(
                JetUpdate(sesid, tid, std::ptr::null_mut(), 0, std::ptr::null_mut()),
                JET_errSuccess
            );

            assert_eq!(JetMove(sesid, tid, JET_MoveFirst, 0), JET_errSuccess);
            let mut out_val: u32 = 0;
            let mut actual: u32 = 0;
            assert_eq!(
                JetRetrieveColumn(
                    sesid,
                    tid,
                    col_id,
                    &mut out_val as *mut u32 as *mut c_void,
                    4,
                    &mut actual,
                    0,
                    std::ptr::null_mut(),
                ),
                JET_errSuccess
            );
            assert_eq!(actual, 4);
            assert_eq!(out_val, 0xCAFE_BABE);

            assert_eq!(JetCommitTransaction(sesid, 0), JET_errSuccess);
            assert_eq!(JetCloseTable(sesid, tid), JET_errSuccess);
            assert_eq!(JetCloseDatabase(sesid, dbid, 0), JET_errSuccess);
            assert_eq!(JetEndSession(sesid, 0), JET_errSuccess);
            assert_eq!(JetTerm(inst), JET_errSuccess);
        }
    }

    #[test]
    fn jet_metadata_by_name_and_id_and_duplicate_cursor_isolation() {
        use std::ptr::{null, null_mut};
        unsafe {
            let (mut inst, mut sid, mut other, mut db, mut tid) = (0, 0, 0, 0, 0);
            assert_eq!(JetCreateInstanceA(&mut inst, b"Metadata\0".as_ptr()), 0);
            assert_eq!(JetInit(&mut inst), 0);
            assert_eq!(JetBeginSessionA(inst, &mut sid, null(), null()), 0);
            assert_eq!(JetDupSession(sid, &mut other), 0);
            assert_eq!(JetCreateDatabaseA(sid, b"Metadata.edb\0".as_ptr(), null(), &mut db, 0), 0);
            assert_eq!(JetCreateTableA(sid, db, b"Ranges\0".as_ptr(), 0, 0, &mut tid), 0);
            let mut result = [0xabu8; 1054];
            let out = result.as_mut_ptr().add(1).cast::<c_void>();
            assert_eq!(JetGetDatabaseInfo(sid, db, out, 13, 0), 0);
            assert_eq!(&result[1..14], b"Metadata.edb\0");
            assert_eq!(JetGetDatabaseInfoW(sid, db, out, 25, 0), JET_errBufferTooSmall);
            assert_eq!(&result[1..14], b"Metadata.edb\0");
            assert_eq!(JetGetDatabaseInfoW(sid, db, out, 26, 0), 0);
            assert_eq!(read_wide_z(out.cast(), 13), "Metadata.edb");
            assert_eq!(JetGetTableInfo(sid, tid, out, 7, 2), JET_errInvalidBufferSize);
            assert_eq!(JetGetTableInfo(sid, tid, out, 8, 2), 0);
            assert_eq!(out.cast::<[u32; 2]>().read_unaligned(), [db, db]);
            assert_eq!(JetGetTableInfoW(sid, tid, out, 14, 1), 0);
            assert_eq!(read_wide_z(out.cast(), 7), "Ranges");
            assert_eq!(JetGetTableInfoW(sid, tid, out, 14, 9), JET_errFeatureNotAvailable);
            assert_eq!(JetGetTableInfoA(other, tid, out, 32, 1), JET_errSesidTableIdMismatch);
            assert_eq!(JetGetTableInfoA(sid, tid, null_mut(), 32, 1), JET_errInvalidParameter);

            let mut def = JET_COLUMNDEF {
                cbStruct: 27, columnid: 99, coltyp: 4, wCountry: 0, langid: 0,
                cp: 0, wCollate: 0, cbMax: 4, grbit: 1,
            };
            let mut id_buf = [0u8; 5];
            let id_ptr = id_buf.as_mut_ptr().add(1).cast::<u32>();
            let col = b"Start\0".as_ptr();
            let default = 0x12345678u32;
            assert_eq!(JetAddColumn(sid, tid, col, &def, null(), 0, id_ptr), JET_errInvalidParameter);
            def.cbStruct = 28;
            assert_eq!(JetAddColumn(sid, tid, col, &def, null(), 4, id_ptr), JET_errInvalidParameter);
            assert_eq!(JetAddColumn(sid, tid, col, &def, (&default as *const u32).cast(), 4, id_ptr), 0);
            let id = id_ptr.read_unaligned();
            assert_ne!(id, def.columnid);
            assert_eq!(JetGetTableColumnInfoW(sid, tid, id_ptr.cast(), out, 27, 6), JET_errInvalidParameter);
            assert_eq!(JetGetTableColumnInfoW(sid, tid, id_ptr.cast(), out, 28, 6), 0);
            let value = out.cast::<JET_COLUMNDEF>().read_unaligned();
            assert_eq!((value.columnid, value.coltyp, value.cbMax, value.grbit), (id, 4, 4, 1));
            assert_eq!(JetGetTableColumnInfo(sid, tid, col, out, 540, 4), 0);
            let base = out.cast::<JetColumnBase<u8>>().read_unaligned();
            assert_eq!(base.def.cbStruct, 540);
            assert_eq!(&base.table[..7], b"Ranges\0");
            assert_eq!(&base.column[..6], b"Start\0");
            assert_eq!(JetGetColumnInfoW(sid, db, to_wide_z("rANges").as_ptr(), id_ptr.cast(), out, 1052, 8), 0);
            let base = out.cast::<JetColumnBase<u16>>().read_unaligned();
            assert_eq!(base.def.cbStruct, 1052);
            assert_eq!(read_wide_z(base.column.as_ptr(), 256), "Start");
            assert_eq!((result[0], result[1053]), (0xab, 0xab));
            assert_eq!(JetGetColumnInfo(sid, db, b"ranges\0".as_ptr(), b"start\0".as_ptr(), out, 28, 0), 0);
            assert_eq!(JetGetColumnInfoA(sid, db, b"ranges\0".as_ptr(), b"no\0".as_ptr(), out, 28, 0), JET_errColumnNotFound);
            assert_eq!(JetGetTableColumnInfoA(sid, tid, null(), out, 28, 1), JET_errFeatureNotAvailable);

            let mut count = u32::MAX;
            assert_eq!(JetIndexRecordCount(sid, tid, &mut count, 0), 0);
            assert_eq!(count, 0);
            for _ in 0..3 {
                assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), 0);
                assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), JET_errAlreadyPrepared);
                assert_eq!(JetUpdate(other, tid, null_mut(), 0, null_mut()), JET_errSesidTableIdMismatch);
                assert_eq!(JetUpdate(sid, tid, null_mut(), 0, null_mut()), 0);
            }
            assert_eq!(JetGetTableInfoA(sid, tid, out, 40, 0), 0);
            let obj = out.cast::<JetObjectInfo>().read_unaligned();
            assert_eq!((obj.objtyp, obj.records, obj.grbit), (1, 3, 1));
            assert_eq!(JetMove(sid, tid, JET_MoveLast, 0), 0);
            assert_eq!(JetPrepareUpdate(sid, tid, JET_prepReplace), 0);
            let mut dup = 0;
            assert_eq!(JetDupCursor(other, tid, &mut dup, 0), JET_errSesidTableIdMismatch);
            assert_eq!(JetDupCursor(sid, tid, &mut dup, 1), JET_errInvalidGrbit);
            assert_eq!(dup, 0);
            assert_eq!(JetDupCursor(sid, tid, &mut dup, 0), 0);
            assert_eq!(JetUpdate(sid, dup, null_mut(), 0, null_mut()), JET_errUpdateNotPrepared);
            assert_eq!(JetPrepareUpdate(sid, tid, JET_prepCancel), 0);
            assert_eq!(JetIndexRecordCount(sid, dup, &mut count, 0), 0);
            assert_eq!(count, 3);
            assert_eq!(JetIndexRecordCount(sid, dup, &mut count, 2), 0);
            assert_eq!(count, 2);
            assert_eq!(JetIndexRecordCount(sid, tid, &mut count, 0), 0);
            assert_eq!(count, 1);
            assert_eq!(JetRetrieveColumn(sid, dup, id, out, 4, null_mut(), 0, null_mut()), 0);
            assert_eq!(out.cast::<u32>().read_unaligned(), default);
            assert_eq!(JetMove(sid, tid, JET_MoveNext, 0), JET_errNoCurrentRecord);
            assert_eq!(JetIndexRecordCount(sid, tid, &mut count, 0), JET_errNoCurrentRecord);
            assert_eq!(count, 1);

            let mut ro = 0;
            assert_eq!(JetOpenTableA(sid, db, b"Ranges\0".as_ptr(), null(), 0, 4, &mut ro), 0);
            assert_eq!(JetBeginTransaction(sid), 0);
            let mut ro_dup = 0;
            assert_eq!(JetDupCursor(sid, ro, &mut ro_dup, 0), 0);
            assert_eq!(JetPrepareUpdate(sid, ro_dup, JET_prepInsert), JET_errPermissionDenied);
            assert_eq!(JetDelete(sid, ro_dup), JET_errPermissionDenied);
            assert_eq!(JetRollback(sid, 0), 0);
            assert_eq!(JetCloseTable(sid, ro_dup), JET_errInvalidTableId);
            assert_eq!(JetCloseTable(other, ro), JET_errSesidTableIdMismatch);
            assert_eq!(JetCloseTable(sid, ro), 0);
            assert_eq!(JetCloseDatabase(sid, db, 0), 0);
            assert_eq!(JetCloseTable(sid, dup), JET_errInvalidTableId);
            assert_eq!(JetEndSession(other, 0), 0);
            assert_eq!(JetEndSession(sid, 0), 0);
            assert_eq!(JetTerm(inst), 0);
        }
    }

    #[test]
    fn exports_present_in_esent_table() {
        for sym in [
            "JetCreateInstance",
            "JetCreateInstanceA",
            "JetCreateInstanceW",
            "JetCreateInstance2",
            "JetInit",
            "JetInit2",
            "JetInit3",
            "JetTerm",
            "JetTerm2",
            "JetBeginSession",
            "JetBeginSessionA",
            "JetBeginSessionW",
            "JetEndSession",
            "JetGetVersion",
            "JetSetSystemParameter",
            "JetGetSystemParameter",
            "JetCreateDatabase",
            "JetOpenDatabase",
            "JetCloseDatabase",
            "JetCreateTable",
            "JetOpenTable",
            "JetCloseTable",
            "JetAddColumn",
            "JetDupCursor",
            "JetIndexRecordCount",
            "JetGetDatabaseInfo",
            "JetGetDatabaseInfoA",
            "JetGetDatabaseInfoW",
            "JetGetTableInfo",
            "JetGetTableInfoA",
            "JetGetTableInfoW",
            "JetGetColumnInfo",
            "JetGetColumnInfoA",
            "JetGetColumnInfoW",
            "JetGetTableColumnInfo",
            "JetGetTableColumnInfoA",
            "JetGetTableColumnInfoW",
            "JetPrepareUpdate",
            "JetSetColumn",
            "JetUpdate",
            "JetRetrieveColumn",
            "JetMove",
            "JetDelete",
        ] {
            assert!(
                crate::lookup("esent.dll", sym).is_some(),
                "missing esent.dll!{sym}"
            );
        }
    }
}
