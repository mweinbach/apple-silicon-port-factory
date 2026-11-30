// Ported from Wine 11.23 dlls/chakra/ (LGPL-2.1-or-later)
//! `chakra.dll`: Chakra JavaScript Engine COM class factory (`IActiveScript`,
//! `IActiveScriptParse64`, `IActiveScriptProperty`) + JsRT C runtime API.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::misc::dispex::{DispatchExStore, ScriptVal};
use crate::misc::jscript::{
    create_active_script_engine, eval_js_source, ActiveScriptConfig, CLSID_JScript, CLSID_JScript9,
};
use crate::misc::oleaut32::VariantInit;
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Float-Bridged Export (`JsDoubleToNumber` takes f64 by value in Win64 XMM0!)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn js_double_to_number_impl(
    double_value: f64,
    value: *mut JsRef,
) -> JsErrorCode {
    if value.is_null() {
        return JsErrorNullArgument;
    }
    let Some(ctx_id) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(val_id) = rt.alloc_value(ctx_id, JsValData::Number(double_value)) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(value, val_id as JsRef);
    JsNoError
}
crate::win64_bridge!(fn js_double_to_number_impl(f64, *mut JsRef) -> JsErrorCode);

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "JsDoubleToNumber",
    ptr: crate::Ptr(crate::bridge_entry!(js_double_to_number_impl)),
}];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & JsRT Error/Value Constants
// ---------------------------------------------------------------------------

pub const CLSID_Chakra: Guid = CLSID_JScript9;
pub const CLSID_ChakraEdge: Guid = guid("1b7cd997-e5ff-4932-a7a6-2a9e636da385");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub type JsErrorCode = u32;
pub type JsRef = *mut c_void;
pub type JsRuntimeHandle = *mut c_void;
pub type JsContextRef = *mut c_void;
pub type JsValueRef = *mut c_void;
pub type JsPropertyIdRef = *mut c_void;

pub const JsNoError: JsErrorCode = 0;
pub const JsErrorInvalidArgument: JsErrorCode = 0x10001;
pub const JsErrorNullArgument: JsErrorCode = 0x10002;
pub const JsErrorNoCurrentContext: JsErrorCode = 0x10003;
pub const JsErrorInExceptionState: JsErrorCode = 0x10004;
pub const JsErrorNotImplemented: JsErrorCode = 0x10005;
pub const JsErrorWrongThread: JsErrorCode = 0x10006;
pub const JsErrorRuntimeInUse: JsErrorCode = 0x10007;
pub const JsErrorBadSerializedScript: JsErrorCode = 0x10008;
pub const JsErrorInDisabledState: JsErrorCode = 0x10009;
pub const JsErrorCannotDisableExecution: JsErrorCode = 0x1000A;
pub const JsErrorHeapEnumInProgress: JsErrorCode = 0x1000B;
pub const JsErrorArgumentNotObject: JsErrorCode = 0x1000C;
pub const JsErrorPropertyNotSymbol: JsErrorCode = 0x1000F;
pub const JsErrorPropertyNotString: JsErrorCode = 0x10010;
pub const JsErrorScriptException: JsErrorCode = 0x30001;
pub const JsErrorScriptCompile: JsErrorCode = 0x30002;
pub const JsErrorScriptTerminated: JsErrorCode = 0x30003;
pub const JsErrorFatal: JsErrorCode = 0x40001;

pub const JsUndefined: i32 = 0;
pub const JsNull: i32 = 1;
pub const JsNumber: i32 = 2;
pub const JsString: i32 = 3;
pub const JsBoolean: i32 = 4;
pub const JsObject: i32 = 5;
pub const JsFunction: i32 = 6;
pub const JsError: i32 = 7;
pub const JsArray: i32 = 8;
pub const JsSymbol: i32 = 9;
pub const JsArrayBuffer: i32 = 10;
pub const JsTypedArray: i32 = 11;
pub const JsDataView: i32 = 12;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// JsRT Runtime / Context / Heap State
// ---------------------------------------------------------------------------

thread_local! {
    static CURRENT_CONTEXT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn current_ctx_id() -> Option<usize> {
    let id = CURRENT_CONTEXT.with(|c| c.get());
    if id == 0 { None } else { Some(id) }
}

#[derive(Clone)]
struct JsRuntimeRec {
    memory_limit: usize,
    disabled: bool,
    contexts: Vec<usize>,
}

struct JsContextRec {
    runtime_id: usize,
    data: usize,
    global_obj: usize,
    undefined_val: usize,
    null_val: usize,
    true_val: usize,
    false_val: usize,
    exception: Option<usize>,
    globals_store: Arc<Mutex<DispatchExStore>>,
}

#[derive(Clone)]
enum JsValData {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String { utf16: Vec<u16> },
    Object {
        props: HashMap<usize, usize>,
        indexed: HashMap<usize, usize>,
        proto: Option<usize>,
        extensible: bool,
        external_data: Option<usize>,
        ext_indexed: Option<(usize, u32, u32)>,
        is_error: bool,
    },
    Array {
        elems: Vec<usize>,
        props: HashMap<usize, usize>,
    },
    Symbol {
        desc: String,
    },
    Function {
        native_cb: usize,
        cb_state: usize,
        parsed_source: Option<String>,
        props: HashMap<usize, usize>,
    },
    ArrayBuffer {
        data: Vec<u8>,
        external_ptr: Option<(usize, u32)>,
    },
    TypedArray {
        array_type: i32,
        buffer_id: usize,
        byte_offset: u32,
        element_length: u32,
    },
    DataView {
        buffer_id: usize,
        byte_offset: u32,
        byte_length: u32,
    },
}

struct JsValueRec {
    ctx_id: usize,
    refs: u32,
    data: JsValData,
}

#[derive(Clone)]
enum JsPropKey {
    Name { utf16: Vec<u16> },
    Symbol(usize),
}

struct JsRtState {
    next_id: usize,
    runtimes: HashMap<usize, JsRuntimeRec>,
    contexts: HashMap<usize, JsContextRec>,
    values: HashMap<usize, JsValueRec>,
    prop_ids: HashMap<usize, JsPropKey>,
    name_to_prop: HashMap<String, usize>,
    sym_to_prop: HashMap<usize, usize>,
}

impl JsRtState {
    fn new() -> Self {
        Self {
            next_id: 0x1000,
            runtimes: HashMap::new(),
            contexts: HashMap::new(),
            values: HashMap::new(),
            prop_ids: HashMap::new(),
            name_to_prop: HashMap::new(),
            sym_to_prop: HashMap::new(),
        }
    }
    fn alloc_id(&mut self) -> usize {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(8);
        if self.next_id == 0 {
            self.next_id = 0x1000;
        }
        id
    }
    fn alloc_value(&mut self, ctx_id: usize, data: JsValData) -> Option<usize> {
        if !self.contexts.contains_key(&ctx_id) {
            return None;
        }
        let id = self.alloc_id();
        self.values.insert(
            id,
            JsValueRec {
                ctx_id,
                refs: 1,
                data,
            },
        );
        Some(id)
    }
    fn ensure_prop_name(&mut self, name: &str) -> usize {
        if let Some(&id) = self.name_to_prop.get(name) {
            return id;
        }
        let id = self.alloc_id();
        let utf16 = to_wide_z(name);
        self.prop_ids.insert(
            id,
            JsPropKey::Name { utf16 },
        );
        self.name_to_prop.insert(name.to_string(), id);
        id
    }
    fn ensure_prop_symbol(&mut self, sym_id: usize) -> usize {
        if let Some(&id) = self.sym_to_prop.get(&sym_id) {
            return id;
        }
        let id = self.alloc_id();
        self.prop_ids.insert(id, JsPropKey::Symbol(sym_id));
        self.sym_to_prop.insert(sym_id, id);
        id
    }
    fn script_val_to_js(&mut self, ctx_id: usize, v: &ScriptVal) -> Option<usize> {
        let ctx = self.contexts.get(&ctx_id)?;
        match v {
            ScriptVal::Empty => Some(ctx.undefined_val),
            ScriptVal::Null => Some(ctx.null_val),
            ScriptVal::Bool(true) => Some(ctx.true_val),
            ScriptVal::Bool(false) => Some(ctx.false_val),
            ScriptVal::Int(n) => self.alloc_value(ctx_id, JsValData::Number(*n as f64)),
            ScriptVal::Float(f) => self.alloc_value(ctx_id, JsValData::Number(*f)),
            ScriptVal::Str(s) => self.alloc_value(ctx_id, JsValData::String { utf16: to_wide_z(s) }),
            ScriptVal::Dispatch(_) | ScriptVal::Unknown(_) => self.alloc_value(
                ctx_id,
                JsValData::Object {
                    props: HashMap::new(),
                    indexed: HashMap::new(),
                    proto: None,
                    extensible: true,
                    external_data: None,
                    ext_indexed: None,
                    is_error: false,
                },
            ),
        }
    }
    fn js_to_script_val(&self, val_id: usize) -> Option<ScriptVal> {
        let rec = self.values.get(&val_id)?;
        Some(match &rec.data {
            JsValData::Undefined => ScriptVal::Empty,
            JsValData::Null => ScriptVal::Null,
            JsValData::Bool(b) => ScriptVal::Bool(*b),
            JsValData::Number(f) => {
                if f.is_finite() && f.fract() == 0.0 && *f >= i32::MIN as f64 && *f <= i32::MAX as f64 {
                    ScriptVal::Int(*f as i32)
                } else {
                    ScriptVal::Float(*f)
                }
            }
            JsValData::String { utf16 } => {
                let len = utf16.len().saturating_sub(1);
                ScriptVal::Str(String::from_utf16_lossy(&utf16[..len]))
            }
            _ => ScriptVal::Empty,
        })
    }
    fn value_type(data: &JsValData) -> i32 {
        match data {
            JsValData::Undefined => JsUndefined,
            JsValData::Null => JsNull,
            JsValData::Bool(_) => JsBoolean,
            JsValData::Number(_) => JsNumber,
            JsValData::String { .. } => JsString,
            JsValData::Object { is_error: true, .. } => JsError,
            JsValData::Object { is_error: false, .. } => JsObject,
            JsValData::Array { .. } => JsArray,
            JsValData::Symbol { .. } => JsSymbol,
            JsValData::Function { .. } => JsFunction,
            JsValData::ArrayBuffer { .. } => JsArrayBuffer,
            JsValData::TypedArray { .. } => JsTypedArray,
            JsValData::DataView { .. } => JsDataView,
        }
    }
    fn to_bool(data: &JsValData) -> bool {
        match data {
            JsValData::Undefined | JsValData::Null => false,
            JsValData::Bool(b) => *b,
            JsValData::Number(f) => *f != 0.0 && !f.is_nan(),
            JsValData::String { utf16 } => utf16.len() > 1,
            _ => true,
        }
    }
    fn to_number(data: &JsValData) -> f64 {
        match data {
            JsValData::Undefined => f64::NAN,
            JsValData::Null => 0.0,
            JsValData::Bool(b) => if *b { 1.0 } else { 0.0 },
            JsValData::Number(f) => *f,
            JsValData::String { utf16 } => {
                let len = utf16.len().saturating_sub(1);
                let s = String::from_utf16_lossy(&utf16[..len]);
                if s.trim().is_empty() { 0.0 } else { s.trim().parse::<f64>().unwrap_or(f64::NAN) }
            }
            _ => f64::NAN,
        }
    }
    fn to_string(data: &JsValData) -> String {
        match data {
            JsValData::Undefined => "undefined".to_string(),
            JsValData::Null => "null".to_string(),
            JsValData::Bool(b) => if *b { "true".to_string() } else { "false".to_string() },
            JsValData::Number(f) => ScriptVal::Float(*f).to_js_string(),
            JsValData::String { utf16 } => {
                let len = utf16.len().saturating_sub(1);
                String::from_utf16_lossy(&utf16[..len])
            }
            JsValData::Symbol { desc } => format!("Symbol({desc})"),
            JsValData::Function { .. } => "function () { [native code] }".to_string(),
            JsValData::Object { is_error: true, .. } => "Error".to_string(),
            _ => "[object Object]".to_string(),
        }
    }
}

static JSRT: OnceLock<Mutex<JsRtState>> = OnceLock::new();

fn jsrt_state() -> &'static Mutex<JsRtState> {
    JSRT.get_or_init(|| Mutex::new(JsRtState::new()))
}

// ---------------------------------------------------------------------------
// ActiveScript COM Class Factory for chakra.dll
// ---------------------------------------------------------------------------

struct ChakraFactoryInner;
impl Drop for ChakraFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PFactory = *mut ComObj<ChakraFactoryInner>;

unsafe extern "win64" fn cf_qi(this: PFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_active_script_engine(
        ActiveScriptConfig {
            engine_name: "Chakra",
            major_version: 11,
            minor_version: 0,
            build_number: 19041,
            case_insensitive: false,
            eval_fn: eval_js_source,
        },
        &ACTIVE_OBJECTS,
        riid,
        ppv,
    )
}

unsafe extern "win64" fn cf_lock_server(_this: PFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ChakraFactoryInner> as *const () as usize,
            com_release::<ChakraFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// COM DLL Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_Chakra && clsid != CLSID_ChakraEdge && clsid != CLSID_JScript {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(factory_vtbl(), ChakraFactoryInner);
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Core JsRT Runtime & Context Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn JsCreateRuntime(
    _attributes: u32,
    _thread_service: *mut c_void,
    runtime: *mut JsRuntimeHandle,
) -> JsErrorCode {
    if runtime.is_null() {
        return JsErrorNullArgument;
    }
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let id = rt.alloc_id();
    rt.runtimes.insert(
        id,
        JsRuntimeRec {
            memory_limit: usize::MAX,
            disabled: false,
            contexts: Vec::new(),
        },
    );
    std::ptr::write_unaligned(runtime, id as JsRuntimeHandle);
    JsNoError
}

pub unsafe extern "win64" fn JsDisposeRuntime(runtime: JsRuntimeHandle) -> JsErrorCode {
    if runtime.is_null() {
        return JsErrorInvalidArgument;
    }
    let id = runtime as usize;
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.runtimes.remove(&id) else {
        return JsErrorInvalidArgument;
    };
    let cur = CURRENT_CONTEXT.with(|c| c.get());
    for cid in rec.contexts {
        if cur == cid {
            CURRENT_CONTEXT.with(|c| c.set(0));
        }
        rt.contexts.remove(&cid);
        rt.values.retain(|_, v| v.ctx_id != cid);
    }
    JsNoError
}

pub unsafe extern "win64" fn JsCreateContext(
    runtime: JsRuntimeHandle,
    new_context: *mut JsContextRef,
) -> JsErrorCode {
    if new_context.is_null() {
        return JsErrorNullArgument;
    }
    if runtime.is_null() {
        return JsErrorInvalidArgument;
    }
    let rt_id = runtime as usize;
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    if !rt.runtimes.contains_key(&rt_id) {
        return JsErrorInvalidArgument;
    }
    let ctx_id = rt.alloc_id();
    let undef_id = rt.alloc_id();
    let null_id = rt.alloc_id();
    let true_id = rt.alloc_id();
    let false_id = rt.alloc_id();
    let global_id = rt.alloc_id();
    rt.values.insert(undef_id, JsValueRec { ctx_id, refs: 1, data: JsValData::Undefined });
    rt.values.insert(null_id, JsValueRec { ctx_id, refs: 1, data: JsValData::Null });
    rt.values.insert(true_id, JsValueRec { ctx_id, refs: 1, data: JsValData::Bool(true) });
    rt.values.insert(false_id, JsValueRec { ctx_id, refs: 1, data: JsValData::Bool(false) });
    rt.values.insert(
        global_id,
        JsValueRec {
            ctx_id,
            refs: 1,
            data: JsValData::Object {
                props: HashMap::new(),
                indexed: HashMap::new(),
                proto: None,
                extensible: true,
                external_data: None,
                ext_indexed: None,
                is_error: false,
            },
        },
    );
    rt.contexts.insert(
        ctx_id,
        JsContextRec {
            runtime_id: rt_id,
            data: 0,
            global_obj: global_id,
            undefined_val: undef_id,
            null_val: null_id,
            true_val: true_id,
            false_val: false_id,
            exception: None,
            globals_store: Arc::new(Mutex::new(DispatchExStore::new(false))),
        },
    );
    if let Some(r) = rt.runtimes.get_mut(&rt_id) {
        r.contexts.push(ctx_id);
    }
    std::ptr::write_unaligned(new_context, ctx_id as JsContextRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetCurrentContext(current_context: *mut JsContextRef) -> JsErrorCode {
    if current_context.is_null() {
        return JsErrorNullArgument;
    }
    let id = CURRENT_CONTEXT.with(|c| c.get());
    std::ptr::write_unaligned(current_context, id as JsContextRef);
    JsNoError
}

pub unsafe extern "win64" fn JsSetCurrentContext(context: JsContextRef) -> JsErrorCode {
    let id = context as usize;
    if id != 0 {
        let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
        if !rt.contexts.contains_key(&id) {
            return JsErrorInvalidArgument;
        }
    }
    CURRENT_CONTEXT.with(|c| c.set(id));
    JsNoError
}

pub unsafe extern "win64" fn JsGetRuntime(
    context: JsContextRef,
    runtime: *mut JsRuntimeHandle,
) -> JsErrorCode {
    if runtime.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = rt.contexts.get(&(context as usize)) else {
        return JsErrorInvalidArgument;
    };
    std::ptr::write_unaligned(runtime, ctx.runtime_id as JsRuntimeHandle);
    JsNoError
}

pub unsafe extern "win64" fn JsGetContextData(
    context: JsContextRef,
    data: *mut *mut c_void,
) -> JsErrorCode {
    if data.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = rt.contexts.get(&(context as usize)) else {
        return JsErrorInvalidArgument;
    };
    std::ptr::write_unaligned(data, ctx.data as *mut c_void);
    JsNoError
}

pub unsafe extern "win64" fn JsSetContextData(
    context: JsContextRef,
    data: *mut c_void,
) -> JsErrorCode {
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = rt.contexts.get_mut(&(context as usize)) else {
        return JsErrorInvalidArgument;
    };
    ctx.data = data as usize;
    JsNoError
}

pub unsafe extern "win64" fn JsGetContextOfObject(
    object: JsValueRef,
    context: *mut JsContextRef,
) -> JsErrorCode {
    if context.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(v) = rt.values.get(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    std::ptr::write_unaligned(context, v.ctx_id as JsContextRef);
    JsNoError
}

pub unsafe extern "win64" fn JsCollectGarbage(runtime: JsRuntimeHandle) -> JsErrorCode {
    if runtime.is_null() {
        return JsErrorInvalidArgument;
    }
    JsNoError
}

pub unsafe extern "win64" fn JsGetRuntimeMemoryUsage(
    runtime: JsRuntimeHandle,
    memory_usage: *mut usize,
) -> JsErrorCode {
    if memory_usage.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    if !rt.runtimes.contains_key(&(runtime as usize)) {
        return JsErrorInvalidArgument;
    }
    std::ptr::write_unaligned(memory_usage, rt.values.len() * 64);
    JsNoError
}

pub unsafe extern "win64" fn JsGetRuntimeMemoryLimit(
    runtime: JsRuntimeHandle,
    memory_limit: *mut usize,
) -> JsErrorCode {
    if memory_limit.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = rt.runtimes.get(&(runtime as usize)) else {
        return JsErrorInvalidArgument;
    };
    std::ptr::write_unaligned(memory_limit, r.memory_limit);
    JsNoError
}

pub unsafe extern "win64" fn JsSetRuntimeMemoryLimit(
    runtime: JsRuntimeHandle,
    memory_limit: usize,
) -> JsErrorCode {
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = rt.runtimes.get_mut(&(runtime as usize)) else {
        return JsErrorInvalidArgument;
    };
    r.memory_limit = memory_limit;
    JsNoError
}

pub unsafe extern "win64" fn JsDisableRuntimeExecution(runtime: JsRuntimeHandle) -> JsErrorCode {
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = rt.runtimes.get_mut(&(runtime as usize)) else {
        return JsErrorInvalidArgument;
    };
    r.disabled = true;
    JsNoError
}

pub unsafe extern "win64" fn JsEnableRuntimeExecution(runtime: JsRuntimeHandle) -> JsErrorCode {
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = rt.runtimes.get_mut(&(runtime as usize)) else {
        return JsErrorInvalidArgument;
    };
    r.disabled = false;
    JsNoError
}

pub unsafe extern "win64" fn JsIsRuntimeExecutionDisabled(
    runtime: JsRuntimeHandle,
    is_disabled: *mut u8,
) -> JsErrorCode {
    if is_disabled.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = rt.runtimes.get(&(runtime as usize)) else {
        return JsErrorInvalidArgument;
    };
    std::ptr::write_unaligned(is_disabled, u8::from(r.disabled));
    JsNoError
}

pub unsafe extern "win64" fn JsIdle(next_idle_tick: *mut u32) -> JsErrorCode {
    if !next_idle_tick.is_null() {
        std::ptr::write_unaligned(next_idle_tick, u32::MAX);
    }
    JsNoError
}

// ---------------------------------------------------------------------------
// Value Lifecycle, Primitives, Conversions, Equality
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn JsAddRef(r: JsRef, count: *mut u32) -> JsErrorCode {
    if r.is_null() {
        return JsErrorInvalidArgument;
    }
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let new_c = if let Some(v) = rt.values.get_mut(&(r as usize)) {
        v.refs = v.refs.saturating_add(1);
        v.refs
    } else if rt.contexts.contains_key(&(r as usize)) || rt.prop_ids.contains_key(&(r as usize)) {
        1
    } else {
        return JsErrorInvalidArgument;
    };
    if !count.is_null() {
        std::ptr::write_unaligned(count, new_c);
    }
    JsNoError
}

pub unsafe extern "win64" fn JsRelease(r: JsRef, count: *mut u32) -> JsErrorCode {
    if r.is_null() {
        return JsErrorInvalidArgument;
    }
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let new_c = if let Some(v) = rt.values.get_mut(&(r as usize)) {
        v.refs = v.refs.saturating_sub(1);
        v.refs
    } else if rt.contexts.contains_key(&(r as usize)) || rt.prop_ids.contains_key(&(r as usize)) {
        0
    } else {
        return JsErrorInvalidArgument;
    };
    if !count.is_null() {
        std::ptr::write_unaligned(count, new_c);
    }
    JsNoError
}

pub unsafe extern "win64" fn JsGetGlobalObject(global: *mut JsValueRef) -> JsErrorCode {
    if global.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = rt.contexts.get(&cid) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(global, ctx.global_obj as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetUndefinedValue(out: *mut JsValueRef) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = rt.contexts.get(&cid) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, ctx.undefined_val as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetNullValue(out: *mut JsValueRef) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = rt.contexts.get(&cid) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, ctx.null_val as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetTrueValue(out: *mut JsValueRef) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = rt.contexts.get(&cid) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, ctx.true_val as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetFalseValue(out: *mut JsValueRef) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = rt.contexts.get(&cid) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, ctx.false_val as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsBoolToBoolean(value: u8, out: *mut JsValueRef) -> JsErrorCode {
    if value != 0 {
        JsGetTrueValue(out)
    } else {
        JsGetFalseValue(out)
    }
}

pub unsafe extern "win64" fn JsBooleanToBool(value: JsValueRef, out: *mut u8) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(value as usize)) else {
        return JsErrorInvalidArgument;
    };
    match rec.data {
        JsValData::Bool(b) => {
            std::ptr::write_unaligned(out, u8::from(b));
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsIntToNumber(int_value: i32, out: *mut JsValueRef) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = rt.alloc_value(cid, JsValData::Number(int_value as f64)) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsNumberToInt(value: JsValueRef, out: *mut i32) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(value as usize)) else {
        return JsErrorInvalidArgument;
    };
    match rec.data {
        JsValData::Number(f) => {
            std::ptr::write_unaligned(out, f as i32);
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsNumberToDouble(value: JsValueRef, out: *mut f64) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(value as usize)) else {
        return JsErrorInvalidArgument;
    };
    match rec.data {
        JsValData::Number(f) => {
            std::ptr::write_unaligned(out, f);
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsPointerToString(
    string_value: LPCWSTR,
    string_length: usize,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() || (string_length > 0 && string_value.is_null()) {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    const MAX_JS_STRING_LEN: usize = 64 * 1024 * 1024;
    let Some(cap) = string_length.checked_add(1) else {
        return JsErrorInvalidArgument;
    };
    if string_length > MAX_JS_STRING_LEN {
        return JsErrorInvalidArgument;
    }
    let mut utf16 = Vec::with_capacity(cap);
    for i in 0..string_length {
        utf16.push(std::ptr::read_unaligned(string_value.add(i)));
    }
    utf16.push(0);
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = rt.alloc_value(cid, JsValData::String { utf16 }) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsStringToPointer(
    value: JsValueRef,
    string_value: *mut LPCWSTR,
    string_length: *mut usize,
) -> JsErrorCode {
    if string_value.is_null() || string_length.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(value as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &rec.data {
        JsValData::String { utf16 } => {
            std::ptr::write_unaligned(string_value, utf16.as_ptr());
            std::ptr::write_unaligned(string_length, utf16.len().saturating_sub(1));
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsGetStringLength(value: JsValueRef, len: *mut i32) -> JsErrorCode {
    if len.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(value as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &rec.data {
        JsValData::String { utf16 } => {
            std::ptr::write_unaligned(len, utf16.len().saturating_sub(1) as i32);
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsGetValueType(value: JsValueRef, vtype: *mut i32) -> JsErrorCode {
    if vtype.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(value as usize)) else {
        return JsErrorInvalidArgument;
    };
    std::ptr::write_unaligned(vtype, JsRtState::value_type(&rec.data));
    JsNoError
}

pub unsafe extern "win64" fn JsConvertValueToBoolean(
    value: JsValueRef,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(value as usize)) else {
        return JsErrorInvalidArgument;
    };
    let Some(ctx) = rt.contexts.get(&cid) else {
        return JsErrorNoCurrentContext;
    };
    let res = if JsRtState::to_bool(&rec.data) { ctx.true_val } else { ctx.false_val };
    std::ptr::write_unaligned(out, res as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsConvertValueToNumber(
    value: JsValueRef,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(value as usize)) else {
        return JsErrorInvalidArgument;
    };
    let num = JsRtState::to_number(&rec.data);
    let Some(id) = rt.alloc_value(cid, JsValData::Number(num)) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsConvertValueToString(
    value: JsValueRef,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(value as usize)) else {
        return JsErrorInvalidArgument;
    };
    let s = JsRtState::to_string(&rec.data);
    let Some(id) = rt.alloc_value(cid, JsValData::String { utf16: to_wide_z(&s) }) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsConvertValueToObject(
    value: JsValueRef,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(value as usize)) else {
        return JsErrorInvalidArgument;
    };
    if matches!(rec.data, JsValData::Undefined | JsValData::Null) {
        return JsErrorScriptException;
    }
    std::ptr::write_unaligned(out, value);
    JsNoError
}

pub unsafe extern "win64" fn JsEquals(
    a: JsValueRef,
    b: JsValueRef,
    out: *mut u8,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let (Some(ra), Some(rb)) = (rt.values.get(&(a as usize)), rt.values.get(&(b as usize))) else {
        return JsErrorInvalidArgument;
    };
    let eq = match (&ra.data, &rb.data) {
        (JsValData::Undefined, JsValData::Undefined)
        | (JsValData::Null, JsValData::Null)
        | (JsValData::Undefined, JsValData::Null)
        | (JsValData::Null, JsValData::Undefined) => true,
        (JsValData::Bool(x), JsValData::Bool(y)) => x == y,
        (JsValData::Number(x), JsValData::Number(y)) => x == y,
        (JsValData::String { utf16: x }, JsValData::String { utf16: y }) => x == y,
        _ => a == b,
    };
    std::ptr::write_unaligned(out, u8::from(eq));
    JsNoError
}

pub unsafe extern "win64" fn JsStrictEquals(
    a: JsValueRef,
    b: JsValueRef,
    out: *mut u8,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let (Some(ra), Some(rb)) = (rt.values.get(&(a as usize)), rt.values.get(&(b as usize))) else {
        return JsErrorInvalidArgument;
    };
    let eq = match (&ra.data, &rb.data) {
        (JsValData::Undefined, JsValData::Undefined) | (JsValData::Null, JsValData::Null) => true,
        (JsValData::Bool(x), JsValData::Bool(y)) => x == y,
        (JsValData::Number(x), JsValData::Number(y)) => x == y,
        (JsValData::String { utf16: x }, JsValData::String { utf16: y }) => x == y,
        _ => a == b,
    };
    std::ptr::write_unaligned(out, u8::from(eq));
    JsNoError
}

pub unsafe extern "win64" fn JsInstanceOf(
    _object: JsValueRef,
    _constructor: JsValueRef,
    result: *mut u8,
) -> JsErrorCode {
    if result.is_null() {
        return JsErrorNullArgument;
    }
    std::ptr::write_unaligned(result, 0);
    JsNoError
}

// ---------------------------------------------------------------------------
// Objects, Properties, Arrays, Buffers, Functions, Errors, Script Execution
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn JsCreateObject(out: *mut JsValueRef) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = rt.alloc_value(
        cid,
        JsValData::Object {
            props: HashMap::new(),
            indexed: HashMap::new(),
            proto: None,
            extensible: true,
            external_data: None,
            ext_indexed: None,
            is_error: false,
        },
    ) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsCreateExternalObject(
    data: *mut c_void,
    _finalize_cb: *mut c_void,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = rt.alloc_value(
        cid,
        JsValData::Object {
            props: HashMap::new(),
            indexed: HashMap::new(),
            proto: None,
            extensible: true,
            external_data: Some(data as usize),
            ext_indexed: None,
            is_error: false,
        },
    ) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetExternalData(
    object: JsValueRef,
    data: *mut *mut c_void,
) -> JsErrorCode {
    if data.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    match rec.data {
        JsValData::Object { external_data: Some(d), .. } => {
            std::ptr::write_unaligned(data, d as *mut c_void);
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsSetExternalData(
    object: JsValueRef,
    data: *mut c_void,
) -> JsErrorCode {
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get_mut(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &mut rec.data {
        JsValData::Object { external_data, .. } if external_data.is_some() => {
            *external_data = Some(data as usize);
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsHasExternalData(object: JsValueRef, out: *mut u8) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    let has = matches!(rec.data, JsValData::Object { external_data: Some(_), .. });
    std::ptr::write_unaligned(out, u8::from(has));
    JsNoError
}

pub unsafe extern "win64" fn JsCreateArray(length: u32, out: *mut JsValueRef) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(undef) = rt.contexts.get(&cid).map(|c| c.undefined_val) else {
        return JsErrorNoCurrentContext;
    };
    let elems = vec![undef; (length as usize).min(1024 * 1024)];
    let Some(id) = rt.alloc_value(cid, JsValData::Array { elems, props: HashMap::new() }) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsCreateArrayBuffer(
    byte_length: u32,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = rt.alloc_value(
        cid,
        JsValData::ArrayBuffer {
            data: vec![0u8; byte_length as usize],
            external_ptr: None,
        },
    ) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsCreateExternalArrayBuffer(
    data: *mut c_void,
    byte_length: u32,
    _finalize_cb: *mut c_void,
    _cb_state: *mut c_void,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = rt.alloc_value(
        cid,
        JsValData::ArrayBuffer {
            data: Vec::new(),
            external_ptr: Some((data as usize, byte_length)),
        },
    ) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetArrayBufferStorage(
    array_buffer: JsValueRef,
    buffer: *mut *mut u8,
    buffer_length: *mut u32,
) -> JsErrorCode {
    if buffer.is_null() || buffer_length.is_null() {
        return JsErrorNullArgument;
    }
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get_mut(&(array_buffer as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &mut rec.data {
        JsValData::ArrayBuffer { data, external_ptr } => {
            if let Some((ptr, len)) = *external_ptr {
                std::ptr::write_unaligned(buffer, ptr as *mut u8);
                std::ptr::write_unaligned(buffer_length, len);
            } else {
                std::ptr::write_unaligned(buffer, data.as_mut_ptr());
                std::ptr::write_unaligned(buffer_length, data.len() as u32);
            }
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

fn typed_array_elem_size(array_type: i32) -> u32 {
    match array_type {
        0 | 1 | 2 => 1, // Int8, Uint8, Uint8Clamped
        3 | 4 => 2,     // Int16, Uint16
        5 | 6 | 7 => 4, // Int32, Uint32, Float32
        8 => 8,         // Float64
        _ => 1,
    }
}

pub unsafe extern "win64" fn JsCreateTypedArray(
    array_type: i32,
    base_array: JsValueRef,
    byte_offset: u32,
    element_length: u32,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let Some(total_bytes) = element_length.checked_mul(typed_array_elem_size(array_type)) else {
        return JsErrorInvalidArgument;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let buffer_id = if base_array.is_null() {
        let bytes = total_bytes as usize;
        let Some(bid) = rt.alloc_value(
            cid,
            JsValData::ArrayBuffer {
                data: vec![0u8; bytes],
                external_ptr: None,
            },
        ) else {
            return JsErrorNoCurrentContext;
        };
        bid
    } else {
        base_array as usize
    };
    let Some(id) = rt.alloc_value(
        cid,
        JsValData::TypedArray {
            array_type,
            buffer_id,
            byte_offset,
            element_length,
        },
    ) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetTypedArrayInfo(
    typed_array: JsValueRef,
    array_type: *mut i32,
    array_buffer: *mut JsValueRef,
    byte_offset: *mut u32,
    byte_length: *mut u32,
) -> JsErrorCode {
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(typed_array as usize)) else {
        return JsErrorInvalidArgument;
    };
    match rec.data {
        JsValData::TypedArray {
            array_type: t,
            buffer_id,
            byte_offset: off,
            element_length,
        } => {
            let Some(blen) = element_length.checked_mul(typed_array_elem_size(t)) else {
                return JsErrorInvalidArgument;
            };
            if !array_type.is_null() {
                std::ptr::write_unaligned(array_type, t);
            }
            if !array_buffer.is_null() {
                std::ptr::write_unaligned(array_buffer, buffer_id as JsValueRef);
            }
            if !byte_offset.is_null() {
                std::ptr::write_unaligned(byte_offset, off);
            }
            if !byte_length.is_null() {
                std::ptr::write_unaligned(byte_length, blen);
            }
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsGetTypedArrayStorage(
    typed_array: JsValueRef,
    buffer: *mut *mut u8,
    buffer_length: *mut u32,
    array_type: *mut i32,
    element_size: *mut i32,
) -> JsErrorCode {
    if buffer.is_null() || buffer_length.is_null() {
        return JsErrorNullArgument;
    }
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let (t, bid, off, elen) = match rt.values.get(&(typed_array as usize)).map(|r| &r.data) {
        Some(JsValData::TypedArray {
            array_type,
            buffer_id,
            byte_offset,
            element_length,
        }) => (*array_type, *buffer_id, *byte_offset, *element_length),
        _ => return JsErrorInvalidArgument,
    };
    let esz = typed_array_elem_size(t);
    let Some(byte_len) = elen.checked_mul(esz) else {
        return JsErrorInvalidArgument;
    };
    let Some(buf_rec) = rt.values.get_mut(&bid) else {
        return JsErrorInvalidArgument;
    };
    match &mut buf_rec.data {
        JsValData::ArrayBuffer { data, external_ptr } => {
            let ptr = if let Some((p, ext_len)) = *external_ptr {
                if p == 0 {
                    return JsErrorInvalidArgument;
                }
                let Some(end) = (off as u64).checked_add(byte_len as u64) else {
                    return JsErrorInvalidArgument;
                };
                if end > ext_len as u64 {
                    return JsErrorInvalidArgument;
                }
                (p as *mut u8).add(off as usize)
            } else {
                let Some(end) = (off as usize).checked_add(byte_len as usize) else {
                    return JsErrorInvalidArgument;
                };
                if end > data.len() {
                    return JsErrorInvalidArgument;
                }
                data.as_mut_ptr().add(off as usize)
            };
            std::ptr::write_unaligned(buffer, ptr);
            std::ptr::write_unaligned(buffer_length, byte_len);
            if !array_type.is_null() {
                std::ptr::write_unaligned(array_type, t);
            }
            if !element_size.is_null() {
                std::ptr::write_unaligned(element_size, esz as i32);
            }
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsCreateDataView(
    array_buffer: JsValueRef,
    byte_offset: u32,
    byte_length: u32,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = rt.alloc_value(
        cid,
        JsValData::DataView {
            buffer_id: array_buffer as usize,
            byte_offset,
            byte_length,
        },
    ) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetDataViewStorage(
    data_view: JsValueRef,
    buffer: *mut *mut u8,
    buffer_length: *mut u32,
) -> JsErrorCode {
    if buffer.is_null() || buffer_length.is_null() {
        return JsErrorNullArgument;
    }
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let (bid, off, blen) = match rt.values.get(&(data_view as usize)).map(|r| &r.data) {
        Some(JsValData::DataView {
            buffer_id,
            byte_offset,
            byte_length,
        }) => (*buffer_id, *byte_offset, *byte_length),
        _ => return JsErrorInvalidArgument,
    };
    let Some(buf_rec) = rt.values.get_mut(&bid) else {
        return JsErrorInvalidArgument;
    };
    match &mut buf_rec.data {
        JsValData::ArrayBuffer { data, external_ptr } => {
            let ptr = if let Some((p, ext_len)) = *external_ptr {
                if p == 0 {
                    return JsErrorInvalidArgument;
                }
                let Some(end) = (off as u64).checked_add(blen as u64) else {
                    return JsErrorInvalidArgument;
                };
                if end > ext_len as u64 {
                    return JsErrorInvalidArgument;
                }
                (p as *mut u8).add(off as usize)
            } else {
                let Some(end) = (off as usize).checked_add(blen as usize) else {
                    return JsErrorInvalidArgument;
                };
                if end > data.len() {
                    return JsErrorInvalidArgument;
                }
                data.as_mut_ptr().add(off as usize)
            };
            std::ptr::write_unaligned(buffer, ptr);
            std::ptr::write_unaligned(buffer_length, blen);
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsCreateSymbol(
    description: JsValueRef,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let desc = rt
        .values
        .get(&(description as usize))
        .map(|r| JsRtState::to_string(&r.data))
        .unwrap_or_default();
    let Some(id) = rt.alloc_value(cid, JsValData::Symbol { desc }) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetPropertyIdFromName(
    name: LPCWSTR,
    prop_id: *mut JsPropertyIdRef,
) -> JsErrorCode {
    if name.is_null() || prop_id.is_null() {
        return JsErrorNullArgument;
    }
    let s = from_wide(name);
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let id = rt.ensure_prop_name(&s);
    std::ptr::write_unaligned(prop_id, id as JsPropertyIdRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetPropertyNameFromId(
    prop_id: JsPropertyIdRef,
    name: *mut LPCWSTR,
) -> JsErrorCode {
    if name.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    match rt.prop_ids.get(&(prop_id as usize)) {
        Some(JsPropKey::Name { utf16, .. }) => {
            std::ptr::write_unaligned(name, utf16.as_ptr());
            JsNoError
        }
        Some(JsPropKey::Symbol(_)) => JsErrorPropertyNotString,
        None => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsGetPropertyIdType(
    prop_id: JsPropertyIdRef,
    prop_type: *mut i32,
) -> JsErrorCode {
    if prop_type.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    match rt.prop_ids.get(&(prop_id as usize)) {
        Some(JsPropKey::Name { .. }) => {
            std::ptr::write_unaligned(prop_type, 0); // JsPropertyIdTypeString
            JsNoError
        }
        Some(JsPropKey::Symbol(_)) => {
            std::ptr::write_unaligned(prop_type, 1); // JsPropertyIdTypeSymbol
            JsNoError
        }
        None => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsGetPropertyIdFromSymbol(
    symbol: JsValueRef,
    prop_id: *mut JsPropertyIdRef,
) -> JsErrorCode {
    if prop_id.is_null() {
        return JsErrorNullArgument;
    }
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let id = rt.ensure_prop_symbol(symbol as usize);
    std::ptr::write_unaligned(prop_id, id as JsPropertyIdRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetSymbolFromPropertyId(
    prop_id: JsPropertyIdRef,
    symbol: *mut JsValueRef,
) -> JsErrorCode {
    if symbol.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    match rt.prop_ids.get(&(prop_id as usize)) {
        Some(JsPropKey::Symbol(s)) => {
            std::ptr::write_unaligned(symbol, *s as JsValueRef);
            JsNoError
        }
        Some(JsPropKey::Name { .. }) => JsErrorPropertyNotSymbol,
        None => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsGetProperty(
    object: JsValueRef,
    prop_id: JsPropertyIdRef,
    value: *mut JsValueRef,
) -> JsErrorCode {
    if value.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(undef) = rt.contexts.get(&cid).map(|c| c.undefined_val) else {
        return JsErrorNoCurrentContext;
    };
    let Some(rec) = rt.values.get(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    let pid = prop_id as usize;
    let found = match &rec.data {
        JsValData::Object { props, .. }
        | JsValData::Array { props, .. }
        | JsValData::Function { props, .. } => props.get(&pid).copied(),
        _ => return JsErrorArgumentNotObject,
    };
    std::ptr::write_unaligned(value, found.unwrap_or(undef) as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsSetProperty(
    object: JsValueRef,
    prop_id: JsPropertyIdRef,
    value: JsValueRef,
    _use_strict_rules: u8,
) -> JsErrorCode {
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get_mut(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &mut rec.data {
        JsValData::Object { props, .. }
        | JsValData::Array { props, .. }
        | JsValData::Function { props, .. } => {
            props.insert(prop_id as usize, value as usize);
            JsNoError
        }
        _ => JsErrorArgumentNotObject,
    }
}

pub unsafe extern "win64" fn JsHasProperty(
    object: JsValueRef,
    prop_id: JsPropertyIdRef,
    has_prop: *mut u8,
) -> JsErrorCode {
    if has_prop.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    let has = match &rec.data {
        JsValData::Object { props, .. }
        | JsValData::Array { props, .. }
        | JsValData::Function { props, .. } => props.contains_key(&(prop_id as usize)),
        _ => return JsErrorArgumentNotObject,
    };
    std::ptr::write_unaligned(has_prop, u8::from(has));
    JsNoError
}

pub unsafe extern "win64" fn JsDeleteProperty(
    object: JsValueRef,
    prop_id: JsPropertyIdRef,
    _use_strict_rules: u8,
    result: *mut JsValueRef,
) -> JsErrorCode {
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(true_val) = rt.contexts.get(&cid).map(|c| c.true_val) else {
        return JsErrorNoCurrentContext;
    };
    let Some(rec) = rt.values.get_mut(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &mut rec.data {
        JsValData::Object { props, .. }
        | JsValData::Array { props, .. }
        | JsValData::Function { props, .. } => {
            props.remove(&(prop_id as usize));
            if !result.is_null() {
                std::ptr::write_unaligned(result, true_val as JsValueRef);
            }
            JsNoError
        }
        _ => JsErrorArgumentNotObject,
    }
}

pub unsafe extern "win64" fn JsDefineProperty(
    object: JsValueRef,
    prop_id: JsPropertyIdRef,
    _descriptor: JsValueRef,
    result: *mut u8,
) -> JsErrorCode {
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(undef) = rt.contexts.get(&cid).map(|c| c.undefined_val) else {
        return JsErrorNoCurrentContext;
    };
    let Some(rec) = rt.values.get_mut(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &mut rec.data {
        JsValData::Object { props, .. } => {
            props.entry(prop_id as usize).or_insert(undef);
            if !result.is_null() {
                std::ptr::write_unaligned(result, 1);
            }
            JsNoError
        }
        _ => JsErrorArgumentNotObject,
    }
}

pub unsafe extern "win64" fn JsGetOwnPropertyNames(
    object: JsValueRef,
    names_array: *mut JsValueRef,
) -> JsErrorCode {
    if names_array.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let prop_keys: Vec<usize> = match rt.values.get(&(object as usize)).map(|r| &r.data) {
        Some(JsValData::Object { props, .. })
        | Some(JsValData::Array { props, .. })
        | Some(JsValData::Function { props, .. }) => props.keys().copied().collect(),
        _ => return JsErrorArgumentNotObject,
    };
    let mut elems = Vec::new();
    for pid in prop_keys {
        if let Some(JsPropKey::Name { utf16, .. }) = rt.prop_ids.get(&pid).cloned() {
            if let Some(sid) = rt.alloc_value(cid, JsValData::String { utf16 }) {
                elems.push(sid);
            }
        }
    }
    let Some(arr_id) = rt.alloc_value(cid, JsValData::Array { elems, props: HashMap::new() }) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(names_array, arr_id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsGetOwnPropertySymbols(
    _object: JsValueRef,
    syms: *mut JsValueRef,
) -> JsErrorCode {
    JsCreateArray(0, syms)
}

pub unsafe extern "win64" fn JsGetOwnPropertyDescriptor(
    _object: JsValueRef,
    _prop_id: JsPropertyIdRef,
    descriptor: *mut JsValueRef,
) -> JsErrorCode {
    JsGetUndefinedValue(descriptor)
}

pub unsafe extern "win64" fn JsGetIndexedProperty(
    object: JsValueRef,
    index: JsValueRef,
    result: *mut JsValueRef,
) -> JsErrorCode {
    if result.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(undef) = rt.contexts.get(&cid).map(|c| c.undefined_val) else {
        return JsErrorNoCurrentContext;
    };
    let idx = rt
        .values
        .get(&(index as usize))
        .map(|r| JsRtState::to_number(&r.data).max(0.0) as usize)
        .unwrap_or(0);
    let Some(rec) = rt.values.get(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    let val = match &rec.data {
        JsValData::Array { elems, .. } => elems.get(idx).copied().unwrap_or(undef),
        JsValData::Object { indexed, .. } => indexed.get(&idx).copied().unwrap_or(undef),
        _ => return JsErrorArgumentNotObject,
    };
    std::ptr::write_unaligned(result, val as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsSetIndexedProperty(
    object: JsValueRef,
    index: JsValueRef,
    value: JsValueRef,
) -> JsErrorCode {
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(undef) = rt.contexts.get(&cid).map(|c| c.undefined_val) else {
        return JsErrorNoCurrentContext;
    };
    let idx = rt
        .values
        .get(&(index as usize))
        .map(|r| JsRtState::to_number(&r.data).max(0.0) as usize)
        .unwrap_or(0);
    let Some(rec) = rt.values.get_mut(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &mut rec.data {
        JsValData::Array { elems, .. } => {
            if idx >= elems.len() && idx < 1024 * 1024 {
                elems.resize(idx + 1, undef);
            }
            if idx < elems.len() {
                elems[idx] = value as usize;
            }
            JsNoError
        }
        JsValData::Object { indexed, .. } => {
            indexed.insert(idx, value as usize);
            JsNoError
        }
        _ => JsErrorArgumentNotObject,
    }
}

pub unsafe extern "win64" fn JsHasIndexedProperty(
    object: JsValueRef,
    index: JsValueRef,
    result: *mut u8,
) -> JsErrorCode {
    if result.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let idx = rt
        .values
        .get(&(index as usize))
        .map(|r| JsRtState::to_number(&r.data).max(0.0) as usize)
        .unwrap_or(0);
    let Some(rec) = rt.values.get(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    let has = match &rec.data {
        JsValData::Array { elems, .. } => idx < elems.len(),
        JsValData::Object { indexed, .. } => indexed.contains_key(&idx),
        _ => return JsErrorArgumentNotObject,
    };
    std::ptr::write_unaligned(result, u8::from(has));
    JsNoError
}

pub unsafe extern "win64" fn JsDeleteIndexedProperty(
    object: JsValueRef,
    index: JsValueRef,
) -> JsErrorCode {
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(undef) = rt.contexts.get(&cid).map(|c| c.undefined_val) else {
        return JsErrorNoCurrentContext;
    };
    let idx = rt
        .values
        .get(&(index as usize))
        .map(|r| JsRtState::to_number(&r.data).max(0.0) as usize)
        .unwrap_or(0);
    let Some(rec) = rt.values.get_mut(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &mut rec.data {
        JsValData::Array { elems, .. } => {
            if idx < elems.len() {
                elems[idx] = undef;
            }
            JsNoError
        }
        JsValData::Object { indexed, .. } => {
            indexed.remove(&idx);
            JsNoError
        }
        _ => JsErrorArgumentNotObject,
    }
}

pub unsafe extern "win64" fn JsSetIndexedPropertiesToExternalData(
    object: JsValueRef,
    data: *mut c_void,
    array_type: u32,
    element_length: u32,
) -> JsErrorCode {
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get_mut(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &mut rec.data {
        JsValData::Object { ext_indexed, .. } => {
            *ext_indexed = Some((data as usize, array_type, element_length));
            JsNoError
        }
        _ => JsErrorArgumentNotObject,
    }
}

pub unsafe extern "win64" fn JsGetIndexedPropertiesExternalData(
    object: JsValueRef,
    data: *mut *mut c_void,
    array_type: *mut u32,
    element_length: *mut u32,
) -> JsErrorCode {
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    match rec.data {
        JsValData::Object {
            ext_indexed: Some((ptr, t, len)),
            ..
        } => {
            if !data.is_null() {
                std::ptr::write_unaligned(data, ptr as *mut c_void);
            }
            if !array_type.is_null() {
                std::ptr::write_unaligned(array_type, t);
            }
            if !element_length.is_null() {
                std::ptr::write_unaligned(element_length, len);
            }
            JsNoError
        }
        _ => JsErrorInvalidArgument,
    }
}

pub unsafe extern "win64" fn JsHasIndexedPropertiesExternalData(
    object: JsValueRef,
    out: *mut u8,
) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let has = matches!(
        rt.values.get(&(object as usize)).map(|r| &r.data),
        Some(JsValData::Object { ext_indexed: Some(_), .. })
    );
    std::ptr::write_unaligned(out, u8::from(has));
    JsNoError
}

pub unsafe extern "win64" fn JsGetPrototype(
    object: JsValueRef,
    proto: *mut JsValueRef,
) -> JsErrorCode {
    if proto.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(null_val) = rt.contexts.get(&cid).map(|c| c.null_val) else {
        return JsErrorNoCurrentContext;
    };
    let p = match rt.values.get(&(object as usize)).map(|r| &r.data) {
        Some(JsValData::Object { proto, .. }) => proto.unwrap_or(null_val),
        _ => null_val,
    };
    std::ptr::write_unaligned(proto, p as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsSetPrototype(
    object: JsValueRef,
    proto: JsValueRef,
) -> JsErrorCode {
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get_mut(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    match &mut rec.data {
        JsValData::Object { proto: p, .. } => {
            *p = Some(proto as usize);
            JsNoError
        }
        _ => JsErrorArgumentNotObject,
    }
}

pub unsafe extern "win64" fn JsPreventExtension(object: JsValueRef) -> JsErrorCode {
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = rt.values.get_mut(&(object as usize)) else {
        return JsErrorInvalidArgument;
    };
    if let JsValData::Object { extensible, .. } = &mut rec.data {
        *extensible = false;
        JsNoError
    } else {
        JsErrorArgumentNotObject
    }
}

pub unsafe extern "win64" fn JsGetExtensionAllowed(
    object: JsValueRef,
    allowed: *mut u8,
) -> JsErrorCode {
    if allowed.is_null() {
        return JsErrorNullArgument;
    }
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let ok = match rt.values.get(&(object as usize)).map(|r| &r.data) {
        Some(JsValData::Object { extensible, .. }) => *extensible,
        _ => return JsErrorArgumentNotObject,
    };
    std::ptr::write_unaligned(allowed, u8::from(ok));
    JsNoError
}

pub unsafe extern "win64" fn JsCreateFunction(
    native_fn: *mut c_void,
    cb_state: *mut c_void,
    out: *mut JsValueRef,
) -> JsErrorCode {
    if out.is_null() || native_fn.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = rt.alloc_value(
        cid,
        JsValData::Function {
            native_cb: native_fn as usize,
            cb_state: cb_state as usize,
            parsed_source: None,
            props: HashMap::new(),
        },
    ) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsCreateNamedFunction(
    _name: JsValueRef,
    native_fn: *mut c_void,
    cb_state: *mut c_void,
    out: *mut JsValueRef,
) -> JsErrorCode {
    JsCreateFunction(native_fn, cb_state, out)
}

pub unsafe extern "win64" fn JsCallFunction(
    function: JsValueRef,
    arguments: *mut JsValueRef,
    argument_count: u16,
    result: *mut JsValueRef,
) -> JsErrorCode {
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let (cb, state, parsed_src, undef) = {
        let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(undef) = rt.contexts.get(&cid).map(|c| c.undefined_val) else {
            return JsErrorNoCurrentContext;
        };
        match rt.values.get(&(function as usize)).map(|r| &r.data) {
            Some(JsValData::Function {
                native_cb,
                cb_state,
                parsed_source,
                ..
            }) => (*native_cb, *cb_state, parsed_source.clone(), undef),
            _ => return JsErrorInvalidArgument,
        }
    };
    if cb == 0 {
        return if let Some(src) = parsed_src {
            eval_js_in_ctx(cid, &src, result)
        } else {
            JsErrorInvalidArgument
        };
    }
    // Call guest native callback outside the Mutex!
    let ret = crate::call_guest8(
        cb,
        function as u64,
        0, // isConstructCall = false
        arguments as u64,
        argument_count as u64,
        state as u64,
        0,
        0,
        0,
    ) as JsValueRef;
    if !result.is_null() {
        let out_val = if ret.is_null() { undef as JsValueRef } else { ret };
        std::ptr::write_unaligned(result, out_val);
    }
    JsNoError
}

pub unsafe extern "win64" fn JsConstructObject(
    function: JsValueRef,
    arguments: *mut JsValueRef,
    argument_count: u16,
    result: *mut JsValueRef,
) -> JsErrorCode {
    if result.is_null() {
        return JsErrorNullArgument;
    }
    let Some(_cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let (cb, state) = {
        let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
        match rt.values.get(&(function as usize)).map(|r| &r.data) {
            Some(JsValData::Function { native_cb, cb_state, .. }) => (*native_cb, *cb_state),
            _ => return JsErrorInvalidArgument,
        }
    };
    if cb == 0 {
        return JsErrorInvalidArgument;
    }
    let ret = crate::call_guest8(
        cb,
        function as u64,
        1, // isConstructCall = true
        arguments as u64,
        argument_count as u64,
        state as u64,
        0,
        0,
        0,
    ) as JsValueRef;
    if ret.is_null() {
        JsCreateObject(result)
    } else {
        std::ptr::write_unaligned(result, ret);
        JsNoError
    }
}

unsafe fn create_error_obj(message: JsValueRef, out: *mut JsValueRef) -> JsErrorCode {
    if out.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let msg_pid = rt.ensure_prop_name("message");
    let mut props = HashMap::new();
    if !message.is_null() {
        props.insert(msg_pid, message as usize);
    }
    let Some(id) = rt.alloc_value(
        cid,
        JsValData::Object {
            props,
            indexed: HashMap::new(),
            proto: None,
            extensible: true,
            external_data: None,
            ext_indexed: None,
            is_error: true,
        },
    ) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(out, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsCreateError(msg: JsValueRef, out: *mut JsValueRef) -> JsErrorCode {
    create_error_obj(msg, out)
}
pub unsafe extern "win64" fn JsCreateRangeError(msg: JsValueRef, out: *mut JsValueRef) -> JsErrorCode {
    create_error_obj(msg, out)
}
pub unsafe extern "win64" fn JsCreateReferenceError(msg: JsValueRef, out: *mut JsValueRef) -> JsErrorCode {
    create_error_obj(msg, out)
}
pub unsafe extern "win64" fn JsCreateSyntaxError(msg: JsValueRef, out: *mut JsValueRef) -> JsErrorCode {
    create_error_obj(msg, out)
}
pub unsafe extern "win64" fn JsCreateTypeError(msg: JsValueRef, out: *mut JsValueRef) -> JsErrorCode {
    create_error_obj(msg, out)
}
pub unsafe extern "win64" fn JsCreateURIError(msg: JsValueRef, out: *mut JsValueRef) -> JsErrorCode {
    create_error_obj(msg, out)
}

pub unsafe extern "win64" fn JsHasException(has_ex: *mut u8) -> JsErrorCode {
    if has_ex.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let has = rt.contexts.get(&cid).and_then(|c| c.exception).is_some();
    std::ptr::write_unaligned(has_ex, u8::from(has));
    JsNoError
}

pub unsafe extern "win64" fn JsGetAndClearException(exception: *mut JsValueRef) -> JsErrorCode {
    if exception.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = rt.contexts.get_mut(&cid) else {
        return JsErrorNoCurrentContext;
    };
    let ex = ctx.exception.take().unwrap_or(0);
    std::ptr::write_unaligned(exception, ex as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsSetException(exception: JsValueRef) -> JsErrorCode {
    if exception.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = rt.contexts.get_mut(&cid) else {
        return JsErrorNoCurrentContext;
    };
    ctx.exception = Some(exception as usize);
    JsNoError
}

unsafe fn eval_js_in_ctx(cid: usize, src: &str, result: *mut JsValueRef) -> JsErrorCode {
    let (store, disabled) = {
        let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = rt.contexts.get(&cid) else {
            return JsErrorNoCurrentContext;
        };
        let dis = rt.runtimes.get(&ctx.runtime_id).map(|r| r.disabled).unwrap_or(false);
        (Arc::clone(&ctx.globals_store), dis)
    };
    if disabled {
        return JsErrorInDisabledState;
    }
    match eval_js_source(src, &store) {
        Ok(sv) => {
            if !result.is_null() {
                let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(vid) = rt.script_val_to_js(cid, &sv) {
                    std::ptr::write_unaligned(result, vid as JsValueRef);
                }
            }
            JsNoError
        }
        Err(msg) => {
            let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(msg_id) = rt.alloc_value(cid, JsValData::String { utf16: to_wide_z(&msg) }) {
                let msg_pid = rt.ensure_prop_name("message");
                let mut props = HashMap::new();
                props.insert(msg_pid, msg_id);
                if let Some(err_id) = rt.alloc_value(
                    cid,
                    JsValData::Object {
                        props,
                        indexed: HashMap::new(),
                        proto: None,
                        extensible: true,
                        external_data: None,
                        ext_indexed: None,
                        is_error: true,
                    },
                ) {
                    if let Some(ctx) = rt.contexts.get_mut(&cid) {
                        ctx.exception = Some(err_id);
                    }
                }
            }
            JsErrorScriptCompile
        }
    }
}

pub unsafe extern "win64" fn JsRunScript(
    script: LPCWSTR,
    _source_context: usize,
    _source_url: LPCWSTR,
    result: *mut JsValueRef,
) -> JsErrorCode {
    if script.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let src = from_wide(script);
    eval_js_in_ctx(cid, &src, result)
}

pub unsafe extern "win64" fn JsParseScript(
    script: LPCWSTR,
    _source_context: usize,
    _source_url: LPCWSTR,
    result: *mut JsValueRef,
) -> JsErrorCode {
    if script.is_null() || result.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let src = from_wide(script);
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(id) = rt.alloc_value(
        cid,
        JsValData::Function {
            native_cb: 0,
            cb_state: 0,
            parsed_source: Some(src),
            props: HashMap::new(),
        },
    ) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(result, id as JsValueRef);
    JsNoError
}

pub unsafe extern "win64" fn JsParseScriptWithAttributes(
    script: LPCWSTR,
    source_context: usize,
    source_url: LPCWSTR,
    _parse_attributes: u32,
    result: *mut JsValueRef,
) -> JsErrorCode {
    JsParseScript(script, source_context, source_url, result)
}

pub unsafe extern "win64" fn JsValueToVariant(
    object: JsValueRef,
    variant: *mut u8,
) -> JsErrorCode {
    if variant.is_null() {
        return JsErrorNullArgument;
    }
    let sv = {
        let rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
        match rt.js_to_script_val(object as usize) {
            Some(v) => v,
            None => return JsErrorInvalidArgument,
        }
    };
    if sv.write_to_variant(variant) == S_OK {
        JsNoError
    } else {
        JsErrorFatal
    }
}

pub unsafe extern "win64" fn JsVariantToValue(
    variant: *const u8,
    value: *mut JsValueRef,
) -> JsErrorCode {
    if variant.is_null() || value.is_null() {
        return JsErrorNullArgument;
    }
    let Some(cid) = current_ctx_id() else {
        return JsErrorNoCurrentContext;
    };
    let sv = ScriptVal::from_variant(variant);
    let mut rt = jsrt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(vid) = rt.script_val_to_js(cid, &sv) else {
        return JsErrorNoCurrentContext;
    };
    std::ptr::write_unaligned(value, vid as JsValueRef);
    JsNoError
}

// ---------------------------------------------------------------------------
// Remaining JsRT / Serialization / Profiling / WinRT Projection / Internal Heap Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn JsSerializeScript(
    _script: LPCWSTR,
    _buffer: *mut u8,
    _buffer_size: *mut u32,
) -> JsErrorCode {
    JsErrorNotImplemented
}
pub unsafe extern "win64" fn JsParseSerializedScript(
    _script: LPCWSTR,
    _buffer: *mut u8,
    _source_context: usize,
    _source_url: LPCWSTR,
    result: *mut JsValueRef,
) -> JsErrorCode {
    if !result.is_null() {
        std::ptr::write_unaligned(result, std::ptr::null_mut());
    }
    JsErrorNotImplemented
}
pub unsafe extern "win64" fn JsParseSerializedScriptWithCallback(
    _load_cb: *mut c_void,
    _unload_cb: *mut c_void,
    _buffer: *mut u8,
    _source_context: usize,
    _source_url: LPCWSTR,
    result: *mut JsValueRef,
) -> JsErrorCode {
    if !result.is_null() {
        std::ptr::write_unaligned(result, std::ptr::null_mut());
    }
    JsErrorNotImplemented
}
pub unsafe extern "win64" fn JsRunSerializedScript(
    _script: LPCWSTR,
    _buffer: *mut u8,
    _source_context: usize,
    _source_url: LPCWSTR,
    result: *mut JsValueRef,
) -> JsErrorCode {
    if !result.is_null() {
        std::ptr::write_unaligned(result, std::ptr::null_mut());
    }
    JsErrorNotImplemented
}
pub unsafe extern "win64" fn JsRunSerializedScriptWithCallback(
    _load_cb: *mut c_void,
    _unload_cb: *mut c_void,
    _buffer: *mut u8,
    _source_context: usize,
    _source_url: LPCWSTR,
    result: *mut JsValueRef,
) -> JsErrorCode {
    if !result.is_null() {
        std::ptr::write_unaligned(result, std::ptr::null_mut());
    }
    JsErrorNotImplemented
}

pub unsafe extern "win64" fn JsStartDebugging() -> JsErrorCode { JsNoError }
pub unsafe extern "win64" fn JsStartProfiling(_cb: *mut c_void, _mask: i32, _ctx: u32) -> JsErrorCode { JsErrorNotImplemented }
pub unsafe extern "win64" fn JsStopProfiling(_reason: HRESULT) -> JsErrorCode { JsNoError }
pub unsafe extern "win64" fn JsEnumerateHeap(_enum_obj: *mut *mut c_void) -> JsErrorCode { JsErrorNotImplemented }
pub unsafe extern "win64" fn JsIsEnumeratingHeap(out: *mut u8) -> JsErrorCode {
    if out.is_null() { return JsErrorNullArgument; }
    std::ptr::write_unaligned(out, 0);
    JsNoError
}
pub unsafe extern "win64" fn JsSetRuntimeBeforeCollectCallback(_rt: JsRuntimeHandle, _state: *mut c_void, _cb: *mut c_void) -> JsErrorCode { JsNoError }
pub unsafe extern "win64" fn JsSetRuntimeMemoryAllocationCallback(_rt: JsRuntimeHandle, _state: *mut c_void, _cb: *mut c_void) -> JsErrorCode { JsNoError }
pub unsafe extern "win64" fn JsSetObjectBeforeCollectCallback(_obj: JsRef, _state: *mut c_void, _cb: *mut c_void) -> JsErrorCode { JsNoError }
pub unsafe extern "win64" fn JsSetPromiseContinuationCallback(_cb: *mut c_void, _state: *mut c_void) -> JsErrorCode { JsNoError }
pub unsafe extern "win64" fn JsCreateThreadService(_out: *mut *mut c_void) -> JsErrorCode { JsErrorNotImplemented }
pub unsafe extern "win64" fn JsProjectWinRTNamespace(_ns: LPCWSTR) -> JsErrorCode { JsErrorNotImplemented }
pub unsafe extern "win64" fn JsSetProjectionEnqueueCallback(_cb: *mut c_void, _ctx: *mut c_void) -> JsErrorCode { JsErrorNotImplemented }
pub unsafe extern "win64" fn JsInspectableToObject(_insp: *mut c_void, out: *mut JsValueRef) -> JsErrorCode {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    JsErrorNotImplemented
}
pub unsafe extern "win64" fn JsObjectToInspectable(_val: JsValueRef, out: *mut *mut c_void) -> JsErrorCode {
    write_null_out(out);
    JsErrorNotImplemented
}
pub unsafe extern "win64" fn JsDiscardBackgroundParse(_cookie: usize) -> JsErrorCode { JsNoError }
pub unsafe extern "win64" fn JsQueueBackgroundParse(_cb: *mut c_void, _state: *mut c_void, _cookie: *mut usize) -> JsErrorCode { JsErrorNotImplemented }
pub unsafe extern "win64" fn JsInitializeJITServer(_handle: HANDLE, _sec: *mut c_void, _ctx: *mut c_void) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CreateChakraEngine(_riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    write_null_out(ppv);
    E_NOTIMPL
}
pub unsafe extern "win64" fn DumpDiagInfo() {}
pub unsafe extern "win64" fn JsVarAddRef(_v: *mut c_void) -> u32 { 1 }
pub unsafe extern "win64" fn JsVarRelease(_v: *mut c_void) -> u32 { 0 }
pub unsafe extern "win64" fn JsVarToExtension(_v: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
pub unsafe extern "win64" fn JsVarToScriptDirect(_v: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

// MemProtectHeap & RecyclerNativeHeap internal exports (backed cleanly by process heap).
static NEXT_HEAP_HANDLE: AtomicUsize = AtomicUsize::new(0x5000);

pub unsafe extern "win64" fn MemProtectHeapCreate(_a: usize, _b: usize) -> HANDLE {
    NEXT_HEAP_HANDLE.fetch_add(8, Ordering::Relaxed) as HANDLE
}
pub unsafe extern "win64" fn MemProtectHeapDestroy(_h: HANDLE) -> BOOL { TRUE }
pub unsafe extern "win64" fn MemProtectHeapAddRootSection(_h: HANDLE, _p: *mut c_void, _sz: usize) -> BOOL { TRUE }
pub unsafe extern "win64" fn MemProtectHeapRemoveRootSection(_h: HANDLE, _p: *mut c_void) -> BOOL { TRUE }
pub unsafe extern "win64" fn MemProtectHeapCollect(_h: HANDLE) -> BOOL { TRUE }
pub unsafe extern "win64" fn MemProtectHeapDisableCollection(_h: HANDLE) -> BOOL { TRUE }
pub unsafe extern "win64" fn MemProtectHeapIsValidObject(_h: HANDLE, p: *mut c_void) -> BOOL {
    if p.is_null() { FALSE } else { TRUE }
}
pub unsafe extern "win64" fn MemProtectHeapMemSize(_h: HANDLE, _p: *mut c_void) -> usize { 0 }
pub unsafe extern "win64" fn MemProtectHeapNotifyCurrentThreadDetach(_h: HANDLE) {}
pub unsafe extern "win64" fn MemProtectHeapProtectCurrentThread(_h: HANDLE) -> BOOL { TRUE }
pub unsafe extern "win64" fn MemProtectHeapUnprotectCurrentThread(_h: HANDLE) -> BOOL { TRUE }
pub unsafe extern "win64" fn MemProtectHeapReportHeapSize(_h: HANDLE) -> usize { 0 }
pub unsafe extern "win64" fn MemProtectHeapRootAlloc(_h: HANDLE, sz: usize) -> *mut c_void {
    crate::heap::alloc(sz.max(1), true)
}
pub unsafe extern "win64" fn MemProtectHeapRootAllocLeaf(_h: HANDLE, sz: usize) -> *mut c_void {
    crate::heap::alloc(sz.max(1), true)
}
pub unsafe extern "win64" fn MemProtectHeapRootRealloc(_h: HANDLE, p: *mut c_void, sz: usize) -> *mut c_void {
    crate::heap::realloc(p, sz.max(1), true, false)
}
pub unsafe extern "win64" fn MemProtectHeapRootReallocLeaf(_h: HANDLE, p: *mut c_void, sz: usize) -> *mut c_void {
    crate::heap::realloc(p, sz.max(1), true, false)
}
pub unsafe extern "win64" fn MemProtectHeapSynchronizeWithCollector(_h: HANDLE) {}
pub unsafe extern "win64" fn MemProtectHeapUnrootAndZero(_h: HANDLE, p: *mut c_void) -> BOOL {
    if !p.is_null() {
        crate::heap::free(p);
    }
    TRUE
}

pub unsafe extern "win64" fn RecyclerNativeHeapAddExternalMemoryUsage(_sz: usize) -> BOOL { TRUE }
pub unsafe extern "win64" fn RecyclerNativeHeapAllocLeaf(_h: HANDLE, sz: usize) -> *mut c_void {
    crate::heap::alloc(sz.max(1), true)
}
pub unsafe extern "win64" fn RecyclerNativeHeapAllocLeafFinalized(_h: HANDLE, sz: usize) -> *mut c_void {
    crate::heap::alloc(sz.max(1), true)
}
pub unsafe extern "win64" fn RecyclerNativeHeapAllocTraced(_h: HANDLE, sz: usize) -> *mut c_void {
    crate::heap::alloc(sz.max(1), true)
}
pub unsafe extern "win64" fn RecyclerNativeHeapAllocTracedFinalized(_h: HANDLE, sz: usize) -> *mut c_void {
    crate::heap::alloc(sz.max(1), true)
}
pub unsafe extern "win64" fn RecyclerNativeHeapCollectGarbageInThread() {}
pub unsafe extern "win64" fn RecyclerNativeHeapCreateWeakReference(p: *mut c_void) -> *mut c_void { p }
pub unsafe extern "win64" fn RecyclerNativeHeapGetRealAddressFromInterior(p: *mut c_void) -> *mut c_void { p }
pub unsafe extern "win64" fn RecyclerNativeHeapGetStrongReference(p: *mut c_void) -> *mut c_void { p }
pub unsafe extern "win64" fn RecyclerNativeHeapHasWeakReferenceCleanupOccurred(_p: *mut c_void) -> BOOL { FALSE }
pub unsafe extern "win64" fn RecyclerNativeHeapRootAddRef(_p: *mut c_void) -> BOOL { TRUE }
pub unsafe extern "win64" fn RecyclerNativeHeapRootRelease(_p: *mut c_void) -> BOOL { TRUE }

#[allow(dead_code)]
fn _keep_imports() {
    let _ = VariantInit;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::jscript::{IID_IActiveScript, IID_IActiveScriptParse64};
    use crate::misc::oleaut32::VariantClear;

    #[test]
    fn exports_present_in_chakra_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "chakra.dll").expect("chakra.dll registered");
        assert!(dll.exports.len() >= 155, "expected full chakra.spec export surface, got {}", dll.exports.len());
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "JsCreateRuntime",
            "JsDisposeRuntime",
            "JsCreateContext",
            "JsSetCurrentContext",
            "JsGetCurrentContext",
            "JsDoubleToNumber",
            "JsNumberToDouble",
            "JsRunScript",
            "JsGetGlobalObject",
            "JsValueToVariant",
            "JsVariantToValue",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }

    #[test]
    fn chakra_jsrt_runtime_context_objects_and_eval() {
        unsafe {
            let mut rt: JsRuntimeHandle = std::ptr::null_mut();
            assert_eq!(JsCreateRuntime(0, std::ptr::null_mut(), &mut rt), JsNoError);
            assert!(!rt.is_null());

            let mut ctx: JsContextRef = std::ptr::null_mut();
            assert_eq!(JsCreateContext(rt, &mut ctx), JsNoError);
            assert_eq!(JsSetCurrentContext(ctx), JsNoError);

            let mut cur: JsContextRef = std::ptr::null_mut();
            assert_eq!(JsGetCurrentContext(&mut cur), JsNoError);
            assert_eq!(cur, ctx);

            // Double <-> Number (via js_double_to_number_impl)
            let mut dval: JsValueRef = std::ptr::null_mut();
            assert_eq!(js_double_to_number_impl(3.25, &mut dval), JsNoError);
            let mut got_d = 0.0f64;
            assert_eq!(JsNumberToDouble(dval, &mut got_d), JsNoError);
            assert!((got_d - 3.25).abs() < 1e-12);

            // Object properties
            let mut obj: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsCreateObject(&mut obj), JsNoError);
            let pname = to_wide_z("score");
            let mut pid: JsPropertyIdRef = std::ptr::null_mut();
            assert_eq!(JsGetPropertyIdFromName(pname.as_ptr(), &mut pid), JsNoError);
            assert_eq!(JsSetProperty(obj, pid, dval, 1), JsNoError);
            let mut got_val: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsGetProperty(obj, pid, &mut got_val), JsNoError);
            assert_eq!(got_val, dval);

            // JsRunScript
            let src = to_wide_z("var n = 20; n * 2 + 2");
            let mut res: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsRunScript(src.as_ptr(), 0, std::ptr::null(), &mut res), JsNoError);
            let mut iv = 0i32;
            assert_eq!(JsNumberToInt(res, &mut iv), JsNoError);
            assert_eq!(iv, 42);

            // JsValueToVariant & back
            let mut var = [0u8; 24];
            assert_eq!(JsValueToVariant(res, var.as_mut_ptr()), JsNoError);
            assert_eq!(std::ptr::read_unaligned(var.as_ptr().add(8) as *const i32), 42);
            let mut roundtrip: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsVariantToValue(var.as_ptr(), &mut roundtrip), JsNoError);
            let mut eq = 0u8;
            assert_eq!(JsStrictEquals(res, roundtrip, &mut eq), JsNoError);
            assert_eq!(eq, 1);
            let _ = VariantClear(var.as_mut_ptr());

            assert_eq!(JsSetCurrentContext(std::ptr::null_mut()), JsNoError);
            assert_eq!(JsDisposeRuntime(rt), JsNoError);

            // COM ActiveScript factory
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_Chakra, &IID_IClassFactory, &mut cf), S_OK);
            let mut eng: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IActiveScript as *const Guid as u64, &mut eng as *mut _ as u64),
                S_OK
            );
            let mut parse: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(eng, &IID_IActiveScriptParse64, &mut parse), S_OK);
            com_call_release(parse);
            com_call_release(eng);
            com_call_release(cf);
        }
    }

    #[test]
    fn chakra_parsed_script_call_and_bounds_guards() {
        unsafe {
            let mut rt: JsRuntimeHandle = std::ptr::null_mut();
            assert_eq!(JsCreateRuntime(0, std::ptr::null_mut(), &mut rt), JsNoError);
            let mut ctx: JsContextRef = std::ptr::null_mut();
            assert_eq!(JsCreateContext(rt, &mut ctx), JsNoError);
            assert_eq!(JsSetCurrentContext(ctx), JsNoError);

            // JsParseScript -> JsCallFunction evaluates parsed source safely (no null jump!)
            let src = to_wide_z("6 * 7");
            let mut fn_ref: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsParseScript(src.as_ptr(), 0, std::ptr::null(), &mut fn_ref), JsNoError);
            let mut res: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsCallFunction(fn_ref, std::ptr::null_mut(), 0, &mut res), JsNoError);
            let mut iv = 0i32;
            assert_eq!(JsNumberToInt(res, &mut iv), JsNoError);
            assert_eq!(iv, 42);

            // JsConstructObject rejects parsed/null-callback functions instead of jumping to 0
            let mut constructed: JsValueRef = std::ptr::null_mut();
            assert_eq!(
                JsConstructObject(fn_ref, std::ptr::null_mut(), 0, &mut constructed),
                JsErrorInvalidArgument
            );

            // JsPointerToString rejects usize::MAX overflow without panicking
            let dummy = [b'a' as u16, 0];
            let mut sref: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsPointerToString(dummy.as_ptr(), usize::MAX, &mut sref), JsErrorInvalidArgument);

            // External ArrayBuffer with null ptr or out-of-bounds TypedArray / DataView rejected
            let mut null_ext: JsValueRef = std::ptr::null_mut();
            assert_eq!(
                JsCreateExternalArrayBuffer(
                    std::ptr::null_mut(),
                    16,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut null_ext,
                ),
                JsNoError
            );
            let mut ta_null: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsCreateTypedArray(5, null_ext, 0, 2, &mut ta_null), JsNoError);
            let mut ptr_out: *mut u8 = std::ptr::null_mut();
            let mut len_out = 0u32;
            assert_eq!(
                JsGetTypedArrayStorage(ta_null, &mut ptr_out, &mut len_out, std::ptr::null_mut(), std::ptr::null_mut()),
                JsErrorInvalidArgument
            );

            let mut backing = [1u8, 2, 3, 4, 5, 6, 7, 8];
            let mut ext: JsValueRef = std::ptr::null_mut();
            assert_eq!(
                JsCreateExternalArrayBuffer(
                    backing.as_mut_ptr() as *mut c_void,
                    backing.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut ext,
                ),
                JsNoError
            );
            // Overflow element_length * elem_size (Float64 = 8 bytes) rejected
            let mut ta_ovf: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsCreateTypedArray(8, ext, 0, u32::MAX, &mut ta_ovf), JsErrorInvalidArgument);
            // Out-of-bounds offset + byte_len rejected in TypedArray & DataView
            let mut ta_oob: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsCreateTypedArray(5, ext, 4, 2, &mut ta_oob), JsNoError); // 4 + 8 > 8
            assert_eq!(
                JsGetTypedArrayStorage(ta_oob, &mut ptr_out, &mut len_out, std::ptr::null_mut(), std::ptr::null_mut()),
                JsErrorInvalidArgument
            );
            let mut dv_oob: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsCreateDataView(ext, 4, 8, &mut dv_oob), JsNoError);
            assert_eq!(JsGetDataViewStorage(dv_oob, &mut ptr_out, &mut len_out), JsErrorInvalidArgument);
            // Valid in-bounds DataView succeeds
            let mut dv_ok: JsValueRef = std::ptr::null_mut();
            assert_eq!(JsCreateDataView(ext, 2, 4, &mut dv_ok), JsNoError);
            assert_eq!(JsGetDataViewStorage(dv_ok, &mut ptr_out, &mut len_out), JsNoError);
            assert_eq!(ptr_out, backing.as_mut_ptr().add(2));
            assert_eq!(len_out, 4);

            assert_eq!(JsSetCurrentContext(std::ptr::null_mut()), JsNoError);
            assert_eq!(JsDisposeRuntime(rt), JsNoError);
        }
    }
}
