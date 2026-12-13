//! Usage registration and the HTTPS default-data callback pair. See
//! register.c WINTRUST_RegisterHttpsProv and wintrust.h
//! PFN_ALLOCANDFILLDEFUSAGE, PFN_FREEDEFUSAGE, CRYPT_PROVIDER_DEFUSAGE.

use super::*;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    LazyLock,
};

const HTTPS_USAGES: [&str; 4] = [
    "1.3.6.1.5.5.7.3.1",
    "1.3.6.1.5.5.7.3.2",
    "1.3.6.1.4.1.311.10.3.3",
    "2.16.840.1.113730.4.1",
];
const CODE_SIGNING: &str = "1.3.6.1.5.5.7.3.3";
const ALLOC: &str = "SoftpubLoadDefUsageCallData";
const FREE: &str = "SoftpubFreeDefUsageCallData";
const LOAD_VALUE: &str = "CallbackAllocFunction";
const FREE_VALUE: &str = "CallbackFreeFunction";
const NOT_FOUND: u32 = 0x8009_2004; // CRYPT_E_NOT_FOUND
static DEFAULTS: AtomicBool = AtomicBool::new(true);

fn usage_path(oid: &str) -> String {
    format!(r"{TRUST}\Usages\{oid}")
}

unsafe fn usage_oid(oid: *const u8) -> Result<String> {
    let text = Guest::new(oid).ascii(256)?;
    if text.is_empty() || text.contains(['/', '\\']) || matches!(text.as_str(), "." | "..") {
        return Err(INVALID);
    }
    Ok(text)
}

pub(super) fn configure(install: bool) -> Result<()> {
    for oid in HTTPS_USAGES.into_iter().chain([CODE_SIGNING]) {
        let path = usage_path(oid);
        let action = if oid == CODE_SIGNING {
            WINTRUST_ACTION_GENERIC_VERIFY_V2
        } else {
            HTTPSPROV_ACTION
        };
        if install {
            let key = Key::open(HKLM, &path, true)?;
            key.set_string("DefaultId", &guid(&action))?;
            if action == HTTPSPROV_ACTION {
                key.set_string("$DLL", TRUST_DLL)?;
                key.set_string(LOAD_VALUE, ALLOC)?;
                key.set_string(FREE_VALUE, FREE)?;
            }
        } else if let Ok(key) = Key::open(HKLM, &path, false) {
            // Leave guest replacements alone.
            if key
                .string("DefaultId")?
                .eq_ignore_ascii_case(&guid(&action))
                && (action != HTTPSPROV_ACTION
                    || (key.string("$DLL")?.eq_ignore_ascii_case(TRUST_DLL)
                        && key.string(LOAD_VALUE)? == ALLOC
                        && key.string(FREE_VALUE)? == FREE))
            {
                drop(key);
                Key::delete(&path)?;
            }
        }
    }
    DEFAULTS.store(install, Ordering::Release);
    Ok(())
}

pub unsafe extern "win64" fn WintrustAddDefaultForUsage(
    oid: *const u8,
    definition: *const c_void,
) -> i32 {
    boolean((|| {
        let oid = usage_oid(oid)?;
        let definition = Guest::new(definition);
        if definition.u32(0)? != 40 {
            return Err(INVALID);
        }
        let action = definition.pointer(8)?.read::<16>(0)?;
        let dll = definition.pointer(16)?;
        let load = definition.pointer(24)?;
        let free = definition.pointer(32)?;
        let values = [
            ("$DLL", (dll.0 != 0).then(|| dll.wide()).transpose()?),
            (
                LOAD_VALUE,
                (load.0 != 0).then(|| load.ascii(1024)).transpose()?,
            ),
            (
                FREE_VALUE,
                (free.0 != 0).then(|| free.ascii(1024)).transpose()?,
            ),
            ("DefaultId", Some(guid(&action))),
        ];
        let key = Key::open(HKLM, &usage_path(&oid), true)?;
        let mut result = Ok(());
        for (name, value) in values {
            if let Some(value) = value {
                if let Err(error) = key.set_string(name, &value) {
                    result = Err(error);
                }
            }
        }
        result
    })())
}

fn usage(oid: &str) -> Result<(Guid, bool)> {
    let key = match Key::open(HKLM, &usage_path(oid), false) {
        Ok(key) => key,
        Err(err::ERROR_FILE_NOT_FOUND) if DEFAULTS.load(Ordering::Acquire) => {
            return if oid == CODE_SIGNING {
                Ok((WINTRUST_ACTION_GENERIC_VERIFY_V2, false))
            } else if HTTPS_USAGES.contains(&oid) {
                Ok((HTTPSPROV_ACTION, true))
            } else {
                Err(NOT_FOUND)
            }
        }
        Err(err::ERROR_FILE_NOT_FOUND) => return Err(NOT_FOUND),
        Err(error) => return Err(error),
    };
    let action = crate::misc::ole32::parse_guid_str(&key.string("DefaultId")?)
        .ok_or(err::ERROR_INVALID_DATA)?;
    match (key.string(LOAD_VALUE), key.string(FREE_VALUE)) {
        (Err(err::ERROR_FILE_NOT_FOUND), Err(err::ERROR_FILE_NOT_FOUND)) => Ok((action, false)),
        (Ok(load), Ok(free))
            if load == ALLOC
                && free == FREE
                && action == HTTPSPROV_ACTION
                && key.string("$DLL")?.eq_ignore_ascii_case(TRUST_DLL) =>
        {
            Ok((action, true))
        }
        _ => Err(err::ERROR_NOT_SUPPORTED),
    }
}

#[repr(C)]
struct HttpsPolicy {
    size: u32,
    auth_type: u32,
    checks: u32,
    name: usize,
}

struct UsageData {
    owner: Guest,
    oid: String,
    policy: Box<HttpsPolicy>,
}

static POLICIES: LazyLock<Mutex<HashMap<usize, UsageData>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

unsafe fn validate(out: Guest) -> Result<()> {
    if out.u32(0)? != 40 {
        return Err(INVALID);
    }
    out.span(40, true)
}

unsafe fn fill(out: Guest, oid: &str, action: Guid, https: bool) -> Result<()> {
    let mut policies = POLICIES.lock().unwrap();
    if policies.values().any(|p| p.owner == out) {
        return Err(INVALID);
    }
    let mut bytes = [0u8; 36];
    bytes[..16].copy_from_slice(&action);
    let extra = if https {
        if !HTTPS_USAGES.contains(&oid) {
            return Err(NOT_FOUND);
        }
        let policy = Box::new(HttpsPolicy {
            size: size_of::<HttpsPolicy>() as u32,
            auth_type: if oid == HTTPS_USAGES[1] { 1 } else { 2 },
            checks: 0,
            name: 0,
        });
        let ptr = std::ptr::from_ref(policy.as_ref()) as usize;
        bytes[20..28].copy_from_slice(&ptr.to_le_bytes());
        Some((
            ptr,
            UsageData {
                owner: out,
                oid: oid.to_owned(),
                policy,
            },
        ))
    } else {
        None
    };
    out.write(4, &bytes)?;
    if let Some((ptr, data)) = extra {
        policies.insert(ptr, data);
    }
    Ok(())
}

unsafe fn free(out: Guest, oid: &str) -> Result<()> {
    let ptr = out.pointer(24)?;
    if out.pointer(32)?.0 != 0 {
        return Err(INVALID);
    }
    if ptr.0 == 0 {
        return if usage(oid)?.1 { Err(INVALID) } else { Ok(()) };
    }
    let mut policies = POLICIES.lock().unwrap();
    let data = policies.get(&ptr.0).ok_or(INVALID)?;
    if data.owner != out
        || data.oid != oid
        || std::ptr::from_ref(data.policy.as_ref()) as usize != ptr.0
    {
        return Err(INVALID);
    }
    out.put_ptr(24, Guest(0))?;
    policies.remove(&ptr.0);
    Ok(())
}

pub unsafe extern "win64" fn WintrustGetDefaultForUsage(
    action: u32,
    oid: *const u8,
    output: *mut c_void,
) -> i32 {
    boolean((|| {
        let oid = usage_oid(oid)?;
        let out = Guest::new(output);
        validate(out)?;
        match action {
            1 => {
                let (guid, https) = usage(&oid)?;
                fill(out, &oid, guid, https)
            }
            2 => free(out, &oid),
            _ => Err(INVALID),
        }
    })())
}

pub unsafe extern "win64" fn SoftpubLoadDefUsageCallData(
    oid: *const u8,
    output: *mut c_void,
) -> i32 {
    boolean((|| {
        let oid = usage_oid(oid)?;
        let out = Guest::new(output);
        validate(out)?;
        fill(out, &oid, HTTPSPROV_ACTION, true)
    })())
}

pub unsafe extern "win64" fn SoftpubFreeDefUsageCallData(
    oid: *const u8,
    output: *mut c_void,
) -> i32 {
    boolean((|| {
        let oid = usage_oid(oid)?;
        let out = Guest::new(output);
        validate(out)?;
        if !HTTPS_USAGES.contains(&oid.as_str()) || out.pointer(24)?.0 == 0 {
            return Err(INVALID);
        }
        free(out, &oid)
    })())
}
