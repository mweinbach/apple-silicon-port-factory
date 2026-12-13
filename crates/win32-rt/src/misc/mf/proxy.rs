//! Manual/default-off IMFNetProxyLocator configuration from IPropertyStore.
//! See mfidl.h and "Proxy Locator Configuration Settings" on Microsoft Learn.
//! Detection is entirely in memory. No PAC scripts, host settings, registry
//! writes, DNS requests, sockets, or authentication are involved.

use std::ffi::c_void;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_helper, register_vtable_once, write_null_out,
    ComObj, Guid,
};
use crate::misc::mferror::{MF_E_NOT_INITIALIZED, MF_E_UNSUPPORTED_SCHEME};
use crate::misc::ole32::PropVariantClear;
use crate::strings::wide_vec_unaligned;
use crate::types::{BOOL, E_INVALIDARG, E_POINTER, HRESULT, S_FALSE, S_OK};

use super::check_hr;

type Object = *mut c_void;
type Locator = *mut ComObj<Inner>;
type Hr<T> = Result<T, HRESULT>;

const IID_LOCATOR: Guid = guid("e9cd0383-a268-4bb4-82de-658d53574d41");
const SETTINGS: Guid = guid("3cb1f287-0505-4c5d-ae71-0a556344efa1");
const HOSTNAME: Guid = guid("3cb1f284-0505-4c5d-ae71-0a556344efa1");
const PORT: Guid = guid("3cb1f288-0505-4c5d-ae71-0a556344efa1");
const BYPASS_FOR_LOCAL: Guid = guid("3cb1f286-0505-4c5d-ae71-0a556344efa1");
const EXCEPTIONS: Guid = guid("3cb1f285-0505-4c5d-ae71-0a556344efa1");
const MF_E_NET_UNSUPPORTED_CONFIGURATION: HRESULT = 0xc00d_4293u32 as HRESULT;
const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007au32 as HRESULT;

#[repr(C)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

struct Value([u8; 24]);

impl Drop for Value {
    fn drop(&mut self) {
        unsafe {
            PropVariantClear(self.0.as_mut_ptr());
        }
    }
}

impl Value {
    unsafe fn get(store: Object, fmtid: Guid) -> Hr<Self> {
        let key = PropertyKey { fmtid, pid: 0 };
        let mut value = Self([0; 24]);
        check_hr(com_call_slot(
            store,
            5,
            &key as *const PropertyKey as u64,
            value.0.as_mut_ptr() as u64,
            0,
        ))?;
        Ok(value)
    }

    fn tag(&self) -> u16 {
        u16::from_le_bytes([self.0[0], self.0[1]])
    }

    fn integer(&self) -> Hr<Option<i32>> {
        match self.tag() {
            0 => Ok(None),
            3 => Ok(Some(i32::from_le_bytes(self.0[8..12].try_into().unwrap()))),
            _ => Err(E_INVALIDARG),
        }
    }

    unsafe fn string(&self) -> Hr<Option<String>> {
        match self.tag() {
            0 => Ok(None),
            31 => {
                let ptr = self.0.as_ptr().add(8).cast::<*const u16>().read_unaligned();
                text(ptr).map(Some)
            }
            _ => Err(E_INVALIDARG),
        }
    }
}

unsafe fn text(ptr: *const u16) -> Hr<String> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    String::from_utf16(&wide_vec_unaligned(ptr)).map_err(|_| E_INVALIDARG)
}

fn host_name(input: &str) -> Hr<String> {
    let host = input.strip_suffix('.').unwrap_or(input);
    let literal = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(address) = literal.parse::<IpAddr>() {
        return Ok(address.to_string());
    }
    // Hostname properties are not URLs. Never treat credentials, PAC URLs,
    // embedded ports or malformed host names as a manual proxy endpoint.
    if host.is_empty()
        || host.split('.').any(|label| label.is_empty())
        || host.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '/' | '\\' | ':' | '?' | '#' | '@' | ';' | '[' | ']' | '*'
                )
        })
    {
        return Err(E_INVALIDARG);
    }
    Ok(host.to_ascii_lowercase())
}

struct Manual {
    endpoint: Vec<u16>,
    bypass_local: bool,
    exceptions: Vec<String>,
}

impl Manual {
    fn bypass(&self, host: &str) -> bool {
        if host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
            return true;
        }
        let local = !host.contains(['.', ':']);
        if self.bypass_local && local {
            return true;
        }
        self.exceptions.iter().any(|rule| {
            if rule == "<local>" {
                return local;
            }
            if rule == "*" {
                return true;
            }
            if let Some(suffix) = rule.strip_prefix("*.") {
                return host
                    .strip_suffix(suffix)
                    .is_some_and(|p| p.len() > 1 && p.ends_with('.'));
            }
            host == rule
        })
    }
}

struct Configuration {
    protocol: String,
    manual: Option<Manual>,
    // Share the latest proxy result with clones of this configuration only.
    // A failed manual route must not silently fall back to a direct connection.
    last_proxy_result: Mutex<HRESULT>,
}

impl Configuration {
    unsafe fn read(protocol: *const u16, store: Object) -> Hr<Self> {
        let protocol = text(protocol)?.to_ascii_lowercase();
        if !matches!(protocol.as_str(), "http" | "https" | "httpd") {
            return Err(MF_E_UNSUPPORTED_SCHEME);
        }
        let mode = if store.is_null() {
            None
        } else {
            Value::get(store, SETTINGS)?.integer()?
        };
        let manual = match mode {
            Some(0) => None, // MFNET_PROXYSETTING_NONE
            Some(1) => {
                let host = Value::get(store, HOSTNAME)?.string()?.ok_or(E_INVALIDARG)?;
                let host = host_name(&host)?;
                let port = Value::get(store, PORT)?.integer()?.ok_or(E_INVALIDARG)?;
                if !(1..=65535).contains(&port) {
                    return Err(E_INVALIDARG);
                }
                let name = if host.contains(':') {
                    format!("[{host}]:{port}")
                } else {
                    format!("{host}:{port}")
                };
                let bypass_local =
                    Value::get(store, BYPASS_FOR_LOCAL)?.integer()?.unwrap_or(0) != 0;
                let exceptions = Value::get(store, EXCEPTIONS)?
                    .string()?
                    .unwrap_or_default()
                    .split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.trim_end_matches('.').to_ascii_lowercase())
                    .collect();
                Some(Manual {
                    endpoint: name.encode_utf16().chain([0]).collect(),
                    bypass_local,
                    exceptions,
                })
            }
            Some(2 | 3) | None => {
                log::warn!(target: "mf", "MFCreateProxyLocator requires explicit direct or manual settings, automatic and browser proxy discovery are unsupported");
                return Err(MF_E_NET_UNSUPPORTED_CONFIGURATION);
            }
            _ => return Err(E_INVALIDARG),
        };
        Ok(Self {
            protocol,
            manual,
            last_proxy_result: Mutex::new(S_OK),
        })
    }
}

#[derive(Default, Clone, Copy)]
enum Position {
    #[default]
    Idle,
    Direct,
    Proxy,
    End,
}

struct Inner {
    config: Arc<Configuration>,
    position: Mutex<Position>,
}

unsafe extern "win64" fn query(this: Locator, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_helper(this, iid, out, &[IID_LOCATOR])
}

unsafe extern "win64" fn first(
    this: Locator,
    host: *const u16,
    url: *const u16,
    reserved: BOOL,
) -> HRESULT {
    if reserved != 0 {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut position = inner.position.lock().unwrap_or_else(|e| e.into_inner());
    *position = Position::Idle;
    let host = match text(host).and_then(|s| host_name(&s)) {
        Ok(host) => host,
        Err(hr) => return hr,
    };
    let url = match text(url) {
        Ok(url) => url,
        Err(hr) => return hr,
    };
    let Some((scheme, remainder)) = url.split_once("://") else {
        return E_INVALIDARG;
    };
    if !scheme.eq_ignore_ascii_case(&inner.config.protocol) {
        return MF_E_UNSUPPORTED_SCHEME;
    }
    let authority = remainder.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return E_INVALIDARG;
    }
    let name = if authority.starts_with('[') {
        match authority.find(']') {
            Some(end) => &authority[..=end],
            None => return E_INVALIDARG,
        }
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    if host_name(name).as_deref() != Ok(host.as_str()) {
        return E_INVALIDARG;
    }
    if inner
        .config
        .manual
        .as_ref()
        .is_some_and(|manual| !manual.bypass(&host))
    {
        let last = *inner
            .config
            .last_proxy_result
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if last < 0 {
            return last;
        }
        *position = Position::Proxy;
    } else {
        *position = Position::Direct;
    }
    S_OK
}

unsafe extern "win64" fn next(this: Locator) -> HRESULT {
    let mut position = ComObj::inner(this)
        .position
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if matches!(*position, Position::Idle) {
        return MF_E_NOT_INITIALIZED;
    }
    // A manual configuration describes exactly one endpoint.
    *position = Position::End;
    S_FALSE
}

unsafe extern "win64" fn register(this: Locator, status: HRESULT) -> HRESULT {
    let inner = ComObj::inner(this);
    let position = *inner.position.lock().unwrap_or_else(|e| e.into_inner());
    match position {
        Position::Idle | Position::End => MF_E_NOT_INITIALIZED,
        Position::Proxy => {
            *inner
                .config
                .last_proxy_result
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = status;
            S_OK
        }
        // Direct connections have no proxy to mark as unavailable.
        Position::Direct => S_OK,
    }
}

unsafe extern "win64" fn current(this: Locator, buffer: *mut u16, chars: *mut u32) -> HRESULT {
    if chars.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let position = *inner.position.lock().unwrap_or_else(|e| e.into_inner());
    let value: &[u16] = match (position, &inner.config.manual) {
        (Position::Proxy, Some(proxy)) => &proxy.endpoint,
        (Position::Direct, _) => &[0],
        _ => return MF_E_NOT_INITIALIZED,
    };
    let capacity = if buffer.is_null() {
        0
    } else {
        chars.read_unaligned()
    };
    chars.write_unaligned(value.len() as u32);
    if buffer.is_null() || (capacity as usize) < value.len() {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(
        value.as_ptr().cast::<u8>(),
        buffer.cast::<u8>(),
        value.len() * 2,
    );
    S_OK
}

unsafe extern "win64" fn duplicate(this: Locator, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let position = *inner.position.lock().unwrap_or_else(|e| e.into_inner());
    out.write_unaligned(allocate(inner.config.clone(), position));
    S_OK
}

fn allocate(config: Arc<Configuration>, position: Position) -> Object {
    static VT: OnceLock<[usize; 8]> = OnceLock::new();
    let vtable = register_vtable_once(&VT, || {
        [
            query as *const () as usize,
            com_add_ref::<Inner> as *const () as usize,
            com_release::<Inner> as *const () as usize,
            first as *const () as usize,
            next as *const () as usize,
            register as *const () as usize,
            current as *const () as usize,
            duplicate as *const () as usize,
        ]
    });
    ComObj::new(
        vtable,
        Inner {
            config,
            position: Mutex::new(position),
        },
    )
    .cast()
}

pub(super) unsafe fn create(protocol: *const u16, store: Object, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match Configuration::read(protocol, store) {
        Ok(config) => {
            out.write_unaligned(allocate(Arc::new(config), Position::Idle));
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests;
