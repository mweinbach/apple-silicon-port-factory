// Ported from Wine 11.23 dlls/windows.web/ (LGPL-2.1-or-later)
//! `windows.web.dll`: WinRT `Windows.Data.Json` runtime.
//!
//! Exposes `DllCanUnloadNow`, `DllGetActivationFactory`, `DllGetClassObject`,
//! `DllMain`, `DllRegisterServer`, and `DllUnregisterServer` for:
//! - `Windows.Data.Json.JsonValue` (`IJsonValueStatics`, `IJsonValueStatics2`, `IJsonValue`, `IStringable`)
//! - `Windows.Data.Json.JsonArray` (`IJsonArrayStatics`, `IJsonArray`, `IJsonValue`, `IVector<IJsonValue*>`, `IIterable<IJsonValue*>`, `IStringable`)
//! - `Windows.Data.Json.JsonObject` (`IJsonObjectStatics`, `IJsonObject`, `IJsonValue`, `IMap<HSTRING, IJsonValue*>`, `IIterable<IKeyValuePair<HSTRING, IJsonValue*>*>`, `IStringable`)
//!
//! Includes a full RFC 8259 JSON parser and serializer, returning Windows-accurate
//! `WEB_E_INVALID_JSON_STRING`, `WEB_E_INVALID_JSON_NUMBER`, `WEB_E_JSON_VALUE_NOT_FOUND`,
//! `E_BOUNDS`, and `E_ILLEGAL_METHOD_CALL` error codes.

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, guid, name_iid, read_guid,
    register_vtable_once, write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject,
    IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, WindowsDeleteString};
use crate::misc::windows_devices_enumeration::rt::{
    create_obj_vector_view, write_hstring_out, write_iids_out, write_trust_level, VectorIids,
    CLASS_E_CLASSNOTAVAILABLE, E_BOUNDS, E_ILLEGAL_METHOD_CALL, IID_IStringable,
};
use crate::types::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.data.json.idl)
// ---------------------------------------------------------------------------

pub const IID_IJsonArray: Guid = guid("08c1ddb6-0cbd-4a9a-b5d3-2f852dc37e81");
pub const IID_IJsonArrayStatics: Guid = guid("db1434a9-e164-499f-93e2-8a8f49bb90ba");
pub const IID_IJsonObject: Guid = guid("064e24dd-29c2-4f83-9ac1-9ee11578beb3");
pub const IID_IJsonObjectStatics: Guid = guid("2289f159-54de-45d8-abcc-22603fa066a0");
pub const IID_IJsonValue: Guid = guid("a3219ecb-f0b3-4dcd-beee-19d48cd3ed1e");
pub const IID_IJsonValueStatics: Guid = guid("5f6b544a-2f53-48e1-91a3-f78b50a6345c");
pub const IID_IJsonValueStatics2: Guid = guid("1d9ecbe4-3fe8-4335-8392-93d8e36865f0");

pub const IID_IVector_IJsonValue: Guid = guid("d44662bc-dce3-59a8-9272-4b210f33908b");
pub const IID_IVectorView_IJsonValue: Guid = guid("cffabb0f-6bc4-5ff6-9b9e-7a9df6c687c8");
pub const IID_IIterable_IJsonValue: Guid = guid("cb0492b6-4113-55cf-b2c5-99eb428ba493");
pub const IID_IIterator_IJsonValue: Guid = guid("189eb512-5a20-5ec6-9866-60af96f0d23b");

pub const IID_IMap_HSTRING_IJsonValue: Guid = guid("c9d9a725-786b-5113-b4b7-9b61764c220b");
pub const IID_IMapView_HSTRING_IJsonValue: Guid = guid("eecd690c-1ff3-529f-923f-9b1c31fd3d0f");
pub const IID_IKeyValuePair_HSTRING_IJsonValue: Guid =
    guid("4deecc89-b0b8-5ee8-a51d-1c25ad9a5b01");
pub const IID_IIterable_KVP_HSTRING_IJsonValue: Guid =
    guid("dfabb6e1-0411-5a8f-aa87-354e7110f099");
pub const IID_IIterator_KVP_HSTRING_IJsonValue: Guid =
    guid("f948eac5-33eb-50f5-b5af-e7cecf0e4501");

pub const WEB_E_INVALID_JSON_STRING: HRESULT = 0x8375_0007u32 as i32;
pub const WEB_E_INVALID_JSON_NUMBER: HRESULT = 0x8375_0008u32 as i32;
pub const WEB_E_JSON_VALUE_NOT_FOUND: HRESULT = 0x8375_0009u32 as i32;

const CLASS_JSON_VALUE: &str = "Windows.Data.Json.JsonValue";
const CLASS_JSON_ARRAY: &str = "Windows.Data.Json.JsonArray";
const CLASS_JSON_OBJECT: &str = "Windows.Data.Json.JsonObject";

/// `Windows.Data.Json.JsonValueType`
pub const JSON_VALUE_NULL: i32 = 0;
pub const JSON_VALUE_BOOLEAN: i32 = 1;
pub const JSON_VALUE_NUMBER: i32 = 2;
pub const JSON_VALUE_STRING: i32 = 3;
pub const JSON_VALUE_ARRAY: i32 = 4;
pub const JSON_VALUE_OBJECT: i32 = 5;

const MAX_JSON_DEPTH: usize = 128;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IJsonValue, "IJsonValue");
        name_iid(IID_IJsonValueStatics, "IJsonValueStatics");
        name_iid(IID_IJsonValueStatics2, "IJsonValueStatics2");
        name_iid(IID_IJsonArray, "IJsonArray");
        name_iid(IID_IJsonArrayStatics, "IJsonArrayStatics");
        name_iid(IID_IJsonObject, "IJsonObject");
        name_iid(IID_IJsonObjectStatics, "IJsonObjectStatics");
    });
}

// ---------------------------------------------------------------------------
// COM helper calls on arbitrary IJsonValue* (always invoked OUTSIDE locks)
// ---------------------------------------------------------------------------

/// RAII guard that retains a snapshot of COM interface pointers via `AddRef`
/// outside any `Mutex` and unconditionally calls `Release` on every retained
/// pointer on drop (both `Ok` and `Err` paths).
struct ComPtrGuard(Vec<*mut c_void>);

impl ComPtrGuard {
    unsafe fn retain(ptrs: Vec<*mut c_void>) -> Self {
        for &p in &ptrs {
            if !p.is_null() {
                com_call_add_ref(p);
            }
        }
        Self(ptrs)
    }
}

impl Drop for ComPtrGuard {
    fn drop(&mut self) {
        for &p in &self.0 {
            if !p.is_null() {
                unsafe { com_call_release(p) };
            }
        }
    }
}

unsafe fn com_qi(obj: *mut c_void, riid: &Guid) -> Result<*mut c_void, HRESULT> {
    if obj.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(obj, riid, &mut out);
    if hr < 0 || out.is_null() {
        Err(if hr < 0 { hr } else { E_NOINTERFACE })
    } else {
        Ok(out)
    }
}

unsafe fn ijson_call_slot1(val: *mut c_void, slot: usize, arg0: u64) -> HRESULT {
    match com_call_slot_raw(val, slot, &[arg0]) {
        Some(ret) => ret as HRESULT,
        None => E_POINTER,
    }
}

unsafe fn ijson_value_type(val: *mut c_void) -> Result<i32, HRESULT> {
    let mut ty = 0i32;
    let hr = ijson_call_slot1(val, 6, &mut ty as *mut i32 as u64);
    if hr < 0 { Err(hr) } else { Ok(ty) }
}

unsafe fn ijson_stringify(val: *mut c_void) -> Result<String, HRESULT> {
    let mut h = 0usize;
    let hr = ijson_call_slot1(val, 7, &mut h as *mut usize as u64);
    if hr < 0 {
        return Err(hr);
    }
    let s = hstring_to_rust(h);
    WindowsDeleteString(h);
    Ok(s)
}

unsafe fn ijson_get_string(val: *mut c_void, out: *mut usize) -> HRESULT {
    ijson_call_slot1(val, 8, out as u64)
}

unsafe fn ijson_get_number(val: *mut c_void, out: *mut f64) -> HRESULT {
    ijson_call_slot1(val, 9, out as u64)
}

unsafe fn ijson_get_boolean(val: *mut c_void, out: *mut u8) -> HRESULT {
    ijson_call_slot1(val, 10, out as u64)
}

unsafe fn ijson_get_array(val: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    ijson_call_slot1(val, 11, out as u64)
}

unsafe fn ijson_get_object(val: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    ijson_call_slot1(val, 12, out as u64)
}

// ---------------------------------------------------------------------------
// RFC 8259 JSON Serializer & Recursive-Descent Parser
// ---------------------------------------------------------------------------

fn escape_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn format_json_number(n: f64) -> String {
    if n == 0.0 {
        return "0".to_string();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

enum ParsedJson {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<ParsedJson>),
    Object(Vec<(String, ParsedJson)>),
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            src: input,
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_root(&mut self) -> Result<ParsedJson, HRESULT> {
        self.skip_ws();
        let val = self.parse_value(0)?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(WEB_E_INVALID_JSON_STRING);
        }
        Ok(val)
    }

    fn parse_value(&mut self, depth: usize) -> Result<ParsedJson, HRESULT> {
        if depth > MAX_JSON_DEPTH {
            return Err(WEB_E_INVALID_JSON_STRING);
        }
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err(WEB_E_INVALID_JSON_STRING);
        };
        match b {
            b'n' => {
                if self.bytes.get(self.pos..self.pos + 4) == Some(b"null") {
                    self.pos += 4;
                    Ok(ParsedJson::Null)
                } else {
                    Err(WEB_E_INVALID_JSON_STRING)
                }
            }
            b't' => {
                if self.bytes.get(self.pos..self.pos + 4) == Some(b"true") {
                    self.pos += 4;
                    Ok(ParsedJson::Bool(true))
                } else {
                    Err(WEB_E_INVALID_JSON_STRING)
                }
            }
            b'f' => {
                if self.bytes.get(self.pos..self.pos + 5) == Some(b"false") {
                    self.pos += 5;
                    Ok(ParsedJson::Bool(false))
                } else {
                    Err(WEB_E_INVALID_JSON_STRING)
                }
            }
            b'"' => self.parse_string().map(ParsedJson::String),
            b'[' => self.parse_array(depth + 1),
            b'{' => self.parse_object(depth + 1),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(WEB_E_INVALID_JSON_STRING),
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, HRESULT> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or(WEB_E_INVALID_JSON_STRING)?;
        let mut val: u16 = 0;
        for &b in slice {
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err(WEB_E_INVALID_JSON_STRING),
            };
            val = (val << 4) | d;
        }
        self.pos += 4;
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, HRESULT> {
        if self.peek() != Some(b'"') {
            return Err(WEB_E_INVALID_JSON_STRING);
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b < 0x20 {
                return Err(WEB_E_INVALID_JSON_STRING);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or(WEB_E_INVALID_JSON_STRING)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate must be followed by \uXXXX low surrogate.
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err(WEB_E_INVALID_JSON_STRING);
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(WEB_E_INVALID_JSON_STRING);
                            }
                            let cp = 0x10000
                                + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            let ch = char::from_u32(cp).ok_or(WEB_E_INVALID_JSON_STRING)?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err(WEB_E_INVALID_JSON_STRING);
                        } else {
                            let ch = char::from_u32(code as u32)
                                .ok_or(WEB_E_INVALID_JSON_STRING)?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(WEB_E_INVALID_JSON_STRING),
                }
            } else if b < 0x80 {
                // Fast-path ASCII byte in O(1).
                out.push(b as char);
                self.pos += 1;
            } else {
                // `self.src` is already valid UTF-8 and `self.pos` is on a char boundary;
                // `str::get` + `chars().next()` decodes only this character in O(1).
                let ch = self
                    .src
                    .get(self.pos..)
                    .and_then(|s| s.chars().next())
                    .ok_or(WEB_E_INVALID_JSON_STRING)?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(WEB_E_INVALID_JSON_STRING)
    }

    fn parse_number(&mut self) -> Result<ParsedJson, HRESULT> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(WEB_E_INVALID_JSON_STRING);
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(WEB_E_INVALID_JSON_STRING),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(WEB_E_INVALID_JSON_STRING);
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(WEB_E_INVALID_JSON_STRING);
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let slice = self
            .bytes
            .get(start..self.pos)
            .ok_or(WEB_E_INVALID_JSON_NUMBER)?;
        let s = std::str::from_utf8(slice).map_err(|_| WEB_E_INVALID_JSON_NUMBER)?;
        let n: f64 = s.parse().map_err(|_| WEB_E_INVALID_JSON_NUMBER)?;
        if !n.is_finite() {
            return Err(WEB_E_INVALID_JSON_NUMBER);
        }
        Ok(ParsedJson::Number(n))
    }

    fn parse_array(&mut self, depth: usize) -> Result<ParsedJson, HRESULT> {
        self.pos += 1; // skip '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(ParsedJson::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(ParsedJson::Array(items));
                }
                _ => return Err(WEB_E_INVALID_JSON_STRING),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<ParsedJson, HRESULT> {
        self.pos += 1; // skip '{'
        self.skip_ws();
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(ParsedJson::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(WEB_E_INVALID_JSON_STRING);
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(ParsedJson::Object(entries));
                }
                _ => return Err(WEB_E_INVALID_JSON_STRING),
            }
        }
    }
}

/// Convert a `ParsedJson` AST into an `IJsonValue*` COM pointer.
unsafe fn build_json_value(ast: ParsedJson) -> *mut c_void {
    match ast {
        ParsedJson::Null => create_primitive_json_value(PrimitiveValue::Null),
        ParsedJson::Bool(b) => create_primitive_json_value(PrimitiveValue::Bool(b)),
        ParsedJson::Number(n) => create_primitive_json_value(PrimitiveValue::Number(n)),
        ParsedJson::String(s) => create_primitive_json_value(PrimitiveValue::String(s)),
        ParsedJson::Array(items) => {
            let mut vals = Vec::with_capacity(items.len());
            for item in items {
                vals.push(build_json_value(item) as usize);
            }
            let arr = create_json_array_with(vals);
            // Return IJsonValue* interface pointer (slot 1 of JsonArrayObj)
            let jv = com_qi(arr, &IID_IJsonValue).unwrap_or(arr);
            com_call_release(arr);
            jv
        }
        ParsedJson::Object(entries) => {
            let mut map = BTreeMap::new();
            for (k, v) in entries {
                let jv = build_json_value(v) as usize;
                if let Some(old) = map.insert(k, jv) {
                    com_call_release(old as *mut c_void);
                }
            }
            let obj = create_json_object_with(map);
            let jv = com_qi(obj, &IID_IJsonValue).unwrap_or(obj);
            com_call_release(obj);
            jv
        }
    }
}

// ---------------------------------------------------------------------------
// Primitive JsonValue (Null / Boolean / Number / String)
// ---------------------------------------------------------------------------

enum PrimitiveValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
}

#[repr(C)]
struct JsonValueObj {
    vtbl_value: *const usize,
    vtbl_stringable: *const usize,
    ref_count: AtomicU32,
    data: PrimitiveValue,
}

impl JsonValueObj {
    #[inline]
    unsafe fn from_stringable(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
}

unsafe extern "win64" fn jv_qi(
    this: *mut JsonValueObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IJsonValue
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IStringable {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, &mut (*this).vtbl_stringable as *mut _ as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn jv_add_ref(this: *mut JsonValueObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn jv_release(this: *mut JsonValueObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    prev - 1
}

unsafe extern "win64" fn jv_get_iids(
    _this: *mut JsonValueObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IJsonValue, IID_IStringable], count_out, iids_out)
}

unsafe extern "win64" fn jv_get_rcn(_this: *mut JsonValueObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_JSON_VALUE, out)
}

unsafe extern "win64" fn jv_get_trust(_this: *mut JsonValueObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn jv_get_value_type(this: *mut JsonValueObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let ty = match &(*this).data {
        PrimitiveValue::Null => JSON_VALUE_NULL,
        PrimitiveValue::Bool(_) => JSON_VALUE_BOOLEAN,
        PrimitiveValue::Number(_) => JSON_VALUE_NUMBER,
        PrimitiveValue::String(_) => JSON_VALUE_STRING,
    };
    std::ptr::write_unaligned(out, ty);
    S_OK
}

unsafe extern "win64" fn jv_stringify(this: *mut JsonValueObj, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let s = match &(*this).data {
        PrimitiveValue::Null => "null".to_string(),
        PrimitiveValue::Bool(true) => "true".to_string(),
        PrimitiveValue::Bool(false) => "false".to_string(),
        PrimitiveValue::Number(n) => format_json_number(*n),
        PrimitiveValue::String(text) => {
            let mut buf = String::with_capacity(text.len() + 2);
            escape_json_string(text, &mut buf);
            buf
        }
    };
    write_hstring_out(&s, out)
}

unsafe extern "win64" fn jv_get_string(this: *mut JsonValueObj, out: *mut usize) -> HRESULT {
    let PrimitiveValue::String(ref s) = (*this).data else {
        return E_ILLEGAL_METHOD_CALL;
    };
    write_hstring_out(s, out)
}

unsafe extern "win64" fn jv_get_number(this: *mut JsonValueObj, out: *mut f64) -> HRESULT {
    let PrimitiveValue::Number(n) = (*this).data else {
        return E_ILLEGAL_METHOD_CALL;
    };
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, n);
    S_OK
}

unsafe extern "win64" fn jv_get_boolean(this: *mut JsonValueObj, out: *mut u8) -> HRESULT {
    let PrimitiveValue::Bool(b) = (*this).data else {
        return E_ILLEGAL_METHOD_CALL;
    };
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, u8::from(b));
    S_OK
}

unsafe extern "win64" fn jv_get_array(
    _this: *mut JsonValueObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    E_ILLEGAL_METHOD_CALL
}

unsafe extern "win64" fn jv_get_object(
    _this: *mut JsonValueObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    E_ILLEGAL_METHOD_CALL
}

unsafe extern "win64" fn jv_str_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    jv_qi(JsonValueObj::from_stringable(p), riid, ppv)
}

unsafe extern "win64" fn jv_str_add_ref(p: *mut c_void) -> u32 {
    jv_add_ref(JsonValueObj::from_stringable(p))
}

unsafe extern "win64" fn jv_str_release(p: *mut c_void) -> u32 {
    jv_release(JsonValueObj::from_stringable(p))
}

unsafe extern "win64" fn jv_str_get_iids(
    p: *mut c_void,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    jv_get_iids(JsonValueObj::from_stringable(p), c, i)
}

unsafe extern "win64" fn jv_str_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    jv_get_rcn(JsonValueObj::from_stringable(p), out)
}

unsafe extern "win64" fn jv_str_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    jv_get_trust(JsonValueObj::from_stringable(p), out)
}

unsafe extern "win64" fn jv_str_to_string(p: *mut c_void, out: *mut usize) -> HRESULT {
    jv_stringify(JsonValueObj::from_stringable(p), out)
}

fn json_value_vtbls() -> (*const usize, *const usize) {
    static VTBL_JV: OnceLock<[usize; 13]> = OnceLock::new();
    static VTBL_ST: OnceLock<[usize; 7]> = OnceLock::new();
    let jv = register_vtable_once(&VTBL_JV, || {
        [
            jv_qi as *const () as usize,
            jv_add_ref as *const () as usize,
            jv_release as *const () as usize,
            jv_get_iids as *const () as usize,
            jv_get_rcn as *const () as usize,
            jv_get_trust as *const () as usize,
            jv_get_value_type as *const () as usize,
            jv_stringify as *const () as usize,
            jv_get_string as *const () as usize,
            jv_get_number as *const () as usize,
            jv_get_boolean as *const () as usize,
            jv_get_array as *const () as usize,
            jv_get_object as *const () as usize,
        ]
    });
    let st = register_vtable_once(&VTBL_ST, || {
        [
            jv_str_qi as *const () as usize,
            jv_str_add_ref as *const () as usize,
            jv_str_release as *const () as usize,
            jv_str_get_iids as *const () as usize,
            jv_str_get_rcn as *const () as usize,
            jv_str_get_trust as *const () as usize,
            jv_str_to_string as *const () as usize,
        ]
    });
    (jv, st)
}

fn create_primitive_json_value(data: PrimitiveValue) -> *mut c_void {
    let (vv, vs) = json_value_vtbls();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(JsonValueObj {
        vtbl_value: vv,
        vtbl_stringable: vs,
        ref_count: AtomicU32::new(1),
        data,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// JsonArray (IJsonArray + IJsonValue + IVector<IJsonValue*> + IIterable + IStringable)
// ---------------------------------------------------------------------------

#[repr(C)]
struct JsonArrayObj {
    vtbl_array: *const usize,
    vtbl_value: *const usize,
    vtbl_vector: *const usize,
    vtbl_iterable: *const usize,
    vtbl_stringable: *const usize,
    ref_count: AtomicU32,
    items: Mutex<Vec<usize>>, // IJsonValue* (each AddRef'd)
}

impl JsonArrayObj {
    #[inline]
    unsafe fn from_slot(p: *mut c_void, slot: usize) -> *mut Self {
        (p as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
}

unsafe fn array_clone_item(this: *mut JsonArrayObj, index: u32) -> Result<*mut c_void, HRESULT> {
    let ptr = {
        let items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&p) = items.get(index as usize) else {
            return Err(E_BOUNDS);
        };
        p as *mut c_void
    };
    if !ptr.is_null() {
        com_call_add_ref(ptr);
    }
    Ok(ptr)
}

unsafe fn array_stringify_inner(this: *mut JsonArrayObj) -> Result<String, HRESULT> {
    let raw: Vec<*mut c_void> = {
        let items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
        items.iter().map(|&p| p as *mut c_void).collect()
    };
    let snapshot = ComPtrGuard::retain(raw);
    let mut out = String::from("[");
    for (i, &item) in snapshot.0.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        if item.is_null() {
            out.push_str("null");
        } else {
            out.push_str(&ijson_stringify(item)?);
        }
    }
    out.push(']');
    Ok(out)
}

unsafe extern "win64" fn jarr_qi(
    this: *mut JsonArrayObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let target = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IJsonArray
    {
        this as *mut c_void
    } else if iid == IID_IJsonValue {
        &mut (*this).vtbl_value as *mut _ as *mut c_void
    } else if iid == IID_IVector_IJsonValue {
        &mut (*this).vtbl_vector as *mut _ as *mut c_void
    } else if iid == IID_IIterable_IJsonValue {
        &mut (*this).vtbl_iterable as *mut _ as *mut c_void
    } else if iid == IID_IStringable {
        &mut (*this).vtbl_stringable as *mut _ as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*this).ref_count.fetch_add(1, Ordering::Relaxed);
    std::ptr::write_unaligned(ppv, target);
    S_OK
}

unsafe extern "win64" fn jarr_add_ref(this: *mut JsonArrayObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn jarr_release(this: *mut JsonArrayObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let to_release: Vec<usize> = {
            let mut items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *items)
        };
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        for p in to_release {
            if p != 0 {
                com_call_release(p as *mut c_void);
            }
        }
    }
    prev - 1
}

unsafe extern "win64" fn jarr_get_iids(
    _this: *mut JsonArrayObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(
        &[
            IID_IJsonArray,
            IID_IJsonValue,
            IID_IVector_IJsonValue,
            IID_IIterable_IJsonValue,
            IID_IStringable,
        ],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn jarr_get_rcn(_this: *mut JsonArrayObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_JSON_ARRAY, out)
}

unsafe extern "win64" fn jarr_get_trust(_this: *mut JsonArrayObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

// IJsonArray methods
unsafe extern "win64" fn jarr_get_object_at(
    this: *mut JsonArrayObj,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let item = match array_clone_item(this, index) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = if item.is_null() {
        E_ILLEGAL_METHOD_CALL
    } else {
        ijson_get_object(item, out)
    };
    if !item.is_null() {
        com_call_release(item);
    }
    hr
}

unsafe extern "win64" fn jarr_get_array_at(
    this: *mut JsonArrayObj,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let item = match array_clone_item(this, index) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = if item.is_null() {
        E_ILLEGAL_METHOD_CALL
    } else {
        ijson_get_array(item, out)
    };
    if !item.is_null() {
        com_call_release(item);
    }
    hr
}

unsafe extern "win64" fn jarr_get_string_at(
    this: *mut JsonArrayObj,
    index: u32,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, 0);
    let item = match array_clone_item(this, index) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = if item.is_null() {
        E_ILLEGAL_METHOD_CALL
    } else {
        ijson_get_string(item, out)
    };
    if !item.is_null() {
        com_call_release(item);
    }
    hr
}

unsafe extern "win64" fn jarr_get_number_at(
    this: *mut JsonArrayObj,
    index: u32,
    out: *mut f64,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let item = match array_clone_item(this, index) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = if item.is_null() {
        E_ILLEGAL_METHOD_CALL
    } else {
        ijson_get_number(item, out)
    };
    if !item.is_null() {
        com_call_release(item);
    }
    hr
}

unsafe extern "win64" fn jarr_get_boolean_at(
    this: *mut JsonArrayObj,
    index: u32,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let item = match array_clone_item(this, index) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = if item.is_null() {
        E_ILLEGAL_METHOD_CALL
    } else {
        ijson_get_boolean(item, out)
    };
    if !item.is_null() {
        com_call_release(item);
    }
    hr
}

// JsonArray -> IJsonValue
unsafe extern "win64" fn jarr_val_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jarr_qi(JsonArrayObj::from_slot(p, 1), r, o)
}
unsafe extern "win64" fn jarr_val_add_ref(p: *mut c_void) -> u32 {
    jarr_add_ref(JsonArrayObj::from_slot(p, 1))
}
unsafe extern "win64" fn jarr_val_release(p: *mut c_void) -> u32 {
    jarr_release(JsonArrayObj::from_slot(p, 1))
}
unsafe extern "win64" fn jarr_val_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jarr_get_iids(JsonArrayObj::from_slot(p, 1), c, i)
}
unsafe extern "win64" fn jarr_val_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jarr_get_rcn(JsonArrayObj::from_slot(p, 1), o)
}
unsafe extern "win64" fn jarr_val_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jarr_get_trust(JsonArrayObj::from_slot(p, 1), o)
}
unsafe extern "win64" fn jarr_val_get_type(_p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, JSON_VALUE_ARRAY);
    S_OK
}
unsafe extern "win64" fn jarr_val_stringify(p: *mut c_void, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match array_stringify_inner(JsonArrayObj::from_slot(p, 1)) {
        Ok(s) => write_hstring_out(&s, out),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn jarr_val_get_string(_p: *mut c_void, _out: *mut usize) -> HRESULT {
    E_ILLEGAL_METHOD_CALL
}
unsafe extern "win64" fn jarr_val_get_number(_p: *mut c_void, _out: *mut f64) -> HRESULT {
    E_ILLEGAL_METHOD_CALL
}
unsafe extern "win64" fn jarr_val_get_boolean(_p: *mut c_void, _out: *mut u8) -> HRESULT {
    E_ILLEGAL_METHOD_CALL
}
unsafe extern "win64" fn jarr_val_get_array(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let this = JsonArrayObj::from_slot(p, 1);
    (*this).ref_count.fetch_add(1, Ordering::Relaxed);
    std::ptr::write_unaligned(out, this as *mut c_void);
    S_OK
}
unsafe extern "win64" fn jarr_val_get_object(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    E_ILLEGAL_METHOD_CALL
}

// JsonArray -> IVector<IJsonValue*>
unsafe extern "win64" fn jarr_vec_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jarr_qi(JsonArrayObj::from_slot(p, 2), r, o)
}
unsafe extern "win64" fn jarr_vec_add_ref(p: *mut c_void) -> u32 {
    jarr_add_ref(JsonArrayObj::from_slot(p, 2))
}
unsafe extern "win64" fn jarr_vec_release(p: *mut c_void) -> u32 {
    jarr_release(JsonArrayObj::from_slot(p, 2))
}
unsafe extern "win64" fn jarr_vec_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jarr_get_iids(JsonArrayObj::from_slot(p, 2), c, i)
}
unsafe extern "win64" fn jarr_vec_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jarr_get_rcn(JsonArrayObj::from_slot(p, 2), o)
}
unsafe extern "win64" fn jarr_vec_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jarr_get_trust(JsonArrayObj::from_slot(p, 2), o)
}
unsafe extern "win64" fn jarr_vec_get_at(
    p: *mut c_void,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match array_clone_item(JsonArrayObj::from_slot(p, 2), index) {
        Ok(item) => {
            std::ptr::write_unaligned(out, item);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn jarr_vec_get_size(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let this = JsonArrayObj::from_slot(p, 2);
    let len = (*this).items.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
    std::ptr::write_unaligned(out, len);
    S_OK
}
unsafe fn make_json_array_view(this: *mut JsonArrayObj) -> *mut c_void {
    let raw: Vec<*mut c_void> = {
        let items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
        items.iter().map(|&x| x as *mut c_void).collect()
    };
    for &item in &raw {
        if !item.is_null() {
            com_call_add_ref(item);
        }
    }
    create_obj_vector_view(
        VectorIids {
            view: IID_IVectorView_IJsonValue,
            iterable: IID_IIterable_IJsonValue,
            iterator: IID_IIterator_IJsonValue,
            class_name: "Windows.Foundation.Collections.IVectorView`1<Windows.Data.Json.IJsonValue>",
        },
        raw,
    )
}
unsafe extern "win64" fn jarr_vec_get_view(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let view = make_json_array_view(JsonArrayObj::from_slot(p, 2));
    std::ptr::write_unaligned(out, view);
    S_OK
}
unsafe extern "win64" fn jarr_vec_index_of(
    p: *mut c_void,
    value: *mut c_void,
    index_out: *mut u32,
    found_out: *mut u8,
) -> HRESULT {
    if index_out.is_null() || found_out.is_null() {
        return E_POINTER;
    }
    let this = JsonArrayObj::from_slot(p, 2);
    let found = {
        let items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
        items.iter().position(|&x| x == value as usize)
    };
    match found {
        Some(idx) => {
            std::ptr::write_unaligned(index_out, idx as u32);
            std::ptr::write_unaligned(found_out, 1);
        }
        None => {
            std::ptr::write_unaligned(index_out, 0);
            std::ptr::write_unaligned(found_out, 0);
        }
    }
    S_OK
}
unsafe extern "win64" fn jarr_vec_set_at(
    p: *mut c_void,
    index: u32,
    value: *mut c_void,
) -> HRESULT {
    let this = JsonArrayObj::from_slot(p, 2);
    let new_item = if value.is_null() {
        create_primitive_json_value(PrimitiveValue::Null)
    } else {
        match com_qi(value, &IID_IJsonValue) {
            Ok(jv) => jv,
            Err(hr) => return hr,
        }
    };
    let old = {
        let mut items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = items.get_mut(index as usize) else {
            drop(items);
            com_call_release(new_item);
            return E_BOUNDS;
        };
        std::mem::replace(slot, new_item as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn jarr_vec_insert_at(
    p: *mut c_void,
    index: u32,
    value: *mut c_void,
) -> HRESULT {
    let this = JsonArrayObj::from_slot(p, 2);
    let new_item = if value.is_null() {
        create_primitive_json_value(PrimitiveValue::Null)
    } else {
        match com_qi(value, &IID_IJsonValue) {
            Ok(jv) => jv,
            Err(hr) => return hr,
        }
    };
    let mut items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
    if index as usize > items.len() {
        drop(items);
        com_call_release(new_item);
        return E_BOUNDS;
    }
    items.insert(index as usize, new_item as usize);
    S_OK
}
unsafe extern "win64" fn jarr_vec_remove_at(p: *mut c_void, index: u32) -> HRESULT {
    let this = JsonArrayObj::from_slot(p, 2);
    let removed = {
        let mut items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
        if index as usize >= items.len() {
            return E_BOUNDS;
        }
        items.remove(index as usize)
    };
    if removed != 0 {
        com_call_release(removed as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn jarr_vec_append(p: *mut c_void, value: *mut c_void) -> HRESULT {
    let this = JsonArrayObj::from_slot(p, 2);
    let new_item = if value.is_null() {
        create_primitive_json_value(PrimitiveValue::Null)
    } else {
        match com_qi(value, &IID_IJsonValue) {
            Ok(jv) => jv,
            Err(hr) => return hr,
        }
    };
    (*this)
        .items
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(new_item as usize);
    S_OK
}
unsafe extern "win64" fn jarr_vec_remove_at_end(p: *mut c_void) -> HRESULT {
    let this = JsonArrayObj::from_slot(p, 2);
    let removed = {
        let mut items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
        let Some(last) = items.pop() else {
            return E_BOUNDS;
        };
        last
    };
    if removed != 0 {
        com_call_release(removed as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn jarr_vec_clear(p: *mut c_void) -> HRESULT {
    let this = JsonArrayObj::from_slot(p, 2);
    let old = {
        let mut items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *items)
    };
    for item in old {
        if item != 0 {
            com_call_release(item as *mut c_void);
        }
    }
    S_OK
}
unsafe extern "win64" fn jarr_vec_get_many(
    p: *mut c_void,
    start_index: u32,
    capacity: u32,
    items_out: *mut *mut c_void,
    actual_out: *mut u32,
) -> HRESULT {
    if actual_out.is_null() {
        return E_POINTER;
    }
    if capacity > 0 && items_out.is_null() {
        return E_POINTER;
    }
    let this = JsonArrayObj::from_slot(p, 2);
    let slice: Vec<*mut c_void> = {
        let items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
        let start = start_index as usize;
        if start >= items.len() {
            Vec::new()
        } else {
            let end = (start + capacity as usize).min(items.len());
            items[start..end].iter().map(|&x| x as *mut c_void).collect()
        }
    };
    for (i, item) in slice.iter().copied().enumerate() {
        if !item.is_null() {
            com_call_add_ref(item);
        }
        std::ptr::write_unaligned(items_out.add(i), item);
    }
    std::ptr::write_unaligned(actual_out, slice.len() as u32);
    S_OK
}
unsafe extern "win64" fn jarr_vec_replace_all(
    p: *mut c_void,
    count: u32,
    items_in: *const *mut c_void,
) -> HRESULT {
    if count > 0 && items_in.is_null() {
        return E_INVALIDARG;
    }
    let mut next = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let raw = std::ptr::read_unaligned(items_in.add(i));
        let jv = if raw.is_null() {
            create_primitive_json_value(PrimitiveValue::Null)
        } else {
            match com_qi(raw, &IID_IJsonValue) {
                Ok(v) => v,
                Err(hr) => {
                    for x in next {
                        com_call_release(x as *mut c_void);
                    }
                    return hr;
                }
            }
        };
        next.push(jv as usize);
    }
    let this = JsonArrayObj::from_slot(p, 2);
    let old = {
        let mut items = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *items, next)
    };
    for item in old {
        if item != 0 {
            com_call_release(item as *mut c_void);
        }
    }
    S_OK
}

// JsonArray -> IIterable<IJsonValue*>
unsafe extern "win64" fn jarr_it_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jarr_qi(JsonArrayObj::from_slot(p, 3), r, o)
}
unsafe extern "win64" fn jarr_it_add_ref(p: *mut c_void) -> u32 {
    jarr_add_ref(JsonArrayObj::from_slot(p, 3))
}
unsafe extern "win64" fn jarr_it_release(p: *mut c_void) -> u32 {
    jarr_release(JsonArrayObj::from_slot(p, 3))
}
unsafe extern "win64" fn jarr_it_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jarr_get_iids(JsonArrayObj::from_slot(p, 3), c, i)
}
unsafe extern "win64" fn jarr_it_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jarr_get_rcn(JsonArrayObj::from_slot(p, 3), o)
}
unsafe extern "win64" fn jarr_it_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jarr_get_trust(JsonArrayObj::from_slot(p, 3), o)
}
unsafe extern "win64" fn jarr_it_first(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let view = make_json_array_view(JsonArrayObj::from_slot(p, 3));
    let iterable = match com_qi(view, &IID_IIterable_IJsonValue) {
        Ok(it) => it,
        Err(hr) => {
            com_call_release(view);
            return hr;
        }
    };
    let hr = com_call_slot_raw(iterable, 6, &[out as u64])
        .map(|r| r as HRESULT)
        .unwrap_or(E_POINTER);
    com_call_release(iterable);
    com_call_release(view);
    hr
}

// JsonArray -> IStringable
unsafe extern "win64" fn jarr_str_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jarr_qi(JsonArrayObj::from_slot(p, 4), r, o)
}
unsafe extern "win64" fn jarr_str_add_ref(p: *mut c_void) -> u32 {
    jarr_add_ref(JsonArrayObj::from_slot(p, 4))
}
unsafe extern "win64" fn jarr_str_release(p: *mut c_void) -> u32 {
    jarr_release(JsonArrayObj::from_slot(p, 4))
}
unsafe extern "win64" fn jarr_str_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jarr_get_iids(JsonArrayObj::from_slot(p, 4), c, i)
}
unsafe extern "win64" fn jarr_str_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jarr_get_rcn(JsonArrayObj::from_slot(p, 4), o)
}
unsafe extern "win64" fn jarr_str_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jarr_get_trust(JsonArrayObj::from_slot(p, 4), o)
}
unsafe extern "win64" fn jarr_str_to_string(p: *mut c_void, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match array_stringify_inner(JsonArrayObj::from_slot(p, 4)) {
        Ok(s) => write_hstring_out(&s, out),
        Err(hr) => hr,
    }
}

fn json_array_vtbls() -> (
    *const usize,
    *const usize,
    *const usize,
    *const usize,
    *const usize,
) {
    static VTBL_A: OnceLock<[usize; 11]> = OnceLock::new();
    static VTBL_V: OnceLock<[usize; 13]> = OnceLock::new();
    static VTBL_VEC: OnceLock<[usize; 18]> = OnceLock::new();
    static VTBL_IT: OnceLock<[usize; 7]> = OnceLock::new();
    static VTBL_S: OnceLock<[usize; 7]> = OnceLock::new();
    let a = register_vtable_once(&VTBL_A, || {
        [
            jarr_qi as *const () as usize,
            jarr_add_ref as *const () as usize,
            jarr_release as *const () as usize,
            jarr_get_iids as *const () as usize,
            jarr_get_rcn as *const () as usize,
            jarr_get_trust as *const () as usize,
            jarr_get_object_at as *const () as usize,
            jarr_get_array_at as *const () as usize,
            jarr_get_string_at as *const () as usize,
            jarr_get_number_at as *const () as usize,
            jarr_get_boolean_at as *const () as usize,
        ]
    });
    let v = register_vtable_once(&VTBL_V, || {
        [
            jarr_val_qi as *const () as usize,
            jarr_val_add_ref as *const () as usize,
            jarr_val_release as *const () as usize,
            jarr_val_get_iids as *const () as usize,
            jarr_val_get_rcn as *const () as usize,
            jarr_val_get_trust as *const () as usize,
            jarr_val_get_type as *const () as usize,
            jarr_val_stringify as *const () as usize,
            jarr_val_get_string as *const () as usize,
            jarr_val_get_number as *const () as usize,
            jarr_val_get_boolean as *const () as usize,
            jarr_val_get_array as *const () as usize,
            jarr_val_get_object as *const () as usize,
        ]
    });
    let vec = register_vtable_once(&VTBL_VEC, || {
        [
            jarr_vec_qi as *const () as usize,
            jarr_vec_add_ref as *const () as usize,
            jarr_vec_release as *const () as usize,
            jarr_vec_get_iids as *const () as usize,
            jarr_vec_get_rcn as *const () as usize,
            jarr_vec_get_trust as *const () as usize,
            jarr_vec_get_at as *const () as usize,
            jarr_vec_get_size as *const () as usize,
            jarr_vec_get_view as *const () as usize,
            jarr_vec_index_of as *const () as usize,
            jarr_vec_set_at as *const () as usize,
            jarr_vec_insert_at as *const () as usize,
            jarr_vec_remove_at as *const () as usize,
            jarr_vec_append as *const () as usize,
            jarr_vec_remove_at_end as *const () as usize,
            jarr_vec_clear as *const () as usize,
            jarr_vec_get_many as *const () as usize,
            jarr_vec_replace_all as *const () as usize,
        ]
    });
    let it = register_vtable_once(&VTBL_IT, || {
        [
            jarr_it_qi as *const () as usize,
            jarr_it_add_ref as *const () as usize,
            jarr_it_release as *const () as usize,
            jarr_it_get_iids as *const () as usize,
            jarr_it_get_rcn as *const () as usize,
            jarr_it_get_trust as *const () as usize,
            jarr_it_first as *const () as usize,
        ]
    });
    let s = register_vtable_once(&VTBL_S, || {
        [
            jarr_str_qi as *const () as usize,
            jarr_str_add_ref as *const () as usize,
            jarr_str_release as *const () as usize,
            jarr_str_get_iids as *const () as usize,
            jarr_str_get_rcn as *const () as usize,
            jarr_str_get_trust as *const () as usize,
            jarr_str_to_string as *const () as usize,
        ]
    });
    (a, v, vec, it, s)
}

fn create_json_array_with(items: Vec<usize>) -> *mut c_void {
    let (v0, v1, v2, v3, v4) = json_array_vtbls();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(JsonArrayObj {
        vtbl_array: v0,
        vtbl_value: v1,
        vtbl_vector: v2,
        vtbl_iterable: v3,
        vtbl_stringable: v4,
        ref_count: AtomicU32::new(1),
        items: Mutex::new(items),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// KeyValuePair<HSTRING, IJsonValue*> + Iterator + MapView for JsonObject
// ---------------------------------------------------------------------------

#[repr(C)]
struct JsonKvpObj {
    vtbl: *const usize,
    ref_count: AtomicU32,
    key: String,
    value: usize, // IJsonValue* (AddRef'd)
}

unsafe extern "win64" fn jkvp_qi(
    this: *mut JsonKvpObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IKeyValuePair_HSTRING_IJsonValue
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}
unsafe extern "win64" fn jkvp_add_ref(this: *mut JsonKvpObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn jkvp_release(this: *mut JsonKvpObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let val = (*this).value;
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        if val != 0 {
            com_call_release(val as *mut c_void);
        }
    }
    prev - 1
}
unsafe extern "win64" fn jkvp_get_iids(
    _this: *mut JsonKvpObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IKeyValuePair_HSTRING_IJsonValue], c, i)
}
unsafe extern "win64" fn jkvp_get_rcn(_this: *mut JsonKvpObj, out: *mut usize) -> HRESULT {
    write_hstring_out(
        "Windows.Foundation.Collections.IKeyValuePair`2<String, Windows.Data.Json.IJsonValue>",
        out,
    )
}
unsafe extern "win64" fn jkvp_get_trust(_this: *mut JsonKvpObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn jkvp_get_key(this: *mut JsonKvpObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).key, out)
}
unsafe extern "win64" fn jkvp_get_value(this: *mut JsonKvpObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let ptr = (*this).value as *mut c_void;
    if !ptr.is_null() {
        com_call_add_ref(ptr);
    }
    std::ptr::write_unaligned(out, ptr);
    S_OK
}

fn json_kvp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            jkvp_qi as *const () as usize,
            jkvp_add_ref as *const () as usize,
            jkvp_release as *const () as usize,
            jkvp_get_iids as *const () as usize,
            jkvp_get_rcn as *const () as usize,
            jkvp_get_trust as *const () as usize,
            jkvp_get_key as *const () as usize,
            jkvp_get_value as *const () as usize,
        ]
    })
}

unsafe fn create_json_kvp(key: String, val: *mut c_void) -> *mut c_void {
    if !val.is_null() {
        com_call_add_ref(val);
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(JsonKvpObj {
        vtbl: json_kvp_vtbl(),
        ref_count: AtomicU32::new(1),
        key,
        value: val as usize,
    })) as *mut c_void
}

#[repr(C)]
struct JsonMapIterObj {
    vtbl: *const usize,
    ref_count: AtomicU32,
    entries: Vec<(String, usize)>, // owned AddRef'd IJsonValue*
    index: AtomicU32,
}

unsafe extern "win64" fn jmit_qi(
    this: *mut JsonMapIterObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IIterator_KVP_HSTRING_IJsonValue
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}
unsafe extern "win64" fn jmit_add_ref(this: *mut JsonMapIterObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn jmit_release(this: *mut JsonMapIterObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let boxed = Box::from_raw(this);
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        for (_, p) in boxed.entries {
            if p != 0 {
                com_call_release(p as *mut c_void);
            }
        }
    }
    prev - 1
}
unsafe extern "win64" fn jmit_get_iids(
    _this: *mut JsonMapIterObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IIterator_KVP_HSTRING_IJsonValue], c, i)
}
unsafe extern "win64" fn jmit_get_rcn(_this: *mut JsonMapIterObj, out: *mut usize) -> HRESULT {
    write_hstring_out(
        "Windows.Foundation.Collections.IIterator`1<Windows.Foundation.Collections.IKeyValuePair`2<String, Windows.Data.Json.IJsonValue>>",
        out,
    )
}
unsafe extern "win64" fn jmit_get_trust(_this: *mut JsonMapIterObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn jmit_get_current(
    this: *mut JsonMapIterObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let idx = (*this).index.load(Ordering::Acquire) as usize;
    let Some((ref k, v)) = (&(*this).entries).get(idx) else {
        return E_BOUNDS;
    };
    let kvp = create_json_kvp(k.clone(), *v as *mut c_void);
    std::ptr::write_unaligned(out, kvp);
    S_OK
}
unsafe extern "win64" fn jmit_get_has_current(this: *mut JsonMapIterObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let idx = (*this).index.load(Ordering::Acquire) as usize;
    std::ptr::write_unaligned(out, u8::from(idx < (*this).entries.len()));
    S_OK
}
unsafe extern "win64" fn jmit_move_next(this: *mut JsonMapIterObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let idx = (*this).index.load(Ordering::Acquire) as usize;
    let len = (*this).entries.len();
    if idx < len {
        let next = idx + 1;
        (*this).index.store(next as u32, Ordering::Release);
        std::ptr::write_unaligned(out, u8::from(next < len));
    } else {
        std::ptr::write_unaligned(out, 0);
    }
    S_OK
}
unsafe extern "win64" fn jmit_get_many(
    this: *mut JsonMapIterObj,
    capacity: u32,
    items_out: *mut *mut c_void,
    actual_out: *mut u32,
) -> HRESULT {
    if actual_out.is_null() {
        return E_POINTER;
    }
    if capacity > 0 && items_out.is_null() {
        return E_POINTER;
    }
    let start = (*this).index.load(Ordering::Acquire) as usize;
    let len = (*this).entries.len();
    let count = (len.saturating_sub(start)).min(capacity as usize);
    for i in 0..count {
        let (ref k, v) = (&(*this).entries)[start + i];
        let kvp = create_json_kvp(k.clone(), v as *mut c_void);
        std::ptr::write_unaligned(items_out.add(i), kvp);
    }
    (*this).index.store((start + count) as u32, Ordering::Release);
    std::ptr::write_unaligned(actual_out, count as u32);
    S_OK
}

fn json_map_iter_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            jmit_qi as *const () as usize,
            jmit_add_ref as *const () as usize,
            jmit_release as *const () as usize,
            jmit_get_iids as *const () as usize,
            jmit_get_rcn as *const () as usize,
            jmit_get_trust as *const () as usize,
            jmit_get_current as *const () as usize,
            jmit_get_has_current as *const () as usize,
            jmit_move_next as *const () as usize,
            jmit_get_many as *const () as usize,
        ]
    })
}

fn create_json_map_iter(entries: Vec<(String, usize)>) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(JsonMapIterObj {
        vtbl: json_map_iter_vtbl(),
        ref_count: AtomicU32::new(1),
        entries,
        index: AtomicU32::new(0),
    })) as *mut c_void
}

#[repr(C)]
struct JsonMapViewObj {
    vtbl_view: *const usize,
    vtbl_iterable: *const usize,
    ref_count: AtomicU32,
    entries: BTreeMap<String, usize>, // owned AddRef'd IJsonValue*
}

impl JsonMapViewObj {
    #[inline]
    unsafe fn from_iterable(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
}

unsafe extern "win64" fn jmv_qi(
    this: *mut JsonMapViewObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IMapView_HSTRING_IJsonValue
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IIterable_KVP_HSTRING_IJsonValue {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, &mut (*this).vtbl_iterable as *mut _ as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}
unsafe extern "win64" fn jmv_add_ref(this: *mut JsonMapViewObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn jmv_release(this: *mut JsonMapViewObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let boxed = Box::from_raw(this);
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        for (_, p) in boxed.entries {
            if p != 0 {
                com_call_release(p as *mut c_void);
            }
        }
    }
    prev - 1
}
unsafe extern "win64" fn jmv_get_iids(
    _this: *mut JsonMapViewObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(
        &[
            IID_IMapView_HSTRING_IJsonValue,
            IID_IIterable_KVP_HSTRING_IJsonValue,
        ],
        c,
        i,
    )
}
unsafe extern "win64" fn jmv_get_rcn(_this: *mut JsonMapViewObj, out: *mut usize) -> HRESULT {
    write_hstring_out(
        "Windows.Foundation.Collections.IMapView`2<String, Windows.Data.Json.IJsonValue>",
        out,
    )
}
unsafe extern "win64" fn jmv_get_trust(_this: *mut JsonMapViewObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn jmv_lookup(
    this: *mut JsonMapViewObj,
    key: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let k = hstring_to_rust(key);
    let Some(&p) = (*this).entries.get(&k) else {
        return E_BOUNDS;
    };
    if p != 0 {
        com_call_add_ref(p as *mut c_void);
    }
    std::ptr::write_unaligned(out, p as *mut c_void);
    S_OK
}
unsafe extern "win64" fn jmv_get_size(this: *mut JsonMapViewObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*this).entries.len() as u32);
    S_OK
}
unsafe extern "win64" fn jmv_has_key(
    this: *mut JsonMapViewObj,
    key: usize,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let k = hstring_to_rust(key);
    std::ptr::write_unaligned(out, u8::from((*this).entries.contains_key(&k)));
    S_OK
}
unsafe extern "win64" fn jmv_split(
    _this: *mut JsonMapViewObj,
    first: *mut *mut c_void,
    second: *mut *mut c_void,
) -> HRESULT {
    write_null_out(first);
    write_null_out(second);
    S_OK
}
unsafe extern "win64" fn jmv_it_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jmv_qi(JsonMapViewObj::from_iterable(p), r, o)
}
unsafe extern "win64" fn jmv_it_add_ref(p: *mut c_void) -> u32 {
    jmv_add_ref(JsonMapViewObj::from_iterable(p))
}
unsafe extern "win64" fn jmv_it_release(p: *mut c_void) -> u32 {
    jmv_release(JsonMapViewObj::from_iterable(p))
}
unsafe extern "win64" fn jmv_it_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jmv_get_iids(JsonMapViewObj::from_iterable(p), c, i)
}
unsafe extern "win64" fn jmv_it_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jmv_get_rcn(JsonMapViewObj::from_iterable(p), o)
}
unsafe extern "win64" fn jmv_it_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jmv_get_trust(JsonMapViewObj::from_iterable(p), o)
}
unsafe extern "win64" fn jmv_it_first(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let this = JsonMapViewObj::from_iterable(p);
    let mut vec = Vec::with_capacity((*this).entries.len());
    for (k, &v) in &(*this).entries {
        if v != 0 {
            com_call_add_ref(v as *mut c_void);
        }
        vec.push((k.clone(), v));
    }
    std::ptr::write_unaligned(out, create_json_map_iter(vec));
    S_OK
}

fn json_map_view_vtbls() -> (*const usize, *const usize) {
    static VTBL_MV: OnceLock<[usize; 10]> = OnceLock::new();
    static VTBL_IT: OnceLock<[usize; 7]> = OnceLock::new();
    let mv = register_vtable_once(&VTBL_MV, || {
        [
            jmv_qi as *const () as usize,
            jmv_add_ref as *const () as usize,
            jmv_release as *const () as usize,
            jmv_get_iids as *const () as usize,
            jmv_get_rcn as *const () as usize,
            jmv_get_trust as *const () as usize,
            jmv_lookup as *const () as usize,
            jmv_get_size as *const () as usize,
            jmv_has_key as *const () as usize,
            jmv_split as *const () as usize,
        ]
    });
    let it = register_vtable_once(&VTBL_IT, || {
        [
            jmv_it_qi as *const () as usize,
            jmv_it_add_ref as *const () as usize,
            jmv_it_release as *const () as usize,
            jmv_it_get_iids as *const () as usize,
            jmv_it_get_rcn as *const () as usize,
            jmv_it_get_trust as *const () as usize,
            jmv_it_first as *const () as usize,
        ]
    });
    (mv, it)
}

fn create_json_map_view(entries: BTreeMap<String, usize>) -> *mut c_void {
    let (vv, vi) = json_map_view_vtbls();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(JsonMapViewObj {
        vtbl_view: vv,
        vtbl_iterable: vi,
        ref_count: AtomicU32::new(1),
        entries,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// JsonObject (IJsonObject + IJsonValue + IMap + IIterable + IStringable)
// ---------------------------------------------------------------------------

#[repr(C)]
struct JsonObjectObj {
    vtbl_object: *const usize,
    vtbl_value: *const usize,
    vtbl_map: *const usize,
    vtbl_iterable: *const usize,
    vtbl_stringable: *const usize,
    ref_count: AtomicU32,
    entries: Mutex<BTreeMap<String, usize>>, // IJsonValue* (each AddRef'd)
}

impl JsonObjectObj {
    #[inline]
    unsafe fn from_slot(p: *mut c_void, slot: usize) -> *mut Self {
        (p as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
}

unsafe fn object_clone_named(this: *mut JsonObjectObj, name: usize) -> Result<*mut c_void, HRESULT> {
    let key = hstring_to_rust(name);
    let ptr = {
        let map = (*this).entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&p) = map.get(&key) else {
            return Err(WEB_E_JSON_VALUE_NOT_FOUND);
        };
        p as *mut c_void
    };
    if !ptr.is_null() {
        com_call_add_ref(ptr);
    }
    Ok(ptr)
}

unsafe fn object_stringify_inner(this: *mut JsonObjectObj) -> Result<String, HRESULT> {
    let (keys, raw_vals): (Vec<String>, Vec<*mut c_void>) = {
        let map = (*this).entries.lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .map(|(k, &v)| (k.clone(), v as *mut c_void))
            .unzip()
    };
    let vals = ComPtrGuard::retain(raw_vals);
    let mut out = String::from("{");
    for (i, (k, &val)) in keys.iter().zip(vals.0.iter()).enumerate() {
        if i > 0 {
            out.push(',');
        }
        escape_json_string(k, &mut out);
        out.push(':');
        if val.is_null() {
            out.push_str("null");
        } else {
            out.push_str(&ijson_stringify(val)?);
        }
    }
    out.push('}');
    Ok(out)
}

unsafe extern "win64" fn jobj_qi(
    this: *mut JsonObjectObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let target = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IJsonObject
    {
        this as *mut c_void
    } else if iid == IID_IJsonValue {
        &mut (*this).vtbl_value as *mut _ as *mut c_void
    } else if iid == IID_IMap_HSTRING_IJsonValue {
        &mut (*this).vtbl_map as *mut _ as *mut c_void
    } else if iid == IID_IIterable_KVP_HSTRING_IJsonValue {
        &mut (*this).vtbl_iterable as *mut _ as *mut c_void
    } else if iid == IID_IStringable {
        &mut (*this).vtbl_stringable as *mut _ as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*this).ref_count.fetch_add(1, Ordering::Relaxed);
    std::ptr::write_unaligned(ppv, target);
    S_OK
}

unsafe extern "win64" fn jobj_add_ref(this: *mut JsonObjectObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn jobj_release(this: *mut JsonObjectObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let to_release: BTreeMap<String, usize> = {
            let mut map = (*this).entries.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *map)
        };
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        for (_, p) in to_release {
            if p != 0 {
                com_call_release(p as *mut c_void);
            }
        }
    }
    prev - 1
}

unsafe extern "win64" fn jobj_get_iids(
    _this: *mut JsonObjectObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(
        &[
            IID_IJsonObject,
            IID_IJsonValue,
            IID_IMap_HSTRING_IJsonValue,
            IID_IIterable_KVP_HSTRING_IJsonValue,
            IID_IStringable,
        ],
        c,
        i,
    )
}

unsafe extern "win64" fn jobj_get_rcn(_this: *mut JsonObjectObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_JSON_OBJECT, out)
}

unsafe extern "win64" fn jobj_get_trust(_this: *mut JsonObjectObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

// IJsonObject methods
unsafe extern "win64" fn jobj_get_named_value(
    this: *mut JsonObjectObj,
    name: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match object_clone_named(this, name) {
        Ok(item) => {
            std::ptr::write_unaligned(out, item);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn jobj_set_named_value(
    this: *mut JsonObjectObj,
    name: usize,
    value: *mut c_void,
) -> HRESULT {
    let key = hstring_to_rust(name);
    let new_item = if value.is_null() {
        create_primitive_json_value(PrimitiveValue::Null)
    } else {
        match com_qi(value, &IID_IJsonValue) {
            Ok(jv) => jv,
            Err(hr) => return hr,
        }
    };
    let old = {
        let mut map = (*this).entries.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(key, new_item as usize)
    };
    if let Some(p) = old {
        if p != 0 {
            com_call_release(p as *mut c_void);
        }
    }
    S_OK
}

unsafe extern "win64" fn jobj_get_named_object(
    this: *mut JsonObjectObj,
    name: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let item = match object_clone_named(this, name) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = match ijson_value_type(item) {
        Ok(JSON_VALUE_OBJECT) => ijson_get_object(item, out),
        Ok(_) => E_ILLEGAL_METHOD_CALL,
        Err(e) => e,
    };
    com_call_release(item);
    hr
}

unsafe extern "win64" fn jobj_get_named_array(
    this: *mut JsonObjectObj,
    name: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let item = match object_clone_named(this, name) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = match ijson_value_type(item) {
        Ok(JSON_VALUE_ARRAY) => ijson_get_array(item, out),
        Ok(_) => E_ILLEGAL_METHOD_CALL,
        Err(e) => e,
    };
    com_call_release(item);
    hr
}

unsafe extern "win64" fn jobj_get_named_string(
    this: *mut JsonObjectObj,
    name: usize,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    let item = match object_clone_named(this, name) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = match ijson_value_type(item) {
        Ok(JSON_VALUE_STRING) => ijson_get_string(item, out),
        Ok(_) => E_ILLEGAL_METHOD_CALL,
        Err(e) => e,
    };
    com_call_release(item);
    hr
}

unsafe extern "win64" fn jobj_get_named_number(
    this: *mut JsonObjectObj,
    name: usize,
    out: *mut f64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let item = match object_clone_named(this, name) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = match ijson_value_type(item) {
        Ok(JSON_VALUE_NUMBER) => ijson_get_number(item, out),
        Ok(_) => E_ILLEGAL_METHOD_CALL,
        Err(e) => e,
    };
    com_call_release(item);
    hr
}

unsafe extern "win64" fn jobj_get_named_boolean(
    this: *mut JsonObjectObj,
    name: usize,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let item = match object_clone_named(this, name) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = match ijson_value_type(item) {
        Ok(JSON_VALUE_BOOLEAN) => ijson_get_boolean(item, out),
        Ok(_) => E_ILLEGAL_METHOD_CALL,
        Err(e) => e,
    };
    com_call_release(item);
    hr
}

// JsonObject -> IJsonValue
unsafe extern "win64" fn jobj_val_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jobj_qi(JsonObjectObj::from_slot(p, 1), r, o)
}
unsafe extern "win64" fn jobj_val_add_ref(p: *mut c_void) -> u32 {
    jobj_add_ref(JsonObjectObj::from_slot(p, 1))
}
unsafe extern "win64" fn jobj_val_release(p: *mut c_void) -> u32 {
    jobj_release(JsonObjectObj::from_slot(p, 1))
}
unsafe extern "win64" fn jobj_val_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jobj_get_iids(JsonObjectObj::from_slot(p, 1), c, i)
}
unsafe extern "win64" fn jobj_val_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jobj_get_rcn(JsonObjectObj::from_slot(p, 1), o)
}
unsafe extern "win64" fn jobj_val_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jobj_get_trust(JsonObjectObj::from_slot(p, 1), o)
}
unsafe extern "win64" fn jobj_val_get_type(_p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, JSON_VALUE_OBJECT);
    S_OK
}
unsafe extern "win64" fn jobj_val_stringify(p: *mut c_void, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match object_stringify_inner(JsonObjectObj::from_slot(p, 1)) {
        Ok(s) => write_hstring_out(&s, out),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn jobj_val_get_string(_p: *mut c_void, _out: *mut usize) -> HRESULT {
    E_ILLEGAL_METHOD_CALL
}
unsafe extern "win64" fn jobj_val_get_number(_p: *mut c_void, _out: *mut f64) -> HRESULT {
    E_ILLEGAL_METHOD_CALL
}
unsafe extern "win64" fn jobj_val_get_boolean(_p: *mut c_void, _out: *mut u8) -> HRESULT {
    E_ILLEGAL_METHOD_CALL
}
unsafe extern "win64" fn jobj_val_get_array(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    E_ILLEGAL_METHOD_CALL
}
unsafe extern "win64" fn jobj_val_get_object(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let this = JsonObjectObj::from_slot(p, 1);
    (*this).ref_count.fetch_add(1, Ordering::Relaxed);
    std::ptr::write_unaligned(out, this as *mut c_void);
    S_OK
}

// JsonObject -> IMap<HSTRING, IJsonValue*>
unsafe extern "win64" fn jobj_map_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jobj_qi(JsonObjectObj::from_slot(p, 2), r, o)
}
unsafe extern "win64" fn jobj_map_add_ref(p: *mut c_void) -> u32 {
    jobj_add_ref(JsonObjectObj::from_slot(p, 2))
}
unsafe extern "win64" fn jobj_map_release(p: *mut c_void) -> u32 {
    jobj_release(JsonObjectObj::from_slot(p, 2))
}
unsafe extern "win64" fn jobj_map_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jobj_get_iids(JsonObjectObj::from_slot(p, 2), c, i)
}
unsafe extern "win64" fn jobj_map_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jobj_get_rcn(JsonObjectObj::from_slot(p, 2), o)
}
unsafe extern "win64" fn jobj_map_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jobj_get_trust(JsonObjectObj::from_slot(p, 2), o)
}
unsafe extern "win64" fn jobj_map_lookup(
    p: *mut c_void,
    key: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let this = JsonObjectObj::from_slot(p, 2);
    let k = hstring_to_rust(key);
    let ptr = {
        let map = (*this).entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&v) = map.get(&k) else {
            return E_BOUNDS;
        };
        v as *mut c_void
    };
    if !ptr.is_null() {
        com_call_add_ref(ptr);
    }
    std::ptr::write_unaligned(out, ptr);
    S_OK
}
unsafe extern "win64" fn jobj_map_get_size(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let this = JsonObjectObj::from_slot(p, 2);
    let len = (*this).entries.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
    std::ptr::write_unaligned(out, len);
    S_OK
}
unsafe extern "win64" fn jobj_map_has_key(
    p: *mut c_void,
    key: usize,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let this = JsonObjectObj::from_slot(p, 2);
    let k = hstring_to_rust(key);
    let has = (*this)
        .entries
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&k);
    std::ptr::write_unaligned(out, u8::from(has));
    S_OK
}
unsafe extern "win64" fn jobj_map_get_view(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let this = JsonObjectObj::from_slot(p, 2);
    let snap: BTreeMap<String, usize> = {
        let map = (*this).entries.lock().unwrap_or_else(|e| e.into_inner());
        map.clone()
    };
    for &v in snap.values() {
        if v != 0 {
            com_call_add_ref(v as *mut c_void);
        }
    }
    std::ptr::write_unaligned(out, create_json_map_view(snap));
    S_OK
}
unsafe extern "win64" fn jobj_map_insert(
    p: *mut c_void,
    key: usize,
    value: *mut c_void,
    replaced_out: *mut u8,
) -> HRESULT {
    if replaced_out.is_null() {
        return E_POINTER;
    }
    let this = JsonObjectObj::from_slot(p, 2);
    let k = hstring_to_rust(key);
    let new_item = if value.is_null() {
        create_primitive_json_value(PrimitiveValue::Null)
    } else {
        match com_qi(value, &IID_IJsonValue) {
            Ok(jv) => jv,
            Err(hr) => return hr,
        }
    };
    let old = {
        let mut map = (*this).entries.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(k, new_item as usize)
    };
    let replaced = old.is_some();
    if let Some(old_p) = old {
        if old_p != 0 {
            com_call_release(old_p as *mut c_void);
        }
    }
    std::ptr::write_unaligned(replaced_out, u8::from(replaced));
    S_OK
}
unsafe extern "win64" fn jobj_map_remove(p: *mut c_void, key: usize) -> HRESULT {
    let this = JsonObjectObj::from_slot(p, 2);
    let k = hstring_to_rust(key);
    let old = {
        let mut map = (*this).entries.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&k)
    };
    match old {
        Some(old_p) => {
            if old_p != 0 {
                com_call_release(old_p as *mut c_void);
            }
            S_OK
        }
        None => E_BOUNDS,
    }
}
unsafe extern "win64" fn jobj_map_clear(p: *mut c_void) -> HRESULT {
    let this = JsonObjectObj::from_slot(p, 2);
    let old = {
        let mut map = (*this).entries.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *map)
    };
    for (_, v) in old {
        if v != 0 {
            com_call_release(v as *mut c_void);
        }
    }
    S_OK
}

// JsonObject -> IIterable<IKeyValuePair<HSTRING, IJsonValue*>*>
unsafe extern "win64" fn jobj_it_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jobj_qi(JsonObjectObj::from_slot(p, 3), r, o)
}
unsafe extern "win64" fn jobj_it_add_ref(p: *mut c_void) -> u32 {
    jobj_add_ref(JsonObjectObj::from_slot(p, 3))
}
unsafe extern "win64" fn jobj_it_release(p: *mut c_void) -> u32 {
    jobj_release(JsonObjectObj::from_slot(p, 3))
}
unsafe extern "win64" fn jobj_it_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jobj_get_iids(JsonObjectObj::from_slot(p, 3), c, i)
}
unsafe extern "win64" fn jobj_it_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jobj_get_rcn(JsonObjectObj::from_slot(p, 3), o)
}
unsafe extern "win64" fn jobj_it_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jobj_get_trust(JsonObjectObj::from_slot(p, 3), o)
}
unsafe extern "win64" fn jobj_it_first(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let this = JsonObjectObj::from_slot(p, 3);
    let entries: Vec<(String, usize)> = {
        let map = (*this).entries.lock().unwrap_or_else(|e| e.into_inner());
        map.iter().map(|(k, &v)| (k.clone(), v)).collect()
    };
    for &(_, v) in &entries {
        if v != 0 {
            com_call_add_ref(v as *mut c_void);
        }
    }
    std::ptr::write_unaligned(out, create_json_map_iter(entries));
    S_OK
}

// JsonObject -> IStringable
unsafe extern "win64" fn jobj_str_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jobj_qi(JsonObjectObj::from_slot(p, 4), r, o)
}
unsafe extern "win64" fn jobj_str_add_ref(p: *mut c_void) -> u32 {
    jobj_add_ref(JsonObjectObj::from_slot(p, 4))
}
unsafe extern "win64" fn jobj_str_release(p: *mut c_void) -> u32 {
    jobj_release(JsonObjectObj::from_slot(p, 4))
}
unsafe extern "win64" fn jobj_str_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jobj_get_iids(JsonObjectObj::from_slot(p, 4), c, i)
}
unsafe extern "win64" fn jobj_str_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jobj_get_rcn(JsonObjectObj::from_slot(p, 4), o)
}
unsafe extern "win64" fn jobj_str_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jobj_get_trust(JsonObjectObj::from_slot(p, 4), o)
}
unsafe extern "win64" fn jobj_str_to_string(p: *mut c_void, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match object_stringify_inner(JsonObjectObj::from_slot(p, 4)) {
        Ok(s) => write_hstring_out(&s, out),
        Err(hr) => hr,
    }
}

fn json_object_vtbls() -> (
    *const usize,
    *const usize,
    *const usize,
    *const usize,
    *const usize,
) {
    static VTBL_O: OnceLock<[usize; 13]> = OnceLock::new();
    static VTBL_V: OnceLock<[usize; 13]> = OnceLock::new();
    static VTBL_M: OnceLock<[usize; 13]> = OnceLock::new();
    static VTBL_IT: OnceLock<[usize; 7]> = OnceLock::new();
    static VTBL_S: OnceLock<[usize; 7]> = OnceLock::new();
    let o = register_vtable_once(&VTBL_O, || {
        [
            jobj_qi as *const () as usize,
            jobj_add_ref as *const () as usize,
            jobj_release as *const () as usize,
            jobj_get_iids as *const () as usize,
            jobj_get_rcn as *const () as usize,
            jobj_get_trust as *const () as usize,
            jobj_get_named_value as *const () as usize,
            jobj_set_named_value as *const () as usize,
            jobj_get_named_object as *const () as usize,
            jobj_get_named_array as *const () as usize,
            jobj_get_named_string as *const () as usize,
            jobj_get_named_number as *const () as usize,
            jobj_get_named_boolean as *const () as usize,
        ]
    });
    let v = register_vtable_once(&VTBL_V, || {
        [
            jobj_val_qi as *const () as usize,
            jobj_val_add_ref as *const () as usize,
            jobj_val_release as *const () as usize,
            jobj_val_get_iids as *const () as usize,
            jobj_val_get_rcn as *const () as usize,
            jobj_val_get_trust as *const () as usize,
            jobj_val_get_type as *const () as usize,
            jobj_val_stringify as *const () as usize,
            jobj_val_get_string as *const () as usize,
            jobj_val_get_number as *const () as usize,
            jobj_val_get_boolean as *const () as usize,
            jobj_val_get_array as *const () as usize,
            jobj_val_get_object as *const () as usize,
        ]
    });
    let m = register_vtable_once(&VTBL_M, || {
        [
            jobj_map_qi as *const () as usize,
            jobj_map_add_ref as *const () as usize,
            jobj_map_release as *const () as usize,
            jobj_map_get_iids as *const () as usize,
            jobj_map_get_rcn as *const () as usize,
            jobj_map_get_trust as *const () as usize,
            jobj_map_lookup as *const () as usize,
            jobj_map_get_size as *const () as usize,
            jobj_map_has_key as *const () as usize,
            jobj_map_get_view as *const () as usize,
            jobj_map_insert as *const () as usize,
            jobj_map_remove as *const () as usize,
            jobj_map_clear as *const () as usize,
        ]
    });
    let it = register_vtable_once(&VTBL_IT, || {
        [
            jobj_it_qi as *const () as usize,
            jobj_it_add_ref as *const () as usize,
            jobj_it_release as *const () as usize,
            jobj_it_get_iids as *const () as usize,
            jobj_it_get_rcn as *const () as usize,
            jobj_it_get_trust as *const () as usize,
            jobj_it_first as *const () as usize,
        ]
    });
    let s = register_vtable_once(&VTBL_S, || {
        [
            jobj_str_qi as *const () as usize,
            jobj_str_add_ref as *const () as usize,
            jobj_str_release as *const () as usize,
            jobj_str_get_iids as *const () as usize,
            jobj_str_get_rcn as *const () as usize,
            jobj_str_get_trust as *const () as usize,
            jobj_str_to_string as *const () as usize,
        ]
    });
    (o, v, m, it, s)
}

fn create_json_object_with(entries: BTreeMap<String, usize>) -> *mut c_void {
    let (v0, v1, v2, v3, v4) = json_object_vtbls();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(JsonObjectObj {
        vtbl_object: v0,
        vtbl_value: v1,
        vtbl_map: v2,
        vtbl_iterable: v3,
        vtbl_stringable: v4,
        ref_count: AtomicU32::new(1),
        entries: Mutex::new(entries),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Activation Factory: JsonValue (IJsonValueStatics + IJsonValueStatics2)
// ---------------------------------------------------------------------------

#[repr(C)]
struct JsonValueFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    vtbl_statics2: *const usize,
    ref_count: AtomicU32,
}

impl JsonValueFactoryObj {
    #[inline]
    unsafe fn from_slot(p: *mut c_void, slot: usize) -> *mut Self {
        (p as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
}

unsafe extern "win64" fn jvfac_qi(
    this: *mut JsonValueFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let target = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        this as *mut c_void
    } else if iid == IID_IJsonValueStatics {
        &mut (*this).vtbl_statics as *mut _ as *mut c_void
    } else if iid == IID_IJsonValueStatics2 {
        &mut (*this).vtbl_statics2 as *mut _ as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*this).ref_count.fetch_add(1, Ordering::Relaxed);
    std::ptr::write_unaligned(ppv, target);
    S_OK
}
unsafe extern "win64" fn jvfac_add_ref(this: *mut JsonValueFactoryObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn jvfac_release(this: *mut JsonValueFactoryObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    prev - 1
}
unsafe extern "win64" fn jvfac_get_iids(
    _this: *mut JsonValueFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(
        &[
            IID_IActivationFactory,
            IID_IJsonValueStatics,
            IID_IJsonValueStatics2,
        ],
        c,
        i,
    )
}
unsafe extern "win64" fn jvfac_get_rcn(_this: *mut JsonValueFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_JSON_VALUE, out)
}
unsafe extern "win64" fn jvfac_get_trust(_this: *mut JsonValueFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn jvfac_activate(
    _this: *mut JsonValueFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn jvs_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jvfac_qi(JsonValueFactoryObj::from_slot(p, 1), r, o)
}
unsafe extern "win64" fn jvs_add_ref(p: *mut c_void) -> u32 {
    jvfac_add_ref(JsonValueFactoryObj::from_slot(p, 1))
}
unsafe extern "win64" fn jvs_release(p: *mut c_void) -> u32 {
    jvfac_release(JsonValueFactoryObj::from_slot(p, 1))
}
unsafe extern "win64" fn jvs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jvfac_get_iids(JsonValueFactoryObj::from_slot(p, 1), c, i)
}
unsafe extern "win64" fn jvs_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jvfac_get_rcn(JsonValueFactoryObj::from_slot(p, 1), o)
}
unsafe extern "win64" fn jvs_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jvfac_get_trust(JsonValueFactoryObj::from_slot(p, 1), o)
}

unsafe extern "win64" fn jvs_parse(
    _p: *mut c_void,
    input: usize,
    value_out: *mut *mut c_void,
) -> HRESULT {
    if value_out.is_null() {
        return E_POINTER;
    }
    write_null_out(value_out);
    if input == 0 {
        return WEB_E_INVALID_JSON_STRING;
    }
    let text = hstring_to_rust(input);
    let ast = match JsonParser::new(&text).parse_root() {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    std::ptr::write_unaligned(value_out, build_json_value(ast));
    S_OK
}

unsafe extern "win64" fn jvs_try_parse(
    _p: *mut c_void,
    input: usize,
    result_out: *mut *mut c_void,
    succeeded_out: *mut u8,
) -> HRESULT {
    if result_out.is_null() || succeeded_out.is_null() {
        return E_POINTER;
    }
    write_null_out(result_out);
    std::ptr::write_unaligned(succeeded_out, 0);
    if input == 0 {
        return S_OK;
    }
    let text = hstring_to_rust(input);
    if let Ok(ast) = JsonParser::new(&text).parse_root() {
        std::ptr::write_unaligned(result_out, build_json_value(ast));
        std::ptr::write_unaligned(succeeded_out, 1);
    }
    S_OK
}

unsafe extern "win64" fn jvs_create_boolean(
    _p: *mut c_void,
    input: u8,
    value_out: *mut *mut c_void,
) -> HRESULT {
    if value_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        value_out,
        create_primitive_json_value(PrimitiveValue::Bool(input != 0)),
    );
    S_OK
}

// Takes f64 -> MUST use win64_bridge! for Win64 XMM1 <-> AAPCS64 D0 ABI correctness.
unsafe extern "win64" fn jvs_create_number(
    _p: *mut c_void,
    input: f64,
    value_out: *mut *mut c_void,
) -> HRESULT {
    if value_out.is_null() {
        return E_POINTER;
    }
    write_null_out(value_out);
    if !input.is_finite() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        value_out,
        create_primitive_json_value(PrimitiveValue::Number(input)),
    );
    S_OK
}

crate::win64_bridge!(fn jvs_create_number(*mut c_void, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn jvs_create_string(
    _p: *mut c_void,
    input: usize,
    value_out: *mut *mut c_void,
) -> HRESULT {
    if value_out.is_null() {
        return E_POINTER;
    }
    let s = hstring_to_rust(input);
    std::ptr::write_unaligned(
        value_out,
        create_primitive_json_value(PrimitiveValue::String(s)),
    );
    S_OK
}

// IJsonValueStatics2
unsafe extern "win64" fn jvs2_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jvfac_qi(JsonValueFactoryObj::from_slot(p, 2), r, o)
}
unsafe extern "win64" fn jvs2_add_ref(p: *mut c_void) -> u32 {
    jvfac_add_ref(JsonValueFactoryObj::from_slot(p, 2))
}
unsafe extern "win64" fn jvs2_release(p: *mut c_void) -> u32 {
    jvfac_release(JsonValueFactoryObj::from_slot(p, 2))
}
unsafe extern "win64" fn jvs2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jvfac_get_iids(JsonValueFactoryObj::from_slot(p, 2), c, i)
}
unsafe extern "win64" fn jvs2_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jvfac_get_rcn(JsonValueFactoryObj::from_slot(p, 2), o)
}
unsafe extern "win64" fn jvs2_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jvfac_get_trust(JsonValueFactoryObj::from_slot(p, 2), o)
}
unsafe extern "win64" fn jvs2_create_null(
    _p: *mut c_void,
    value_out: *mut *mut c_void,
) -> HRESULT {
    if value_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        value_out,
        create_primitive_json_value(PrimitiveValue::Null),
    );
    S_OK
}

fn json_value_factory_vtbls() -> (*const usize, *const usize, *const usize) {
    static VTBL_F: OnceLock<[usize; 7]> = OnceLock::new();
    static VTBL_S1: OnceLock<[usize; 11]> = OnceLock::new();
    static VTBL_S2: OnceLock<[usize; 7]> = OnceLock::new();
    let f = register_vtable_once(&VTBL_F, || {
        [
            jvfac_qi as *const () as usize,
            jvfac_add_ref as *const () as usize,
            jvfac_release as *const () as usize,
            jvfac_get_iids as *const () as usize,
            jvfac_get_rcn as *const () as usize,
            jvfac_get_trust as *const () as usize,
            jvfac_activate as *const () as usize,
        ]
    });
    let s1 = register_vtable_once(&VTBL_S1, || {
        [
            jvs_qi as *const () as usize,
            jvs_add_ref as *const () as usize,
            jvs_release as *const () as usize,
            jvs_get_iids as *const () as usize,
            jvs_get_rcn as *const () as usize,
            jvs_get_trust as *const () as usize,
            jvs_parse as *const () as usize,
            jvs_try_parse as *const () as usize,
            jvs_create_boolean as *const () as usize,
            crate::bridge_entry!(jvs_create_number) as usize,
            jvs_create_string as *const () as usize,
        ]
    });
    let s2 = register_vtable_once(&VTBL_S2, || {
        [
            jvs2_qi as *const () as usize,
            jvs2_add_ref as *const () as usize,
            jvs2_release as *const () as usize,
            jvs2_get_iids as *const () as usize,
            jvs2_get_rcn as *const () as usize,
            jvs2_get_trust as *const () as usize,
            jvs2_create_null as *const () as usize,
        ]
    });
    (f, s1, s2)
}

fn create_json_value_factory() -> *mut c_void {
    let (v0, v1, v2) = json_value_factory_vtbls();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(JsonValueFactoryObj {
        vtbl_factory: v0,
        vtbl_statics: v1,
        vtbl_statics2: v2,
        ref_count: AtomicU32::new(1),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Activation Factory: JsonArray (IActivationFactory + IJsonArrayStatics)
// ---------------------------------------------------------------------------

#[repr(C)]
struct JsonArrayFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    ref_count: AtomicU32,
}

impl JsonArrayFactoryObj {
    #[inline]
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
}

unsafe extern "win64" fn jafac_qi(
    this: *mut JsonArrayFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IJsonArrayStatics {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, &mut (*this).vtbl_statics as *mut _ as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}
unsafe extern "win64" fn jafac_add_ref(this: *mut JsonArrayFactoryObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn jafac_release(this: *mut JsonArrayFactoryObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    prev - 1
}
unsafe extern "win64" fn jafac_get_iids(
    _this: *mut JsonArrayFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IJsonArrayStatics], c, i)
}
unsafe extern "win64" fn jafac_get_rcn(_this: *mut JsonArrayFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_JSON_ARRAY, out)
}
unsafe extern "win64" fn jafac_get_trust(_this: *mut JsonArrayFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn jafac_activate(
    _this: *mut JsonArrayFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_json_array_with(Vec::new()));
    S_OK
}
unsafe extern "win64" fn jas_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jafac_qi(JsonArrayFactoryObj::from_statics(p), r, o)
}
unsafe extern "win64" fn jas_add_ref(p: *mut c_void) -> u32 {
    jafac_add_ref(JsonArrayFactoryObj::from_statics(p))
}
unsafe extern "win64" fn jas_release(p: *mut c_void) -> u32 {
    jafac_release(JsonArrayFactoryObj::from_statics(p))
}
unsafe extern "win64" fn jas_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jafac_get_iids(JsonArrayFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn jas_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jafac_get_rcn(JsonArrayFactoryObj::from_statics(p), o)
}
unsafe extern "win64" fn jas_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jafac_get_trust(JsonArrayFactoryObj::from_statics(p), o)
}
unsafe extern "win64" fn jas_parse(
    _p: *mut c_void,
    input: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if input == 0 {
        return WEB_E_INVALID_JSON_STRING;
    }
    let text = hstring_to_rust(input);
    let ast = match JsonParser::new(&text).parse_root() {
        Ok(ParsedJson::Array(items)) => items,
        Ok(_) => return WEB_E_INVALID_JSON_STRING,
        Err(hr) => return hr,
    };
    let mut vals = Vec::with_capacity(ast.len());
    for item in ast {
        vals.push(build_json_value(item) as usize);
    }
    std::ptr::write_unaligned(out, create_json_array_with(vals));
    S_OK
}
unsafe extern "win64" fn jas_try_parse(
    _p: *mut c_void,
    input: usize,
    result_out: *mut *mut c_void,
    succeeded_out: *mut u8,
) -> HRESULT {
    if result_out.is_null() || succeeded_out.is_null() {
        return E_POINTER;
    }
    write_null_out(result_out);
    std::ptr::write_unaligned(succeeded_out, 0);
    if input == 0 {
        return S_OK;
    }
    let text = hstring_to_rust(input);
    if let Ok(ParsedJson::Array(items)) = JsonParser::new(&text).parse_root() {
        let mut vals = Vec::with_capacity(items.len());
        for item in items {
            vals.push(build_json_value(item) as usize);
        }
        std::ptr::write_unaligned(result_out, create_json_array_with(vals));
        std::ptr::write_unaligned(succeeded_out, 1);
    }
    S_OK
}

fn json_array_factory_vtbls() -> (*const usize, *const usize) {
    static VTBL_F: OnceLock<[usize; 7]> = OnceLock::new();
    static VTBL_S: OnceLock<[usize; 8]> = OnceLock::new();
    let f = register_vtable_once(&VTBL_F, || {
        [
            jafac_qi as *const () as usize,
            jafac_add_ref as *const () as usize,
            jafac_release as *const () as usize,
            jafac_get_iids as *const () as usize,
            jafac_get_rcn as *const () as usize,
            jafac_get_trust as *const () as usize,
            jafac_activate as *const () as usize,
        ]
    });
    let s = register_vtable_once(&VTBL_S, || {
        [
            jas_qi as *const () as usize,
            jas_add_ref as *const () as usize,
            jas_release as *const () as usize,
            jas_get_iids as *const () as usize,
            jas_get_rcn as *const () as usize,
            jas_get_trust as *const () as usize,
            jas_parse as *const () as usize,
            jas_try_parse as *const () as usize,
        ]
    });
    (f, s)
}

fn create_json_array_factory() -> *mut c_void {
    let (v0, v1) = json_array_factory_vtbls();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(JsonArrayFactoryObj {
        vtbl_factory: v0,
        vtbl_statics: v1,
        ref_count: AtomicU32::new(1),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Activation Factory: JsonObject (IActivationFactory + IJsonObjectStatics)
// ---------------------------------------------------------------------------

#[repr(C)]
struct JsonObjectFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    ref_count: AtomicU32,
}

impl JsonObjectFactoryObj {
    #[inline]
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
}

unsafe extern "win64" fn jofac_qi(
    this: *mut JsonObjectFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IJsonObjectStatics {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, &mut (*this).vtbl_statics as *mut _ as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}
unsafe extern "win64" fn jofac_add_ref(this: *mut JsonObjectFactoryObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn jofac_release(this: *mut JsonObjectFactoryObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    prev - 1
}
unsafe extern "win64" fn jofac_get_iids(
    _this: *mut JsonObjectFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IJsonObjectStatics], c, i)
}
unsafe extern "win64" fn jofac_get_rcn(_this: *mut JsonObjectFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_JSON_OBJECT, out)
}
unsafe extern "win64" fn jofac_get_trust(_this: *mut JsonObjectFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn jofac_activate(
    _this: *mut JsonObjectFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_json_object_with(BTreeMap::new()));
    S_OK
}
unsafe extern "win64" fn jos_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    jofac_qi(JsonObjectFactoryObj::from_statics(p), r, o)
}
unsafe extern "win64" fn jos_add_ref(p: *mut c_void) -> u32 {
    jofac_add_ref(JsonObjectFactoryObj::from_statics(p))
}
unsafe extern "win64" fn jos_release(p: *mut c_void) -> u32 {
    jofac_release(JsonObjectFactoryObj::from_statics(p))
}
unsafe extern "win64" fn jos_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    jofac_get_iids(JsonObjectFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn jos_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    jofac_get_rcn(JsonObjectFactoryObj::from_statics(p), o)
}
unsafe extern "win64" fn jos_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    jofac_get_trust(JsonObjectFactoryObj::from_statics(p), o)
}
unsafe extern "win64" fn jos_parse(
    _p: *mut c_void,
    input: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if input == 0 {
        return WEB_E_INVALID_JSON_STRING;
    }
    let text = hstring_to_rust(input);
    let ast = match JsonParser::new(&text).parse_root() {
        Ok(ParsedJson::Object(entries)) => entries,
        Ok(_) => return WEB_E_INVALID_JSON_STRING,
        Err(hr) => return hr,
    };
    let mut map = BTreeMap::new();
    for (k, v) in ast {
        let jv = build_json_value(v) as usize;
        if let Some(old) = map.insert(k, jv) {
            com_call_release(old as *mut c_void);
        }
    }
    std::ptr::write_unaligned(out, create_json_object_with(map));
    S_OK
}
unsafe extern "win64" fn jos_try_parse(
    _p: *mut c_void,
    input: usize,
    result_out: *mut *mut c_void,
    succeeded_out: *mut u8,
) -> HRESULT {
    if result_out.is_null() || succeeded_out.is_null() {
        return E_POINTER;
    }
    write_null_out(result_out);
    std::ptr::write_unaligned(succeeded_out, 0);
    if input == 0 {
        return S_OK;
    }
    let text = hstring_to_rust(input);
    if let Ok(ParsedJson::Object(entries)) = JsonParser::new(&text).parse_root() {
        let mut map = BTreeMap::new();
        for (k, v) in entries {
            let jv = build_json_value(v) as usize;
            if let Some(old) = map.insert(k, jv) {
                com_call_release(old as *mut c_void);
            }
        }
        std::ptr::write_unaligned(result_out, create_json_object_with(map));
        std::ptr::write_unaligned(succeeded_out, 1);
    }
    S_OK
}

fn json_object_factory_vtbls() -> (*const usize, *const usize) {
    static VTBL_F: OnceLock<[usize; 7]> = OnceLock::new();
    static VTBL_S: OnceLock<[usize; 8]> = OnceLock::new();
    let f = register_vtable_once(&VTBL_F, || {
        [
            jofac_qi as *const () as usize,
            jofac_add_ref as *const () as usize,
            jofac_release as *const () as usize,
            jofac_get_iids as *const () as usize,
            jofac_get_rcn as *const () as usize,
            jofac_get_trust as *const () as usize,
            jofac_activate as *const () as usize,
        ]
    });
    let s = register_vtable_once(&VTBL_S, || {
        [
            jos_qi as *const () as usize,
            jos_add_ref as *const () as usize,
            jos_release as *const () as usize,
            jos_get_iids as *const () as usize,
            jos_get_rcn as *const () as usize,
            jos_get_trust as *const () as usize,
            jos_parse as *const () as usize,
            jos_try_parse as *const () as usize,
        ]
    });
    (f, s)
}

fn create_json_object_factory() -> *mut c_void {
    let (v0, v1) = json_object_factory_vtbls();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(JsonObjectFactoryObj {
        vtbl_factory: v0,
        vtbl_statics: v1,
        ref_count: AtomicU32::new(1),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Internal lookup + DLL Exports (matching windows.web.spec)
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    let factory = match class_name {
        CLASS_JSON_VALUE => create_json_value_factory(),
        CLASS_JSON_ARRAY => create_json_array_factory(),
        CLASS_JSON_OBJECT => create_json_object_factory(),
        _ => return None,
    };
    let hr = com_call_qi(factory, iid, out);
    com_call_release(factory);
    Some(hr)
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory_out: *mut *mut c_void,
) -> HRESULT {
    if factory_out.is_null() {
        return E_POINTER;
    }
    write_null_out(factory_out);
    if activatable_class_id == 0 {
        return E_INVALIDARG;
    }
    let class_name = hstring_to_rust(activatable_class_id);
    match try_get_activation_factory(&class_name, &IID_IActivationFactory, factory_out) {
        Some(hr) => hr,
        None => CLASS_E_CLASSNOTAVAILABLE,
    }
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllMain(
    _hinst: HMODULE,
    _reason: DWORD,
    _reserved: LPVOID,
) -> BOOL {
    1
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Tests (kept at bottom of file for build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::rust_to_hstring;

    unsafe fn vtbl_slot(obj: *mut c_void, idx: usize) -> usize {
        let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
        std::ptr::read_unaligned(vtbl.add(idx))
    }

    #[test]
    fn json_value_parse_nested_and_stringify() {
        unsafe {
            let cls = rust_to_hstring(CLASS_JSON_VALUE).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            WindowsDeleteString(cls);

            let statics = com_qi(factory, &IID_IJsonValueStatics).unwrap();
            com_call_release(factory);

            let parse: unsafe extern "win64" fn(
                *mut c_void,
                usize,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(statics, 6));
            let try_parse: unsafe extern "win64" fn(
                *mut c_void,
                usize,
                *mut *mut c_void,
                *mut u8,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(statics, 7));

            let input = rust_to_hstring(
                r#"{"name":"Port\u0020Factory","ok":true,"count":42,"arr":[1,"two",false,null],"emoji":"\uD83D\uDE80"}"#,
            )
            .unwrap();
            let mut val: *mut c_void = std::ptr::null_mut();
            assert_eq!(parse(statics, input, &mut val), S_OK);
            WindowsDeleteString(input);
            assert_eq!(ijson_value_type(val).unwrap(), JSON_VALUE_OBJECT);

            // Mismatched accessor -> E_ILLEGAL_METHOD_CALL
            let mut dummy_f = 0.0f64;
            assert_eq!(ijson_get_number(val, &mut dummy_f), E_ILLEGAL_METHOD_CALL);

            // Extract JsonObject and read named fields
            let mut jobj: *mut c_void = std::ptr::null_mut();
            assert_eq!(ijson_get_object(val, &mut jobj), S_OK);

            let get_named_str: unsafe extern "win64" fn(
                *mut c_void,
                usize,
                *mut usize,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(jobj, 10));
            let get_named_num: unsafe extern "win64" fn(*mut c_void, usize, *mut f64) -> HRESULT =
                std::mem::transmute(vtbl_slot(jobj, 11));
            let get_named_bool: unsafe extern "win64" fn(*mut c_void, usize, *mut u8) -> HRESULT =
                std::mem::transmute(vtbl_slot(jobj, 12));
            let get_named_arr: unsafe extern "win64" fn(
                *mut c_void,
                usize,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(jobj, 9));

            let k_name = rust_to_hstring("name").unwrap();
            let mut h_name = 0usize;
            assert_eq!(get_named_str(jobj, k_name, &mut h_name), S_OK);
            assert_eq!(hstring_to_rust(h_name), "Port Factory");
            WindowsDeleteString(h_name);
            WindowsDeleteString(k_name);

            let k_emoji = rust_to_hstring("emoji").unwrap();
            let mut h_emoji = 0usize;
            assert_eq!(get_named_str(jobj, k_emoji, &mut h_emoji), S_OK);
            assert_eq!(hstring_to_rust(h_emoji), "\u{1F680}");
            WindowsDeleteString(h_emoji);
            WindowsDeleteString(k_emoji);

            let k_count = rust_to_hstring("count").unwrap();
            let mut num = 0.0f64;
            assert_eq!(get_named_num(jobj, k_count, &mut num), S_OK);
            assert_eq!(num, 42.0);
            WindowsDeleteString(k_count);

            let k_ok = rust_to_hstring("ok").unwrap();
            let mut ok_b = 0u8;
            assert_eq!(get_named_bool(jobj, k_ok, &mut ok_b), S_OK);
            assert_eq!(ok_b, 1);
            WindowsDeleteString(k_ok);

            // Missing key -> WEB_E_JSON_VALUE_NOT_FOUND
            let k_missing = rust_to_hstring("missing").unwrap();
            assert_eq!(
                get_named_num(jobj, k_missing, &mut num),
                WEB_E_JSON_VALUE_NOT_FOUND
            );
            WindowsDeleteString(k_missing);

            // Array indexing & bounds
            let k_arr = rust_to_hstring("arr").unwrap();
            let mut jarr: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_named_arr(jobj, k_arr, &mut jarr), S_OK);
            WindowsDeleteString(k_arr);

            let get_str_at: unsafe extern "win64" fn(*mut c_void, u32, *mut usize) -> HRESULT =
                std::mem::transmute(vtbl_slot(jarr, 8));
            let get_num_at: unsafe extern "win64" fn(*mut c_void, u32, *mut f64) -> HRESULT =
                std::mem::transmute(vtbl_slot(jarr, 9));
            let get_bool_at: unsafe extern "win64" fn(*mut c_void, u32, *mut u8) -> HRESULT =
                std::mem::transmute(vtbl_slot(jarr, 10));

            let mut a0 = 0.0f64;
            assert_eq!(get_num_at(jarr, 0, &mut a0), S_OK);
            assert_eq!(a0, 1.0);
            let mut a1 = 0usize;
            assert_eq!(get_str_at(jarr, 1, &mut a1), S_OK);
            assert_eq!(hstring_to_rust(a1), "two");
            WindowsDeleteString(a1);
            let mut a2 = 1u8;
            assert_eq!(get_bool_at(jarr, 2, &mut a2), S_OK);
            assert_eq!(a2, 0);
            assert_eq!(get_num_at(jarr, 99, &mut a0), E_BOUNDS);
            assert_eq!(get_num_at(jarr, 0, std::ptr::null_mut()), E_INVALIDARG);

            // Round-trip stringify
            let roundtrip = ijson_stringify(val).unwrap();
            let rt_h = rust_to_hstring(&roundtrip).unwrap();
            let mut val2: *mut c_void = std::ptr::null_mut();
            let mut ok2 = 0u8;
            assert_eq!(try_parse(statics, rt_h, &mut val2, &mut ok2), S_OK);
            assert_eq!(ok2, 1);
            assert!(!val2.is_null());
            WindowsDeleteString(rt_h);
            com_call_release(val2);

            // Invalid JSON -> WEB_E_INVALID_JSON_STRING / TryParse returns ok=0
            let bad = rust_to_hstring("{bad json}").unwrap();
            let mut bad_val: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                parse(statics, bad, &mut bad_val),
                WEB_E_INVALID_JSON_STRING
            );
            let mut bad_ok = 1u8;
            assert_eq!(try_parse(statics, bad, &mut bad_val, &mut bad_ok), S_OK);
            assert_eq!(bad_ok, 0);
            assert!(bad_val.is_null());
            WindowsDeleteString(bad);

            com_call_release(jarr);
            com_call_release(jobj);
            com_call_release(val);
            com_call_release(statics);
        }
    }

    #[test]
    fn json_array_vector_and_object_map_mutation() {
        unsafe {
            // Activate JsonArray and append primitives
            let acls = rust_to_hstring(CLASS_JSON_ARRAY).unwrap();
            let mut afac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(acls, &mut afac), S_OK);
            WindowsDeleteString(acls);

            let activate: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(afac, 6));
            let mut arr: *mut c_void = std::ptr::null_mut();
            assert_eq!(activate(afac, &mut arr), S_OK);
            com_call_release(afac);

            let vec = com_qi(arr, &IID_IVector_IJsonValue).unwrap();
            let append: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(vec, 13));
            let get_size: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(vtbl_slot(vec, 7));

            let v1 = create_primitive_json_value(PrimitiveValue::Number(3.5));
            let v2 = create_primitive_json_value(PrimitiveValue::Bool(true));
            assert_eq!(append(vec, v1), S_OK);
            assert_eq!(append(vec, v2), S_OK);
            com_call_release(v1);
            com_call_release(v2);

            let mut sz = 0u32;
            assert_eq!(get_size(vec, &mut sz), S_OK);
            assert_eq!(sz, 2);

            let arr_jv = com_qi(arr, &IID_IJsonValue).unwrap();
            assert_eq!(ijson_stringify(arr_jv).unwrap(), "[3.5,true]");
            com_call_release(arr_jv);
            com_call_release(vec);

            // Activate JsonObject, set named value, iterate via IIterable
            let ocls = rust_to_hstring(CLASS_JSON_OBJECT).unwrap();
            let mut ofac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(ocls, &mut ofac), S_OK);
            WindowsDeleteString(ocls);

            let oact: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(ofac, 6));
            let mut obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(oact(ofac, &mut obj), S_OK);
            com_call_release(ofac);

            let set_named: unsafe extern "win64" fn(*mut c_void, usize, *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(obj, 7));
            let k = rust_to_hstring("items").unwrap();
            assert_eq!(set_named(obj, k, arr), S_OK);
            WindowsDeleteString(k);
            com_call_release(arr);

            let iter_iface = com_qi(obj, &IID_IIterable_KVP_HSTRING_IJsonValue).unwrap();
            let first: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(iter_iface, 6));
            let mut it: *mut c_void = std::ptr::null_mut();
            assert_eq!(first(iter_iface, &mut it), S_OK);
            let has_cur: unsafe extern "win64" fn(*mut c_void, *mut u8) -> HRESULT =
                std::mem::transmute(vtbl_slot(it, 7));
            let get_cur: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(it, 6));
            let mut hc = 0u8;
            assert_eq!(has_cur(it, &mut hc), S_OK);
            assert_eq!(hc, 1);
            let mut kvp: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_cur(it, &mut kvp), S_OK);
            let get_key: unsafe extern "win64" fn(*mut c_void, *mut usize) -> HRESULT =
                std::mem::transmute(vtbl_slot(kvp, 6));
            let mut hk = 0usize;
            assert_eq!(get_key(kvp, &mut hk), S_OK);
            assert_eq!(hstring_to_rust(hk), "items");
            WindowsDeleteString(hk);
            com_call_release(kvp);
            com_call_release(it);
            com_call_release(iter_iface);

            let obj_jv = com_qi(obj, &IID_IJsonValue).unwrap();
            assert_eq!(ijson_stringify(obj_jv).unwrap(), "{\"items\":[3.5,true]}");
            com_call_release(obj_jv);
            com_call_release(obj);
        }
    }

    #[test]
    fn dll_exports_behave_honestly() {
        unsafe {
            assert_eq!(DllMain(std::ptr::null_mut(), 1, std::ptr::null_mut()), 1);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
            let mut cls: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&IID_IUnknown, &IID_IUnknown, &mut cls),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(DllCanUnloadNow() == S_OK || DllCanUnloadNow() == S_FALSE);
        }
    }

    #[test]
    fn stringify_reentrant_clear_and_error_releases_snapshot_refs() {
        #[repr(C)]
        struct MockJsonVal {
            vtbl: *const usize,
            refs: AtomicU32,
            alive: *const AtomicU32,
            clear_vec: usize,
            clear_map: usize,
            fail_hr: HRESULT,
            text: &'static str,
        }

        unsafe extern "win64" fn mock_qi(
            this: *mut MockJsonVal,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if ppv.is_null() {
                return E_POINTER;
            }
            write_null_out(ppv);
            let Some(iid) = read_guid(riid) else {
                return E_INVALIDARG;
            };
            if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IJsonValue {
                (*this).refs.fetch_add(1, Ordering::Relaxed);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn mock_add_ref(this: *mut MockJsonVal) -> u32 {
            (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn mock_release(this: *mut MockJsonVal) -> u32 {
            let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                let alive = (*this).alive;
                drop(Box::from_raw(this));
                (*alive).fetch_sub(1, Ordering::AcqRel);
            }
            prev - 1
        }
        unsafe extern "win64" fn mock_get_iids(
            _this: *mut MockJsonVal,
            c: *mut u32,
            i: *mut *mut Guid,
        ) -> HRESULT {
            write_iids_out(&[IID_IJsonValue], c, i)
        }
        unsafe extern "win64" fn mock_get_rcn(_this: *mut MockJsonVal, out: *mut usize) -> HRESULT {
            write_hstring_out(CLASS_JSON_VALUE, out)
        }
        unsafe extern "win64" fn mock_get_trust(_this: *mut MockJsonVal, out: *mut i32) -> HRESULT {
            write_trust_level(out)
        }
        unsafe extern "win64" fn mock_get_type(_this: *mut MockJsonVal, out: *mut i32) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            std::ptr::write_unaligned(out, JSON_VALUE_STRING);
            S_OK
        }
        unsafe extern "win64" fn mock_stringify(this: *mut MockJsonVal, out: *mut usize) -> HRESULT {
            let clear_vec = (*this).clear_vec as *mut c_void;
            if !clear_vec.is_null() {
                let _ = com_call_slot_raw(clear_vec, 15, &[]); // IVector::Clear
            }
            let clear_map = (*this).clear_map as *mut c_void;
            if !clear_map.is_null() {
                let _ = com_call_slot_raw(clear_map, 12, &[]); // IMap::Clear
            }
            if (*this).fail_hr < 0 {
                return (*this).fail_hr;
            }
            write_hstring_out((*this).text, out)
        }
        unsafe extern "win64" fn mock_unimpl_ptr(_this: *mut MockJsonVal, _out: *mut c_void) -> HRESULT {
            E_ILLEGAL_METHOD_CALL
        }

        fn mock_vtbl() -> *const usize {
            static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
            register_vtable_once(&VTBL, || {
                [
                    mock_qi as *const () as usize,
                    mock_add_ref as *const () as usize,
                    mock_release as *const () as usize,
                    mock_get_iids as *const () as usize,
                    mock_get_rcn as *const () as usize,
                    mock_get_trust as *const () as usize,
                    mock_get_type as *const () as usize,
                    mock_stringify as *const () as usize,
                    mock_unimpl_ptr as *const () as usize,
                    mock_unimpl_ptr as *const () as usize,
                    mock_unimpl_ptr as *const () as usize,
                    mock_unimpl_ptr as *const () as usize,
                    mock_unimpl_ptr as *const () as usize,
                ]
            })
        }

        unsafe {
            let alive = AtomicU32::new(0);
            let make_mock = |clear_vec: usize, clear_map: usize, fail_hr: HRESULT, text: &'static str| {
                alive.fetch_add(1, Ordering::AcqRel);
                Box::into_raw(Box::new(MockJsonVal {
                    vtbl: mock_vtbl(),
                    refs: AtomicU32::new(1),
                    alive: &alive as *const AtomicU32,
                    clear_vec,
                    clear_map,
                    fail_hr,
                    text,
                })) as *mut c_void
            };

            // 1. JsonArray re-entrant Clear mid-Stringify: second item stays alive via ComPtrGuard
            let arr = create_json_array_with(Vec::new());
            let vec = com_qi(arr, &IID_IVector_IJsonValue).unwrap();
            let m1 = make_mock(vec as usize, 0, S_OK, "\"first\"");
            let m2 = make_mock(0, 0, S_OK, "\"second\"");
            assert_eq!(com_call_slot_raw(vec, 13, &[m1 as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(vec, 13, &[m2 as u64]).unwrap() as HRESULT, S_OK);
            com_call_release(m1);
            com_call_release(m2);
            assert_eq!(alive.load(Ordering::Acquire), 2);

            let arr_jv = com_qi(arr, &IID_IJsonValue).unwrap();
            assert_eq!(ijson_stringify(arr_jv).unwrap(), "[\"first\",\"second\"]");
            // Re-entrant Clear dropped array's refs, ComPtrGuard released snapshot refs -> 0 alive!
            assert_eq!(alive.load(Ordering::Acquire), 0);

            // 2. JsonArray Err path mid-Stringify still releases every snapshot ref
            let m_err = make_mock(0, 0, E_FAIL, "\"unused\"");
            let m_ok = make_mock(0, 0, S_OK, "\"tail\"");
            assert_eq!(com_call_slot_raw(vec, 13, &[m_err as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(vec, 13, &[m_ok as u64]).unwrap() as HRESULT, S_OK);
            com_call_release(m_err);
            com_call_release(m_ok);
            assert_eq!(ijson_stringify(arr_jv), Err(E_FAIL));
            com_call_release(arr_jv);
            com_call_release(vec);
            com_call_release(arr);
            assert_eq!(alive.load(Ordering::Acquire), 0);

            // 3. JsonObject re-entrant Clear + Err path
            let obj = create_json_object_with(BTreeMap::new());
            let map = com_qi(obj, &IID_IMap_HSTRING_IJsonValue).unwrap();
            let o1 = make_mock(0, map as usize, S_OK, "\"a_val\"");
            let o2 = make_mock(0, 0, S_OK, "\"b_val\"");
            let ka = rust_to_hstring("a").unwrap();
            let kb = rust_to_hstring("b").unwrap();
            assert_eq!(
                com_call_slot_raw(obj, 7, &[ka as u64, o1 as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(obj, 7, &[kb as u64, o2 as u64]).unwrap() as HRESULT,
                S_OK
            );
            com_call_release(o1);
            com_call_release(o2);
            assert_eq!(alive.load(Ordering::Acquire), 2);

            let obj_jv = com_qi(obj, &IID_IJsonValue).unwrap();
            assert_eq!(ijson_stringify(obj_jv).unwrap(), "{\"a\":\"a_val\",\"b\":\"b_val\"}");
            assert_eq!(alive.load(Ordering::Acquire), 0);

            let o_err = make_mock(0, 0, E_FAIL, "\"unused\"");
            let o_ok = make_mock(0, 0, S_OK, "\"tail\"");
            assert_eq!(
                com_call_slot_raw(obj, 7, &[ka as u64, o_err as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(obj, 7, &[kb as u64, o_ok as u64]).unwrap() as HRESULT,
                S_OK
            );
            com_call_release(o_err);
            com_call_release(o_ok);
            assert_eq!(ijson_stringify(obj_jv), Err(E_FAIL));

            WindowsDeleteString(ka);
            WindowsDeleteString(kb);
            com_call_release(obj_jv);
            com_call_release(map);
            com_call_release(obj);
            assert_eq!(alive.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn null_vtable_com_dispatch_and_large_utf8_json() {
        unsafe {
            // Null-vtable COM object must safely return E_POINTER instead of crashing.
            let mut null_vtbl_obj: *const usize = std::ptr::null();
            let bad_ptr = &mut null_vtbl_obj as *mut *const usize as *mut c_void;
            assert_eq!(com_qi(bad_ptr, &IID_IJsonValue), Err(E_POINTER));
            assert_eq!(ijson_value_type(bad_ptr), Err(E_POINTER));
            assert_eq!(ijson_stringify(bad_ptr), Err(E_POINTER));
            let mut out_num = 0.0f64;
            assert_eq!(ijson_get_number(bad_ptr, &mut out_num), E_POINTER);

            // Large mixed ASCII + multi-byte UTF-8 JSON string parses linearly in O(N).
            let chunk = "Port Factory 🚀 café — αβγ ";
            let expected: String = chunk.repeat(2000);
            let json_text = format!("\"{expected}\"");
            let parsed = JsonParser::new(&json_text).parse_root().unwrap();
            match parsed {
                ParsedJson::String(s) => assert_eq!(s, expected),
                _ => panic!("expected parsed JSON string"),
            }
        }
    }
}
