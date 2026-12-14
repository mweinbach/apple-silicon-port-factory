//! Local OID function sets and software publisher / catalog object codecs.
//! Adapted from Wine 12.0-rc2 dlls/crypt32/{oid,encode,decode}.c,
//! dlls/wintrust/register.c and include/{wincrypt,wintrust}.h. Copyright
//! 2002 Mike McCormack for CodeWeavers, 2005-2009 Juan Lang,
//! 2006 Paul Vriens and 2018 Dmitry Timoshkov. LGPL-2.1-or-later.
//!
//! Only built-in codecs and addresses installed in this process participate.
//! No provider DLL is loaded and no host registry is accessed.

use super::{crypt_error, guest_readable, guest_writable, headers::valid_callback};
use crate::handles::HandleTable;
use crate::misc::wintrust;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex};

pub(super) mod defaults;
pub(super) mod registry;

const ENCODE: &[u8] = b"cryptdllencodeobject";
const DECODE: &[u8] = b"cryptdlldecodeobject";
const ENCODE_EX: &[u8] = b"cryptdllencodeobjectex";
const DECODE_EX: &[u8] = b"cryptdlldecodeobjectex";
const FORMAT: &[u8] = b"cryptdllformatobject";
const ALLOC: u32 = 0x8000;
const LPTR: u32 = 0x40; // LMEM_FIXED | LMEM_ZEROINIT

type Encoder = unsafe extern "win64" fn(u32, LPCSTR, *const c_void, *mut u8, *mut u32) -> BOOL;
type Decoder =
    unsafe extern "win64" fn(u32, LPCSTR, *const u8, u32, u32, *mut c_void, *mut u32) -> BOOL;

struct Provider {
    encoder: Encoder,
    decoder: Decoder,
    encode_name: &'static str,
    decode_name: &'static str,
}

// Dotted strings and numeric structure identifiers are separate WinTrust
// registrations. Only the real codecs available here are enumerable.
const REGISTRATIONS: &[(u16, &[u8])] = &[
    (2000, b"1.3.6.1.4.1.311.2.1.10"),
    (2001, b"1.3.6.1.4.1.311.2.1.26"),
    (2002, b"1.3.6.1.4.1.311.2.1.27"),
    (2003, b"1.3.6.1.4.1.311.2.1.4"),
    (2004, b"1.3.6.1.4.1.311.2.1.15"),
    (2005, b"1.3.6.1.4.1.311.2.1.28"),
    (2006, b"1.3.6.1.4.1.311.2.1.11"),
    (2007, b"1.3.6.1.4.1.311.2.1.12"),
    (2008, b"1.3.6.1.4.1.311.2.1.25"),
    (2009, b"1.3.6.1.4.1.311.2.1.20"),
    (2130, b"1.3.6.1.4.1.311.2.1.30"),
    (2221, b"1.3.6.1.4.1.311.12.2.1"),
    (2222, b"1.3.6.1.4.1.311.12.2.2"),
];

#[derive(PartialEq, Eq)]
enum Key {
    Number(u16),
    Text(Vec<u8>),
}

// The function set name and text OIDs use an ASCII-case-insensitive match.
// Bound each walk, validate new pages, and stop reading at the first NUL.
pub(super) unsafe fn text(ptr: LPCSTR) -> Result<Vec<u8>, u32> {
    text_bounded(ptr, crate::strings::DEFAULT_MAX_STR_LEN)
}

pub(super) unsafe fn text_bounded(ptr: LPCSTR, limit: usize) -> Result<Vec<u8>, u32> {
    if ptr.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut bytes = Vec::new();
    let mut end = 0;
    for i in 0..limit {
        let at = ptr.wrapping_add(i);
        let address = at as usize;
        if address >= end {
            let left = 4096 - address % 4096;
            if !guest_readable(at, left) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            end = address
                .checked_add(left)
                .ok_or(err::ERROR_INVALID_PARAMETER)?;
        }
        let next = at.read();
        if next == 0 {
            return Ok(bytes);
        }
        bytes.push(next.to_ascii_lowercase());
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

impl Key {
    unsafe fn read(ptr: LPCSTR) -> Result<Self, u32> {
        if let Ok(number) = u16::try_from(ptr as usize) {
            Ok(Self::Number(number))
        } else {
            text(ptr).map(Self::Text)
        }
    }

    // Alternate names, distribution points and issuing distribution points
    // share Win64 GeneralNames fields and IA5 error-position reporting.
    fn name_type(&self) -> Option<usize> {
        use super::asn1::X509_ALTERNATE_NAME;
        use super::decode::{X509_CRL_DIST_POINTS, X509_ISSUING_DIST_POINT};

        match self {
            Self::Number(n) => match *n as usize {
                id @ (X509_ALTERNATE_NAME | X509_CRL_DIST_POINTS | X509_ISSUING_DIST_POINT) => {
                    Some(id)
                }
                _ => None,
            },
            Self::Text(text) => match text.as_slice() {
                b"2.5.29.17" | b"2.5.29.18" => Some(X509_ALTERNATE_NAME),
                b"2.5.29.28" => Some(X509_ISSUING_DIST_POINT),
                b"2.5.29.31" => Some(X509_CRL_DIST_POINTS),
                _ => None,
            },
        }
    }

    // Wine's CRYPT_GetBuiltinEncoder/Decoder take precedence over installed
    // callbacks, including when the built-in codec rejects the supplied DER.
    // Keep this set in sync with asn1::encode_x509_object and
    // decode::decode_x509_object. Unknown types need no ASN.1 parsing before
    // dispatch. An installed decoder can accept an arbitrary byte format.
    fn builtin(&self, encoding: u32, decode: bool) -> bool {
        use super::asn1::*;
        use super::decode::*;

        if encoding & (X509_ASN_ENCODING | PKCS_7_ASN_ENCODING) == 0 {
            return false;
        }
        if self.name_type().is_some() {
            return true;
        }
        match self {
            Self::Text(value) => match value.as_slice() {
                b"2.5.29.14" | b"2.5.29.15" | b"2.5.29.19" | b"2.5.29.35" | b"2.5.29.37" => true,
                b"2.5.29.32" | b"1.3.6.1.5.5.7.1.1" | b"1.3.6.1.5.5.7.1.11" => decode,
                _ => false,
            },
            Self::Number(value) => match *value as usize {
                X509_CERT
                | X509_CERT_TO_BE_SIGNED
                | X509_EXTENSIONS
                | X509_ANY_STRING
                | X509_NAME
                | X509_PUBLIC_KEY_INFO
                | X509_KEY_USAGE
                | X509_BASIC_CONSTRAINTS2
                | PKCS_UTC_TIME
                | RSA_CSP_PUBLICKEYBLOB
                | X509_UNICODE_NAME
                | PKCS_ATTRIBUTE
                | X509_UNICODE_ANY_STRING
                | X509_OCTET_STRING
                | X509_BITS
                | X509_INTEGER
                | X509_MULTI_BYTE_INTEGER
                | X509_ENUMERATED
                | X509_CHOICE_OF_TIME
                | X509_AUTHORITY_KEY_ID2
                | PKCS_CONTENT_INFO
                | X509_SEQUENCE_OF_ANY
                | X509_ENHANCED_KEY_USAGE
                | X509_MULTI_BYTE_UINT
                | X509_ECC_SIGNATURE
                | PKCS_ATTRIBUTES
                | CNG_RSA_PUBLIC_KEY_BLOB
                | X509_OBJECT_IDENTIFIER
                | X509_ALGORITHM_IDENTIFIER => true,
                X509_CERT_CRL_TO_BE_SIGNED
                | X509_AUTHORITY_KEY_ID
                | X509_BASIC_CONSTRAINTS
                | X509_CERT_POLICIES
                | X509_AUTHORITY_INFO_ACCESS
                | X509_DSS_SIGNATURE
                | PKCS_PRIVATE_KEY_INFO
                | PKCS_ENCRYPTED_PRIVATE_KEY_INFO
                | PKCS7_SIGNER_INFO => decode,
                _ => false,
            },
        }
    }

    fn provider(&self, encoding: u32) -> Option<Provider> {
        if encoding & 0xffff != 1 {
            return None;
        }
        let number = match self {
            Self::Number(value) => *value,
            Self::Text(value) => {
                if let Some(number) = value.strip_prefix(b"#") {
                    std::str::from_utf8(number).ok()?.parse::<u16>().ok()?
                } else {
                    REGISTRATIONS
                        .iter()
                        .find(|(_, oid)| *oid == value.as_slice())?
                        .0
                }
            }
        };
        macro_rules! pair {
            ($encoder:ident, $decoder:ident) => {
                Provider {
                    encoder: wintrust::$encoder,
                    decoder: wintrust::$decoder,
                    encode_name: stringify!($encoder),
                    decode_name: stringify!($decoder),
                }
            };
        }
        Some(match number {
            2000 => pair!(WVTAsn1SpcSpAgencyInfoEncode, WVTAsn1SpcSpAgencyInfoDecode),
            2001 => pair!(
                WVTAsn1SpcMinimalCriteriaInfoEncode,
                WVTAsn1SpcMinimalCriteriaInfoDecode
            ),
            2002 => pair!(
                WVTAsn1SpcFinancialCriteriaInfoEncode,
                WVTAsn1SpcFinancialCriteriaInfoDecode
            ),
            2003 => pair!(
                WVTAsn1SpcIndirectDataContentEncode,
                WVTAsn1SpcIndirectDataContentDecode
            ),
            2004 => pair!(WVTAsn1SpcPeImageDataEncode, WVTAsn1SpcPeImageDataDecode),
            2005 | 2008 | 2009 => pair!(WVTAsn1SpcLinkEncode, WVTAsn1SpcLinkDecode),
            2006 => pair!(WVTAsn1SpcStatementTypeEncode, WVTAsn1SpcStatementTypeDecode),
            2007 => pair!(WVTAsn1SpcSpOpusInfoEncode, WVTAsn1SpcSpOpusInfoDecode),
            2130 => pair!(WVTAsn1SpcSigInfoEncode, WVTAsn1SpcSigInfoDecode),
            2221 => pair!(WVTAsn1CatNameValueEncode, WVTAsn1CatNameValueDecode),
            2222 => pair!(WVTAsn1CatMemberInfoEncode, WVTAsn1CatMemberInfoDecode),
            _ => return None,
        })
    }
}

struct Entry {
    encoding: u16,
    key: Key,
    address: usize,
}

struct FunctionSet {
    name: Vec<u8>,
    installed: Vec<Entry>,
}

impl FunctionSet {
    fn find(&self, encoding: u32, key: &Key) -> Option<usize> {
        self.installed
            .iter()
            .find(|entry| entry.encoding == encoding as u16 && entry.key == *key)
            .map(|entry| entry.address)
    }
}

// Function sets persist for the life of the process. Addresses resolved from
// the built-in registration table have a separate, releasable reference.
static NAMES: LazyLock<Mutex<HashMap<Vec<u8>, usize>>> = LazyLock::new(Mutex::default);
static SETS: HandleTable<FunctionSet> = HandleTable::new(0x5600_0001, 1);
static ADDRESSES: HandleTable<Option<defaults::Cursor>> = HandleTable::new(0x5700_0001, 1);

// Never hold the name or address table lock across a guest call. A codec
// can query or install more functions from inside the callback.
fn installed(group: &[u8], encoding: u32, key: &Key) -> Option<usize> {
    let handle = NAMES.lock().unwrap().get(group).copied()?;
    SETS.with(handle, |set| set.find(encoding, key)).flatten()
}

fn intern(name: Vec<u8>) -> usize {
    let mut names = NAMES.lock().unwrap();
    *names.entry(name).or_insert_with_key(|name| {
        SETS.insert(FunctionSet {
            name: name.clone(),
            installed: Vec::new(),
        })
    })
}

pub(super) unsafe fn init(name: LPCSTR) -> *mut c_void {
    match text(name) {
        Ok(name) => intern(name) as *mut c_void,
        Err(code) => {
            crate::teb::set_last_error(code);
            null_mut()
        }
    }
}

#[repr(C)]
struct GuestEntry {
    oid: LPCSTR,
    address: usize,
}
const _: () = assert!(size_of::<GuestEntry>() == 16);

pub(super) unsafe fn install(
    encoding: u32,
    name: LPCSTR,
    count: u32,
    entries: *const c_void,
    flags: u32,
) -> BOOL {
    let entries = entries.cast::<GuestEntry>();
    if flags & !1 != 0 || !guest_readable(entries, count as usize) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let name = match text(name) {
        Ok(name) => name,
        Err(code) => return crypt_error(code),
    };
    let mut batch = Vec::new();
    for i in 0..count as usize {
        let entry = entries.add(i).read_unaligned();
        if entry.address == 0 {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        }
        let key = match Key::read(entry.oid) {
            Ok(key) => key,
            Err(code) => return crypt_error(code),
        };
        batch.push(Entry {
            encoding: encoding as u16,
            key,
            address: entry.address,
        });
    }
    let handle = intern(name);
    SETS.with_mut(handle, |set| {
        if flags & 1 != 0 {
            set.installed.splice(0..0, batch);
        } else {
            set.installed.extend(batch);
        }
        TRUE
    })
    .unwrap_or_else(|| crypt_error(err::ERROR_INVALID_HANDLE))
}

pub(super) unsafe fn address(
    handle: *mut c_void,
    encoding: u32,
    oid: LPCSTR,
    flags: u32,
    output: *mut *mut c_void,
    reference: *mut *mut c_void,
) -> BOOL {
    if flags & !1 != 0 || !guest_writable(output, 1) || !guest_writable(reference, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    output.write_unaligned(null_mut());
    let key = match Key::read(oid) {
        Ok(key) => key,
        Err(code) => return crypt_error(code),
    };
    let Some((installed, name)) = SETS.with(handle as usize, |set| {
        (set.find(encoding, &key), set.name.clone())
    }) else {
        return crypt_error(err::ERROR_INVALID_HANDLE);
    };
    // Wine's installed-in-process path returns the caller's VA verbatim.
    // Never register a guest-supplied callback as a native function.
    if let Some(address) = installed {
        reference.write_unaligned(null_mut());
        output.write_unaligned(address as *mut c_void);
        return TRUE;
    }
    // CRYPT_GET_INSTALLED_OID_FUNC_FLAG explicitly excludes registered
    // DLLs (Microsoft CryptGetOIDFunctionAddress, dwFlags).
    if flags & 1 != 0 {
        return crypt_error(err::ERROR_FILE_NOT_FOUND);
    }
    let Some(provider) = registry::provider(&name, encoding, &key) else {
        return crypt_error(err::ERROR_FILE_NOT_FOUND);
    };
    let function = if name == ENCODE {
        provider.encoder as *const () as usize
    } else if name == DECODE {
        provider.decoder as *const () as usize
    } else {
        return crypt_error(err::ERROR_FILE_NOT_FOUND);
    };
    crate::register_native_va(function as u64, function);
    let token = ADDRESSES.insert(None);
    reference.write_unaligned(token as *mut c_void);
    output.write_unaligned(function as *mut c_void);
    TRUE
}

pub(super) fn release(reference: *mut c_void, flags: u32) -> BOOL {
    if flags != 0 {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    if reference.is_null() || ADDRESSES.remove(reference as usize).is_some() {
        TRUE
    } else {
        crypt_error(err::ERROR_INVALID_HANDLE)
    }
}

pub(super) unsafe fn wide_matches(input: LPCWSTR, key: &[u8]) -> bool {
    guest_readable(input, key.len() + 1)
        && key.iter().copied().chain([0]).enumerate().all(|(i, b)| {
            let unit = input.add(i).read_unaligned();
            unit < 128 && (unit as u8).eq_ignore_ascii_case(&b)
        })
}

pub(super) unsafe fn value(
    encoding: u32,
    name: LPCSTR,
    oid: LPCSTR,
    field: LPCWSTR,
    value_type: *mut u32,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    if name.is_null()
        || field.is_null()
        || oid.is_null()
        || !guest_writable(size, 1)
        || (!value_type.is_null() && !guest_writable(value_type, 1))
    {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let key = match Key::read(oid) {
        Ok(key) => key,
        Err(code) => return crypt_error(code),
    };
    let Some(provider) = key.provider(encoding) else {
        return registry::value(encoding, name, &key, field, value_type, output, size);
    };
    let function = match text(name) {
        Ok(name) if name == ENCODE => provider.encode_name,
        Ok(name) if name == DECODE => provider.decode_name,
        Err(code) => return crypt_error(code),
        _ => return registry::value(encoding, name, &key, field, value_type, output, size),
    };
    let label = if wide_matches(field, b"Dll") {
        "WINTRUST.DLL"
    } else if wide_matches(field, b"FuncName") {
        function
    } else {
        return crypt_error(err::ERROR_FILE_NOT_FOUND);
    };
    let bytes = label
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    if !value_type.is_null() {
        value_type.write_unaligned(1); // REG_SZ
    }
    super::store::write_bytes(&bytes, output, size)
}

// CryptEnumOIDFunction enumerates persisted registrations, not the
// transient addresses passed to CryptInstallOIDFunctionAddress. Emit the
// two REG_SZ fields in CryptRegisterOIDFunction's order from oid.c. The
// Win32 callback sees a string such as "#2002" even for a numeric filter.
pub(super) unsafe fn enumerate(
    encoding: u32,
    name: LPCSTR,
    oid: LPCSTR,
    flags: u32,
    arg: *mut c_void,
    callback: usize,
) -> BOOL {
    if flags != 0 || !valid_callback(callback) || encoding == 0 {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let wanted_name = if name.is_null() {
        None
    } else {
        match text(name) {
            Ok(value) => Some(value),
            Err(error) => return crypt_error(error),
        }
    };
    let wanted_key = if oid.is_null() {
        None
    } else {
        match Key::read(oid) {
            Ok(key) => Some(key),
            Err(error) => return crypt_error(error),
        }
    };
    match registry::enumerate(encoding, wanted_name.as_deref(), wanted_key.as_ref(), arg, callback) {
        Err(code) => return crypt_error(code),
        Ok(FALSE) => return FALSE,
        _ => {}
    }
    if encoding != u32::MAX && encoding & 0xffff != 1 {
        return TRUE;
    }
    let field_func = crate::strings::to_wide_z("FuncName");
    let field_dll = crate::strings::to_wide_z("Dll");
    let dll = crate::strings::to_wide_z("WINTRUST.DLL");
    let field_names = [field_func.as_ptr(), field_dll.as_ptr()];
    let types = [1u32, 1u32];
    for &(number, dotted) in REGISTRATIONS {
        let Some(provider) = Key::Number(number).provider(1) else {
            continue;
        };
        for (group, name, function) in [
            (ENCODE, c"CryptDllEncodeObject", provider.encode_name),
            (DECODE, c"CryptDllDecodeObject", provider.decode_name),
        ] {
            if wanted_name.as_ref().is_some_and(|filter| filter != group) {
                continue;
            }
            let symbol = crate::strings::to_wide_z(function);
            let values = [symbol.as_ptr().cast::<u8>(), dll.as_ptr().cast::<u8>()];
            let sizes = [(symbol.len() * 2) as u32, (dll.len() * 2) as u32];
            for numeric in [false, true] {
                let mut key = if numeric {
                    format!("#{number}").into_bytes()
                } else {
                    dotted.to_vec()
                };
                if let Some(filter) = &wanted_key {
                    let matched = match filter {
                        Key::Number(id) => numeric && *id == number,
                        Key::Text(bytes) => bytes == &key,
                    };
                    if !matched {
                        continue;
                    }
                }
                key.push(0);
                let Some(result) = crate::call_guest9(
                    callback,
                    [
                        1,
                        name.as_ptr() as u64,
                        key.as_ptr() as u64,
                        2,
                        types.as_ptr() as u64,
                        field_names.as_ptr() as u64,
                        values.as_ptr() as u64,
                        sizes.as_ptr() as u64,
                        arg as u64,
                    ],
                ) else {
                    return crypt_error(err::ERROR_NOT_SUPPORTED);
                };
                if result as i32 == FALSE {
                    return FALSE;
                }
            }
        }
    }
    TRUE
}

#[repr(C)]
struct Allocation {
    size: u32,
    alloc: usize,
    free: usize,
}
const _: () = assert!(size_of::<Allocation>() == 24);

// Ex callbacks own their allocation. The dispatcher only clears the output
// pointer slot and forwards the original parameters, flags and size.
unsafe fn prepare(flags: u32, output: *mut c_void, size: *mut u32) -> bool {
    if (output.is_null() && size.is_null()) || (!size.is_null() && !guest_writable(size, 1)) {
        return false;
    }
    if flags & ALLOC != 0 {
        let slot = output.cast::<*mut c_void>();
        if !guest_writable(slot, 1) {
            return false;
        }
        slot.write_unaligned(null_mut());
    }
    true
}

// Legacy codecs fill an existing caller buffer. For Ex with ALLOC, size
// first and publish the address only after the second pass succeeds.
// Wine 12.0-rc2 crypt32/{encode.c:104,decode.c:218} checks pfnAlloc and
// pfnFree independently. Decoding defaults to a zero-filled local block.
unsafe fn invoke(
    local_flags: u32,
    flags: u32,
    parameters: *const c_void,
    output: *mut c_void,
    size: *mut u32,
    mut call: impl FnMut(*mut c_void, *mut u32) -> BOOL,
) -> BOOL {
    if flags & ALLOC == 0 {
        return call(output, size);
    }
    let slot = output.cast::<*mut c_void>();
    let (alloc, free) = if parameters.is_null() {
        (0, 0)
    } else {
        let p = parameters.cast::<Allocation>();
        if !guest_readable(p, 1) {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        }
        let p = p.read_unaligned();
        if p.size as usize != size_of::<Allocation>()
            || (p.alloc != 0 && !valid_callback(p.alloc))
            || (p.free != 0 && !valid_callback(p.free))
        {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        }
        (p.alloc, p.free)
    };
    // A provider may intentionally write a size even on a failed sizing
    // pass (notably CRYPT_E_INVALID_IA5_STRING for an invalid SPC URL).
    let mut fallback = 0u32;
    let sizing = if size.is_null() {
        std::ptr::addr_of_mut!(fallback)
    } else {
        size
    };
    if call(null_mut(), sizing) == FALSE {
        return FALSE;
    }
    let mut needed = sizing.read_unaligned();
    let count = needed.max(1) as usize;
    let buffer = if alloc == 0 {
        crate::kernel32::memory::LocalAlloc(local_flags, count)
    } else {
        crate::call_guest8(alloc, count as u64, 0, 0, 0, 0, 0, 0, 0) as *mut c_void
    };
    if buffer.is_null() {
        return crypt_error(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let result = if guest_writable(buffer.cast::<u8>(), count) {
        call(buffer, &mut needed)
    } else {
        crypt_error(err::ERROR_INVALID_PARAMETER)
    };
    if !size.is_null() {
        size.write_unaligned(needed);
    }
    if result == FALSE {
        let error = crate::teb::last_error();
        if free == 0 {
            crate::kernel32::memory::LocalFree(buffer);
        } else {
            crate::call_guest8(free, buffer as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        return crypt_error(error);
    }
    slot.write_unaligned(buffer);
    TRUE
}

pub(super) unsafe fn encode(
    extended: bool,
    encoding: u32,
    oid: LPCSTR,
    info: *const c_void,
    flags: u32,
    parameters: *const c_void,
    output: *mut c_void,
    size: *mut u32,
) -> Option<BOOL> {
    let key = match Key::read(oid) {
        Ok(key) => key,
        Err(code) => return Some(crypt_error(code)),
    };
    if key.builtin(encoding, false) {
        let kind = key.name_type()?;
        if !prepare(flags, output, size) {
            return Some(crypt_error(err::ERROR_INVALID_PARAMETER));
        }
        let der = match super::distribution::encode(kind, info, size) {
            Ok(der) => der,
            Err(error) => return Some(crypt_error(error)),
        };
        return Some(invoke(
            0,
            flags,
            parameters,
            output,
            size,
            |buffer, count| super::store::write_bytes(&der, buffer.cast(), count),
        ));
    }
    let legacy = installed(ENCODE, encoding, &key);
    let provider = registry::provider(ENCODE, encoding, &key);
    // CryptEncodeObject prefers the legacy interface. CryptEncodeObjectEx
    // prefers the Ex interface, which handles its own allocation.
    if extended || (legacy.is_none() && provider.is_none()) {
        if let Some(callback) = installed(ENCODE_EX, encoding, &key) {
            if !prepare(flags, output, size) || !valid_callback(callback) {
                return Some(crypt_error(err::ERROR_INVALID_PARAMETER));
            }
            return Some(crate::call_guest8(
                callback,
                encoding as u64,
                oid as u64,
                info as u64,
                flags as u64,
                parameters as u64,
                output as u64,
                size as u64,
                0,
            ) as BOOL);
        }
    }
    if legacy.is_none() && provider.is_none() {
        return None;
    }
    if !prepare(flags, output, size) || legacy.is_some_and(|callback| !valid_callback(callback)) {
        return Some(crypt_error(err::ERROR_INVALID_PARAMETER));
    }
    Some(invoke(
        0,
        flags,
        parameters,
        output,
        size,
        |buffer, count| {
            if let Some(callback) = legacy {
                crate::call_guest8(
                    callback,
                    encoding as u64,
                    oid as u64,
                    info as u64,
                    buffer as u64,
                    count as u64,
                    0,
                    0,
                    0,
                ) as BOOL
            } else if let Some(provider) = &provider {
                (provider.encoder)(encoding, oid, info, buffer.cast(), count)
            } else {
                crypt_error(err::ERROR_FILE_NOT_FOUND)
            }
        },
    ))
}

pub(super) unsafe fn decode(
    encoding: u32,
    oid: LPCSTR,
    encoded: *const u8,
    len: u32,
    flags: u32,
    parameters: *const c_void,
    output: *mut c_void,
    size: *mut u32,
) -> Option<BOOL> {
    let key = match Key::read(oid) {
        Ok(key) => key,
        Err(code) => return Some(crypt_error(code)),
    };
    if key.builtin(encoding, true) {
        let kind = key.name_type()?;
        if len > 0x0400_0000 {
            return Some(crypt_error(0x8009_3104)); // CRYPT_E_ASN1_LARGE
        }
        if len == 0 || !guest_readable(encoded, len as usize) || !prepare(flags, output, size) {
            return Some(crypt_error(err::ERROR_INVALID_PARAMETER));
        }
        let der = std::slice::from_raw_parts(encoded, len as usize);
        let arena = match super::decode::decode_x509_object(kind as LPCSTR, der, flags) {
            Ok(arena) => arena,
            Err(error) => return Some(crypt_error(error)),
        };
        return Some(invoke(
            LPTR,
            flags,
            parameters,
            output,
            size,
            |buffer, count| arena.copy_to(buffer, count),
        ));
    }
    let extended = installed(DECODE_EX, encoding, &key);
    let legacy = installed(DECODE, encoding, &key);
    let provider = registry::provider(DECODE, encoding, &key);
    if extended.is_none() && legacy.is_none() && provider.is_none() {
        return None;
    }
    if len > 0x0400_0000 {
        return Some(crypt_error(0x8009_3104)); // CRYPT_E_ASN1_LARGE
    }
    if !prepare(flags, output, size)
        || !guest_readable(encoded, len as usize)
        || extended
            .or(legacy)
            .is_some_and(|callback| !valid_callback(callback))
    {
        return Some(crypt_error(err::ERROR_INVALID_PARAMETER));
    }
    if let Some(callback) = extended {
        return Some(crate::call_guest8(
            callback,
            encoding as u64,
            oid as u64,
            encoded as u64,
            len as u64,
            flags as u64,
            parameters as u64,
            output as u64,
            size as u64,
        ) as BOOL);
    }
    Some(invoke(
        LPTR,
        flags,
        parameters,
        output,
        size,
        |buffer, count| {
            if let Some(callback) = legacy {
                crate::call_guest8(
                    callback,
                    encoding as u64,
                    oid as u64,
                    encoded as u64,
                    len as u64,
                    flags as u64,
                    buffer as u64,
                    count as u64,
                    0,
                ) as BOOL
            } else if let Some(provider) = &provider {
                (provider.decoder)(encoding, oid, encoded, len, flags & !ALLOC, buffer, count)
            } else {
                crypt_error(err::ERROR_FILE_NOT_FOUND)
            }
        },
    ))
}

pub(super) unsafe fn format(
    encoding: u32,
    format_type: u32,
    flags: u32,
    parameters: *mut c_void,
    oid: LPCSTR,
    input: *const u8,
    len: u32,
    output: *mut c_void,
    size: *mut u32,
) -> Option<BOOL> {
    let key = match Key::read(oid) {
        Ok(key) => key,
        Err(code) => return Some(crypt_error(code)),
    };
    let callback = installed(FORMAT, encoding, &key)?;
    if !valid_callback(callback) || !guest_readable(input, len as usize) {
        return Some(crypt_error(err::ERROR_INVALID_PARAMETER));
    }
    Some(
        crate::call_guest9(
            callback,
            [
                encoding as u64,
                format_type as u64,
                flags as u64,
                parameters as u64,
                oid as u64,
                input as u64,
                len as u64,
                output as u64,
                size as u64,
            ],
        )
        .map(|result| result as BOOL)
        .unwrap_or_else(|| crypt_error(err::ERROR_NOT_SUPPORTED)),
    )
}
