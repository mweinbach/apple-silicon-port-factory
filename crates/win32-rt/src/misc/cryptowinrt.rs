// Ported from Wine 11.23 dlls/cryptowinrt/ (LGPL-2.1-or-later)
//! `cryptowinrt.dll`: WinRT cryptography and credential activation factories.
//!
//! Exposes `DllGetActivationFactory`, `DllGetClassObject`, and `DllCanUnloadNow` for:
//! - `Windows.Security.Cryptography.CryptographicBuffer` (`ICryptographicBufferStatics`,
//!   backed by `crate::misc::bcrypt::BCryptGenRandom` and real `IBuffer` + `IBufferByteAccess`)
//! - `Windows.Security.Cryptography.Core.HashAlgorithmProvider` (`IHashAlgorithmProviderStatics`,
//!   `IHashAlgorithmProvider`, `ICryptographicHash`, backed by `crate::misc::bcrypt::Digest` and
//!   `IncrementalDigest`)
//! - `Windows.Security.Cryptography.Core.HashAlgorithmNames` (`IHashAlgorithmNamesStatics`)
//! - `Windows.Security.Credentials.KeyCredentialManager` (`IKeyCredentialManagerStatics`,
//!   with `IsSupportedAsync` returning a completed `IAsyncOperation<boolean>` = `FALSE`)

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, guid, name_iid, read_guid,
    register_vtable_once, write_null_out, ComPtr, Guid, IID_IActivationFactory, IID_IAgileObject,
    IID_IInspectable, IID_IUnknown,
};
use crate::misc::bcrypt::{BCryptGenRandom, Digest, IncrementalDigest};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants, HRESULTs, and IIDs
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_ILLEGAL_METHOD_CALL: HRESULT = 0x8000_000Eu32 as i32;
const E_ILLEGAL_STATE_CHANGE: HRESULT = 0x8000_000Du32 as i32;
const E_ILLEGAL_DELEGATE_ASSIGNMENT: HRESULT = 0x8000_0018u32 as i32;
const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x2;

// BinaryStringEncoding
const ENCODING_UTF8: i32 = 0;
const ENCODING_UTF16_LE: i32 = 1;
const ENCODING_UTF16_BE: i32 = 2;

// AsyncStatus
const ASYNC_STATUS_STARTED: u32 = 0;
const ASYNC_STATUS_COMPLETED: u32 = 1;
const ASYNC_STATUS_CANCELED: u32 = 2;
const ASYNC_STATUS_ERROR: u32 = 3;
const ASYNC_STATUS_CLOSED: u32 = 4;

pub const IID_IBuffer: Guid = guid("905a0fe0-bc53-11df-8c49-001e4fc686da");
pub const IID_IBufferByteAccess: Guid = guid("905a0fef-bc53-11df-8c49-001e4fc686da");
pub const IID_ICryptographicBufferStatics: Guid = guid("320b7e22-3cb0-4cdf-8663-1d28910065eb");
pub const IID_IHashAlgorithmProviderStatics: Guid = guid("9fa3f15f-c717-41c4-8f35-48c709e9f9d4");
pub const IID_IHashAlgorithmProvider: Guid = guid("be9b3080-b2c3-422b-bce1-ec90efb5d7b5");
pub const IID_ICryptographicHash: Guid = guid("5904d1b6-ad31-4603-a3a4-b1bda98e2562");
pub const IID_IHashAlgorithmNamesStatics: Guid = guid("6b5e0516-de96-4f0a-8d57-dcc9dae36c76");
pub const IID_IKeyCredentialManagerStatics: Guid = guid("6aac468b-0ef1-4ce0-8290-4106da6a63b5");
pub const IID_IAsyncInfo: Guid = guid("00000036-0000-0000-c000-000000000046");
pub const IID_IAsyncOperation_boolean: Guid = guid("cdb5efb3-5788-509d-9be1-71ccb8a3362a");

const CLASS_CRYPTO_BUFFER: &str = "Windows.Security.Cryptography.CryptographicBuffer";
const CLASS_HASH_PROVIDER: &str = "Windows.Security.Cryptography.Core.HashAlgorithmProvider";
const CLASS_HASH_NAMES: &str = "Windows.Security.Cryptography.Core.HashAlgorithmNames";
const CLASS_CRYPTO_HASH: &str = "Windows.Security.Cryptography.Core.CryptographicHash";
const CLASS_KEY_CRED_MGR: &str = "Windows.Security.Credentials.KeyCredentialManager";
const CLASS_BUFFER: &str = "Windows.Storage.Streams.Buffer";
const CLASS_ASYNC_BOOL: &str = "Windows.Foundation.IAsyncOperation`1<Boolean>";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static NEXT_ASYNC_ID: AtomicU32 = AtomicU32::new(1);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IBuffer, "IBuffer");
        name_iid(IID_IBufferByteAccess, "IBufferByteAccess");
        name_iid(IID_ICryptographicBufferStatics, "ICryptographicBufferStatics");
        name_iid(IID_IHashAlgorithmProviderStatics, "IHashAlgorithmProviderStatics");
        name_iid(IID_IHashAlgorithmProvider, "IHashAlgorithmProvider");
        name_iid(IID_ICryptographicHash, "ICryptographicHash");
        name_iid(IID_IHashAlgorithmNamesStatics, "IHashAlgorithmNamesStatics");
        name_iid(IID_IKeyCredentialManagerStatics, "IKeyCredentialManagerStatics");
        name_iid(IID_IAsyncInfo, "IAsyncInfo");
        name_iid(IID_IAsyncOperation_boolean, "IAsyncOperation<Boolean>");
    });
}

unsafe fn write_iids_out(iids: &[Guid], count_out: *mut u32, iids_out: *mut *mut Guid) -> HRESULT {
    if count_out.is_null() || iids_out.is_null() {
        return E_POINTER;
    }
    let bytes = iids.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(bytes) as *mut Guid;
    if mem.is_null() {
        std::ptr::write_unaligned(count_out, 0);
        std::ptr::write_unaligned(iids_out, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    for (i, g) in iids.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count_out, iids.len() as u32);
    std::ptr::write_unaligned(iids_out, mem);
    S_OK
}

unsafe fn write_hstring_out(s: &str, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(s) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// IBuffer + IBufferByteAccess implementation
// ---------------------------------------------------------------------------

#[repr(C)]
struct CryptoBufObj {
    buf_vtbl: *const usize,
    access_vtbl: *const usize,
    refs: AtomicU32,
    capacity: u32,
    length: AtomicU32,
    data: Box<[u8]>,
}

impl CryptoBufObj {
    unsafe fn from_access(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, access_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe fn create_ibuffer(bytes: Vec<u8>) -> *mut c_void {
    register_iid_names();
    let len = bytes.len().min(u32::MAX as usize) as u32;
    let boxed = bytes.into_boxed_slice();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(CryptoBufObj {
        buf_vtbl: ibuffer_vtbl(),
        access_vtbl: ibuffer_access_vtbl(),
        refs: AtomicU32::new(1),
        capacity: len,
        length: AtomicU32::new(len),
        data: boxed,
    })) as *mut c_void
}

/// Extract the byte slice from any COM `IBuffer` via `IBuffer::get_Length` + `IBufferByteAccess::Buffer`.
unsafe fn read_ibuffer_bytes(buf: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    if buf.is_null() {
        return Ok(Vec::new());
    }
    let mut len: u32 = 0;
    let hr = com_call_slot(buf, 7, &mut len as *mut u32 as u64, 0, 0);
    if hr < 0 {
        return Err(hr);
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut access: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(buf, &IID_IBufferByteAccess, &mut access);
    if hr < 0 || access.is_null() {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    let mut data_ptr: *mut u8 = std::ptr::null_mut();
    let hr = com_call_slot(access, 3, &mut data_ptr as *mut *mut u8 as u64, 0, 0);
    com_call_release(access);
    if hr < 0 || data_ptr.is_null() {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    let mut out = vec![0u8; len as usize];
    std::ptr::copy_nonoverlapping(data_ptr as *const u8, out.as_mut_ptr(), len as usize);
    Ok(out)
}

unsafe extern "win64" fn buf_qi(
    this: *mut CryptoBufObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IBuffer {
        buf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IBufferByteAccess {
        buf_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).access_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn buf_add_ref(this: *mut CryptoBufObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn buf_release(this: *mut CryptoBufObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn buf_get_iids(
    this: *mut CryptoBufObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IBuffer], count_out, iids_out)
}

unsafe extern "win64" fn buf_get_runtime_class_name(
    this: *mut CryptoBufObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_BUFFER, class_name)
}

unsafe extern "win64" fn buf_get_trust_level(
    this: *mut CryptoBufObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn buf_get_capacity(this: *mut CryptoBufObj, value: *mut u32) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, (*this).capacity);
    S_OK
}

unsafe extern "win64" fn buf_get_length(this: *mut CryptoBufObj, value: *mut u32) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, (*this).length.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn buf_put_length(this: *mut CryptoBufObj, value: u32) -> HRESULT {
    if this.is_null() || value > (*this).capacity {
        return E_INVALIDARG;
    }
    (*this).length.store(value, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn buf_access_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    buf_qi(CryptoBufObj::from_access(iface), riid, ppv)
}

unsafe extern "win64" fn buf_access_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    buf_add_ref(CryptoBufObj::from_access(iface))
}

unsafe extern "win64" fn buf_access_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    buf_release(CryptoBufObj::from_access(iface))
}

unsafe extern "win64" fn buf_access_buffer(iface: *mut c_void, value: *mut *mut u8) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = CryptoBufObj::from_access(iface);
    std::ptr::write_unaligned(value, (*this).data.as_mut_ptr());
    S_OK
}

fn ibuffer_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            buf_qi as *const () as usize,
            buf_add_ref as *const () as usize,
            buf_release as *const () as usize,
            buf_get_iids as *const () as usize,
            buf_get_runtime_class_name as *const () as usize,
            buf_get_trust_level as *const () as usize,
            buf_get_capacity as *const () as usize,
            buf_get_length as *const () as usize,
            buf_put_length as *const () as usize,
        ]
    })
}

fn ibuffer_access_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            buf_access_qi as *const () as usize,
            buf_access_add_ref as *const () as usize,
            buf_access_release as *const () as usize,
            buf_access_buffer as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Hex and Base64 codecs (pure Rust, no CRLF matching CryptographicBuffer)
// ---------------------------------------------------------------------------

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = s
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.len() % 2 != 0 {
        return None;
    }
    let hex_val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(clean.len() / 2);
    for pair in clean.chunks_exact(2) {
        let hi = hex_val(pair[0])?;
        let lo = hex_val(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn encode_base64(bytes: &[u8]) -> String {
    const TAB: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TAB[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TAB[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TAB[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TAB[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = s
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() {
        return Some(Vec::new());
    }
    if clean.len() % 4 != 0 {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for (ci, chunk) in clean.chunks_exact(4).enumerate() {
        let is_last = (ci + 1) * 4 == clean.len();
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return None;
            }
            out.push((a << 2) | (b >> 4));
        } else if chunk[3] == b'=' {
            if !is_last {
                return None;
            }
            let c = val(chunk[2])?;
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        } else {
            let c = val(chunk[2])?;
            let d = val(chunk[3])?;
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
            out.push((c << 6) | d);
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// CryptographicBuffer Activation Factory + ICryptographicBufferStatics
// ---------------------------------------------------------------------------

#[repr(C)]
struct CryptoBufferFactory {
    factory_vtbl: *const usize,
    statics_vtbl: *const usize,
    refs: AtomicU32,
}

impl CryptoBufferFactory {
    unsafe fn from_statics(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn cb_factory_qi(
    this: *mut CryptoBufferFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        cb_factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_ICryptographicBufferStatics {
        cb_factory_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn cb_factory_add_ref(this: *mut CryptoBufferFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn cb_factory_release(this: *mut CryptoBufferFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cb_factory_get_iids(
    this: *mut CryptoBufferFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[IID_IActivationFactory, IID_ICryptographicBufferStatics],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn cb_factory_get_runtime_class_name(
    this: *mut CryptoBufferFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_CRYPTO_BUFFER, class_name)
}

unsafe extern "win64" fn cb_factory_get_trust_level(
    this: *mut CryptoBufferFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn cb_factory_activate_instance(
    _this: *mut CryptoBufferFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn cb_statics_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    cb_factory_qi(CryptoBufferFactory::from_statics(iface), riid, ppv)
}

unsafe extern "win64" fn cb_statics_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    cb_factory_add_ref(CryptoBufferFactory::from_statics(iface))
}

unsafe extern "win64" fn cb_statics_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    cb_factory_release(CryptoBufferFactory::from_statics(iface))
}

unsafe extern "win64" fn cb_statics_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    cb_factory_get_iids(CryptoBufferFactory::from_statics(iface), count_out, iids_out)
}

unsafe extern "win64" fn cb_statics_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    cb_factory_get_runtime_class_name(CryptoBufferFactory::from_statics(iface), class_name)
}

unsafe extern "win64" fn cb_statics_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    cb_factory_get_trust_level(CryptoBufferFactory::from_statics(iface), trust_level)
}

unsafe extern "win64" fn cb_statics_compare(
    _iface: *mut c_void,
    object1: *mut c_void,
    object2: *mut c_void,
    is_equal: *mut u8,
) -> HRESULT {
    if is_equal.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(is_equal, 0);
    if object1.is_null() || object2.is_null() {
        return E_INVALIDARG;
    }
    let b1 = match read_ibuffer_bytes(object1) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let b2 = match read_ibuffer_bytes(object2) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    // Constant-time comparison when lengths match.
    let eq = if b1.len() != b2.len() {
        false
    } else {
        let mut diff = 0u8;
        for (&x, &y) in b1.iter().zip(b2.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    };
    std::ptr::write_unaligned(is_equal, eq as u8);
    S_OK
}

unsafe extern "win64" fn cb_statics_generate_random(
    _iface: *mut c_void,
    length: u32,
    out_buffer: *mut *mut c_void,
) -> HRESULT {
    if out_buffer.is_null() {
        return E_POINTER;
    }
    write_null_out(out_buffer);
    let mut bytes = vec![0u8; length as usize];
    if length > 0 {
        let st = BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            length,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        );
        if st < 0 {
            return E_FAIL;
        }
    }
    std::ptr::write_unaligned(out_buffer, create_ibuffer(bytes));
    S_OK
}

unsafe extern "win64" fn cb_statics_generate_random_number(
    _iface: *mut c_void,
    value: *mut u32,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let mut buf = [0u8; 4];
    let st = BCryptGenRandom(
        std::ptr::null_mut(),
        buf.as_mut_ptr(),
        4,
        BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    );
    if st < 0 {
        return E_FAIL;
    }
    std::ptr::write_unaligned(value, u32::from_le_bytes(buf));
    S_OK
}

unsafe extern "win64" fn cb_statics_create_from_byte_array(
    _iface: *mut c_void,
    value_size: u32,
    value: *const u8,
    out_buffer: *mut *mut c_void,
) -> HRESULT {
    if out_buffer.is_null() {
        return E_POINTER;
    }
    write_null_out(out_buffer);
    if value_size > 0 && value.is_null() {
        return E_INVALIDARG;
    }
    let mut bytes = vec![0u8; value_size as usize];
    if value_size > 0 {
        std::ptr::copy_nonoverlapping(value, bytes.as_mut_ptr(), value_size as usize);
    }
    std::ptr::write_unaligned(out_buffer, create_ibuffer(bytes));
    S_OK
}

unsafe extern "win64" fn cb_statics_copy_to_byte_array(
    _iface: *mut c_void,
    buffer: *mut c_void,
    value_size: *mut u32,
    value: *mut *mut u8,
) -> HRESULT {
    if value_size.is_null() || value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(value_size, 0);
    write_null_out(value);
    if buffer.is_null() {
        return E_INVALIDARG;
    }
    let bytes = match read_ibuffer_bytes(buffer) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    if bytes.is_empty() {
        return S_OK;
    }
    let mem = CoTaskMemAlloc(bytes.len()) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    std::ptr::write_unaligned(value_size, bytes.len() as u32);
    std::ptr::write_unaligned(value, mem);
    S_OK
}

unsafe extern "win64" fn cb_statics_decode_from_hex_string(
    _iface: *mut c_void,
    value: usize,
    out_buffer: *mut *mut c_void,
) -> HRESULT {
    if out_buffer.is_null() {
        return E_POINTER;
    }
    write_null_out(out_buffer);
    let s = hstring_to_rust(value);
    let Some(bytes) = decode_hex(&s) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out_buffer, create_ibuffer(bytes));
    S_OK
}

unsafe extern "win64" fn cb_statics_encode_to_hex_string(
    _iface: *mut c_void,
    buffer: *mut c_void,
    out_value: *mut usize,
) -> HRESULT {
    if out_value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_value, 0);
    let bytes = match read_ibuffer_bytes(buffer) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    if bytes.is_empty() {
        return S_OK;
    }
    write_hstring_out(&encode_hex_lower(&bytes), out_value)
}

unsafe extern "win64" fn cb_statics_decode_from_base64_string(
    _iface: *mut c_void,
    value: usize,
    out_buffer: *mut *mut c_void,
) -> HRESULT {
    if out_buffer.is_null() {
        return E_POINTER;
    }
    write_null_out(out_buffer);
    let s = hstring_to_rust(value);
    let Some(bytes) = decode_base64(&s) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out_buffer, create_ibuffer(bytes));
    S_OK
}

unsafe extern "win64" fn cb_statics_encode_to_base64_string(
    _iface: *mut c_void,
    buffer: *mut c_void,
    out_value: *mut usize,
) -> HRESULT {
    if out_value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_value, 0);
    let bytes = match read_ibuffer_bytes(buffer) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    if bytes.is_empty() {
        return S_OK;
    }
    write_hstring_out(&encode_base64(&bytes), out_value)
}

unsafe extern "win64" fn cb_statics_convert_string_to_binary(
    _iface: *mut c_void,
    value: usize,
    encoding: i32,
    out_buffer: *mut *mut c_void,
) -> HRESULT {
    if out_buffer.is_null() {
        return E_POINTER;
    }
    write_null_out(out_buffer);
    let s = hstring_to_rust(value);
    let bytes = match encoding {
        ENCODING_UTF8 => s.into_bytes(),
        ENCODING_UTF16_LE => {
            let mut out = Vec::with_capacity(s.len() * 2);
            for u in s.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out
        }
        ENCODING_UTF16_BE => {
            let mut out = Vec::with_capacity(s.len() * 2);
            for u in s.encode_utf16() {
                out.extend_from_slice(&u.to_be_bytes());
            }
            out
        }
        _ => return E_INVALIDARG,
    };
    std::ptr::write_unaligned(out_buffer, create_ibuffer(bytes));
    S_OK
}

unsafe extern "win64" fn cb_statics_convert_binary_to_string(
    _iface: *mut c_void,
    encoding: i32,
    buffer: *mut c_void,
    out_value: *mut usize,
) -> HRESULT {
    if out_value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_value, 0);
    let bytes = match read_ibuffer_bytes(buffer) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let s = match encoding {
        ENCODING_UTF8 => String::from_utf8_lossy(&bytes).into_owned(),
        ENCODING_UTF16_LE => {
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        }
        ENCODING_UTF16_BE => {
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => return E_INVALIDARG,
    };
    write_hstring_out(&s, out_value)
}

fn cb_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cb_factory_qi as *const () as usize,
            cb_factory_add_ref as *const () as usize,
            cb_factory_release as *const () as usize,
            cb_factory_get_iids as *const () as usize,
            cb_factory_get_runtime_class_name as *const () as usize,
            cb_factory_get_trust_level as *const () as usize,
            cb_factory_activate_instance as *const () as usize,
        ]
    })
}

fn cb_statics_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cb_statics_qi as *const () as usize,
            cb_statics_add_ref as *const () as usize,
            cb_statics_release as *const () as usize,
            cb_statics_get_iids as *const () as usize,
            cb_statics_get_runtime_class_name as *const () as usize,
            cb_statics_get_trust_level as *const () as usize,
            cb_statics_compare as *const () as usize,
            cb_statics_generate_random as *const () as usize,
            cb_statics_generate_random_number as *const () as usize,
            cb_statics_create_from_byte_array as *const () as usize,
            cb_statics_copy_to_byte_array as *const () as usize,
            cb_statics_decode_from_hex_string as *const () as usize,
            cb_statics_encode_to_hex_string as *const () as usize,
            cb_statics_decode_from_base64_string as *const () as usize,
            cb_statics_encode_to_base64_string as *const () as usize,
            cb_statics_convert_string_to_binary as *const () as usize,
            cb_statics_convert_binary_to_string as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ICryptographicHash + IHashAlgorithmProvider + IHashAlgorithmProviderStatics
// ---------------------------------------------------------------------------

#[repr(C)]
struct CryptoHashObj {
    vtbl: *const usize,
    refs: AtomicU32,
    digest: Digest,
    ctx: Mutex<IncrementalDigest>,
}

unsafe fn create_crypto_hash(digest: Digest) -> *mut c_void {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(CryptoHashObj {
        vtbl: crypto_hash_vtbl(),
        refs: AtomicU32::new(1),
        digest,
        ctx: Mutex::new(IncrementalDigest::new(digest)),
    })) as *mut c_void
}

unsafe extern "win64" fn chash_qi(
    this: *mut CryptoHashObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_ICryptographicHash
    {
        chash_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn chash_add_ref(this: *mut CryptoHashObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn chash_release(this: *mut CryptoHashObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn chash_get_iids(
    this: *mut CryptoHashObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_ICryptographicHash], count_out, iids_out)
}

unsafe extern "win64" fn chash_get_runtime_class_name(
    this: *mut CryptoHashObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_CRYPTO_HASH, class_name)
}

unsafe extern "win64" fn chash_get_trust_level(
    this: *mut CryptoHashObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn chash_append(this: *mut CryptoHashObj, data: *mut c_void) -> HRESULT {
    if this.is_null() || data.is_null() {
        return E_INVALIDARG;
    }
    // Read IBuffer bytes outside the Mutex so COM calls never occur while locked.
    let bytes = match read_ibuffer_bytes(data) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let mut ctx = (*this).ctx.lock().unwrap_or_else(|e| e.into_inner());
    ctx.update(&bytes);
    S_OK
}

unsafe extern "win64" fn chash_get_value_and_reset(
    this: *mut CryptoHashObj,
    out_value: *mut *mut c_void,
) -> HRESULT {
    if out_value.is_null() {
        return E_POINTER;
    }
    write_null_out(out_value);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let digest_bytes = {
        let mut ctx = (*this).ctx.lock().unwrap_or_else(|e| e.into_inner());
        let out = ctx.finalize_clone();
        *ctx = IncrementalDigest::new((*this).digest);
        out
    };
    std::ptr::write_unaligned(out_value, create_ibuffer(digest_bytes));
    S_OK
}

fn crypto_hash_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            chash_qi as *const () as usize,
            chash_add_ref as *const () as usize,
            chash_release as *const () as usize,
            chash_get_iids as *const () as usize,
            chash_get_runtime_class_name as *const () as usize,
            chash_get_trust_level as *const () as usize,
            chash_append as *const () as usize,
            chash_get_value_and_reset as *const () as usize,
        ]
    })
}

fn digest_canonical_name(d: Digest) -> &'static str {
    match d {
        Digest::Md2 => "MD2",
        Digest::Md4 => "MD4",
        Digest::Md5 => "MD5",
        Digest::Sha1 => "SHA1",
        Digest::Sha256 => "SHA256",
        Digest::Sha384 => "SHA384",
        Digest::Sha512 => "SHA512",
    }
}

#[repr(C)]
struct HashProviderObj {
    vtbl: *const usize,
    refs: AtomicU32,
    digest: Digest,
}

unsafe fn create_hash_provider(digest: Digest) -> *mut c_void {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(HashProviderObj {
        vtbl: hash_provider_vtbl(),
        refs: AtomicU32::new(1),
        digest,
    })) as *mut c_void
}

unsafe extern "win64" fn hprov_qi(
    this: *mut HashProviderObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IHashAlgorithmProvider
    {
        hprov_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn hprov_add_ref(this: *mut HashProviderObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn hprov_release(this: *mut HashProviderObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn hprov_get_iids(
    this: *mut HashProviderObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IHashAlgorithmProvider], count_out, iids_out)
}

unsafe extern "win64" fn hprov_get_runtime_class_name(
    this: *mut HashProviderObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_HASH_PROVIDER, class_name)
}

unsafe extern "win64" fn hprov_get_trust_level(
    this: *mut HashProviderObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn hprov_get_algorithm_name(
    this: *mut HashProviderObj,
    out_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(digest_canonical_name((*this).digest), out_name)
}

unsafe extern "win64" fn hprov_get_hash_length(
    this: *mut HashProviderObj,
    out_len: *mut u32,
) -> HRESULT {
    if out_len.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out_len, (*this).digest.len() as u32);
    S_OK
}

unsafe extern "win64" fn hprov_hash_data(
    this: *mut HashProviderObj,
    data: *mut c_void,
    out_value: *mut *mut c_void,
) -> HRESULT {
    if out_value.is_null() {
        return E_POINTER;
    }
    write_null_out(out_value);
    if this.is_null() || data.is_null() {
        return E_INVALIDARG;
    }
    let bytes = match read_ibuffer_bytes(data) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let digest_bytes = (*this).digest.hash(&bytes);
    std::ptr::write_unaligned(out_value, create_ibuffer(digest_bytes));
    S_OK
}

unsafe extern "win64" fn hprov_create_hash(
    this: *mut HashProviderObj,
    out_hash: *mut *mut c_void,
) -> HRESULT {
    if out_hash.is_null() {
        return E_POINTER;
    }
    write_null_out(out_hash);
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out_hash, create_crypto_hash((*this).digest));
    S_OK
}

fn hash_provider_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            hprov_qi as *const () as usize,
            hprov_add_ref as *const () as usize,
            hprov_release as *const () as usize,
            hprov_get_iids as *const () as usize,
            hprov_get_runtime_class_name as *const () as usize,
            hprov_get_trust_level as *const () as usize,
            hprov_get_algorithm_name as *const () as usize,
            hprov_get_hash_length as *const () as usize,
            hprov_hash_data as *const () as usize,
            hprov_create_hash as *const () as usize,
        ]
    })
}

#[repr(C)]
struct HashProviderFactory {
    factory_vtbl: *const usize,
    statics_vtbl: *const usize,
    refs: AtomicU32,
}

impl HashProviderFactory {
    unsafe fn from_statics(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn hp_factory_qi(
    this: *mut HashProviderFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        hp_factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IHashAlgorithmProviderStatics {
        hp_factory_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn hp_factory_add_ref(this: *mut HashProviderFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn hp_factory_release(this: *mut HashProviderFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn hp_factory_get_iids(
    this: *mut HashProviderFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[IID_IActivationFactory, IID_IHashAlgorithmProviderStatics],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn hp_factory_get_runtime_class_name(
    this: *mut HashProviderFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_HASH_PROVIDER, class_name)
}

unsafe extern "win64" fn hp_factory_get_trust_level(
    this: *mut HashProviderFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn hp_factory_activate_instance(
    _this: *mut HashProviderFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn hp_statics_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    hp_factory_qi(HashProviderFactory::from_statics(iface), riid, ppv)
}

unsafe extern "win64" fn hp_statics_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    hp_factory_add_ref(HashProviderFactory::from_statics(iface))
}

unsafe extern "win64" fn hp_statics_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    hp_factory_release(HashProviderFactory::from_statics(iface))
}

unsafe extern "win64" fn hp_statics_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    hp_factory_get_iids(HashProviderFactory::from_statics(iface), count_out, iids_out)
}

unsafe extern "win64" fn hp_statics_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    hp_factory_get_runtime_class_name(HashProviderFactory::from_statics(iface), class_name)
}

unsafe extern "win64" fn hp_statics_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    hp_factory_get_trust_level(HashProviderFactory::from_statics(iface), trust_level)
}

unsafe extern "win64" fn hp_statics_open_algorithm(
    iface: *mut c_void,
    algorithm: usize,
    out_provider: *mut *mut c_void,
) -> HRESULT {
    if out_provider.is_null() {
        return E_POINTER;
    }
    write_null_out(out_provider);
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let name = hstring_to_rust(algorithm);
    let normalized = name.replace('-', "");
    let Some(digest) = Digest::from_name(&normalized) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out_provider, create_hash_provider(digest));
    S_OK
}

fn hp_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            hp_factory_qi as *const () as usize,
            hp_factory_add_ref as *const () as usize,
            hp_factory_release as *const () as usize,
            hp_factory_get_iids as *const () as usize,
            hp_factory_get_runtime_class_name as *const () as usize,
            hp_factory_get_trust_level as *const () as usize,
            hp_factory_activate_instance as *const () as usize,
        ]
    })
}

fn hp_statics_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            hp_statics_qi as *const () as usize,
            hp_statics_add_ref as *const () as usize,
            hp_statics_release as *const () as usize,
            hp_statics_get_iids as *const () as usize,
            hp_statics_get_runtime_class_name as *const () as usize,
            hp_statics_get_trust_level as *const () as usize,
            hp_statics_open_algorithm as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// HashAlgorithmNames Activation Factory + IHashAlgorithmNamesStatics
// ---------------------------------------------------------------------------

#[repr(C)]
struct HashNamesFactory {
    factory_vtbl: *const usize,
    statics_vtbl: *const usize,
    refs: AtomicU32,
}

impl HashNamesFactory {
    unsafe fn from_statics(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn hn_factory_qi(
    this: *mut HashNamesFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        hn_factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IHashAlgorithmNamesStatics {
        hn_factory_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn hn_factory_add_ref(this: *mut HashNamesFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn hn_factory_release(this: *mut HashNamesFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn hn_factory_get_iids(
    this: *mut HashNamesFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[IID_IActivationFactory, IID_IHashAlgorithmNamesStatics],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn hn_factory_get_runtime_class_name(
    this: *mut HashNamesFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_HASH_NAMES, class_name)
}

unsafe extern "win64" fn hn_factory_get_trust_level(
    this: *mut HashNamesFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn hn_factory_activate_instance(
    _this: *mut HashNamesFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn hn_statics_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    hn_factory_qi(HashNamesFactory::from_statics(iface), riid, ppv)
}

unsafe extern "win64" fn hn_statics_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    hn_factory_add_ref(HashNamesFactory::from_statics(iface))
}

unsafe extern "win64" fn hn_statics_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    hn_factory_release(HashNamesFactory::from_statics(iface))
}

unsafe extern "win64" fn hn_statics_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    hn_factory_get_iids(HashNamesFactory::from_statics(iface), count_out, iids_out)
}

unsafe extern "win64" fn hn_statics_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    hn_factory_get_runtime_class_name(HashNamesFactory::from_statics(iface), class_name)
}

unsafe extern "win64" fn hn_statics_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    hn_factory_get_trust_level(HashNamesFactory::from_statics(iface), trust_level)
}

unsafe extern "win64" fn hn_get_md5(_iface: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out("MD5", out)
}
unsafe extern "win64" fn hn_get_sha1(_iface: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out("SHA1", out)
}
unsafe extern "win64" fn hn_get_sha256(_iface: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out("SHA256", out)
}
unsafe extern "win64" fn hn_get_sha384(_iface: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out("SHA384", out)
}
unsafe extern "win64" fn hn_get_sha512(_iface: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out("SHA512", out)
}

fn hn_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            hn_factory_qi as *const () as usize,
            hn_factory_add_ref as *const () as usize,
            hn_factory_release as *const () as usize,
            hn_factory_get_iids as *const () as usize,
            hn_factory_get_runtime_class_name as *const () as usize,
            hn_factory_get_trust_level as *const () as usize,
            hn_factory_activate_instance as *const () as usize,
        ]
    })
}

fn hn_statics_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            hn_statics_qi as *const () as usize,
            hn_statics_add_ref as *const () as usize,
            hn_statics_release as *const () as usize,
            hn_statics_get_iids as *const () as usize,
            hn_statics_get_runtime_class_name as *const () as usize,
            hn_statics_get_trust_level as *const () as usize,
            hn_get_md5 as *const () as usize,
            hn_get_sha1 as *const () as usize,
            hn_get_sha256 as *const () as usize,
            hn_get_sha384 as *const () as usize,
            hn_get_sha512 as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IAsyncOperation<boolean> + KeyCredentialManager (Wine 11.23 credentials.c)
// ---------------------------------------------------------------------------

struct AsyncBoolState {
    id: u32,
    status: u32,
    hr: HRESULT,
    result: u8,
    handler_set: bool,
    handler: Option<ComPtr>,
}

#[repr(C)]
struct AsyncBoolObj {
    op_vtbl: *const usize,
    info_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<AsyncBoolState>,
}

impl AsyncBoolObj {
    unsafe fn from_info(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, info_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe fn create_completed_async_bool(value: bool) -> *mut c_void {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(AsyncBoolObj {
        op_vtbl: async_bool_vtbl(),
        info_vtbl: async_bool_info_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AsyncBoolState {
            id: NEXT_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
            status: ASYNC_STATUS_COMPLETED,
            hr: S_OK,
            result: value as u8,
            handler_set: false,
            handler: None,
        }),
    })) as *mut c_void
}

unsafe extern "win64" fn ab_qi(
    this: *mut AsyncBoolObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IAsyncOperation_boolean
    {
        ab_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IAsyncInfo {
        ab_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).info_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn ab_add_ref(this: *mut AsyncBoolObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ab_release(this: *mut AsyncBoolObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let handler = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            st.handler.take()
        };
        drop(handler);
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn ab_get_iids(
    this: *mut AsyncBoolObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IAsyncOperation_boolean, IID_IAsyncInfo], count_out, iids_out)
}

unsafe extern "win64" fn ab_get_runtime_class_name(
    this: *mut AsyncBoolObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_ASYNC_BOOL, class_name)
}

unsafe extern "win64" fn ab_get_trust_level(
    this: *mut AsyncBoolObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn ab_put_completed(
    this: *mut AsyncBoolObj,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut retained = ComPtr::retain(handler);
    let invoke_now: Option<(ComPtr, u32)>;
    let hr: HRESULT;
    {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.status == ASYNC_STATUS_CLOSED {
            hr = E_ILLEGAL_METHOD_CALL;
            invoke_now = None;
        } else if st.handler_set {
            hr = E_ILLEGAL_DELEGATE_ASSIGNMENT;
            invoke_now = None;
        } else {
            st.handler_set = true;
            if let Some(h) = retained.take() {
                if st.status > ASYNC_STATUS_STARTED {
                    invoke_now = Some((h, st.status));
                } else {
                    st.handler = Some(h);
                    invoke_now = None;
                }
            } else {
                invoke_now = None;
            }
            hr = S_OK;
        }
    }
    drop(retained);
    if hr < 0 {
        return hr;
    }
    if let Some((h, status)) = invoke_now {
        let _ = com_call_slot(h.as_ptr(), 3, this as u64, status as u64, 0);
        drop(h);
    }
    S_OK
}

unsafe extern "win64" fn ab_get_completed(
    this: *mut AsyncBoolObj,
    out_handler: *mut *mut c_void,
) -> HRESULT {
    if out_handler.is_null() {
        return E_POINTER;
    }
    write_null_out(out_handler);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (hr, ptr_to_addref) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.status == ASYNC_STATUS_CLOSED {
            (E_ILLEGAL_METHOD_CALL, std::ptr::null_mut())
        } else {
            (
                S_OK,
                st.handler
                    .as_ref()
                    .map_or(std::ptr::null_mut(), |h| h.as_ptr()),
            )
        }
    };
    if hr == S_OK && !ptr_to_addref.is_null() {
        com_call_add_ref(ptr_to_addref);
        std::ptr::write_unaligned(out_handler, ptr_to_addref);
    }
    hr
}

unsafe extern "win64" fn ab_get_results(this: *mut AsyncBoolObj, results: *mut u8) -> HRESULT {
    if results.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_COMPLETED || st.status == ASYNC_STATUS_ERROR {
        std::ptr::write_unaligned(results, st.result);
        st.hr
    } else {
        std::ptr::write_unaligned(results, 0);
        E_ILLEGAL_METHOD_CALL
    }
}

unsafe extern "win64" fn ab_info_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    ab_qi(AsyncBoolObj::from_info(iface), riid, ppv)
}

unsafe extern "win64" fn ab_info_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    ab_add_ref(AsyncBoolObj::from_info(iface))
}

unsafe extern "win64" fn ab_info_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    ab_release(AsyncBoolObj::from_info(iface))
}

unsafe extern "win64" fn ab_info_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    ab_get_iids(AsyncBoolObj::from_info(iface), count_out, iids_out)
}

unsafe extern "win64" fn ab_info_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    ab_get_runtime_class_name(AsyncBoolObj::from_info(iface), class_name)
}

unsafe extern "win64" fn ab_info_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    ab_get_trust_level(AsyncBoolObj::from_info(iface), trust_level)
}

unsafe extern "win64" fn ab_info_get_id(iface: *mut c_void, id: *mut u32) -> HRESULT {
    if id.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = AsyncBoolObj::from_info(iface);
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(id, st.id);
    if st.status == ASYNC_STATUS_CLOSED {
        E_ILLEGAL_METHOD_CALL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn ab_info_get_status(iface: *mut c_void, status: *mut u32) -> HRESULT {
    if status.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = AsyncBoolObj::from_info(iface);
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(status, st.status);
    if st.status == ASYNC_STATUS_CLOSED {
        E_ILLEGAL_METHOD_CALL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn ab_info_get_error_code(
    iface: *mut c_void,
    error_code: *mut HRESULT,
) -> HRESULT {
    if error_code.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = AsyncBoolObj::from_info(iface);
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_CLOSED {
        std::ptr::write_unaligned(error_code, E_ILLEGAL_METHOD_CALL);
        E_ILLEGAL_METHOD_CALL
    } else {
        std::ptr::write_unaligned(error_code, st.hr);
        S_OK
    }
}

unsafe extern "win64" fn ab_info_cancel(iface: *mut c_void) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = AsyncBoolObj::from_info(iface);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_CLOSED {
        E_ILLEGAL_METHOD_CALL
    } else {
        if st.status == ASYNC_STATUS_STARTED {
            st.status = ASYNC_STATUS_CANCELED;
        }
        S_OK
    }
}

unsafe extern "win64" fn ab_info_close(iface: *mut c_void) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = AsyncBoolObj::from_info(iface);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_STARTED {
        E_ILLEGAL_STATE_CHANGE
    } else {
        st.status = ASYNC_STATUS_CLOSED;
        S_OK
    }
}

fn async_bool_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ab_qi as *const () as usize,
            ab_add_ref as *const () as usize,
            ab_release as *const () as usize,
            ab_get_iids as *const () as usize,
            ab_get_runtime_class_name as *const () as usize,
            ab_get_trust_level as *const () as usize,
            ab_put_completed as *const () as usize,
            ab_get_completed as *const () as usize,
            ab_get_results as *const () as usize,
        ]
    })
}

fn async_bool_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ab_info_qi as *const () as usize,
            ab_info_add_ref as *const () as usize,
            ab_info_release as *const () as usize,
            ab_info_get_iids as *const () as usize,
            ab_info_get_runtime_class_name as *const () as usize,
            ab_info_get_trust_level as *const () as usize,
            ab_info_get_id as *const () as usize,
            ab_info_get_status as *const () as usize,
            ab_info_get_error_code as *const () as usize,
            ab_info_cancel as *const () as usize,
            ab_info_close as *const () as usize,
        ]
    })
}

#[repr(C)]
struct KeyCredFactory {
    factory_vtbl: *const usize,
    statics_vtbl: *const usize,
    refs: AtomicU32,
}

impl KeyCredFactory {
    unsafe fn from_statics(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn kc_factory_qi(
    this: *mut KeyCredFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        kc_factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IKeyCredentialManagerStatics {
        kc_factory_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn kc_factory_add_ref(this: *mut KeyCredFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn kc_factory_release(this: *mut KeyCredFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn kc_factory_get_iids(
    this: *mut KeyCredFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[IID_IActivationFactory, IID_IKeyCredentialManagerStatics],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn kc_factory_get_runtime_class_name(
    this: *mut KeyCredFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_KEY_CRED_MGR, class_name)
}

unsafe extern "win64" fn kc_factory_get_trust_level(
    this: *mut KeyCredFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn kc_factory_activate_instance(
    _this: *mut KeyCredFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn kc_statics_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    kc_factory_qi(KeyCredFactory::from_statics(iface), riid, ppv)
}

unsafe extern "win64" fn kc_statics_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    kc_factory_add_ref(KeyCredFactory::from_statics(iface))
}

unsafe extern "win64" fn kc_statics_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    kc_factory_release(KeyCredFactory::from_statics(iface))
}

unsafe extern "win64" fn kc_statics_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    kc_factory_get_iids(KeyCredFactory::from_statics(iface), count_out, iids_out)
}

unsafe extern "win64" fn kc_statics_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    kc_factory_get_runtime_class_name(KeyCredFactory::from_statics(iface), class_name)
}

unsafe extern "win64" fn kc_statics_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    kc_factory_get_trust_level(KeyCredFactory::from_statics(iface), trust_level)
}

unsafe extern "win64" fn kc_statics_is_supported_async(
    iface: *mut c_void,
    value: *mut *mut c_void,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    write_null_out(value);
    if iface.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, create_completed_async_bool(false));
    S_OK
}

unsafe extern "win64" fn kc_statics_renew_attestation_async(
    _iface: *mut c_void,
    operation: *mut *mut c_void,
) -> HRESULT {
    write_null_out(operation);
    E_NOTIMPL
}

unsafe extern "win64" fn kc_statics_request_create_async(
    _iface: *mut c_void,
    _name: usize,
    _option: i32,
    value: *mut *mut c_void,
) -> HRESULT {
    write_null_out(value);
    E_NOTIMPL
}

unsafe extern "win64" fn kc_statics_open_async(
    _iface: *mut c_void,
    _name: usize,
    value: *mut *mut c_void,
) -> HRESULT {
    write_null_out(value);
    E_NOTIMPL
}

unsafe extern "win64" fn kc_statics_delete_async(
    _iface: *mut c_void,
    _name: usize,
    operation: *mut *mut c_void,
) -> HRESULT {
    write_null_out(operation);
    E_NOTIMPL
}

fn kc_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            kc_factory_qi as *const () as usize,
            kc_factory_add_ref as *const () as usize,
            kc_factory_release as *const () as usize,
            kc_factory_get_iids as *const () as usize,
            kc_factory_get_runtime_class_name as *const () as usize,
            kc_factory_get_trust_level as *const () as usize,
            kc_factory_activate_instance as *const () as usize,
        ]
    })
}

fn kc_statics_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            kc_statics_qi as *const () as usize,
            kc_statics_add_ref as *const () as usize,
            kc_statics_release as *const () as usize,
            kc_statics_get_iids as *const () as usize,
            kc_statics_get_runtime_class_name as *const () as usize,
            kc_statics_get_trust_level as *const () as usize,
            kc_statics_is_supported_async as *const () as usize,
            kc_statics_renew_attestation_async as *const () as usize,
            kc_statics_request_create_async as *const () as usize,
            kc_statics_open_async as *const () as usize,
            kc_statics_delete_async as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported cryptowinrt.dll entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetActivationFactory(
    class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(class_id);
    match name.as_str() {
        CLASS_CRYPTO_BUFFER => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(CryptoBufferFactory {
                factory_vtbl: cb_factory_vtbl(),
                statics_vtbl: cb_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            std::ptr::write_unaligned(factory, obj as *mut c_void);
            S_OK
        }
        CLASS_HASH_PROVIDER => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(HashProviderFactory {
                factory_vtbl: hp_factory_vtbl(),
                statics_vtbl: hp_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            std::ptr::write_unaligned(factory, obj as *mut c_void);
            S_OK
        }
        CLASS_HASH_NAMES => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(HashNamesFactory {
                factory_vtbl: hn_factory_vtbl(),
                statics_vtbl: hn_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            std::ptr::write_unaligned(factory, obj as *mut c_void);
            S_OK
        }
        CLASS_KEY_CRED_MGR => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(KeyCredFactory {
                factory_vtbl: kc_factory_vtbl(),
                statics_vtbl: kc_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            std::ptr::write_unaligned(factory, obj as *mut c_void);
            S_OK
        }
        _ => CLASS_E_CLASSNOTAVAILABLE,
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

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::combase::{hstring_to_rust, rust_to_hstring, WindowsDeleteString};

    #[test]
    fn cryptographic_buffer_codecs_and_random() {
        unsafe {
            let cname = rust_to_hstring(CLASS_CRYPTO_BUFFER).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cname, &mut factory), S_OK);
            WindowsDeleteString(cname);

            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(factory, &IID_ICryptographicBufferStatics, &mut statics),
                S_OK
            );

            // Wine 11.23 crypto.c base64 test vector: bytes 0..16 -> "AAECAwQFBgcICQoLDA0ODw=="
            let raw: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    statics,
                    9, // CreateFromByteArray
                    16,
                    raw.as_ptr() as u64,
                    &mut buf as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert!(!buf.is_null());

            let mut b64_h: usize = 0;
            assert_eq!(
                com_call_slot(
                    statics,
                    14, // EncodeToBase64String
                    buf as u64,
                    &mut b64_h as *mut usize as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(hstring_to_rust(b64_h), "AAECAwQFBgcICQoLDA0ODw==");

            // DecodeFromBase64String round-trip & Compare == true
            let mut buf2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    statics,
                    13, // DecodeFromBase64String
                    b64_h as u64,
                    &mut buf2 as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            let mut eq: u8 = 0;
            assert_eq!(
                com_call_slot(
                    statics,
                    6, // Compare
                    buf as u64,
                    buf2 as u64,
                    &mut eq as *mut u8 as u64,
                ),
                S_OK
            );
            assert_eq!(eq, 1);

            // EncodeToHexString -> lowercase hex
            let mut hex_h: usize = 0;
            assert_eq!(
                com_call_slot(
                    statics,
                    12, // EncodeToHexString
                    buf as u64,
                    &mut hex_h as *mut usize as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(hstring_to_rust(hex_h), "000102030405060708090a0b0c0d0e0f");

            // GenerateRandom(32)
            let mut rnd_buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    statics,
                    7, // GenerateRandom
                    32,
                    &mut rnd_buf as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            let mut rnd_len: u32 = 0;
            assert_eq!(
                com_call_slot(rnd_buf, 7, &mut rnd_len as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(rnd_len, 32);

            WindowsDeleteString(b64_h);
            WindowsDeleteString(hex_h);
            com_call_release(rnd_buf);
            com_call_release(buf2);
            com_call_release(buf);
            com_call_release(statics);
            com_call_release(factory);
        }
    }

    #[test]
    fn hash_algorithm_provider_and_key_credential_manager() {
        unsafe {
            // HashAlgorithmProvider::OpenAlgorithm("SHA256")
            let pname = rust_to_hstring(CLASS_HASH_PROVIDER).unwrap();
            let mut pfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(pname, &mut pfac), S_OK);
            WindowsDeleteString(pname);

            let mut pstat: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(pfac, &IID_IHashAlgorithmProviderStatics, &mut pstat),
                S_OK
            );

            let sha256_h = rust_to_hstring("SHA256").unwrap();
            let mut prov: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    pstat,
                    6, // OpenAlgorithm
                    sha256_h as u64,
                    &mut prov as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            WindowsDeleteString(sha256_h);

            let mut hlen: u32 = 0;
            assert_eq!(
                com_call_slot(prov, 7, &mut hlen as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(hlen, 32);

            // One-shot HashData("abc") -> NIST SHA-256 test vector
            let abc_buf = create_ibuffer(b"abc".to_vec());
            let mut digest_buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    prov,
                    8, // HashData
                    abc_buf as u64,
                    &mut digest_buf as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            let digest_bytes = read_ibuffer_bytes(digest_buf).unwrap();
            assert_eq!(
                encode_hex_lower(&digest_bytes),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            );

            // Streaming CryptographicHash: Append("a") + Append("bc") -> same SHA-256 digest
            let mut hash_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(prov, 9, &mut hash_obj as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            let buf_a = create_ibuffer(b"a".to_vec());
            let buf_bc = create_ibuffer(b"bc".to_vec());
            assert_eq!(com_call_slot(hash_obj, 6, buf_a as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(hash_obj, 6, buf_bc as u64, 0, 0), S_OK);
            let mut stream_digest: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    hash_obj,
                    7,
                    &mut stream_digest as *mut *mut c_void as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                read_ibuffer_bytes(stream_digest).unwrap(),
                digest_bytes
            );

            com_call_release(stream_digest);
            com_call_release(buf_bc);
            com_call_release(buf_a);
            com_call_release(hash_obj);
            com_call_release(digest_buf);
            com_call_release(abc_buf);
            com_call_release(prov);
            com_call_release(pstat);
            com_call_release(pfac);

            // KeyCredentialManager::IsSupportedAsync -> Completed with FALSE
            let kname = rust_to_hstring(CLASS_KEY_CRED_MGR).unwrap();
            let mut kfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(kname, &mut kfac), S_OK);
            WindowsDeleteString(kname);

            let mut kstat: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(kfac, &IID_IKeyCredentialManagerStatics, &mut kstat),
                S_OK
            );
            let mut op: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(kstat, 6, &mut op as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            let mut supported: u8 = 1;
            assert_eq!(
                com_call_slot(op, 8, &mut supported as *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(supported, 0);

            com_call_release(op);
            com_call_release(kstat);
            com_call_release(kfac);

            // HashAlgorithmNames statics (slots 6..=10: MD5, SHA1, SHA256, SHA384, SHA512)
            let hname = rust_to_hstring(CLASS_HASH_NAMES).unwrap();
            let mut hfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(hname, &mut hfac), S_OK);
            WindowsDeleteString(hname);
            let mut hstat: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(hfac, &IID_IHashAlgorithmNamesStatics, &mut hstat),
                S_OK
            );
            for (slot, expected) in [
                (6usize, "MD5"),
                (7, "SHA1"),
                (8, "SHA256"),
                (9, "SHA384"),
                (10, "SHA512"),
            ] {
                let mut alg_h: usize = 0;
                assert_eq!(
                    com_call_slot(hstat, slot, &mut alg_h as *mut usize as u64, 0, 0),
                    S_OK
                );
                assert_eq!(hstring_to_rust(alg_h), expected);
                WindowsDeleteString(alg_h);
            }
            com_call_release(hstat);
            com_call_release(hfac);
        }
    }

    #[test]
    fn exports_present_in_cryptowinrt_table() {
        for name in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
        ] {
            assert!(
                crate::lookup("cryptowinrt.dll", name).is_some(),
                "missing cryptowinrt.dll export {name}"
            );
        }
    }
}
