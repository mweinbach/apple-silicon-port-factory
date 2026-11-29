// Ported from Wine 11.23 dlls/sapi/ and include/sapi.idl (LGPL-2.1-or-later)

//! `sapi.dll`: Microsoft Speech API (SAPI 5.4) COM server.
//!
//! Exports `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`.
//! Serves all core SAPI COM classes:
//! - `CLSID_SpVoice` (`ISpVoice` : `ISpEventSource` : `ISpNotifySource`)
//! - `CLSID_SpObjectTokenCategory` (`ISpObjectTokenCategory` : `ISpDataKey`)
//! - `CLSID_SpObjectToken` (`ISpObjectToken` : `ISpDataKey`)
//! - `CLSID_SpObjectTokenEnum` (`IEnumSpObjectTokens`)
//! - `CLSID_SpDataKey` (`ISpDataKey`, `ISpRegDataKey`)
//! - `CLSID_SpStream` & `CLSID_SpFileStream` (`ISpStream` : `ISpStreamFormat` : `IStream`)
//! - `CLSID_SpMMAudioOut` & `CLSID_SpMMAudioIn` (`ISpMMSysAudio` : `ISpAudio` : `ISpStreamFormat` : `IStream`)
//! - `CLSID_SpResourceManager` (`ISpResourceManager`)

use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, ComPtr, Guid, IID_IClassFactory,
    IID_ISequentialStream, IID_IStream,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::strings::from_wide;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE,
    HRESULT, LPCWSTR, LPWSTR, S_FALSE, S_OK, TRUE,
};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// CLSIDs, IIDs, Error Codes & ABI Structures (sapi.idl / sperror.h)
// ============================================================================

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const SPERR_UNINITIALIZED: HRESULT = 0x8004_5001u32 as i32;
const SPERR_ALREADY_INITIALIZED: HRESULT = 0x8004_5002u32 as i32;
const SPERR_NOT_FOUND: HRESULT = 0x8004_503Au32 as i32;
const SPERR_NO_MORE_ITEMS: HRESULT = 0x8004_5039u32 as i32;

pub const CLSID_SpDataKey: Guid = guid("d9f6ee60-58c9-458b-88e1-2f908fd7f87c");
pub const CLSID_SpObjectTokenEnum: Guid = guid("3918d75f-0acb-41f2-b733-92aa15bcecf6");
pub const CLSID_SpObjectTokenCategory: Guid = guid("a910187f-0c7a-45ac-92cc-59edafb77b53");
pub const CLSID_SpObjectToken: Guid = guid("ef411752-3736-4cb4-9c8c-8ef4ccb58efe");
pub const CLSID_SpResourceManager: Guid = guid("96749373-3391-11d2-9ee3-00c04f797396");
pub const CLSID_SpStream: Guid = guid("715d9c59-4442-11d2-9605-00c04f8ee628");
pub const CLSID_SpFileStream: Guid = guid("947812b3-2ae1-4644-ba86-9e90ded7ec91");
pub const CLSID_SpVoice: Guid = guid("96749377-3391-11d2-9ee3-00c04f797396");
pub const CLSID_SpMMAudioOut: Guid = guid("a8c680eb-3d32-11d2-9ee7-00c04f797396");
pub const CLSID_SpMMAudioIn: Guid = guid("cf3d2e50-53f2-11d2-960c-00c04f8ee628");

pub const IID_ISpDataKey: Guid = guid("14056581-e16c-11d2-bb90-00c04f8ee6c0");
pub const IID_ISpRegDataKey: Guid = guid("92a66e2b-c830-4149-83df-6fc2ba1e7a5b");
pub const IID_ISpObjectTokenCategory: Guid = guid("2d3d3845-39af-4850-bbf9-40b49780011d");
pub const IID_ISpObjectToken: Guid = guid("14056589-e16c-11d2-bb90-00c04f8ee6c0");
pub const IID_IEnumSpObjectTokens: Guid = guid("06b64f9e-7fda-11d2-b4f2-00c04f797396");
pub const IID_ISpResourceManager: Guid = guid("93384e18-5014-43d5-adbb-a78e055926bd");
pub const IID_IServiceProvider: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
pub const IID_ISpNotifySource: Guid = guid("5eff4aef-8487-11d2-961c-00c04f8ee628");
pub const IID_ISpEventSource: Guid = guid("be7a9cce-5f9e-11d2-960f-00c04f8ee628");
pub const IID_ISpVoice: Guid = guid("6c44df74-72b9-4992-a1ec-ef996e0422d4");
pub const IID_ISpStreamFormat: Guid = guid("bed530be-2606-4f4d-a1c0-54c5cda5566f");
pub const IID_ISpAudio: Guid = guid("c05c768f-fae8-4ec2-8e07-338321c12452");
pub const IID_ISpMMSysAudio: Guid = guid("15806f6e-1d70-4b48-98e6-3b1a007509ab");
pub const IID_ISpStream: Guid = guid("12e3cca9-7518-44c5-a5e7-ba5a79cb929e");

pub const SPDFID_WAVEFORMATEX: Guid = guid("c31adbae-527f-4ff5-a230-f62bb61ff70c");

const SPEI_START_INPUT_STREAM: u16 = 1;
const SPEI_END_INPUT_STREAM: u16 = 2;
const SPRS_DONE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SpEvent {
    pub event_id: u16,
    pub param_type: u16,
    pub stream_num: u32,
    pub audio_stream_offset: u64,
    pub w_param: usize,
    pub l_param: isize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SpEventSourceInfo {
    pub event_interest: u64,
    pub queued_interest: u64,
    pub count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SpVoiceStatus {
    pub current_stream: u32,
    pub last_stream_queued: u32,
    pub last_result: HRESULT,
    pub running_state: u32,
    pub input_word_pos: u32,
    pub input_word_len: u32,
    pub input_sent_pos: u32,
    pub input_sent_len: u32,
    pub bookmark_id: i32,
    pub phoneme_id: u16,
    pub viseme_id: u32,
    pub reserved1: u32,
    pub reserved2: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SpAudioStatus {
    pub free_buff_space: i32,
    pub non_blocking_io: u32,
    pub state: u32,
    pub cur_seek_pos: u64,
    pub cur_device_pos: u64,
    pub audio_level: u32,
    pub reserved2: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SpAudioBufferInfo {
    pub ms_min_notification: u32,
    pub ms_buffer_size: u32,
    pub ms_event_bias: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct WaveFormatExRaw {
    format_tag: u16,
    channels: u16,
    samples_per_sec: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    cb_size: u16,
}

impl Default for WaveFormatExRaw {
    fn default() -> Self {
        Self {
            format_tag: 1, // PCM
            channels: 1,
            samples_per_sec: 22_050,
            avg_bytes_per_sec: 44_100,
            block_align: 2,
            bits_per_sample: 16,
            cb_size: 0,
        }
    }
}

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

unsafe fn co_alloc_wide_str(s: &str) -> *mut u16 {
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let mem = CoTaskMemAlloc(units.len() * 2) as *mut u16;
    if !mem.is_null() {
        for (i, &u) in units.iter().enumerate() {
            std::ptr::write_unaligned(mem.add(i), u);
        }
    }
    mem
}

// ============================================================================
// Hierarchical In-Memory SAPI DataKey Store (`ISpDataKey`)
// ============================================================================

#[derive(Clone)]
enum KeyVal {
    Str(String),
    Dword(u32),
    Binary(Vec<u8>),
}

#[derive(Default)]
struct DataKeyNode {
    values: BTreeMap<String, KeyVal>,
    subkeys: BTreeMap<String, Arc<Mutex<DataKeyNode>>>,
}

impl DataKeyNode {
    fn get_or_create_subkey(&mut self, name: &str) -> Arc<Mutex<DataKeyNode>> {
        self.subkeys
            .entry(name.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(DataKeyNode::default())))
            .clone()
    }
}

fn default_voice_token_id() -> &'static str {
    "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\Voices\\Tokens\\DefaultVoice"
}

fn default_audio_out_token_id() -> &'static str {
    "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\AudioOutput\\Tokens\\DefaultAudioOut"
}

fn build_default_voice_node() -> Arc<Mutex<DataKeyNode>> {
    let mut root = DataKeyNode::default();
    root.values.insert(String::new(), KeyVal::Str("Microsoft Builtin Voice".to_string()));
    root.values.insert("CLSID".to_string(), KeyVal::Str("{96749377-3391-11D2-9EE3-00C04F797396}".to_string()));
    let attrs = root.get_or_create_subkey("Attributes");
    {
        let mut a = attrs.lock().unwrap_or_else(|e| e.into_inner());
        a.values.insert("Name".to_string(), KeyVal::Str("Microsoft Builtin Voice".to_string()));
        a.values.insert("Language".to_string(), KeyVal::Str("409".to_string()));
        a.values.insert("Gender".to_string(), KeyVal::Str("Female".to_string()));
        a.values.insert("Vendor".to_string(), KeyVal::Str("Microsoft".to_string()));
    }
    Arc::new(Mutex::new(root))
}

fn build_default_audio_out_node() -> Arc<Mutex<DataKeyNode>> {
    let mut root = DataKeyNode::default();
    root.values.insert(String::new(), KeyVal::Str("Default Audio Output".to_string()));
    root.values.insert("CLSID".to_string(), KeyVal::Str("{A8C680EB-3D32-11D2-9EE7-00C04F797396}".to_string()));
    Arc::new(Mutex::new(root))
}

// ============================================================================
// `ISpDataKey` / `ISpRegDataKey` COM Object (16 slots)
// ============================================================================

struct DataKeyInner {
    node: Arc<Mutex<DataKeyNode>>,
}
type PDataKey = *mut ComObj<DataKeyInner>;

fn datakey_vtable() -> *const usize {
    static V: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            dk_qi as *const () as usize,
            com_add_ref::<DataKeyInner> as *const () as usize,
            dk_release as *const () as usize,
            dk_set_data as *const () as usize,
            dk_get_data as *const () as usize,
            dk_set_string as *const () as usize,
            dk_get_string as *const () as usize,
            dk_set_dword as *const () as usize,
            dk_get_dword as *const () as usize,
            dk_open_key as *const () as usize,
            dk_create_key as *const () as usize,
            dk_delete_key as *const () as usize,
            dk_delete_value as *const () as usize,
            dk_enum_keys as *const () as usize,
            dk_enum_values as *const () as usize,
            dk_reg_set_key as *const () as usize,
        ]
    })
}

fn alloc_data_key(node: Arc<Mutex<DataKeyNode>>) -> PDataKey {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(datakey_vtable(), DataKeyInner { node })
}

unsafe extern "win64" fn dk_qi(this: PDataKey, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISpDataKey, IID_ISpRegDataKey])
}
unsafe extern "win64" fn dk_release(this: PDataKey) -> u32 {
    if this.is_null() { return 0; }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe fn node_set_data(node: &Arc<Mutex<DataKeyNode>>, name: LPCWSTR, cb: u32, data: *const u8) -> HRESULT {
    if cb > 0 && data.is_null() { return E_POINTER; }
    let k = if name.is_null() { String::new() } else { from_wide(name) };
    let v = if cb == 0 { Vec::new() } else { std::slice::from_raw_parts(data, cb as usize).to_vec() };
    node.lock().unwrap_or_else(|e| e.into_inner()).values.insert(k, KeyVal::Binary(v));
    S_OK
}

unsafe fn node_get_data(node: &Arc<Mutex<DataKeyNode>>, name: LPCWSTR, pcb: *mut u32, data: *mut u8) -> HRESULT {
    if pcb.is_null() { return E_POINTER; }
    let k = if name.is_null() { String::new() } else { from_wide(name) };
    let n = node.lock().unwrap_or_else(|e| e.into_inner());
    let Some(KeyVal::Binary(b)) = n.values.get(&k) else {
        return SPERR_NOT_FOUND;
    };
    let cap = std::ptr::read_unaligned(pcb) as usize;
    std::ptr::write_unaligned(pcb, b.len() as u32);
    if !data.is_null() {
        if cap < b.len() { return E_INVALIDARG; }
        std::ptr::copy_nonoverlapping(b.as_ptr(), data, b.len());
    }
    S_OK
}

unsafe fn node_set_string(node: &Arc<Mutex<DataKeyNode>>, name: LPCWSTR, val: LPCWSTR) -> HRESULT {
    if val.is_null() { return E_POINTER; }
    let k = if name.is_null() { String::new() } else { from_wide(name) };
    let v = from_wide(val);
    node.lock().unwrap_or_else(|e| e.into_inner()).values.insert(k, KeyVal::Str(v));
    S_OK
}

unsafe fn node_get_string(node: &Arc<Mutex<DataKeyNode>>, name: LPCWSTR, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let k = if name.is_null() { String::new() } else { from_wide(name) };
    let s = {
        let n = node.lock().unwrap_or_else(|e| e.into_inner());
        match n.values.get(&k) {
            Some(KeyVal::Str(s)) => s.clone(),
            _ => return SPERR_NOT_FOUND,
        }
    };
    let mem = co_alloc_wide_str(&s);
    if mem.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(out, mem);
    S_OK
}

unsafe fn node_set_dword(node: &Arc<Mutex<DataKeyNode>>, name: LPCWSTR, val: u32) -> HRESULT {
    let k = if name.is_null() { String::new() } else { from_wide(name) };
    node.lock().unwrap_or_else(|e| e.into_inner()).values.insert(k, KeyVal::Dword(val));
    S_OK
}

unsafe fn node_get_dword(node: &Arc<Mutex<DataKeyNode>>, name: LPCWSTR, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let k = if name.is_null() { String::new() } else { from_wide(name) };
    let n = node.lock().unwrap_or_else(|e| e.into_inner());
    match n.values.get(&k) {
        Some(KeyVal::Dword(v)) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => SPERR_NOT_FOUND,
    }
}

unsafe fn node_open_key(node: &Arc<Mutex<DataKeyNode>>, name: LPCWSTR, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if name.is_null() { return E_INVALIDARG; }
    let k = from_wide(name);
    let sub = {
        let n = node.lock().unwrap_or_else(|e| e.into_inner());
        n.subkeys.get(&k).cloned()
    };
    let Some(sub) = sub else { return SPERR_NOT_FOUND; };
    std::ptr::write_unaligned(out, alloc_data_key(sub) as *mut c_void);
    S_OK
}

unsafe fn node_create_key(node: &Arc<Mutex<DataKeyNode>>, name: LPCWSTR, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if name.is_null() { return E_INVALIDARG; }
    let k = from_wide(name);
    let sub = node.lock().unwrap_or_else(|e| e.into_inner()).get_or_create_subkey(&k);
    std::ptr::write_unaligned(out, alloc_data_key(sub) as *mut c_void);
    S_OK
}

unsafe fn node_delete_key(node: &Arc<Mutex<DataKeyNode>>, name: LPCWSTR) -> HRESULT {
    if name.is_null() { return E_INVALIDARG; }
    let k = from_wide(name);
    if node.lock().unwrap_or_else(|e| e.into_inner()).subkeys.remove(&k).is_some() {
        S_OK
    } else {
        SPERR_NOT_FOUND
    }
}

unsafe fn node_delete_value(node: &Arc<Mutex<DataKeyNode>>, name: LPCWSTR) -> HRESULT {
    let k = if name.is_null() { String::new() } else { from_wide(name) };
    if node.lock().unwrap_or_else(|e| e.into_inner()).values.remove(&k).is_some() {
        S_OK
    } else {
        SPERR_NOT_FOUND
    }
}

unsafe fn node_enum_keys(node: &Arc<Mutex<DataKeyNode>>, idx: u32, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let key = {
        let n = node.lock().unwrap_or_else(|e| e.into_inner());
        n.subkeys.keys().nth(idx as usize).cloned()
    };
    let Some(k) = key else { return SPERR_NO_MORE_ITEMS; };
    let mem = co_alloc_wide_str(&k);
    if mem.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(out, mem);
    S_OK
}

unsafe fn node_enum_values(node: &Arc<Mutex<DataKeyNode>>, idx: u32, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let val = {
        let n = node.lock().unwrap_or_else(|e| e.into_inner());
        n.values.keys().nth(idx as usize).cloned()
    };
    let Some(v) = val else { return SPERR_NO_MORE_ITEMS; };
    let mem = co_alloc_wide_str(&v);
    if mem.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(out, mem);
    S_OK
}

unsafe extern "win64" fn dk_set_data(this: PDataKey, n: LPCWSTR, cb: u32, d: *const u8) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_set_data(&ComObj::inner(this).node, n, cb, d)
}
unsafe extern "win64" fn dk_get_data(this: PDataKey, n: LPCWSTR, pcb: *mut u32, d: *mut u8) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_get_data(&ComObj::inner(this).node, n, pcb, d)
}
unsafe extern "win64" fn dk_set_string(this: PDataKey, n: LPCWSTR, v: LPCWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_set_string(&ComObj::inner(this).node, n, v)
}
unsafe extern "win64" fn dk_get_string(this: PDataKey, n: LPCWSTR, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_get_string(&ComObj::inner(this).node, n, out)
}
unsafe extern "win64" fn dk_set_dword(this: PDataKey, n: LPCWSTR, v: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_set_dword(&ComObj::inner(this).node, n, v)
}
unsafe extern "win64" fn dk_get_dword(this: PDataKey, n: LPCWSTR, out: *mut u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_get_dword(&ComObj::inner(this).node, n, out)
}
unsafe extern "win64" fn dk_open_key(this: PDataKey, n: LPCWSTR, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_open_key(&ComObj::inner(this).node, n, out)
}
unsafe extern "win64" fn dk_create_key(this: PDataKey, n: LPCWSTR, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_create_key(&ComObj::inner(this).node, n, out)
}
unsafe extern "win64" fn dk_delete_key(this: PDataKey, n: LPCWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_delete_key(&ComObj::inner(this).node, n)
}
unsafe extern "win64" fn dk_delete_value(this: PDataKey, n: LPCWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_delete_value(&ComObj::inner(this).node, n)
}
unsafe extern "win64" fn dk_enum_keys(this: PDataKey, idx: u32, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_enum_keys(&ComObj::inner(this).node, idx, out)
}
unsafe extern "win64" fn dk_enum_values(this: PDataKey, idx: u32, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_enum_values(&ComObj::inner(this).node, idx, out)
}
unsafe extern "win64" fn dk_reg_set_key(this: PDataKey, _hkey: HANDLE, _ro: BOOL) -> HRESULT {
    if this.is_null() { E_POINTER } else { S_OK }
}

// ============================================================================
// `ISpObjectToken` (25 slots: IUnknown[3] + ISpDataKey[12] + ISpObjectToken[10])
// ============================================================================

struct TokenInner {
    state: Mutex<TokenState>,
}
struct TokenState {
    category_id: String,
    token_id: String,
    node: Arc<Mutex<DataKeyNode>>,
}
type PToken = *mut ComObj<TokenInner>;

fn token_vtable() -> *const usize {
    static V: OnceLock<[usize; 25]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            tok_qi as *const () as usize,
            com_add_ref::<TokenInner> as *const () as usize,
            tok_release as *const () as usize,
            tok_set_data as *const () as usize,
            tok_get_data as *const () as usize,
            tok_set_string as *const () as usize,
            tok_get_string as *const () as usize,
            tok_set_dword as *const () as usize,
            tok_get_dword as *const () as usize,
            tok_open_key as *const () as usize,
            tok_create_key as *const () as usize,
            tok_delete_key as *const () as usize,
            tok_delete_value as *const () as usize,
            tok_enum_keys as *const () as usize,
            tok_enum_values as *const () as usize,
            tok_set_id as *const () as usize,
            tok_get_id as *const () as usize,
            tok_get_category as *const () as usize,
            tok_create_instance as *const () as usize,
            tok_get_storage_file_name as *const () as usize,
            tok_remove_storage_file_name as *const () as usize,
            tok_remove as *const () as usize,
            tok_is_ui_supported as *const () as usize,
            tok_display_ui as *const () as usize,
            tok_matches_attributes as *const () as usize,
        ]
    })
}

fn alloc_token(cat_id: String, tok_id: String, node: Arc<Mutex<DataKeyNode>>) -> PToken {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        token_vtable(),
        TokenInner {
            state: Mutex::new(TokenState { category_id: cat_id, token_id: tok_id, node }),
        },
    )
}

unsafe extern "win64" fn tok_qi(this: PToken, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISpObjectToken, IID_ISpDataKey])
}
unsafe extern "win64" fn tok_release(this: PToken) -> u32 {
    if this.is_null() { return 0; }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe fn tok_node(this: PToken) -> Arc<Mutex<DataKeyNode>> {
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).node.clone()
}
unsafe extern "win64" fn tok_set_data(this: PToken, n: LPCWSTR, cb: u32, d: *const u8) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_set_data(&tok_node(this), n, cb, d)
}
unsafe extern "win64" fn tok_get_data(this: PToken, n: LPCWSTR, pcb: *mut u32, d: *mut u8) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_get_data(&tok_node(this), n, pcb, d)
}
unsafe extern "win64" fn tok_set_string(this: PToken, n: LPCWSTR, v: LPCWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_set_string(&tok_node(this), n, v)
}
unsafe extern "win64" fn tok_get_string(this: PToken, n: LPCWSTR, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_get_string(&tok_node(this), n, out)
}
unsafe extern "win64" fn tok_set_dword(this: PToken, n: LPCWSTR, v: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_set_dword(&tok_node(this), n, v)
}
unsafe extern "win64" fn tok_get_dword(this: PToken, n: LPCWSTR, out: *mut u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_get_dword(&tok_node(this), n, out)
}
unsafe extern "win64" fn tok_open_key(this: PToken, n: LPCWSTR, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_open_key(&tok_node(this), n, out)
}
unsafe extern "win64" fn tok_create_key(this: PToken, n: LPCWSTR, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_create_key(&tok_node(this), n, out)
}
unsafe extern "win64" fn tok_delete_key(this: PToken, n: LPCWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_delete_key(&tok_node(this), n)
}
unsafe extern "win64" fn tok_delete_value(this: PToken, n: LPCWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_delete_value(&tok_node(this), n)
}
unsafe extern "win64" fn tok_enum_keys(this: PToken, idx: u32, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_enum_keys(&tok_node(this), idx, out)
}
unsafe extern "win64" fn tok_enum_values(this: PToken, idx: u32, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_enum_values(&tok_node(this), idx, out)
}

unsafe extern "win64" fn tok_set_id(
    this: PToken,
    cat_id: LPCWSTR,
    tok_id: LPCWSTR,
    _create: BOOL,
) -> HRESULT {
    if this.is_null() || tok_id.is_null() { return E_POINTER; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.token_id.is_empty() {
        return SPERR_ALREADY_INITIALIZED;
    }
    st.token_id = from_wide(tok_id);
    if !cat_id.is_null() {
        st.category_id = from_wide(cat_id);
    }
    S_OK
}

unsafe extern "win64" fn tok_get_id(this: PToken, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let id = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).token_id.clone();
    if id.is_empty() { return SPERR_UNINITIALIZED; }
    let mem = co_alloc_wide_str(&id);
    if mem.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(out, mem);
    S_OK
}

unsafe extern "win64" fn tok_get_category(this: PToken, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let cat_id = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).category_id.clone();
    let cat = alloc_category(cat_id);
    std::ptr::write_unaligned(out, cat as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tok_create_instance(
    this: PToken,
    outer: *mut c_void,
    _ctx: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_POINTER; }
    let clsid_str = {
        let node = tok_node(this);
        let n = node.lock().unwrap_or_else(|e| e.into_inner());
        match n.values.get("CLSID") {
            Some(KeyVal::Str(s)) => s.clone(),
            _ => return SPERR_NOT_FOUND,
        }
    };
    let Some(clsid) = crate::misc::msdmo::parse_dmo_guid(&clsid_str) else {
        return E_FAIL;
    };
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    create_sapi_object(&clsid, outer, &iid, ppv)
}

unsafe extern "win64" fn tok_get_storage_file_name(
    _this: PToken,
    _clsid: *const Guid,
    _val: LPCWSTR,
    _spec: LPCWSTR,
    _folder: u32,
    out: *mut LPWSTR,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn tok_remove_storage_file_name(
    _this: PToken,
    _clsid: *const Guid,
    _key: LPCWSTR,
    _del: BOOL,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn tok_remove(_this: PToken, _clsid: *const Guid) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn tok_is_ui_supported(
    _this: PToken,
    _ui: LPCWSTR,
    _extra: *mut c_void,
    _cb: u32,
    _unk: *mut c_void,
    out: *mut BOOL,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, FALSE);
    S_OK
}
unsafe extern "win64" fn tok_display_ui(
    _this: PToken,
    _hwnd: HANDLE,
    _title: LPCWSTR,
    _ui: LPCWSTR,
    _extra: *mut c_void,
    _cb: u32,
    _unk: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

fn token_matches_query(node: &Arc<Mutex<DataKeyNode>>, query: &str) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    let attrs_node = {
        let n = node.lock().unwrap_or_else(|e| e.into_inner());
        n.subkeys.get("Attributes").cloned()
    };
    let Some(attrs) = attrs_node else {
        return false;
    };
    let a = attrs.lock().unwrap_or_else(|e| e.into_inner());
    for clause in query.split(';').map(str::trim).filter(|c| !c.is_empty()) {
        if let Some((k, v)) = clause.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            match a.values.get(k) {
                Some(KeyVal::Str(actual)) if actual.eq_ignore_ascii_case(v) => {}
                _ => return false,
            }
        } else if !a.values.contains_key(clause) {
            return false;
        }
    }
    true
}

unsafe extern "win64" fn tok_matches_attributes(
    this: PToken,
    attrs: LPCWSTR,
    out: *mut BOOL,
) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let q = if attrs.is_null() { String::new() } else { from_wide(attrs) };
    let matched = token_matches_query(&tok_node(this), &q);
    std::ptr::write_unaligned(out, if matched { TRUE } else { FALSE });
    S_OK
}

// ============================================================================
// `IEnumSpObjectTokens` (9 slots)
// ============================================================================

struct TokenEnumInner {
    tokens: Mutex<Vec<ComPtr>>,
    index: Mutex<usize>,
}
type PTokenEnum = *mut ComObj<TokenEnumInner>;

fn token_enum_vtable() -> *const usize {
    static V: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            te_qi as *const () as usize,
            com_add_ref::<TokenEnumInner> as *const () as usize,
            te_release as *const () as usize,
            te_next as *const () as usize,
            te_skip as *const () as usize,
            te_reset as *const () as usize,
            te_clone as *const () as usize,
            te_item as *const () as usize,
            te_get_count as *const () as usize,
        ]
    })
}

fn alloc_token_enum(tokens: Vec<ComPtr>) -> PTokenEnum {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        token_enum_vtable(),
        TokenEnumInner {
            tokens: Mutex::new(tokens),
            index: Mutex::new(0),
        },
    )
}

unsafe extern "win64" fn te_qi(this: PTokenEnum, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumSpObjectTokens])
}
unsafe extern "win64" fn te_release(this: PTokenEnum) -> u32 {
    if this.is_null() { return 0; }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        let boxed = Box::from_raw(this);
        drop(boxed);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn te_next(
    this: PTokenEnum,
    celt: u32,
    pelt: *mut *mut c_void,
    fetched: *mut u32,
) -> HRESULT {
    if this.is_null() || (celt > 0 && pelt.is_null()) { return E_POINTER; }
    if fetched.is_null() && celt > 1 { return E_INVALIDARG; }
    let inner = ComObj::inner(this);
    let raw_ptrs: Vec<*mut c_void> = {
        let toks = inner.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        while (out.len() as u32) < celt && *idx < toks.len() {
            out.push(toks[*idx].as_ptr());
            *idx += 1;
        }
        out
    };
    for (i, p) in raw_ptrs.iter().enumerate() {
        crate::com::com_call_add_ref(*p);
        std::ptr::write_unaligned(pelt.add(i), *p);
    }
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, raw_ptrs.len() as u32);
    }
    if (raw_ptrs.len() as u32) < celt { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn te_skip(this: PTokenEnum, celt: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let inner = ComObj::inner(this);
    let len = inner.tokens.lock().unwrap_or_else(|e| e.into_inner()).len();
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let target = idx.saturating_add(celt as usize);
    if target > len {
        *idx = len;
        S_FALSE
    } else {
        *idx = target;
        S_OK
    }
}

unsafe extern "win64" fn te_reset(this: PTokenEnum) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    *ComObj::inner(this).index.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn te_clone(this: PTokenEnum, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let inner = ComObj::inner(this);
    let raw_ptrs: Vec<*mut c_void> = inner
        .tokens
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|cp| cp.as_ptr())
        .collect();
    let mut retained = Vec::with_capacity(raw_ptrs.len());
    for p in raw_ptrs {
        if let Some(cp) = ComPtr::retain(p) {
            retained.push(cp);
        }
    }
    let pos = *inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = alloc_token_enum(retained);
    *ComObj::inner(cloned).index.lock().unwrap_or_else(|e| e.into_inner()) = pos;
    std::ptr::write_unaligned(out, cloned as *mut c_void);
    S_OK
}

unsafe extern "win64" fn te_item(this: PTokenEnum, idx: u32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let raw = {
        let toks = ComObj::inner(this).tokens.lock().unwrap_or_else(|e| e.into_inner());
        toks.get(idx as usize).map(|cp| cp.as_ptr())
    };
    let Some(p) = raw else { return E_INVALIDARG; };
    crate::com::com_call_add_ref(p);
    std::ptr::write_unaligned(out, p);
    S_OK
}

unsafe extern "win64" fn te_get_count(this: PTokenEnum, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let len = ComObj::inner(this).tokens.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
    std::ptr::write_unaligned(out, len);
    S_OK
}

// ============================================================================
// `ISpObjectTokenCategory` (21 slots: IUnknown[3] + ISpDataKey[12] + Category[6])
// ============================================================================

struct CategoryInner {
    state: Mutex<CategoryState>,
}
struct CategoryState {
    id: String,
    default_token_id: String,
    node: Arc<Mutex<DataKeyNode>>,
}
type PCategory = *mut ComObj<CategoryInner>;

fn category_vtable() -> *const usize {
    static V: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cat_qi as *const () as usize,
            com_add_ref::<CategoryInner> as *const () as usize,
            cat_release as *const () as usize,
            cat_set_data as *const () as usize,
            cat_get_data as *const () as usize,
            cat_set_string as *const () as usize,
            cat_get_string as *const () as usize,
            cat_set_dword as *const () as usize,
            cat_get_dword as *const () as usize,
            cat_open_key as *const () as usize,
            cat_create_key as *const () as usize,
            cat_delete_key as *const () as usize,
            cat_delete_value as *const () as usize,
            cat_enum_keys as *const () as usize,
            cat_enum_values as *const () as usize,
            cat_set_id as *const () as usize,
            cat_get_id as *const () as usize,
            cat_get_data_key as *const () as usize,
            cat_enum_tokens as *const () as usize,
            cat_set_default_token_id as *const () as usize,
            cat_get_default_token_id as *const () as usize,
        ]
    })
}

fn alloc_category(id: String) -> PCategory {
    let default_tok = if id.to_ascii_lowercase().contains("audiooutput") {
        default_audio_out_token_id().to_string()
    } else {
        default_voice_token_id().to_string()
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        category_vtable(),
        CategoryInner {
            state: Mutex::new(CategoryState {
                id,
                default_token_id: default_tok,
                node: Arc::new(Mutex::new(DataKeyNode::default())),
            }),
        },
    )
}

unsafe extern "win64" fn cat_qi(this: PCategory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISpObjectTokenCategory, IID_ISpDataKey])
}
unsafe extern "win64" fn cat_release(this: PCategory) -> u32 {
    if this.is_null() { return 0; }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe fn cat_node(this: PCategory) -> Arc<Mutex<DataKeyNode>> {
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).node.clone()
}
unsafe extern "win64" fn cat_set_data(this: PCategory, n: LPCWSTR, cb: u32, d: *const u8) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_set_data(&cat_node(this), n, cb, d)
}
unsafe extern "win64" fn cat_get_data(this: PCategory, n: LPCWSTR, pcb: *mut u32, d: *mut u8) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_get_data(&cat_node(this), n, pcb, d)
}
unsafe extern "win64" fn cat_set_string(this: PCategory, n: LPCWSTR, v: LPCWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_set_string(&cat_node(this), n, v)
}
unsafe extern "win64" fn cat_get_string(this: PCategory, n: LPCWSTR, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_get_string(&cat_node(this), n, out)
}
unsafe extern "win64" fn cat_set_dword(this: PCategory, n: LPCWSTR, v: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_set_dword(&cat_node(this), n, v)
}
unsafe extern "win64" fn cat_get_dword(this: PCategory, n: LPCWSTR, out: *mut u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_get_dword(&cat_node(this), n, out)
}
unsafe extern "win64" fn cat_open_key(this: PCategory, n: LPCWSTR, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_open_key(&cat_node(this), n, out)
}
unsafe extern "win64" fn cat_create_key(this: PCategory, n: LPCWSTR, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_create_key(&cat_node(this), n, out)
}
unsafe extern "win64" fn cat_delete_key(this: PCategory, n: LPCWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_delete_key(&cat_node(this), n)
}
unsafe extern "win64" fn cat_delete_value(this: PCategory, n: LPCWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_delete_value(&cat_node(this), n)
}
unsafe extern "win64" fn cat_enum_keys(this: PCategory, idx: u32, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_enum_keys(&cat_node(this), idx, out)
}
unsafe extern "win64" fn cat_enum_values(this: PCategory, idx: u32, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    node_enum_values(&cat_node(this), idx, out)
}

unsafe extern "win64" fn cat_set_id(this: PCategory, id: LPCWSTR, _create: BOOL) -> HRESULT {
    if this.is_null() || id.is_null() { return E_POINTER; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.id.is_empty() { return SPERR_ALREADY_INITIALIZED; }
    st.id = from_wide(id);
    if st.id.to_ascii_lowercase().contains("audiooutput") {
        st.default_token_id = default_audio_out_token_id().to_string();
    } else {
        st.default_token_id = default_voice_token_id().to_string();
    }
    S_OK
}

unsafe extern "win64" fn cat_get_id(this: PCategory, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let id = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).id.clone();
    if id.is_empty() { return SPERR_UNINITIALIZED; }
    let mem = co_alloc_wide_str(&id);
    if mem.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(out, mem);
    S_OK
}

unsafe extern "win64" fn cat_get_data_key(
    this: PCategory,
    _loc: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, alloc_data_key(cat_node(this)) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn cat_enum_tokens(
    this: PCategory,
    req_attrs: LPCWSTR,
    _opt_attrs: LPCWSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let cat_id = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).id.clone();
    let req = if req_attrs.is_null() { String::new() } else { from_wide(req_attrs) };
    let mut list = Vec::new();
    let (tok_id, node) = if cat_id.to_ascii_lowercase().contains("audiooutput") {
        (default_audio_out_token_id().to_string(), build_default_audio_out_node())
    } else {
        (default_voice_token_id().to_string(), build_default_voice_node())
    };
    if token_matches_query(&node, &req) {
        let tok = alloc_token(cat_id, tok_id, node);
        if let Some(cp) = ComPtr::from_raw(tok as *mut c_void) {
            list.push(cp);
        }
    }
    std::ptr::write_unaligned(out, alloc_token_enum(list) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn cat_set_default_token_id(this: PCategory, tok_id: LPCWSTR) -> HRESULT {
    if this.is_null() || tok_id.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).default_token_id =
        from_wide(tok_id);
    S_OK
}

unsafe extern "win64" fn cat_get_default_token_id(this: PCategory, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let id = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).default_token_id.clone();
    let mem = co_alloc_wide_str(&id);
    if mem.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(out, mem);
    S_OK
}

// ============================================================================
// `ISpStream` (19 slots) & `ISpMMSysAudio` / `ISpAudio` (31 slots)
// ============================================================================

struct SpStreamInner {
    state: Mutex<SpStreamState>,
}
struct SpStreamState {
    data: Vec<u8>,
    pos: usize,
    format_id: Guid,
    wfx: WaveFormatExRaw,
    base_stream: Option<ComPtr>,
    file_path: Option<std::path::PathBuf>,
    write_back: bool,
    // Audio-only fields (for ISpAudio / ISpMMSysAudio)
    is_audio: bool,
    audio_state: u32,
    device_id: u32,
    line_id: u32,
    volume_level: u32,
    notify_size: u32,
    buffer_info: SpAudioBufferInfo,
    event_handle: HANDLE,
}

impl Drop for SpStreamState {
    fn drop(&mut self) {
        if self.write_back {
            if let Some(ref p) = self.file_path {
                let _ = std::fs::write(p, &self.data);
            }
        }
        if !self.event_handle.is_null() {
            unsafe { crate::kernel32::threads::CloseHandle(self.event_handle) };
            self.event_handle = std::ptr::null_mut();
        }
    }
}

type PSpStream = *mut ComObj<SpStreamInner>;

fn sp_stream_vtable() -> *const usize {
    static V: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            st_qi as *const () as usize,
            com_add_ref::<SpStreamInner> as *const () as usize,
            st_release as *const () as usize,
            st_read as *const () as usize,
            st_write as *const () as usize,
            st_seek as *const () as usize,
            st_set_size as *const () as usize,
            st_copy_to as *const () as usize,
            st_commit as *const () as usize,
            st_revert as *const () as usize,
            st_lock_region as *const () as usize,
            st_unlock_region as *const () as usize,
            st_stat as *const () as usize,
            st_clone as *const () as usize,
            st_get_format as *const () as usize,
            st_set_base_stream as *const () as usize,
            st_get_base_stream as *const () as usize,
            st_bind_to_file as *const () as usize,
            st_close as *const () as usize,
        ]
    })
}

fn sp_audio_vtable() -> *const usize {
    static V: OnceLock<[usize; 31]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            st_qi as *const () as usize,
            com_add_ref::<SpStreamInner> as *const () as usize,
            st_release as *const () as usize,
            st_read as *const () as usize,
            st_write as *const () as usize,
            st_seek as *const () as usize,
            st_set_size as *const () as usize,
            st_copy_to as *const () as usize,
            st_commit as *const () as usize,
            st_revert as *const () as usize,
            st_lock_region as *const () as usize,
            st_unlock_region as *const () as usize,
            st_stat as *const () as usize,
            st_clone as *const () as usize,
            st_get_format as *const () as usize,
            aud_set_state as *const () as usize,
            aud_set_format as *const () as usize,
            aud_get_status as *const () as usize,
            aud_set_buffer_info as *const () as usize,
            aud_get_buffer_info as *const () as usize,
            aud_get_default_format as *const () as usize,
            aud_event_handle as *const () as usize,
            aud_get_volume_level as *const () as usize,
            aud_set_volume_level as *const () as usize,
            aud_get_buffer_notify_size as *const () as usize,
            aud_set_buffer_notify_size as *const () as usize,
            mm_get_device_id as *const () as usize,
            mm_set_device_id as *const () as usize,
            mm_get_mm_handle as *const () as usize,
            mm_get_line_id as *const () as usize,
            mm_set_line_id as *const () as usize,
        ]
    })
}

unsafe fn alloc_sp_stream(is_audio: bool) -> PSpStream {
    let evt = if is_audio {
        crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, TRUE, std::ptr::null())
    } else {
        std::ptr::null_mut()
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        if is_audio { sp_audio_vtable() } else { sp_stream_vtable() },
        SpStreamInner {
            state: Mutex::new(SpStreamState {
                data: Vec::new(),
                pos: 0,
                format_id: SPDFID_WAVEFORMATEX,
                wfx: WaveFormatExRaw::default(),
                base_stream: None,
                file_path: None,
                write_back: false,
                is_audio,
                audio_state: 0,
                device_id: 0xFFFF_FFFF, // WAVE_MAPPER
                line_id: 0,
                volume_level: 10_000,
                notify_size: 4096,
                buffer_info: SpAudioBufferInfo {
                    ms_min_notification: 50,
                    ms_buffer_size: 500,
                    ms_event_bias: 0,
                },
                event_handle: evt,
            }),
        },
    )
}

unsafe extern "win64" fn st_qi(this: PSpStream, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    let is_audio = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).is_audio;
    if is_audio {
        qi_helper(
            this,
            riid,
            ppv,
            &[IID_ISpMMSysAudio, IID_ISpAudio, IID_ISpStreamFormat, IID_IStream, IID_ISequentialStream],
        )
    } else {
        qi_helper(
            this,
            riid,
            ppv,
            &[IID_ISpStream, IID_ISpStreamFormat, IID_IStream, IID_ISequentialStream],
        )
    }
}

unsafe extern "win64" fn st_release(this: PSpStream) -> u32 {
    if this.is_null() { return 0; }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        let base_to_drop = {
            ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).base_stream.take()
        };
        drop(base_to_drop);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn st_read(
    this: PSpStream,
    pv: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if this.is_null() || (cb > 0 && pv.is_null()) { return E_POINTER; }
    let base_raw = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.base_stream.as_ref().map(|b| b.as_ptr())
    };
    if let Some(base) = base_raw {
        return com_call_slot_raw(base, 3, &[pv as u64, cb as u64, pcb_read as u64])
            .unwrap_or(E_FAIL as u64) as HRESULT;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let avail = st.data.len().saturating_sub(st.pos);
    let n = (cb as usize).min(avail);
    if n > 0 {
        std::ptr::copy_nonoverlapping(st.data[st.pos..].as_ptr(), pv, n);
        st.pos += n;
    }
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, n as u32);
    }
    if n < cb as usize { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn st_write(
    this: PSpStream,
    pv: *const u8,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if this.is_null() || (cb > 0 && pv.is_null()) { return E_POINTER; }
    let base_raw = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.base_stream.as_ref().map(|b| b.as_ptr())
    };
    if let Some(base) = base_raw {
        return com_call_slot_raw(base, 4, &[pv as u64, cb as u64, pcb_written as u64])
            .unwrap_or(E_FAIL as u64) as HRESULT;
    }
    let bytes = if cb == 0 { &[][..] } else { std::slice::from_raw_parts(pv, cb as usize) };
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let pos = st.pos;
    let end = pos.saturating_add(bytes.len());
    if end > st.data.len() {
        st.data.resize(end, 0);
    }
    st.data[pos..end].copy_from_slice(bytes);
    st.pos = end;
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, cb);
    }
    S_OK
}

unsafe extern "win64" fn st_seek(
    this: PSpStream,
    move_by: i64,
    origin: u32,
    new_pos: *mut u64,
) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let base: i64 = match origin {
        0 => 0,
        1 => st.pos as i64,
        2 => st.data.len() as i64,
        _ => return E_INVALIDARG,
    };
    let target = base.saturating_add(move_by);
    if target < 0 { return E_INVALIDARG; }
    st.pos = target as usize;
    if !new_pos.is_null() {
        std::ptr::write_unaligned(new_pos, st.pos as u64);
    }
    S_OK
}

unsafe extern "win64" fn st_set_size(this: PSpStream, sz: u64) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).data.resize(sz as usize, 0);
    S_OK
}
unsafe extern "win64" fn st_copy_to(
    _this: PSpStream,
    _dst: *mut c_void,
    _cb: u64,
    _read: *mut u64,
    _written: *mut u64,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn st_commit(this: PSpStream, _flags: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let flush = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.write_back { st.file_path.clone().map(|p| (p, st.data.clone())) } else { None }
    };
    if let Some((path, data)) = flush {
        let _ = std::fs::write(path, data);
    }
    S_OK
}
unsafe extern "win64" fn st_revert(_this: PSpStream) -> HRESULT { E_NOTIMPL }
unsafe extern "win64" fn st_lock_region(_this: PSpStream, _o: u64, _c: u64, _l: u32) -> HRESULT { E_NOTIMPL }
unsafe extern "win64" fn st_unlock_region(_this: PSpStream, _o: u64, _c: u64, _l: u32) -> HRESULT { E_NOTIMPL }
unsafe extern "win64" fn st_stat(this: PSpStream, stat: *mut u8, _flags: u32) -> HRESULT {
    if this.is_null() || stat.is_null() { return E_POINTER; }
    let len = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).data.len() as u64;
    std::ptr::write_bytes(stat, 0, 80);
    std::ptr::write_unaligned(stat.add(8) as *mut u32, 2); // STGTY_STREAM
    std::ptr::write_unaligned(stat.add(16) as *mut u64, len);
    S_OK
}
unsafe extern "win64" fn st_clone(_this: PSpStream, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn st_get_format(
    this: PSpStream,
    out_guid: *mut Guid,
    out_wfx: *mut *mut u8,
) -> HRESULT {
    if this.is_null() || out_guid.is_null() || out_wfx.is_null() { return E_POINTER; }
    write_null_out(out_wfx);
    let (fid, wfx) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.format_id, st.wfx)
    };
    std::ptr::write_unaligned(out_guid, fid);
    let mem = CoTaskMemAlloc(std::mem::size_of::<WaveFormatExRaw>()) as *mut u8;
    if mem.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(mem as *mut WaveFormatExRaw, wfx);
    std::ptr::write_unaligned(out_wfx, mem);
    S_OK
}

unsafe extern "win64" fn st_set_base_stream(
    this: PSpStream,
    stream: *mut c_void,
    fmt: *const Guid,
    wfx: *const WaveFormatExRaw,
) -> HRESULT {
    if this.is_null() || stream.is_null() || fmt.is_null() { return E_POINTER; }
    let retained = ComPtr::retain(stream);
    let g = std::ptr::read_unaligned(fmt);
    let wf = if wfx.is_null() { WaveFormatExRaw::default() } else { std::ptr::read_unaligned(wfx) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.format_id = g;
        st.wfx = wf;
        std::mem::replace(&mut st.base_stream, retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn st_get_base_stream(this: PSpStream, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let raw = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .base_stream
        .as_ref()
        .map(|b| b.as_ptr());
    if let Some(p) = raw {
        crate::com::com_call_add_ref(p);
        std::ptr::write_unaligned(out, p);
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn st_bind_to_file(
    this: PSpStream,
    filename: LPCWSTR,
    mode: u32,
    fmt: *const Guid,
    wfx: *const WaveFormatExRaw,
    _interest: u64,
) -> HRESULT {
    if this.is_null() || filename.is_null() { return E_POINTER; }
    let win_path = from_wide(filename);
    let host_path = crate::path::to_host(&win_path).unwrap_or_else(|| std::path::PathBuf::from(&win_path));
    let data = if mode == 0 {
        match std::fs::read(&host_path) {
            Ok(d) => d,
            Err(_) => return E_FAIL,
        }
    } else {
        std::fs::read(&host_path).unwrap_or_default()
    };
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.data = data;
    st.pos = 0;
    st.file_path = Some(host_path);
    st.write_back = mode != 0;
    if !fmt.is_null() {
        st.format_id = std::ptr::read_unaligned(fmt);
    }
    if !wfx.is_null() {
        st.wfx = std::ptr::read_unaligned(wfx);
    }
    S_OK
}

unsafe extern "win64" fn st_close(this: PSpStream) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let (old_base, flush) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let f = if st.write_back { st.file_path.take().map(|p| (p, st.data.clone())) } else { None };
        st.write_back = false;
        (st.base_stream.take(), f)
    };
    if let Some((path, data)) = flush {
        let _ = std::fs::write(path, data);
    }
    drop(old_base);
    S_OK
}

// --- ISpAudio / ISpMMSysAudio methods ---

unsafe extern "win64" fn aud_set_state(this: PSpStream, state: u32, _res: u64) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).audio_state = state;
    S_OK
}
unsafe extern "win64" fn aud_set_format(
    this: PSpStream,
    fmt: *const Guid,
    wfx: *const WaveFormatExRaw,
) -> HRESULT {
    if this.is_null() || fmt.is_null() { return E_POINTER; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.format_id = std::ptr::read_unaligned(fmt);
    if !wfx.is_null() {
        st.wfx = std::ptr::read_unaligned(wfx);
    }
    S_OK
}
unsafe extern "win64" fn aud_get_status(this: PSpStream, out: *mut SpAudioStatus) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        out,
        SpAudioStatus {
            free_buff_space: 65536,
            non_blocking_io: 65536,
            state: st.audio_state,
            cur_seek_pos: st.pos as u64,
            cur_device_pos: st.pos as u64,
            audio_level: 0,
            reserved2: 0,
        },
    );
    S_OK
}
unsafe extern "win64" fn aud_set_buffer_info(this: PSpStream, info: *const SpAudioBufferInfo) -> HRESULT {
    if this.is_null() || info.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).buffer_info =
        std::ptr::read_unaligned(info);
    S_OK
}
unsafe extern "win64" fn aud_get_buffer_info(this: PSpStream, out: *mut SpAudioBufferInfo) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let info = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).buffer_info;
    std::ptr::write_unaligned(out, info);
    S_OK
}
unsafe extern "win64" fn aud_get_default_format(
    this: PSpStream,
    out_guid: *mut Guid,
    out_wfx: *mut *mut u8,
) -> HRESULT {
    st_get_format(this, out_guid, out_wfx)
}
unsafe extern "win64" fn aud_event_handle(this: PSpStream) -> HANDLE {
    if this.is_null() { return std::ptr::null_mut(); }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).event_handle
}
unsafe extern "win64" fn aud_get_volume_level(this: PSpStream, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).volume_level;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn aud_set_volume_level(this: PSpStream, level: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).volume_level = level.min(10_000);
    S_OK
}
unsafe extern "win64" fn aud_get_buffer_notify_size(this: PSpStream, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).notify_size;
    std::ptr::write_unaligned(out, s);
    S_OK
}
unsafe extern "win64" fn aud_set_buffer_notify_size(this: PSpStream, size: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).notify_size = size;
    S_OK
}
unsafe extern "win64" fn mm_get_device_id(this: PSpStream, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let d = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).device_id;
    std::ptr::write_unaligned(out, d);
    S_OK
}
unsafe extern "win64" fn mm_set_device_id(this: PSpStream, id: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).device_id = id;
    S_OK
}
unsafe extern "win64" fn mm_get_mm_handle(this: PSpStream, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    S_OK
}
unsafe extern "win64" fn mm_get_line_id(this: PSpStream, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let l = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).line_id;
    std::ptr::write_unaligned(out, l);
    S_OK
}
unsafe extern "win64" fn mm_set_line_id(this: PSpStream, id: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).line_id = id;
    S_OK
}

// ============================================================================
// `ISpVoice` (38 slots: IUnknown[3] + NotifySource[7] + EventSource[3] + Voice[25])
// ============================================================================

struct SpVoiceInner {
    state: Mutex<SpVoiceState>,
}
struct SpVoiceState {
    rate: i32,
    volume: u16,
    priority: u32,
    alert_boundary: u32,
    sync_timeout: u32,
    paused: bool,
    stream_counter: u32,
    event_interest: u64,
    queued_interest: u64,
    events: Vec<SpEvent>,
    voice_token: Option<ComPtr>,
    output_stream: Option<ComPtr>,
    output_token: Option<ComPtr>,
    notify_event: HANDLE,
    complete_event: HANDLE,
}

impl Drop for SpVoiceState {
    fn drop(&mut self) {
        if !self.notify_event.is_null() {
            unsafe { crate::kernel32::threads::CloseHandle(self.notify_event) };
        }
        if !self.complete_event.is_null() {
            unsafe { crate::kernel32::threads::CloseHandle(self.complete_event) };
        }
    }
}

type PSpVoice = *mut ComObj<SpVoiceInner>;

fn voice_vtable() -> *const usize {
    static V: OnceLock<[usize; 38]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            v_qi as *const () as usize,
            com_add_ref::<SpVoiceInner> as *const () as usize,
            v_release as *const () as usize,
            // ISpNotifySource (slots 3..10)
            v_set_notify_sink as *const () as usize,
            v_set_notify_window as *const () as usize,
            v_set_notify_cb_fn as *const () as usize,
            v_set_notify_cb_iface as *const () as usize,
            v_set_notify_win32_event as *const () as usize,
            v_wait_for_notify_event as *const () as usize,
            v_get_notify_event_handle as *const () as usize,
            // ISpEventSource (slots 10..13)
            v_set_interest as *const () as usize,
            v_get_events as *const () as usize,
            v_get_info as *const () as usize,
            // ISpVoice (slots 13..38)
            v_set_output as *const () as usize,
            v_get_output_object_token as *const () as usize,
            v_get_output_stream as *const () as usize,
            v_pause as *const () as usize,
            v_resume as *const () as usize,
            v_set_voice as *const () as usize,
            v_get_voice as *const () as usize,
            v_speak as *const () as usize,
            v_speak_stream as *const () as usize,
            v_get_status as *const () as usize,
            v_skip as *const () as usize,
            v_set_priority as *const () as usize,
            v_get_priority as *const () as usize,
            v_set_alert_boundary as *const () as usize,
            v_get_alert_boundary as *const () as usize,
            v_set_rate as *const () as usize,
            v_get_rate as *const () as usize,
            v_set_volume as *const () as usize,
            v_get_volume as *const () as usize,
            v_wait_until_done as *const () as usize,
            v_set_sync_speak_timeout as *const () as usize,
            v_get_sync_speak_timeout as *const () as usize,
            v_speak_complete_event as *const () as usize,
            v_is_ui_supported as *const () as usize,
            v_display_ui as *const () as usize,
        ]
    })
}

unsafe fn alloc_voice() -> PSpVoice {
    let ne = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
    let ce = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, TRUE, std::ptr::null());
    let default_tok = alloc_token(
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\Voices".to_string(),
        default_voice_token_id().to_string(),
        build_default_voice_node(),
    );
    let default_out_tok = alloc_token(
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\AudioOutput".to_string(),
        default_audio_out_token_id().to_string(),
        build_default_audio_out_node(),
    );
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        voice_vtable(),
        SpVoiceInner {
            state: Mutex::new(SpVoiceState {
                rate: 0,
                volume: 100,
                priority: 0,
                alert_boundary: 5, // SPEI_WORD_BOUNDARY
                sync_timeout: 10_000,
                paused: false,
                stream_counter: 0,
                event_interest: 0,
                queued_interest: 0,
                events: Vec::new(),
                voice_token: ComPtr::from_raw(default_tok as *mut c_void),
                output_stream: None,
                output_token: ComPtr::from_raw(default_out_tok as *mut c_void),
                notify_event: ne,
                complete_event: ce,
            }),
        },
    )
}

unsafe extern "win64" fn v_qi(this: PSpVoice, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISpVoice, IID_ISpEventSource, IID_ISpNotifySource])
}

unsafe extern "win64" fn v_release(this: PSpVoice) -> u32 {
    if this.is_null() { return 0; }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        let (t1, t2, t3) = {
            let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
            (st.voice_token.take(), st.output_stream.take(), st.output_token.take())
        };
        drop((t1, t2, t3));
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn v_set_notify_sink(_this: PSpVoice, _sink: *mut c_void) -> HRESULT { S_OK }
unsafe extern "win64" fn v_set_notify_window(_this: PSpVoice, _h: HANDLE, _m: u32, _w: usize, _l: isize) -> HRESULT { S_OK }
unsafe extern "win64" fn v_set_notify_cb_fn(_this: PSpVoice, _cb: usize, _w: usize, _l: isize) -> HRESULT { S_OK }
unsafe extern "win64" fn v_set_notify_cb_iface(_this: PSpVoice, _cb: *mut c_void, _w: usize, _l: isize) -> HRESULT { S_OK }
unsafe extern "win64" fn v_set_notify_win32_event(_this: PSpVoice) -> HRESULT { S_OK }
unsafe extern "win64" fn v_wait_for_notify_event(this: PSpVoice, ms: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let h = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).notify_event;
    if h.is_null() { return S_OK; }
    let r = crate::kernel32::threads::WaitForSingleObject(h, ms);
    if r == 0 { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn v_get_notify_event_handle(this: PSpVoice) -> HANDLE {
    if this.is_null() { return std::ptr::null_mut(); }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).notify_event
}
unsafe extern "win64" fn v_set_interest(this: PSpVoice, ev: u64, queued: u64) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.event_interest = ev;
    st.queued_interest = queued;
    S_OK
}
unsafe extern "win64" fn v_get_events(
    this: PSpVoice,
    count: u32,
    array: *mut SpEvent,
    fetched: *mut u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && array.is_null()) { return E_POINTER; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let n = (count as usize).min(st.events.len());
    for (i, ev) in st.events.drain(..n).enumerate() {
        std::ptr::write_unaligned(array.add(i), ev);
    }
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, n as u32);
    }
    if n < count as usize { S_FALSE } else { S_OK }
}
unsafe extern "win64" fn v_get_info(this: PSpVoice, out: *mut SpEventSourceInfo) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        out,
        SpEventSourceInfo {
            event_interest: st.event_interest,
            queued_interest: st.queued_interest,
            count: st.events.len() as u32,
        },
    );
    S_OK
}

unsafe extern "win64" fn v_set_output(this: PSpVoice, unk: *mut c_void, _changes: BOOL) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let mut new_stream: Option<ComPtr> = None;
    let mut new_tok: Option<ComPtr> = None;
    if !unk.is_null() {
        let mut s_ptr: *mut c_void = std::ptr::null_mut();
        if com_call_qi(unk, &IID_ISpStreamFormat, &mut s_ptr) == S_OK && !s_ptr.is_null() {
            new_stream = ComPtr::from_raw(s_ptr);
        } else {
            let mut t_ptr: *mut c_void = std::ptr::null_mut();
            if com_call_qi(unk, &IID_ISpObjectToken, &mut t_ptr) == S_OK && !t_ptr.is_null() {
                new_tok = ComPtr::from_raw(t_ptr);
            } else {
                return E_INVALIDARG;
            }
        }
    }
    let (old_s, old_t) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (
            std::mem::replace(&mut st.output_stream, new_stream),
            std::mem::replace(&mut st.output_token, new_tok),
        )
    };
    drop((old_s, old_t));
    S_OK
}

unsafe extern "win64" fn v_get_output_object_token(this: PSpVoice, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let raw = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_token
        .as_ref()
        .map(|p| p.as_ptr());
    if let Some(p) = raw {
        crate::com::com_call_add_ref(p);
        std::ptr::write_unaligned(out, p);
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn v_get_output_stream(this: PSpVoice, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let raw = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_stream
        .as_ref()
        .map(|p| p.as_ptr());
    if let Some(p) = raw {
        crate::com::com_call_add_ref(p);
        std::ptr::write_unaligned(out, p);
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn v_pause(this: PSpVoice) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).paused = true;
    S_OK
}
unsafe extern "win64" fn v_resume(this: PSpVoice) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).paused = false;
    S_OK
}
unsafe extern "win64" fn v_set_voice(this: PSpVoice, token: *mut c_void) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let retained = if token.is_null() { None } else { ComPtr::retain(token) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.voice_token, retained)
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn v_get_voice(this: PSpVoice, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if this.is_null() { return E_POINTER; }
    let raw = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .voice_token
        .as_ref()
        .map(|p| p.as_ptr());
    if let Some(p) = raw {
        crate::com::com_call_add_ref(p);
        std::ptr::write_unaligned(out, p);
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn v_speak(
    this: PSpVoice,
    pwcs: LPCWSTR,
    _flags: u32,
    stream_num_out: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let text_len = if pwcs.is_null() { 0 } else { from_wide(pwcs).len() };
    let (stream_num, out_stream_raw, notify_ev, comp_ev) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.stream_counter = st.stream_counter.saturating_add(1);
        let sn = st.stream_counter;
        if (st.queued_interest & (1u64 << SPEI_START_INPUT_STREAM)) != 0 {
            st.events.push(SpEvent {
                event_id: SPEI_START_INPUT_STREAM,
                stream_num: sn,
                ..SpEvent::default()
            });
        }
        if (st.queued_interest & (1u64 << SPEI_END_INPUT_STREAM)) != 0 {
            st.events.push(SpEvent {
                event_id: SPEI_END_INPUT_STREAM,
                stream_num: sn,
                ..SpEvent::default()
            });
        }
        let os = st.output_stream.as_ref().map(|p| p.as_ptr());
        if let Some(p) = os {
            crate::com::com_call_add_ref(p);
        }
        (sn, os, st.notify_event, st.complete_event)
    };

    // If an output stream is attached, write minimal silent PCM frames proportional to text length
    if let Some(os) = out_stream_raw {
        if text_len > 0 {
            let pcm_bytes = vec![0u8; (text_len.min(256)) * 64];
            let mut written = 0u32;
            let _ = com_call_slot_raw(
                os,
                4, // ISequentialStream::Write
                &[pcm_bytes.as_ptr() as u64, pcm_bytes.len() as u64, &mut written as *mut _ as u64],
            );
        }
        com_call_release(os);
    }

    if !notify_ev.is_null() {
        crate::kernel32::threads::SetEvent(notify_ev);
    }
    if !comp_ev.is_null() {
        crate::kernel32::threads::SetEvent(comp_ev);
    }
    if !stream_num_out.is_null() {
        std::ptr::write_unaligned(stream_num_out, stream_num);
    }
    S_OK
}

unsafe extern "win64" fn v_speak_stream(
    this: PSpVoice,
    stream: *mut c_void,
    flags: u32,
    stream_num_out: *mut u32,
) -> HRESULT {
    if this.is_null() || stream.is_null() { return E_POINTER; }
    v_speak(this, std::ptr::null(), flags, stream_num_out)
}

unsafe extern "win64" fn v_get_status(
    this: PSpVoice,
    status: *mut SpVoiceStatus,
    bookmark: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if !bookmark.is_null() {
        write_null_out(bookmark);
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !status.is_null() {
        std::ptr::write_unaligned(
            status,
            SpVoiceStatus {
                current_stream: st.stream_counter,
                last_stream_queued: st.stream_counter,
                last_result: S_OK,
                running_state: SPRS_DONE,
                ..SpVoiceStatus::default()
            },
        );
    }
    S_OK
}

unsafe extern "win64" fn v_skip(
    this: PSpVoice,
    _type: LPCWSTR,
    _items: i32,
    skipped: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if !skipped.is_null() {
        std::ptr::write_unaligned(skipped, 0);
    }
    S_OK
}
unsafe extern "win64" fn v_set_priority(this: PSpVoice, p: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if p > 2 { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).priority = p;
    S_OK
}
unsafe extern "win64" fn v_get_priority(this: PSpVoice, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let p = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).priority;
    std::ptr::write_unaligned(out, p);
    S_OK
}
unsafe extern "win64" fn v_set_alert_boundary(this: PSpVoice, b: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).alert_boundary = b;
    S_OK
}
unsafe extern "win64" fn v_get_alert_boundary(this: PSpVoice, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let b = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).alert_boundary;
    std::ptr::write_unaligned(out, b);
    S_OK
}
unsafe extern "win64" fn v_set_rate(this: PSpVoice, rate: i32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).rate = rate.clamp(-10, 10);
    S_OK
}
unsafe extern "win64" fn v_get_rate(this: PSpVoice, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let r = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).rate;
    std::ptr::write_unaligned(out, r);
    S_OK
}
unsafe extern "win64" fn v_set_volume(this: PSpVoice, vol: u16) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    if vol > 100 { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).volume = vol;
    S_OK
}
unsafe extern "win64" fn v_get_volume(this: PSpVoice, out: *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).volume;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn v_wait_until_done(this: PSpVoice, _ms: u32) -> HRESULT {
    if this.is_null() { E_POINTER } else { S_OK }
}
unsafe extern "win64" fn v_set_sync_speak_timeout(this: PSpVoice, ms: u32) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).sync_timeout = ms;
    S_OK
}
unsafe extern "win64" fn v_get_sync_speak_timeout(this: PSpVoice, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let t = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).sync_timeout;
    std::ptr::write_unaligned(out, t);
    S_OK
}
unsafe extern "win64" fn v_speak_complete_event(this: PSpVoice) -> HANDLE {
    if this.is_null() { return std::ptr::null_mut(); }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).complete_event
}
unsafe extern "win64" fn v_is_ui_supported(
    _this: PSpVoice,
    _ui: LPCWSTR,
    _extra: *mut c_void,
    _cb: u32,
    out: *mut BOOL,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, FALSE);
    S_OK
}
unsafe extern "win64" fn v_display_ui(
    _this: PSpVoice,
    _hwnd: HANDLE,
    _title: LPCWSTR,
    _ui: LPCWSTR,
    _extra: *mut c_void,
    _cb: u32,
) -> HRESULT {
    E_NOTIMPL
}

// ============================================================================
// `ISpResourceManager` (6 slots: IUnknown[3] + QueryService + SetObject + GetObject)
// ============================================================================

struct ResMgrInner {
    services: Mutex<BTreeMap<[u8; 16], ComPtr>>,
}
type PResMgr = *mut ComObj<ResMgrInner>;

fn res_mgr_vtable() -> *const usize {
    static V: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            rm_qi as *const () as usize,
            com_add_ref::<ResMgrInner> as *const () as usize,
            rm_release as *const () as usize,
            rm_query_service as *const () as usize,
            rm_set_object as *const () as usize,
            rm_get_object as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn rm_qi(this: PResMgr, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISpResourceManager, IID_IServiceProvider])
}
unsafe extern "win64" fn rm_release(this: PResMgr) -> u32 {
    if this.is_null() { return 0; }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        let old = std::mem::take(
            &mut *ComObj::inner(this).services.lock().unwrap_or_else(|e| e.into_inner()),
        );
        drop(old);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn rm_query_service(
    this: PResMgr,
    sid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_POINTER; }
    let Some(s) = read_guid(sid) else { return E_POINTER; };
    let target = ComObj::inner(this)
        .services
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&s.to_bytes())
        .map(|p| p.as_ptr());
    if let Some(p) = target {
        com_call_qi(p, riid, ppv)
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn rm_set_object(
    this: PResMgr,
    sid: *const Guid,
    unk: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_POINTER; }
    let Some(s) = read_guid(sid) else { return E_POINTER; };
    let retained = if unk.is_null() { None } else { ComPtr::retain(unk) };
    let old = {
        let mut map = ComObj::inner(this).services.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cp) = retained {
            map.insert(s.to_bytes(), cp)
        } else {
            map.remove(&s.to_bytes())
        }
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn rm_get_object(
    this: PResMgr,
    sid: *const Guid,
    clsid: *const Guid,
    iid: *const Guid,
    _release_last: BOOL,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_POINTER; }
    if rm_query_service(this, sid, iid, ppv) == S_OK {
        return S_OK;
    }
    let Some(c) = read_guid(clsid) else { return E_POINTER; };
    let Some(i) = read_guid(iid) else { return E_POINTER; };
    create_sapi_object(&c, std::ptr::null_mut(), &i, ppv)
}

// ============================================================================
// Object Instantiation, Class Factory & Public DLL Exports
// ============================================================================

unsafe fn create_sapi_object(
    clsid: &Guid,
    outer: *mut c_void,
    iid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if *clsid == CLSID_SpVoice {
        let obj = alloc_voice();
        let hr = v_qi(obj, iid, ppv);
        v_release(obj);
        hr
    } else if *clsid == CLSID_SpObjectTokenCategory {
        let obj = alloc_category(String::new());
        let hr = cat_qi(obj, iid, ppv);
        cat_release(obj);
        hr
    } else if *clsid == CLSID_SpObjectToken {
        let obj = alloc_token(String::new(), String::new(), Arc::new(Mutex::new(DataKeyNode::default())));
        let hr = tok_qi(obj, iid, ppv);
        tok_release(obj);
        hr
    } else if *clsid == CLSID_SpObjectTokenEnum {
        let obj = alloc_token_enum(Vec::new());
        let hr = te_qi(obj, iid, ppv);
        te_release(obj);
        hr
    } else if *clsid == CLSID_SpDataKey {
        let obj = alloc_data_key(Arc::new(Mutex::new(DataKeyNode::default())));
        let hr = dk_qi(obj, iid, ppv);
        dk_release(obj);
        hr
    } else if *clsid == CLSID_SpStream || *clsid == CLSID_SpFileStream {
        let obj = alloc_sp_stream(false);
        let hr = st_qi(obj, iid, ppv);
        st_release(obj);
        hr
    } else if *clsid == CLSID_SpMMAudioOut || *clsid == CLSID_SpMMAudioIn {
        let obj = alloc_sp_stream(true);
        let hr = st_qi(obj, iid, ppv);
        st_release(obj);
        hr
    } else if *clsid == CLSID_SpResourceManager {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(res_mgr_vtable(), ResMgrInner { services: Mutex::new(BTreeMap::new()) });
        let hr = rm_qi(obj, iid, ppv);
        rm_release(obj);
        hr
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

struct SapiFactory {
    clsid: Guid,
}
type PSapiFactory = *mut ComObj<SapiFactory>;

fn cf_vtable() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<SapiFactory> as *const () as usize,
            com_release::<SapiFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(this: PSapiFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn cf_create_instance(
    this: PSapiFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    create_sapi_object(&ComObj::inner(this).clsid, outer, &iid, ppv)
}
unsafe extern "win64" fn cf_lock_server(_this: PSapiFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

const SUPPORTED_CLSIDS: &[Guid] = &[
    CLSID_SpDataKey,
    CLSID_SpObjectTokenEnum,
    CLSID_SpObjectTokenCategory,
    CLSID_SpObjectToken,
    CLSID_SpResourceManager,
    CLSID_SpStream,
    CLSID_SpFileStream,
    CLSID_SpVoice,
    CLSID_SpMMAudioOut,
    CLSID_SpMMAudioIn,
];

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else { return E_POINTER; };
    if !SUPPORTED_CLSIDS.contains(&clsid) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtable(), SapiFactory { clsid });
    let hr = cf_qi(cf, riid, ppv);
    com_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT { S_OK }
pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT { S_OK }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CoTaskMemFree;
    use crate::strings::to_wide_z;

    #[test]
    fn sapi_voice_speak_stream_and_properties() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_SpVoice, &IID_IClassFactory, &mut cf), S_OK);
            let mut voice: *mut c_void = std::ptr::null_mut();
            assert_eq!(cf_create_instance(cf as PSapiFactory, std::ptr::null_mut(), &IID_ISpVoice, &mut voice), S_OK);
            com_call_release(cf);
            let pv = voice as PSpVoice;

            // Attach SpStream as output and verify Speak writes audio bytes + fires events
            let mut st_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_SpStream, &IID_IClassFactory, &mut st_cf), S_OK);
            let mut stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(cf_create_instance(st_cf as PSapiFactory, std::ptr::null_mut(), &IID_ISpStream, &mut stream), S_OK);
            com_call_release(st_cf);

            assert_eq!(v_set_output(pv, stream, TRUE), S_OK);
            assert_eq!(v_set_rate(pv, 3), S_OK);
            let mut rate = 0i32;
            assert_eq!(v_get_rate(pv, &mut rate), S_OK);
            assert_eq!(rate, 3);
            assert_eq!(v_set_volume(pv, 80), S_OK);
            assert_eq!(v_set_volume(pv, 101), E_INVALIDARG);

            let interest = (1u64 << SPEI_START_INPUT_STREAM) | (1u64 << SPEI_END_INPUT_STREAM);
            assert_eq!(v_set_interest(pv, interest, interest), S_OK);

            let hello = to_wide_z("Hello SAPI");
            let mut snum = 0u32;
            assert_eq!(v_speak(pv, hello.as_ptr(), 0, &mut snum), S_OK);
            assert_eq!(snum, 1);

            let mut evs = [SpEvent::default(); 4];
            let mut fetched = 0u32;
            assert_eq!(v_get_events(pv, 4, evs.as_mut_ptr(), &mut fetched), S_FALSE);
            assert_eq!(fetched, 2);
            assert_eq!(evs[0].event_id, SPEI_START_INPUT_STREAM);
            assert_eq!(evs[1].event_id, SPEI_END_INPUT_STREAM);

            // Verify bytes were written into the SpStream
            let mut pos = 0u64;
            assert_eq!(st_seek(stream as PSpStream, 0, 1, &mut pos), S_OK);
            assert!(pos > 0);

            assert_eq!(v_set_output(pv, std::ptr::null_mut(), FALSE), S_OK);
            assert_eq!(com_call_release(stream), 0);
            assert_eq!(com_call_release(voice), 0);
        }
    }

    #[test]
    fn sapi_token_category_enum_and_audio() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_SpObjectTokenCategory, &IID_IClassFactory, &mut cf), S_OK);
            let mut cat: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(cf as PSapiFactory, std::ptr::null_mut(), &IID_ISpObjectTokenCategory, &mut cat),
                S_OK
            );
            com_call_release(cf);
            let pc = cat as PCategory;

            let cid = to_wide_z("HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\Voices");
            assert_eq!(cat_set_id(pc, cid.as_ptr(), FALSE), S_OK);
            let mut penum: *mut c_void = std::ptr::null_mut();
            let req = to_wide_z("Language=409");
            assert_eq!(cat_enum_tokens(pc, req.as_ptr(), std::ptr::null(), &mut penum), S_OK);
            let mut count = 0u32;
            assert_eq!(te_get_count(penum as PTokenEnum, &mut count), S_OK);
            assert_eq!(count, 1);

            let mut tok: *mut c_void = std::ptr::null_mut();
            assert_eq!(te_item(penum as PTokenEnum, 0, &mut tok), S_OK);
            let mut id_ptr: LPWSTR = std::ptr::null_mut();
            assert_eq!(tok_get_id(tok as PToken, &mut id_ptr), S_OK);
            assert!(!id_ptr.is_null());
            assert!(from_wide(id_ptr).contains("DefaultVoice"));
            CoTaskMemFree(id_ptr as *mut c_void);

            com_call_release(tok);
            com_call_release(penum);
            assert_eq!(com_call_release(cat), 0);

            // Also verify SpMMAudioOut
            let mut acf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_SpMMAudioOut, &IID_IClassFactory, &mut acf), S_OK);
            let mut aud: *mut c_void = std::ptr::null_mut();
            assert_eq!(cf_create_instance(acf as PSapiFactory, std::ptr::null_mut(), &IID_ISpAudio, &mut aud), S_OK);
            com_call_release(acf);
            assert_eq!(aud_set_volume_level(aud as PSpStream, 5000), S_OK);
            let mut vol = 0u32;
            assert_eq!(aud_get_volume_level(aud as PSpStream, &mut vol), S_OK);
            assert_eq!(vol, 5000);
            assert_eq!(com_call_release(aud), 0);
        }
    }
}
