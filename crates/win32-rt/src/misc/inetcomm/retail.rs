//! Retail Windows 10 x64 `inetcomm.dll` guest-local implementations verified via
//! read-only `xcrun llvm-objdump -p -d --no-show-raw-insn` against the SHA-256
//! verified Microsoft x64 reference binary and Wine 12 `dlls/inetcomm/inetcomm.spec`
//! + `include/mimeole.idl`.
//!
//! # Implemented MIME S/MIME capability exports (11)
//! All 11 operate on the retail 9-entry S/MIME algorithm table (RVA `0xdb360`,
//! 9 x `0x38` bytes: `3DES` 168, `RC2` 128/64/40, `DES` 56, `SKIPJACK` 80,
//! `SHA-1` 160, `MD5` 128, and `1.2.840.113549.1.9.15.1` prefer-signed-data)
//! using standard ASN.1 DER `PKCS_SMIME_CAPABILITIES` (`0x2a`) and
//! `PKCS_RC2_CBC_PARAMETERS` (`0x29`) encodings, guest-owned `CoTaskMem`
//! 9-byte capability state buffers, and Win32 dialog control messages:
//! - `MimeOleAlgNameFromSMimeCap` (RVA `0x2ca00`)
//! - `MimeOleAlgStrengthFromSMimeCap` (RVA `0x2cc20`)
//! - `MimeOleSMimeCapAddCert` (RVA `0x2cfd0`)
//! - `MimeOleSMimeCapAddSMimeCap` (RVA `0x2d020`)
//! - `MimeOleSMimeCapGetEncAlg` (RVA `0x2d040`)
//! - `MimeOleSMimeCapGetHashAlg` (RVA `0x2d070`)
//! - `MimeOleSMimeCapInit` (RVA `0x2d0a0`)
//! - `MimeOleSMimeCapRelease` (RVA `0x2d2f0`)
//! - `MimeOleSMimeCapsFromDlg` (RVA `0x2d320`)
//! - `MimeOleSMimeCapsFull` (RVA `0x2d700`)
//! - `MimeOleSMimeCapsToDlg` (RVA `0x2d890`)
//!
//! # Implemented guest-local file metadata & attachment helpers (9)
//! All 9 operate strictly on guest-owned memory, guest COM objects, guest
//! `USER32` icon handles, and guest VFS files (`~/Translator` / temp drive):
//! - `HrGetDisplayNameWithSizeForFile` (RVA `0x23650`, helper `0x8d100`/`0x8d0b0`/`0x8dd90`)
//! - `HrGetAttachIconByFile` (RVA `0x8d690`)
//! - `HrGetAttachIcon` (RVA `0x8d5d0`)
//! - `HrAttachDataFromFile` (RVA `0x8cfe0`, 0x640-byte `ATTACHDATA` layout)
//! - `HrAttachDataFromBodyPart` (RVA `0x8ce40`)
//! - `HrFreeAttachData` (RVA `0x8d570`, helper `0x8cacc`)
//! - `HrGetLastOpenFileDirectory` (RVA `0x8d7a0`, helper `0x8cbe4`)
//! - `HrGetLastOpenFileDirectoryW` (RVA `0x8d840`, helper `0x8cbe4`)
//! - `HrSaveAttachToFile` (RVA `0x8d8a0`, including HTML Mark-of-the-Web comment)
//!
//! # Reassessed & withheld `inetcomm.dll` Wine 12 stubs (26)
//! - Network/RAS transports (3): `CreateIMAPTransport2` (`0x28160`, aliases
//!   `CreateIMAPTransport`), `CreateNNTPTransport` (`0x281b0`),
//!   `CreateRASTransport` (`0x28250`) — no live IMAP/NNTP/RAS transport backend
//!   (matching existing `CreateSMTPTransport`/`CreatePOP3Transport`/
//!   `CreateIMAPTransport` `E_NOTIMPL` stubs).
//! - S/MIME ESS RFC 2634 ASN.1 codecs (14): `EssContentHint{Decode,Encode}Ex`,
//!   `EssKeyExchPreference{Decode,Encode}Ex`, `EssMLHistory{Decode,Encode}Ex`,
//!   `EssReceipt{Decode,Encode}Ex`, `EssReceiptRequest{Decode,Encode}Ex`,
//!   `EssSecurityLabel{Decode,Encode}Ex`, `EssSignCertificate{Decode,Encode}Ex`
//!   (`0x8fb40..0x910e0`) — depend on `msasn1.dll` runtime table dispatch
//!   (`0x180096910`), outside this pass's MIME S/MIME capability & file
//!   metadata scope.
//! - Interactive UI / shell execution attachment helpers (4):
//!   `HrAthGetFileName` (`0x8cc60`) and `HrAthGetFileNameW` (`0x8cd90`) load
//!   `comdlg32` `GetOpenFileNameA/W` / `GetSaveFileNameA/W` modal pickers;
//!   `HrSaveAttachmentAs` (`0x8daa0`) opens a modal Save-As dialog;
//!   `HrDoAttachmentVerb` (`0x8d230`) calls `ShellExecuteExW` / `HrSaveAttachmentAs`.
//! - Trident / MSHTML / Attachment Manager `MimeEdit*` helpers (5):
//!   `MimeEditCreateMimeDocument` (`0x623d0`, QIs `IHTMLDocument2`),
//!   `MimeEditDocumentFromStream` (`0x624f0`, creates MSHTML document),
//!   `MimeEditGetBackgroundImageUrl` (`0x62510`, QIs `IHTMLDocument2`),
//!   `MimeEditIsSafeToRun` (`0x62590`, instantiates `CLSID_AttachmentServices` /
//!   `IAttachmentExecute`), `MimeEditViewSource` (`0x625f0`, spawns external
//!   HTML source viewer).
//!
//! # Scope and limitations
//! - Strictly guest-local: zero host network, host shell execution, host
//!   credential/keychain access, or interactive modal dialogs.
//! - Only advertise algorithms supported by the guest software provider.
//! - No temporary-file producer exists here. Attachment cleanup releases only
//!   owned resources, never a path supplied in an editable descriptor.
//! - `HrAttachDataFromBodyPart` classifies `fSafe` via `PathFindExtensionW` +
//!   `shlwapi::AssocIsDangerous` (no `CLSID_AttachmentServices` / host
//!   SmartScreen policy).

use super::{
    CoTaskMemAlloc, CoTaskMemFree, IID_IMimeBody, IID_IStream, MimeOleGetBodyPropW, BOOL, DWORD,
    E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, FALSE, HANDLE, HBODY, HRESULT, LPCSTR, LPSTR,
    LPVOID, LPWSTR, MIME_E_NOT_FOUND, S_FALSE, S_OK, TRUE,
};
use crate::advapi32::{default_provider_supports, CryptAcquireContextA, CryptReleaseContext};
use crate::com::{com_call_add_ref, com_call_release, com_call_slot_raw, guid, Guid};
use crate::kernel32::file::{
    GetFileAttributesExW, GetFileAttributesW, FILE_ATTRIBUTE_NORMAL, INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::string::WideCharToMultiByte;
use crate::misc::crypt32::CertGetCertificateContextProperty;
use crate::misc::shcore::SHCreateStreamOnFileEx;
use crate::misc::shell32::{
    PathFileExistsW, PathFindExtensionW, PathFindFileNameW, SHGetFileInfoW, SHGetFolderLocation,
    SHGetPathFromIDListW,
};
use crate::misc::shlwapi::{AssocIsDangerous, PathIsContentTypeW, StrFormatByteSizeW};
use crate::strings::to_wide_z;
use crate::types::{E_FAIL, HWND, LPCWSTR};
use crate::user32::cursor::{CopyIcon, DestroyIcon, LoadIconA};
use crate::user32::dialog::SendDlgItemMessageA;
use crate::user32::guest;
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::ptr::{self, null, null_mut};
use std::sync::{LazyLock, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Constants & verified retail layouts
// ---------------------------------------------------------------------------

const SMIME_CAP_COUNT: usize = 9;
const SMIME_KIND_ENC: u32 = 1;
const SMIME_KIND_HASH: u32 = 2;
const SMIME_KIND_PREF: u32 = 3;

const CRYPT_E_ASN1_CORRUPT: HRESULT = 0x8009_3102u32 as i32;
const STRSAFE_S_TRUNCATED: HRESULT = 0x0004_01A0u32 as i32;
const STRSAFE_E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const STRSAFE_MAX_CCH: usize = 0x7fff_ffff;

const PROV_RSA_FULL: u32 = 1;
const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
const CERT_KEY_PROV_INFO_PROP_ID: u32 = 2;

const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCOUNT: u32 = 0x0146;
const CB_GETCURSEL: u32 = 0x0147;
const CB_RESETCONTENT: u32 = 0x014B;
const CB_SELECTSTRING: u32 = 0x014D;
const CB_GETITEMDATA: u32 = 0x0150;
const CB_SETITEMDATA: u32 = 0x0151;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;

const SHGFI_ICON: u32 = 0x0000_0100;
const SHGFI_SMALLICON: u32 = 0x0000_0001;
const SHGFI_USEFILEATTRIBUTES: u32 = 0x0000_0010;
const SHFILEINFOW_SIZE: u32 = 0x2B8;
const IDI_APPLICATION: usize = 32512;

const CSIDL_PERSONAL: i32 = 5;
const MAX_PATH_WCHARS: usize = 260;
const MAX_WIDE_SCAN: usize = 32768;
const MAX_SMIME_BLOB_BYTES: usize = 65536;
const MAX_SMIME_ENTRIES: usize = 256;
const MAX_ATTACH_STREAM_BYTES: usize = 32 * 1024 * 1024;

const STGM_WRITE: u32 = 0x0000_0001;
const STGM_SHARE_DENY_NONE: u32 = 0x0000_0040;
const STGM_CREATE: u32 = 0x0000_1000;

const PID_PAR_FILENAME: usize = 41;
const PID_PAR_NAME: usize = 44;
const PID_ATT_GENFNAME: usize = 0x2E;

const IID_IMIME_BODY_W: Guid = guid("2f38042b-d02f-11d2-a004-00a0c90c9bb6");

const OID_3DES: &str = "1.2.840.113549.3.7";
const OID_RC2: &str = "1.2.840.113549.3.2";
const OID_DES: &str = "1.3.14.3.2.7";
const OID_SKIPJACK: &str = "2.16.840.1.101.2.1.1.4";
const OID_SHA1: &str = "1.3.14.3.2.26";
const OID_MD5: &str = "1.2.840.113549.2.5";
const OID_PREFER_SIGNED_DATA: &str = "1.2.840.113549.1.9.15.1";
const OID_SHA1_RSA_OIW: &str = "1.3.14.3.2.29";

const RC2_PARAM_128: &[u8] = &[0x02, 0x02, 0x00, 0x80];
const RC2_PARAM_64: &[u8] = &[0x02, 0x01, 0x40];
const RC2_PARAM_40: &[u8] = &[0x02, 0x01, 0x28];

const MOTW_ASCII: &[u8] = b"<!-- saved from url=(0022)http://internet.e-mail -->\r\n";
const _: () = assert!(MOTW_ASCII.len() == 0x36);

struct SMimeAlgEntry {
    kind: u32,
    oid: &'static str,
    param: &'static [u8],
    bits: u32,
    short_name: Option<&'static str>,
    long_name_z: Option<&'static [u8]>,
}

/// Retail 9-entry table at RVA `0xdb360` (`inetcomm.dll`).
const SMIME_TABLE: [SMimeAlgEntry; SMIME_CAP_COUNT] = [
    SMimeAlgEntry {
        kind: SMIME_KIND_ENC,
        oid: OID_3DES,
        param: &[],
        bits: 168,
        short_name: Some("3DES"),
        long_name_z: Some(b"3DES\0"),
    },
    SMimeAlgEntry {
        kind: SMIME_KIND_ENC,
        oid: OID_RC2,
        param: RC2_PARAM_128,
        bits: 128,
        short_name: Some("RC2"),
        long_name_z: Some(b"RC2 (128-bit)\0"),
    },
    SMimeAlgEntry {
        kind: SMIME_KIND_ENC,
        oid: OID_RC2,
        param: RC2_PARAM_64,
        bits: 64,
        short_name: Some("RC2"),
        long_name_z: Some(b"RC2 (64-bit)\0"),
    },
    SMimeAlgEntry {
        kind: SMIME_KIND_ENC,
        oid: OID_DES,
        param: &[],
        bits: 56,
        short_name: Some("DES"),
        long_name_z: Some(b"DES\0"),
    },
    SMimeAlgEntry {
        kind: SMIME_KIND_ENC,
        oid: OID_RC2,
        param: RC2_PARAM_40,
        bits: 40,
        short_name: Some("RC2"),
        long_name_z: Some(b"RC2 (40-bit)\0"),
    },
    SMimeAlgEntry {
        kind: SMIME_KIND_ENC,
        oid: OID_SKIPJACK,
        param: &[],
        bits: 80,
        short_name: Some("SKIPJACK"),
        long_name_z: Some(b"SKIPJACK\0"),
    },
    SMimeAlgEntry {
        kind: SMIME_KIND_HASH,
        oid: OID_SHA1,
        param: &[],
        bits: 160,
        short_name: Some("SHA-1"),
        long_name_z: Some(b"SHA1\0"),
    },
    SMimeAlgEntry {
        kind: SMIME_KIND_HASH,
        oid: OID_MD5,
        param: &[],
        bits: 128,
        short_name: Some("MD5"),
        long_name_z: Some(b"MD5\0"),
    },
    SMimeAlgEntry {
        kind: SMIME_KIND_PREF,
        oid: OID_PREFER_SIGNED_DATA,
        param: &[],
        bits: 0,
        short_name: None,
        long_name_z: None,
    },
];

static STR_UNKNOWN: &[u8] = b"Unknown\0";
static STR_RC2: &[u8] = b"RC2\0";
static STR_RC2_40: &[u8] = b"RC2 (40-bit)\0";
static STR_RC2_64: &[u8] = b"RC2 (64-bit)\0";
static STR_RC2_128: &[u8] = b"RC2 (128-bit)\0";
static STR_3DES: &[u8] = b"3DES\0";
static STR_DES: &[u8] = b"DES\0";
static STR_SKIPJACK: &[u8] = b"SKIPJACK\0";

thread_local! {
    static UNKNOWN_OID_BUF: std::cell::RefCell<[u8; 256]> = const { std::cell::RefCell::new([0; 256]) };
}
static CAP_BUFFERS: LazyLock<Mutex<HashSet<usize>>> = LazyLock::new(Default::default);
static ATTACHMENTS: LazyLock<Mutex<HashMap<usize, (usize, usize)>>> =
    LazyLock::new(Default::default);
static LAST_OPEN_DIR: OnceLock<Mutex<Vec<u16>>> = OnceLock::new();

/// Retail `ATTACHDATA` layout (0x640 = 1600 bytes), verified from
/// `HrAttachDataFromFile` (`0x8cfe0`), `HrAttachDataFromBodyPart` (`0x8ce40`),
/// `HrFreeAttachData` (`0x8d570`), and cleanup helper `0x8cacc`.
#[repr(C)]
#[derive(Clone, Copy)]
struct AttachData {
    sz_temp_file: [u16; MAX_PATH_WCHARS], // +0x000
    sz_display: [u16; MAX_PATH_WCHARS],   // +0x208
    sz_file_name: [u16; MAX_PATH_WCHARS], // +0x410
    h_icon: usize,                        // +0x618
    h_process: HANDLE,                    // +0x620
    pstm: LPVOID,                         // +0x628
    h_attach: HBODY,                      // +0x630
    f_safe: BOOL,                         // +0x638
    _pad: u32,                            // +0x63c
}
const _: () = assert!(size_of::<AttachData>() == 0x640);

// ---------------------------------------------------------------------------
// Checked guest memory & COM callback helpers
// ---------------------------------------------------------------------------

unsafe fn valid_bytes(ptr: *const u8, len: usize, write: bool) -> bool {
    if len == 0 {
        return true;
    }
    !ptr.is_null() && guest::valid(ptr as usize, len, write)
}

unsafe fn read_guest_bytes(ptr: *const u8, len: usize) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    if len > MAX_SMIME_BLOB_BYTES || !valid_bytes(ptr, len, false) {
        return None;
    }
    let mut out = vec![0u8; len];
    ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), len);
    Some(out)
}

unsafe fn write_guest_bytes(dst: *mut u8, src: &[u8]) -> bool {
    if src.is_empty() {
        return true;
    }
    if !valid_bytes(dst, src.len(), true) {
        return false;
    }
    ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len());
    true
}

unsafe fn read_wide_checked(ptr: LPCWSTR, max_units: usize) -> Result<Option<Vec<u16>>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    if (ptr as usize) <= u16::MAX as usize {
        return Err(());
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, max_units).map_err(|_| ())?;
    Ok(Some(
        bytes
            .chunks_exact(2)
            .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
            .collect(),
    ))
}

unsafe fn valid_com_slot(obj: LPVOID, slot: usize) -> bool {
    let ptr_size = size_of::<usize>();
    if !guest::valid(obj as usize, ptr_size, false) {
        return false;
    }
    let vtbl = ptr::read_unaligned(obj as *const *const usize);
    let Some(vtbl_bytes) = slot.checked_add(1).and_then(|n| n.checked_mul(ptr_size)) else {
        return false;
    };
    if vtbl.is_null() || !guest::valid(vtbl as usize, vtbl_bytes, false) {
        return false;
    }
    // Guest callback validation deliberately excludes native code. These
    // runtime tables dispatch through VA_DISPATCH and have fixed lengths.
    if vtbl == super::msg_vtbl() {
        return slot < 56;
    }
    if vtbl == super::body_vtbl() {
        return slot < 43;
    }
    if crate::misc::ole32::is_hglobal_stream(obj, vtbl)
        || crate::misc::shcore::is_file_stream_table(vtbl)
    {
        return slot < 14;
    }
    crate::kernel32::threadpool::valid_callback(ptr::read_unaligned(vtbl.add(slot)))
}

unsafe fn safe_com_add_ref(obj: LPVOID) {
    if valid_com_slot(obj, 1) {
        let _ = com_call_add_ref(obj);
    }
}

unsafe fn safe_com_release(obj: LPVOID) {
    if valid_com_slot(obj, 2) {
        let _ = com_call_release(obj);
    }
}

unsafe fn safe_com_call(obj: LPVOID, slot: usize, args: &[u64]) -> HRESULT {
    if !valid_com_slot(obj, slot) {
        return E_INVALIDARG;
    }
    com_call_slot_raw(obj, slot, args).map_or(E_NOINTERFACE, |v| v as HRESULT)
}

unsafe fn write_wide_slice(dst: LPWSTR, cap: usize, units: &[u16]) {
    if cap == 0 {
        return;
    }
    let n = units.len().min(cap - 1);
    for (i, &u) in units[..n].iter().enumerate() {
        ptr::write_unaligned(dst.add(i), u);
    }
    ptr::write_unaligned(dst.add(n), 0u16);
}

fn copy_wide_into_fixed<const N: usize>(units: &[u16], dst: &mut [u16; N]) {
    dst.fill(0);
    let n = units.len().min(N - 1);
    dst[..n].copy_from_slice(&units[..n]);
}

// ---------------------------------------------------------------------------
// ASN.1 DER codecs for PKCS_SMIME_CAPABILITIES (42) & PKCS_RC2_CBC_PARAMETERS (41)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct DecodedCap {
    oid: String,
    param: Vec<u8>,
}

fn der_push_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xFF {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xFFFF {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push(len as u8);
    } else {
        out.push(0x83);
        out.push((len >> 16) as u8);
        out.push((len >> 8) as u8);
        out.push(len as u8);
    }
}

fn der_read_tlv(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let &tag = data.first()?;
    let &len_byte = data.get(1)?;
    let (len, hdr) = if len_byte < 0x80 {
        (len_byte as usize, 2usize)
    } else {
        let count = (len_byte & 0x7F) as usize;
        if count == 0 || count > 4 {
            return None;
        }
        let len_slice = data.get(2..2 + count)?;
        // Reject non-minimal DER length encodings.
        if len_slice[0] == 0 {
            return None;
        }
        let mut len = 0usize;
        for &b in len_slice {
            len = (len << 8) | (b as usize);
        }
        if len < 0x80 {
            return None;
        }
        (len, 2 + count)
    };
    let end = hdr.checked_add(len)?;
    let value = data.get(hdr..end)?;
    let rest = data.get(end..)?;
    Some((tag, value, rest))
}

fn encode_oid_body(oid: &str) -> Option<Vec<u8>> {
    let mut parts = oid.split('.');
    let first: u64 = parts.next()?.parse().ok()?;
    let second: u64 = parts.next()?.parse().ok()?;
    if first > 2 || (first < 2 && second >= 40) {
        return None;
    }
    let combined = first.checked_mul(40)?.checked_add(second)?;
    let mut body = Vec::new();
    push_base128(&mut body, combined);
    for part in parts {
        let arc: u64 = part.parse().ok()?;
        push_base128(&mut body, arc);
    }
    Some(body)
}

fn push_base128(out: &mut Vec<u8>, mut val: u64) {
    let mut tmp = [0u8; 10];
    let mut n = 0usize;
    loop {
        tmp[n] = (val & 0x7F) as u8;
        n += 1;
        val >>= 7;
        if val == 0 {
            break;
        }
    }
    for i in (0..n).rev() {
        let byte = tmp[i] | if i > 0 { 0x80 } else { 0 };
        out.push(byte);
    }
}

fn decode_oid_body(body: &[u8]) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    let mut idx = 0usize;
    let mut arcs = Vec::new();
    while idx < body.len() {
        if body[idx] == 0x80 {
            // Non-minimal base-128 encoding.
            return None;
        }
        let mut val = 0u64;
        let mut terminated = false;
        while idx < body.len() {
            let b = body[idx];
            idx += 1;
            val = val.checked_mul(128)?.checked_add((b & 0x7F) as u64)?;
            if b & 0x80 == 0 {
                terminated = true;
                break;
            }
        }
        if !terminated {
            return None;
        }
        if arcs.is_empty() {
            if val < 40 {
                arcs.push(0u64);
                arcs.push(val);
            } else if val < 80 {
                arcs.push(1u64);
                arcs.push(val - 40);
            } else {
                arcs.push(2u64);
                arcs.push(val - 80);
            }
        } else {
            arcs.push(val);
        }
    }
    if arcs.len() < 2 {
        return None;
    }
    let mut s = String::new();
    for (i, arc) in arcs.iter().enumerate() {
        if i > 0 {
            s.push('.');
        }
        s.push_str(&arc.to_string());
    }
    Some(s)
}

fn encode_smime_capabilities(items: &[(&str, &[u8])]) -> Option<Vec<u8>> {
    let mut inner = Vec::new();
    for &(oid, param) in items {
        let oid_body = encode_oid_body(oid)?;
        let mut cap_body = Vec::with_capacity(2 + oid_body.len() + param.len());
        cap_body.push(0x06);
        der_push_len(&mut cap_body, oid_body.len());
        cap_body.extend_from_slice(&oid_body);
        cap_body.extend_from_slice(param);

        inner.push(0x30);
        der_push_len(&mut inner, cap_body.len());
        inner.extend_from_slice(&cap_body);
    }
    let mut out = Vec::with_capacity(4 + inner.len());
    out.push(0x30);
    der_push_len(&mut out, inner.len());
    out.extend_from_slice(&inner);
    Some(out)
}

fn decode_smime_capabilities(der: &[u8]) -> Option<Vec<DecodedCap>> {
    let (tag, mut seq, trailing) = der_read_tlv(der)?;
    if tag != 0x30 || !trailing.is_empty() {
        return None;
    }
    let mut caps = Vec::new();
    while !seq.is_empty() {
        if caps.len() >= MAX_SMIME_ENTRIES {
            return None;
        }
        let (cap_tag, cap_body, rest) = der_read_tlv(seq)?;
        if cap_tag != 0x30 {
            return None;
        }
        let (oid_tag, oid_val, after_oid) = der_read_tlv(cap_body)?;
        if oid_tag != 0x06 {
            return None;
        }
        let oid = decode_oid_body(oid_val)?;
        let param = if after_oid.is_empty() {
            Vec::new()
        } else {
            // Ensure parameter bytes form a single valid DER TLV.
            let (_, _, param_rest) = der_read_tlv(after_oid)?;
            if !param_rest.is_empty() {
                return None;
            }
            after_oid.to_vec()
        };
        caps.push(DecodedCap { oid, param });
        seq = rest;
    }
    Some(caps)
}

/// Decodes `PKCS_RC2_CBC_PARAMETERS` (`RC2-CBC-Parameter ::= SEQUENCE {
/// rc2ParameterVersion INTEGER OPTIONAL, iv OCTET STRING }`) and returns
/// `dwVersion` (0 if omitted).
fn decode_rc2_cbc_version(der: &[u8]) -> Option<u32> {
    let (tag, body, trailing) = der_read_tlv(der)?;
    if tag != 0x30 || !trailing.is_empty() {
        return None;
    }
    let (first_tag, first_val, rest) = der_read_tlv(body)?;
    if first_tag == 0x02 {
        if first_val.is_empty() || first_val.len() > 5 || (first_val[0] & 0x80) != 0 {
            return None;
        }
        let mut ver = 0u64;
        for &b in first_val {
            ver = (ver << 8) | (b as u64);
        }
        let version = u32::try_from(ver).ok()?;
        let (iv_tag, iv_val, iv_rest) = der_read_tlv(rest)?;
        if iv_tag != 0x04 || iv_val.len() != 8 || !iv_rest.is_empty() {
            return None;
        }
        Some(version)
    } else if first_tag == 0x04 && first_val.len() == 8 && rest.is_empty() {
        Some(0)
    } else {
        None
    }
}

fn find_smime_table_index(cap: &DecodedCap) -> Option<usize> {
    SMIME_TABLE
        .iter()
        .position(|entry| entry.oid == cap.oid && entry.param == cap.param.as_slice())
}

// ---------------------------------------------------------------------------
// Local CSP algorithm capability probing (guest-local PROV_RSA_FULL)
// ---------------------------------------------------------------------------

/// Restrict the MIME algorithm table to the guest CSP's supported algorithms.
unsafe fn probe_local_csp_algs(provider_name_z: Option<&[u8]>) -> Vec<(String, u32)> {
    let mut algs = Vec::new();
    let mut h_prov: usize = 0;
    let prov_ptr = provider_name_z.map_or(null(), |b| b.as_ptr());
    if CryptAcquireContextA(
        &mut h_prov,
        null(),
        prov_ptr,
        PROV_RSA_FULL,
        CRYPT_VERIFYCONTEXT,
    ) != FALSE
        && h_prov != 0
    {
        for (id, name, bits) in [
            (0x6603, "3DES", 168),
            (0x6602, "RC2", 128),
            (0x6601, "DES", 56),
            (0x8004, "SHA-1", 160),
            (0x8003, "MD5", 128),
        ] {
            if default_provider_supports(id) {
                algs.push((name.to_owned(), bits));
            }
        }
        let _ = CryptReleaseContext(h_prov, 0);
    }
    algs
}

unsafe fn mark_csp_supported_mask(mask: &mut [u8; SMIME_CAP_COUNT]) {
    let algs = probe_local_csp_algs(None);
    for (alg_name, alg_bits) in &algs {
        for (i, entry) in SMIME_TABLE.iter().enumerate() {
            if let Some(short) = entry.short_name {
                if alg_name.eq_ignore_ascii_case(short) && *alg_bits >= entry.bits {
                    mask[i] = 1;
                }
            }
        }
    }
}

unsafe fn mark_cert_csp_dlg_flags(cert: LPVOID, enabled: &mut [u32; SMIME_CAP_COUNT]) {
    // Retail 0x18002c3c0 queries CERT_KEY_PROV_INFO_PROP_ID (2) if cert != NULL
    // to choose the provider, then marks matching table entries [0..8] enabled.
    let mut prov_name_ansi: Option<Vec<u8>> = None;
    if !cert.is_null() && guest::valid(cert as usize, size_of::<usize>(), false) {
        let mut cb = 0u32;
        if CertGetCertificateContextProperty(
            cert.cast(),
            CERT_KEY_PROV_INFO_PROP_ID,
            null_mut(),
            &mut cb,
        ) != FALSE
            && cb >= 24
            && cb <= 8192
        {
            let mut info = vec![0u8; cb as usize];
            if CertGetCertificateContextProperty(
                cert.cast(),
                CERT_KEY_PROV_INFO_PROP_ID,
                info.as_mut_ptr().cast(),
                &mut cb,
            ) != FALSE
            {
                // CRYPT_KEY_PROV_INFO.pwszProvName is at offset 8 on Win64.
                let prov_w = ptr::read_unaligned(info.as_ptr().add(8) as *const LPCWSTR);
                if let Ok(Some(units)) = read_wide_checked(prov_w, 512) {
                    if !units.is_empty() {
                        let mut ansi = String::from_utf16_lossy(&units).into_bytes();
                        ansi.push(0);
                        prov_name_ansi = Some(ansi);
                    }
                }
            }
        }
    }
    let algs = probe_local_csp_algs(prov_name_ansi.as_deref());
    for (alg_name, alg_bits) in &algs {
        for (i, entry) in SMIME_TABLE[..8].iter().enumerate() {
            if let Some(short) = entry.short_name {
                if alg_name.eq_ignore_ascii_case(short) && *alg_bits >= entry.bits {
                    enabled[i] = 1;
                }
            }
        }
    }
}

/// Retail helper `0x18002c824`: intersects a 9-byte capability mask with the
/// decoded `PKCS_SMIME_CAPABILITIES` DER blob. Returns `S_OK` if all 9 slots
/// remain set, `S_FALSE` otherwise, or `CRYPT_E_ASN1_CORRUPT` on malformed DER.
fn intersect_smime_cap_mask(der: &[u8], mask: &mut [u8; SMIME_CAP_COUNT]) -> HRESULT {
    let Some(caps) = decode_smime_capabilities(der) else {
        return CRYPT_E_ASN1_CORRUPT;
    };
    let mut all_present = true;
    for (i, slot) in mask.iter_mut().enumerate() {
        if *slot == 0 {
            all_present = false;
            continue;
        }
        let entry = &SMIME_TABLE[i];
        let found = caps
            .iter()
            .any(|cap| cap.oid == entry.oid && cap.param.as_slice() == entry.param);
        if !found {
            *slot = 0;
            all_present = false;
        }
    }
    if all_present {
        S_OK
    } else {
        S_FALSE
    }
}

/// Retail helper `0x18002c6d4`: encodes the first enabled algorithm of `kind`
/// (`SMIME_KIND_ENC` or `SMIME_KIND_HASH`) from the 9-byte `pv` state.
unsafe fn smime_cap_get_alg(
    kind: u32,
    pv: LPVOID,
    pb_sym_caps: *mut u8,
    pcb_sym_caps: *mut DWORD,
    pdw_bits: *mut DWORD,
) -> HRESULT {
    if pv.is_null()
        || !valid_bytes(pv.cast(), SMIME_CAP_COUNT, false)
        || pcb_sym_caps.is_null()
        || !valid_bytes(pcb_sym_caps.cast(), size_of::<DWORD>(), true)
        || (!pdw_bits.is_null() && !valid_bytes(pdw_bits.cast(), size_of::<DWORD>(), true))
    {
        return E_INVALIDARG;
    }
    let mut mask = [0u8; SMIME_CAP_COUNT];
    ptr::copy_nonoverlapping(pv.cast::<u8>(), mask.as_mut_ptr(), SMIME_CAP_COUNT);

    let found_idx = SMIME_TABLE
        .iter()
        .enumerate()
        .position(|(i, e)| e.kind == kind && mask[i] != 0);

    let Some(idx) = found_idx else {
        ptr::write_unaligned(pcb_sym_caps, 0);
        if !pdw_bits.is_null() {
            ptr::write_unaligned(pdw_bits, 0);
        }
        return S_FALSE;
    };

    let entry = &SMIME_TABLE[idx];
    if !pdw_bits.is_null() {
        // Verified at RVA 0x2c797..0x2c7a7: ENC writes table[idx].bits;
        // HASH writes pv[8] (fPreferSignedData / opaque signing flag).
        let out_val = if kind == SMIME_KIND_ENC {
            entry.bits
        } else {
            u32::from(mask[8])
        };
        ptr::write_unaligned(pdw_bits, out_val);
    }

    let Some(encoded) = encode_smime_capabilities(&[(entry.oid, entry.param)]) else {
        return E_FAIL;
    };
    let needed = encoded.len() as DWORD;
    if pb_sym_caps.is_null() {
        ptr::write_unaligned(pcb_sym_caps, needed);
        return S_OK;
    }
    let cap = ptr::read_unaligned(pcb_sym_caps);
    ptr::write_unaligned(pcb_sym_caps, needed);
    if cap < needed {
        // Verified at RVA 0x2c7dc..0x2c7ef: ERROR_MORE_DATA maps to S_FALSE.
        return S_FALSE;
    }
    if !write_guest_bytes(pb_sym_caps, &encoded) {
        return E_INVALIDARG;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// 1. Exported MIME S/MIME Capability Functions (11)
// ---------------------------------------------------------------------------

/// Retail `MimeOleAlgNameFromSMimeCap` (RVA `0x2ca00`).
pub unsafe extern "win64" fn MimeOleAlgNameFromSMimeCap(
    pb_sym_caps: *const u8,
    cb_sym_caps: DWORD,
    ppsz_name: *mut LPCSTR,
) -> HRESULT {
    if ppsz_name.is_null() || !valid_bytes(ppsz_name.cast(), size_of::<LPCSTR>(), true) {
        return E_INVALIDARG;
    }
    if cb_sym_caps != 0 && !pb_sym_caps.is_null() {
        if !valid_bytes(pb_sym_caps, cb_sym_caps as usize, false) {
            return E_INVALIDARG;
        }
    }
    let decoded = if pb_sym_caps.is_null() || cb_sym_caps == 0 {
        None
    } else {
        read_guest_bytes(pb_sym_caps, cb_sym_caps as usize)
            .and_then(|b| decode_smime_capabilities(&b))
    };

    let Some(caps) = decoded else {
        ptr::write_unaligned(ppsz_name, STR_UNKNOWN.as_ptr());
        return S_FALSE;
    };

    // Verified at RVA 0x2ca59..0x2ca84: scans caps[0..] against the 9-entry table.
    let mut matched_idx = None;
    for (i, cap) in caps.iter().enumerate() {
        if let Some(tbl_idx) = find_smime_table_index(cap) {
            let name_ptr = SMIME_TABLE[tbl_idx]
                .long_name_z
                .map_or(null(), |s| s.as_ptr());
            ptr::write_unaligned(ppsz_name, name_ptr);
            matched_idx = Some(i);
            break;
        }
    }

    let loop_end = matched_idx.unwrap_or(caps.len());
    if loop_end == SMIME_CAP_COUNT && !caps.is_empty() {
        let first = &caps[0];
        let ptr_out: LPCSTR = if first.oid == OID_RC2 {
            match decode_rc2_cbc_version(&first.param) {
                Some(0xA0) => STR_RC2_40.as_ptr(),
                Some(0x78) => STR_RC2_64.as_ptr(),
                Some(0x3A) => STR_RC2_128.as_ptr(),
                _ => STR_RC2.as_ptr(),
            }
        } else if first.oid == OID_3DES {
            STR_3DES.as_ptr()
        } else if first.oid == OID_DES {
            STR_DES.as_ptr()
        } else if first.oid == OID_SKIPJACK {
            STR_SKIPJACK.as_ptr()
        } else {
            UNKNOWN_OID_BUF.with_borrow_mut(|buf| {
                let bytes = first.oid.as_bytes();
                let n = bytes.len().min(buf.len() - 1);
                buf[..n].copy_from_slice(&bytes[..n]);
                buf[n] = 0;
                buf.as_ptr()
            })
        };
        ptr::write_unaligned(ppsz_name, ptr_out);
        return S_FALSE;
    }
    if matched_idx.is_none() {
        ptr::write_unaligned(ppsz_name, STR_UNKNOWN.as_ptr());
        return S_FALSE;
    }

    S_OK
}

/// Retail `MimeOleAlgStrengthFromSMimeCap` (RVA `0x2cc20`).
pub unsafe extern "win64" fn MimeOleAlgStrengthFromSMimeCap(
    pb_sym_caps: *const u8,
    cb_sym_caps: DWORD,
    f_hash: BOOL,
    pdw_bits: *mut DWORD,
) -> HRESULT {
    if pdw_bits.is_null() || !valid_bytes(pdw_bits.cast(), size_of::<DWORD>(), true) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pdw_bits, 0);

    if pb_sym_caps.is_null() || cb_sym_caps == 0 {
        // Verified at RVA 0x2ce2a..0x2cf4c: query maximum supported bit length
        // for kind = (f_hash ? 2 : 1) from local RSA_FULL CSP.
        let target_kind = if f_hash != FALSE {
            SMIME_KIND_HASH
        } else {
            SMIME_KIND_ENC
        };
        let algs = probe_local_csp_algs(None);
        let mut best = 0u32;
        for (alg_name, alg_bits) in &algs {
            for entry in &SMIME_TABLE {
                if entry.kind == target_kind {
                    if let Some(short) = entry.short_name {
                        if alg_name.eq_ignore_ascii_case(short) && *alg_bits > best {
                            best = *alg_bits;
                        }
                    }
                }
            }
        }
        ptr::write_unaligned(pdw_bits, best);
        return S_OK;
    }

    let Some(raw) = read_guest_bytes(pb_sym_caps, cb_sym_caps as usize) else {
        return E_INVALIDARG;
    };
    let Some(caps) = decode_smime_capabilities(&raw) else {
        return CRYPT_E_ASN1_CORRUPT;
    };
    let Some(first) = caps.first() else {
        ptr::write_unaligned(pdw_bits, 0);
        return S_FALSE;
    };

    if let Some(tbl_idx) = find_smime_table_index(first) {
        ptr::write_unaligned(pdw_bits, SMIME_TABLE[tbl_idx].bits);
        return S_OK;
    }

    // Verified at RVA 0x2cd37..0x2ce25: fallback inspection of caps[0] returns S_FALSE.
    let bits = if first.oid == OID_RC2 {
        match decode_rc2_cbc_version(&first.param) {
            Some(0x78) => 64,
            Some(0x3A) => 128,
            _ => 40,
        }
    } else if first.oid == OID_3DES {
        168
    } else if first.oid == OID_DES {
        56
    } else if first.oid == OID_SKIPJACK {
        80
    } else {
        0
    };
    ptr::write_unaligned(pdw_bits, bits);
    S_FALSE
}

/// Retail `MimeOleSMimeCapInit` (RVA `0x2d0a0`).
pub unsafe extern "win64" fn MimeOleSMimeCapInit(
    pb_sym_caps: *const u8,
    cb_sym_caps: DWORD,
    ppv: *mut LPVOID,
) -> HRESULT {
    if ppv.is_null() || !valid_bytes(ppv.cast(), size_of::<LPVOID>(), true) {
        return E_INVALIDARG;
    }
    if cb_sym_caps != 0 && !pb_sym_caps.is_null() {
        if !valid_bytes(pb_sym_caps, cb_sym_caps as usize, false) {
            return E_INVALIDARG;
        }
    }

    let buf = CoTaskMemAlloc(SMIME_CAP_COUNT) as *mut u8;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }

    if !pb_sym_caps.is_null() && cb_sym_caps != 0 {
        let Some(raw) = read_guest_bytes(pb_sym_caps, cb_sym_caps as usize) else {
            CoTaskMemFree(buf.cast());
            return E_INVALIDARG;
        };
        let mut mask = [1u8; SMIME_CAP_COUNT];
        let hr = intersect_smime_cap_mask(&raw, &mut mask);
        if hr < 0 {
            CoTaskMemFree(buf.cast());
            return hr;
        }
        ptr::copy_nonoverlapping(mask.as_ptr(), buf, SMIME_CAP_COUNT);
        CAP_BUFFERS.lock().unwrap().insert(buf as usize);
        ptr::write_unaligned(ppv, buf.cast());
        return hr;
    }

    let mut mask = [0u8; SMIME_CAP_COUNT];
    mark_csp_supported_mask(&mut mask);
    ptr::copy_nonoverlapping(mask.as_ptr(), buf, SMIME_CAP_COUNT);
    CAP_BUFFERS.lock().unwrap().insert(buf as usize);
    ptr::write_unaligned(ppv, buf.cast());
    S_OK
}

/// Retail `MimeOleSMimeCapRelease` (RVA `0x2d2f0`).
pub unsafe extern "win64" fn MimeOleSMimeCapRelease(pv: LPVOID) -> HRESULT {
    if !pv.is_null() {
        if !CAP_BUFFERS.lock().unwrap().remove(&(pv as usize)) {
            return E_INVALIDARG;
        }
        CoTaskMemFree(pv);
    }
    S_OK
}

/// Retail `MimeOleSMimeCapAddSMimeCap` (RVA `0x2d020`).
pub unsafe extern "win64" fn MimeOleSMimeCapAddSMimeCap(
    pb_sym_caps: *const u8,
    cb_sym_caps: DWORD,
    pv: LPVOID,
) -> HRESULT {
    if pb_sym_caps.is_null()
        || cb_sym_caps == 0
        || pv.is_null()
        || !valid_bytes(pv.cast(), SMIME_CAP_COUNT, true)
    {
        return E_INVALIDARG;
    }
    let Some(raw) = read_guest_bytes(pb_sym_caps, cb_sym_caps as usize) else {
        return E_INVALIDARG;
    };
    let mut mask = [0u8; SMIME_CAP_COUNT];
    ptr::copy_nonoverlapping(pv.cast::<u8>(), mask.as_mut_ptr(), SMIME_CAP_COUNT);
    let hr = intersect_smime_cap_mask(&raw, &mut mask);
    if hr >= 0 {
        ptr::copy_nonoverlapping(mask.as_ptr(), pv.cast::<u8>(), SMIME_CAP_COUNT);
    }
    hr
}

/// Retail `MimeOleSMimeCapAddCert` (RVA `0x2cfd0`).
pub unsafe extern "win64" fn MimeOleSMimeCapAddCert(
    _pb_sym_caps: *const u8,
    _cb_sym_caps: DWORD,
    f_paranoid: BOOL,
    pv: LPVOID,
) -> HRESULT {
    if pv.is_null() || !valid_bytes(pv.cast(), SMIME_CAP_COUNT, true) {
        return E_INVALIDARG;
    }
    let mut mask = [0u8; SMIME_CAP_COUNT];
    ptr::copy_nonoverlapping(pv.cast::<u8>(), mask.as_mut_ptr(), SMIME_CAP_COUNT);

    // Verified at RVA 0x2cfd0..0x2d010: keeps index 0 (3DES) when f_paranoid != 0
    // or index 4 (RC2 40-bit) when f_paranoid == 0; clears all other kind==1 entries.
    let kept_idx = if f_paranoid != FALSE { 0usize } else { 4usize };
    for (i, entry) in SMIME_TABLE.iter().enumerate() {
        if entry.kind == SMIME_KIND_ENC && i != kept_idx {
            mask[i] = 0;
        }
    }
    ptr::copy_nonoverlapping(mask.as_ptr(), pv.cast::<u8>(), SMIME_CAP_COUNT);
    S_FALSE
}

/// Retail `MimeOleSMimeCapGetEncAlg` (RVA `0x2d040`).
pub unsafe extern "win64" fn MimeOleSMimeCapGetEncAlg(
    pv: LPVOID,
    pb_sym_caps: *mut u8,
    pcb_sym_caps: *mut DWORD,
    pdw_bits: *mut DWORD,
) -> HRESULT {
    smime_cap_get_alg(SMIME_KIND_ENC, pv, pb_sym_caps, pcb_sym_caps, pdw_bits)
}

/// Retail `MimeOleSMimeCapGetHashAlg` (RVA `0x2d070`).
pub unsafe extern "win64" fn MimeOleSMimeCapGetHashAlg(
    pv: LPVOID,
    pb_sym_caps: *mut u8,
    pcb_sym_caps: *mut DWORD,
    pdw_bits: *mut DWORD,
) -> HRESULT {
    smime_cap_get_alg(SMIME_KIND_HASH, pv, pb_sym_caps, pcb_sym_caps, pdw_bits)
}

/// Retail `MimeOleSMimeCapsFull` (RVA `0x2d700`).
pub unsafe extern "win64" fn MimeOleSMimeCapsFull(
    pv: LPVOID,
    f_full_encryption: BOOL,
    f_full_signing: BOOL,
    pb_sym_caps: *mut u8,
    pcb_sym_caps: *mut DWORD,
) -> HRESULT {
    if pcb_sym_caps.is_null() || !valid_bytes(pcb_sym_caps.cast(), size_of::<DWORD>(), true) {
        return E_INVALIDARG;
    }
    let need_pv = f_full_encryption != FALSE || f_full_signing != FALSE;
    let mut mask = [0u8; SMIME_CAP_COUNT];
    if need_pv {
        if pv.is_null() || !valid_bytes(pv.cast(), SMIME_CAP_COUNT, false) {
            return E_INVALIDARG;
        }
        ptr::copy_nonoverlapping(pv.cast::<u8>(), mask.as_mut_ptr(), SMIME_CAP_COUNT);
    }

    let mut items: Vec<(&str, &[u8])> = Vec::with_capacity(SMIME_CAP_COUNT);
    if f_full_encryption != FALSE {
        for (i, entry) in SMIME_TABLE.iter().enumerate() {
            if items.len() >= SMIME_CAP_COUNT {
                break;
            }
            if mask[i] != 0 && entry.kind == SMIME_KIND_ENC {
                items.push((entry.oid, entry.param));
            }
        }
    } else {
        items.push((OID_RC2, RC2_PARAM_40));
    }

    if f_full_signing != FALSE {
        for (i, entry) in SMIME_TABLE.iter().enumerate() {
            if items.len() >= SMIME_CAP_COUNT {
                break;
            }
            if mask[i] != 0 && entry.kind == SMIME_KIND_HASH {
                items.push((entry.oid, entry.param));
            }
        }
    } else if items.len() < SMIME_CAP_COUNT {
        items.push((OID_SHA1_RSA_OIW, &[]));
    }

    let Some(encoded) = encode_smime_capabilities(&items) else {
        return E_FAIL;
    };
    let needed = encoded.len() as DWORD;
    if pb_sym_caps.is_null() {
        ptr::write_unaligned(pcb_sym_caps, needed);
        return S_OK;
    }
    let cap = ptr::read_unaligned(pcb_sym_caps);
    ptr::write_unaligned(pcb_sym_caps, needed);
    if cap < needed {
        return E_FAIL;
    }
    if !write_guest_bytes(pb_sym_caps, &encoded) {
        return E_INVALIDARG;
    }
    S_OK
}

/// Retail `MimeOleSMimeCapsToDlg` (RVA `0x2d890`).
pub unsafe extern "win64" fn MimeOleSMimeCapsToDlg(
    pb_sym_caps: *const u8,
    cb_sym_caps: DWORD,
    c_certs: DWORD,
    rg_certs: *const LPVOID,
    hwnd_dlg: HWND,
    id_enc_algs: DWORD,
    id_sign_algs: DWORD,
    id_blob: DWORD,
) -> HRESULT {
    let mut enabled = [0u32; SMIME_CAP_COUNT];
    let mut sel_enc: i32 = -1;
    let mut sel_hash: i32 = -1;

    if cb_sym_caps != 0 {
        if pb_sym_caps.is_null() {
            return E_INVALIDARG;
        }
        let Some(raw) = read_guest_bytes(pb_sym_caps, cb_sym_caps as usize) else {
            return E_INVALIDARG;
        };
        let Some(caps) = decode_smime_capabilities(&raw) else {
            return CRYPT_E_ASN1_CORRUPT;
        };
        for cap in &caps {
            if let Some(j) = find_smime_table_index(cap) {
                enabled[j] = 1;
                if SMIME_TABLE[j].kind == SMIME_KIND_ENC && sel_enc == -1 {
                    sel_enc = j as i32;
                } else if SMIME_TABLE[j].kind == SMIME_KIND_HASH && sel_hash == -1 {
                    sel_hash = j as i32;
                }
            }
        }
    }

    if c_certs != 0 {
        let byte_len = (c_certs as usize).saturating_mul(size_of::<LPVOID>());
        if rg_certs.is_null() || !valid_bytes(rg_certs.cast(), byte_len, false) {
            return E_INVALIDARG;
        }
        for i in 0..c_certs as usize {
            let cert = ptr::read_unaligned(rg_certs.add(i));
            mark_cert_csp_dlg_flags(cert, &mut enabled);
        }
    } else {
        mark_cert_csp_dlg_flags(null_mut(), &mut enabled);
    }

    if id_enc_algs != 0 {
        let _ = SendDlgItemMessageA(hwnd_dlg, id_enc_algs as i32, CB_RESETCONTENT, 0, 0);
        for (i, entry) in SMIME_TABLE.iter().enumerate() {
            if enabled[i] != 0 && entry.kind == SMIME_KIND_ENC {
                if let Some(label) = entry.long_name_z {
                    let idx = SendDlgItemMessageA(
                        hwnd_dlg,
                        id_enc_algs as i32,
                        CB_ADDSTRING,
                        0,
                        label.as_ptr() as isize,
                    );
                    if idx >= 0 {
                        let _ = SendDlgItemMessageA(
                            hwnd_dlg,
                            id_enc_algs as i32,
                            CB_SETITEMDATA,
                            idx as usize,
                            i as isize,
                        );
                    }
                    if sel_enc == -1 {
                        sel_enc = i as i32;
                    }
                }
            }
        }
        if let Some(entry) = usize::try_from(sel_enc)
            .ok()
            .and_then(|i| SMIME_TABLE.get(i))
        {
            if let Some(label) = entry.long_name_z {
                let _ = SendDlgItemMessageA(
                    hwnd_dlg,
                    id_enc_algs as i32,
                    CB_SELECTSTRING,
                    usize::MAX,
                    label.as_ptr() as isize,
                );
            }
        }
    }

    if id_sign_algs != 0 {
        let _ = SendDlgItemMessageA(hwnd_dlg, id_sign_algs as i32, CB_RESETCONTENT, 0, 0);
        for (i, entry) in SMIME_TABLE.iter().enumerate() {
            if enabled[i] != 0 && entry.kind == SMIME_KIND_HASH {
                if let Some(label) = entry.long_name_z {
                    let idx = SendDlgItemMessageA(
                        hwnd_dlg,
                        id_sign_algs as i32,
                        CB_ADDSTRING,
                        0,
                        label.as_ptr() as isize,
                    );
                    if idx >= 0 {
                        let _ = SendDlgItemMessageA(
                            hwnd_dlg,
                            id_sign_algs as i32,
                            CB_SETITEMDATA,
                            idx as usize,
                            i as isize,
                        );
                    }
                    if sel_hash == -1 {
                        sel_hash = i as i32;
                    }
                }
            }
        }
        if let Some(entry) = usize::try_from(sel_hash)
            .ok()
            .and_then(|i| SMIME_TABLE.get(i))
        {
            if let Some(label) = entry.long_name_z {
                let _ = SendDlgItemMessageA(
                    hwnd_dlg,
                    id_sign_algs as i32,
                    CB_SELECTSTRING,
                    usize::MAX,
                    label.as_ptr() as isize,
                );
            }
        }
    }

    if id_blob != 0 {
        let _ = SendDlgItemMessageA(
            hwnd_dlg,
            id_blob as i32,
            BM_SETCHECK,
            enabled[8] as usize,
            0,
        );
    }

    S_OK
}

/// Retail `MimeOleSMimeCapsFromDlg` (RVA `0x2d320`).
pub unsafe extern "win64" fn MimeOleSMimeCapsFromDlg(
    hwnd_dlg: HWND,
    id_enc_algs: DWORD,
    id_sign_algs: DWORD,
    id_blob: DWORD,
    pb_sym_caps: *mut u8,
    pcb_sym_caps: *mut DWORD,
) -> HRESULT {
    if pcb_sym_caps.is_null() || !valid_bytes(pcb_sym_caps.cast(), size_of::<DWORD>(), true) {
        return E_INVALIDARG;
    }

    let mut present = [0u32; SMIME_CAP_COUNT];
    let mut sel_enc: i32 = -1;
    let mut sel_hash: i32 = -1;

    if id_enc_algs != 0 {
        let cur = SendDlgItemMessageA(hwnd_dlg, id_enc_algs as i32, CB_GETCURSEL, 0, 0);
        if cur >= 0 {
            sel_enc = SendDlgItemMessageA(
                hwnd_dlg,
                id_enc_algs as i32,
                CB_GETITEMDATA,
                cur as usize,
                0,
            ) as i32;
        }
        let count = SendDlgItemMessageA(hwnd_dlg, id_enc_algs as i32, CB_GETCOUNT, 0, 0);
        if count > 0 {
            for k in 0..(count as usize).min(256) {
                let data = SendDlgItemMessageA(hwnd_dlg, id_enc_algs as i32, CB_GETITEMDATA, k, 0);
                if data >= 0 && (data as usize) < SMIME_CAP_COUNT {
                    present[data as usize] = 1;
                }
            }
        }
    }

    if id_sign_algs != 0 {
        let cur = SendDlgItemMessageA(hwnd_dlg, id_sign_algs as i32, CB_GETCURSEL, 0, 0);
        if cur >= 0 {
            sel_hash = SendDlgItemMessageA(
                hwnd_dlg,
                id_sign_algs as i32,
                CB_GETITEMDATA,
                cur as usize,
                0,
            ) as i32;
        }
        let count = SendDlgItemMessageA(hwnd_dlg, id_sign_algs as i32, CB_GETCOUNT, 0, 0);
        if count > 0 {
            for k in 0..(count as usize).min(256) {
                let data = SendDlgItemMessageA(hwnd_dlg, id_sign_algs as i32, CB_GETITEMDATA, k, 0);
                if data >= 0 && (data as usize) < SMIME_CAP_COUNT {
                    present[data as usize] = 1;
                }
            }
        }
    }

    let mut items: Vec<(&str, &[u8])> = Vec::with_capacity(SMIME_CAP_COUNT);
    if id_enc_algs != 0 {
        if let Some(entry) = usize::try_from(sel_enc)
            .ok()
            .and_then(|i| SMIME_TABLE.get(i))
        {
            items.push((entry.oid, entry.param));
        }
        for (i, entry) in SMIME_TABLE.iter().enumerate() {
            if items.len() >= SMIME_CAP_COUNT {
                break;
            }
            if present[i] != 0 && entry.kind == SMIME_KIND_ENC && i as i32 != sel_enc {
                items.push((entry.oid, entry.param));
            }
        }
    } else {
        items.push((OID_RC2, RC2_PARAM_40));
    }

    if id_sign_algs != 0 {
        if let Some(entry) = usize::try_from(sel_hash)
            .ok()
            .and_then(|i| SMIME_TABLE.get(i))
        {
            if items.len() < SMIME_CAP_COUNT {
                items.push((entry.oid, entry.param));
            }
        }
        for (i, entry) in SMIME_TABLE.iter().enumerate() {
            if items.len() >= SMIME_CAP_COUNT {
                break;
            }
            if present[i] != 0 && entry.kind == SMIME_KIND_HASH && i as i32 != sel_hash {
                items.push((entry.oid, entry.param));
            }
        }
    } else if items.len() < SMIME_CAP_COUNT {
        items.push((OID_SHA1_RSA_OIW, &[]));
    }

    if id_blob != 0 && items.len() < SMIME_CAP_COUNT {
        if SendDlgItemMessageA(hwnd_dlg, id_blob as i32, BM_GETCHECK, 0, 0) == 1 {
            items.push((SMIME_TABLE[8].oid, SMIME_TABLE[8].param));
        }
    }

    let Some(encoded) = encode_smime_capabilities(&items) else {
        return E_FAIL;
    };
    let needed = encoded.len() as DWORD;
    if pb_sym_caps.is_null() {
        ptr::write_unaligned(pcb_sym_caps, needed);
        return S_OK;
    }
    let cap = ptr::read_unaligned(pcb_sym_caps);
    ptr::write_unaligned(pcb_sym_caps, needed);
    if cap < needed {
        return E_FAIL;
    }
    if !write_guest_bytes(pb_sym_caps, &encoded) {
        return E_INVALIDARG;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// 2. Guest-Local File Metadata & Attachment Helpers (9)
// ---------------------------------------------------------------------------

fn wide_basename_slice(path: &[u16]) -> &[u16] {
    let mut start = 0usize;
    for (i, &u) in path.iter().enumerate() {
        if u == b'\\' as u16 || u == b'/' as u16 {
            if i + 1 < path.len() {
                start = i + 1;
            }
        }
    }
    &path[start..]
}

fn wide_extension_slice(name: &[u16]) -> &[u16] {
    let mut last_dot = None;
    for (i, &u) in name.iter().enumerate() {
        if u == b'.' as u16 {
            last_dot = Some(i);
        } else if u == b'\\' as u16 || u == b'/' as u16 || u == b' ' as u16 {
            last_dot = None;
        }
    }
    match last_dot {
        Some(idx) => &name[idx..],
        None => &name[name.len()..],
    }
}

/// Retail helper `0x18008d0b0` + `0x18008dd90`: formats basename into `cap`
/// UTF-16 code units, ellipsizing with `"..." + ext` and returning
/// `STRSAFE_S_TRUNCATED` (`0x000401A0`) when truncated.
fn format_ellipsized_basename(path: &[u16], cap: usize) -> Result<(Vec<u16>, HRESULT), HRESULT> {
    if cap == 0 || cap > STRSAFE_MAX_CCH {
        return Err(E_INVALIDARG);
    }
    let mut path_z = Vec::with_capacity(path.len() + 1);
    path_z.extend_from_slice(path);
    path_z.push(0);
    let base_units = unsafe {
        let base_ptr = PathFindFileNameW(path_z.as_ptr());
        if base_ptr.is_null() {
            wide_basename_slice(path)
        } else {
            let offset = (base_ptr as usize).saturating_sub(path_z.as_ptr() as usize) / 2;
            if offset <= path.len() {
                &path[offset..]
            } else {
                wide_basename_slice(path)
            }
        }
    };

    if base_units.len() + 1 <= cap {
        return Ok((base_units.to_vec(), S_OK));
    }

    let ext = wide_extension_slice(base_units);
    let tail_len = ext.len().saturating_add(3); // "..." + ext
    if tail_len.saturating_add(1) > cap {
        return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
    }
    let prefix_len = cap - 1 - tail_len;
    let mut out = Vec::with_capacity(cap - 1);
    out.extend_from_slice(&base_units[..prefix_len]);
    out.extend_from_slice(&[b'.' as u16, b'.' as u16, b'.' as u16]);
    out.extend_from_slice(ext);
    Ok((out, STRSAFE_S_TRUNCATED))
}

/// Retail helper `HrCreateDisplayNameWithSizeForFile` (RVA `0x8d100`).
unsafe fn create_display_name_with_size(
    path: &[u16],
    file_size: u64,
    cap: usize,
) -> Result<Vec<u16>, HRESULT> {
    if cap == 0 || cap > STRSAFE_MAX_CCH {
        return Err(E_INVALIDARG);
    }
    let mut size_buf = [0u16; 21];
    if StrFormatByteSizeW(file_size as i64, size_buf.as_mut_ptr(), 21).is_null() {
        return Err(E_INVALIDARG);
    }
    let size_len = size_buf.iter().position(|&u| u == 0).unwrap_or(20);
    // Retail formats " (%s)" into a 24-wchar stack buffer (`0x18008d191`).
    let mut suffix = Vec::with_capacity(size_len + 3);
    suffix.push(b' ' as u16);
    suffix.push(b'(' as u16);
    suffix.extend_from_slice(&size_buf[..size_len]);
    suffix.push(b')' as u16);
    if suffix.len() > 23 {
        suffix.truncate(23);
    }

    if cap <= suffix.len() {
        return Err(E_INVALIDARG);
    }
    let (mut display, _hr) = format_ellipsized_basename(path, cap - suffix.len())?;
    display.extend_from_slice(&suffix);
    if display.len() + 1 > cap {
        return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
    }
    Ok(display)
}

/// Retail `HrGetDisplayNameWithSizeForFile` (RVA `0x23650`).
pub unsafe extern "win64" fn HrGetDisplayNameWithSizeForFile(
    psz_path: LPCWSTR,
    psz_display: LPWSTR,
    cch_display: usize,
) -> HRESULT {
    let display_writable = !psz_display.is_null()
        && cch_display > 0
        && cch_display <= STRSAFE_MAX_CCH
        && cch_display
            .checked_mul(2)
            .is_some_and(|bytes| valid_bytes(psz_display.cast(), bytes, true));

    let clear_on_err = || {
        if !psz_display.is_null()
            && cch_display > 0
            && valid_bytes(psz_display.cast(), size_of::<u16>(), true)
        {
            ptr::write_unaligned(psz_display, 0u16);
        }
    };

    if psz_path.is_null() || psz_display.is_null() || !display_writable {
        clear_on_err();
        return E_INVALIDARG;
    }

    let Ok(Some(path_units)) = read_wide_checked(psz_path, MAX_WIDE_SCAN) else {
        clear_on_err();
        return E_INVALIDARG;
    };

    let mut path_z = Vec::with_capacity(path_units.len() + 1);
    path_z.extend_from_slice(&path_units);
    path_z.push(0);

    // WIN32_FILE_ATTRIBUTE_DATA is 36 bytes:
    // nFileSizeHigh at +0x1c, nFileSizeLow at +0x20.
    let mut fad = [0u8; 36];
    let has_attrs = GetFileAttributesExW(path_z.as_ptr(), 0, fad.as_mut_ptr()) != FALSE;

    if has_attrs {
        let size_hi = u32::from_le_bytes([fad[28], fad[29], fad[30], fad[31]]);
        let size_lo = u32::from_le_bytes([fad[32], fad[33], fad[34], fad[35]]);
        let file_size = ((size_hi as u64) << 32) | (size_lo as u64);
        match create_display_name_with_size(&path_units, file_size, cch_display) {
            Ok(out) => {
                write_wide_slice(psz_display, cch_display, &out);
                S_OK
            }
            Err(hr) => {
                clear_on_err();
                hr
            }
        }
    } else {
        match format_ellipsized_basename(&path_units, cch_display) {
            Ok((out, hr)) => {
                write_wide_slice(psz_display, cch_display, &out);
                hr
            }
            Err(hr) => {
                clear_on_err();
                hr
            }
        }
    }
}

/// Retail `HrGetAttachIconByFile` (RVA `0x8d690`).
pub unsafe extern "win64" fn HrGetAttachIconByFile(
    psz_file: LPCWSTR,
    f_large: BOOL,
    ph_icon: *mut HANDLE,
) -> HRESULT {
    if ph_icon.is_null() || !valid_bytes(ph_icon.cast(), size_of::<HANDLE>(), true) {
        return E_INVALIDARG;
    }
    let file_units = match read_wide_checked(psz_file, MAX_WIDE_SCAN) {
        Ok(opt) => opt,
        Err(()) => return E_INVALIDARG,
    };

    let mut h_icon: usize = 0;
    if let Some(units) = file_units {
        let mut path_z = Vec::with_capacity(units.len() + 1);
        path_z.extend_from_slice(&units);
        path_z.push(0);

        let mut shfi = [0u8; SHFILEINFOW_SIZE as usize];
        let small_bit = if f_large != FALSE { 0 } else { SHGFI_SMALLICON };

        if GetFileAttributesW(path_z.as_ptr()) != INVALID_FILE_ATTRIBUTES {
            let _ = SHGetFileInfoW(
                path_z.as_ptr(),
                0,
                shfi.as_mut_ptr(),
                SHFILEINFOW_SIZE,
                SHGFI_ICON | small_bit,
            );
            h_icon = ptr::read_unaligned(shfi.as_ptr() as *const usize);
        } else {
            let ext_ptr = PathFindExtensionW(path_z.as_ptr());
            if !ext_ptr.is_null() {
                let _ = SHGetFileInfoW(
                    ext_ptr,
                    FILE_ATTRIBUTE_NORMAL,
                    shfi.as_mut_ptr(),
                    SHFILEINFOW_SIZE,
                    SHGFI_USEFILEATTRIBUTES | SHGFI_ICON | small_bit,
                );
                h_icon = ptr::read_unaligned(shfi.as_ptr() as *const usize);
            }
        }
    }

    if h_icon == 0 {
        // Fallback to an owned copy of stock IDI_APPLICATION (destroyable via DestroyIcon).
        let stock = LoadIconA(null_mut(), IDI_APPLICATION as LPCSTR);
        if stock != 0 {
            h_icon = CopyIcon(stock);
        }
    }

    ptr::write_unaligned(ph_icon, h_icon as HANDLE);
    S_OK
}

unsafe fn query_body_filename_w(p_msg: LPVOID, h_body: HBODY) -> Option<LPWSTR> {
    for pid in [PID_ATT_GENFNAME, PID_PAR_FILENAME, PID_PAR_NAME] {
        if !valid_com_slot(p_msg, 33) {
            return None;
        }
        let mut out: LPWSTR = null_mut();
        let hr = MimeOleGetBodyPropW(p_msg, h_body, pid as LPCSTR, 0, &mut out);
        if hr >= 0 && !out.is_null() {
            return Some(out);
        }
        if !out.is_null() {
            CoTaskMemFree(out.cast());
        }
        if hr != MIME_E_NOT_FOUND {
            break;
        }
    }
    None
}

/// Retail `HrGetAttachIcon` (RVA `0x8d5d0`).
pub unsafe extern "win64" fn HrGetAttachIcon(
    p_msg: LPVOID,
    h_body: HBODY,
    f_large: BOOL,
    ph_icon: *mut HANDLE,
) -> HRESULT {
    if ph_icon.is_null()
        || !valid_bytes(ph_icon.cast(), size_of::<HANDLE>(), true)
        || p_msg.is_null()
        || h_body.is_null()
        || !valid_com_slot(p_msg, 33)
    {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(ph_icon, null_mut());

    let pwsz_name = query_body_filename_w(p_msg, h_body);
    if !valid_bytes(ph_icon.cast(), size_of::<HANDLE>(), true) {
        if let Some(name) = pwsz_name {
            CoTaskMemFree(name.cast());
        }
        return E_INVALIDARG;
    }
    let hr = if let Some(name_ptr) = pwsz_name {
        // Retail truncates body filenames >= MAX_PATH (260) at index 259.
        let mut clamped = match read_wide_checked(name_ptr, MAX_WIDE_SCAN) {
            Ok(Some(mut u)) => {
                if u.len() >= MAX_PATH_WCHARS {
                    u.truncate(MAX_PATH_WCHARS - 1);
                }
                u
            }
            _ => Vec::new(),
        };
        clamped.push(0);
        let r = HrGetAttachIconByFile(clamped.as_ptr(), f_large, ph_icon);
        CoTaskMemFree(name_ptr.cast());
        r
    } else {
        HrGetAttachIconByFile(null(), f_large, ph_icon)
    };
    hr
}

/// Retail `HrAttachDataFromFile` (RVA `0x8cfe0`).
pub unsafe extern "win64" fn HrAttachDataFromFile(
    p_stm: LPVOID,
    psz_file: LPCWSTR,
    pp_attach: *mut LPVOID,
) -> HRESULT {
    if !valid_bytes(pp_attach.cast(), size_of::<LPVOID>(), true) {
        return E_INVALIDARG;
    }
    let file_units = match read_wide_checked(psz_file, MAX_WIDE_SCAN) {
        Ok(Some(u)) => u,
        Ok(None) => Vec::new(),
        Err(()) => return E_INVALIDARG,
    };
    if !p_stm.is_null() && (!valid_com_slot(p_stm, 1) || !valid_com_slot(p_stm, 2)) {
        return E_INVALIDARG;
    }

    let raw = CoTaskMemAlloc(size_of::<AttachData>()) as *mut AttachData;
    if raw.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut data: AttachData = std::mem::zeroed();

    let mut path_z = Vec::with_capacity(file_units.len() + 1);
    path_z.extend_from_slice(&file_units);
    path_z.push(0);

    if !psz_file.is_null() {
        let _ = HrGetDisplayNameWithSizeForFile(
            path_z.as_ptr(),
            data.sz_display.as_mut_ptr(),
            MAX_PATH_WCHARS,
        );
        copy_wide_into_fixed(&file_units, &mut data.sz_file_name);
        if p_stm.is_null() {
            copy_wide_into_fixed(&file_units, &mut data.sz_temp_file);
        }
    }

    if !p_stm.is_null() {
        safe_com_add_ref(p_stm);
        data.pstm = p_stm;
    }

    let mut h_icon: HANDLE = null_mut();
    let _ = HrGetAttachIconByFile(
        if psz_file.is_null() {
            null()
        } else {
            path_z.as_ptr()
        },
        FALSE,
        &mut h_icon,
    );
    data.h_icon = h_icon as usize;

    publish_attachment(raw, data, pp_attach)
}

unsafe fn is_safe_attachment_filename(units: &[u16]) -> bool {
    if units.is_empty() {
        return true;
    }
    let mut wide_z = Vec::with_capacity(units.len() + 1);
    wide_z.extend_from_slice(units);
    wide_z.push(0);
    let ext = PathFindExtensionW(wide_z.as_ptr());
    if ext.is_null() || ptr::read_unaligned(ext) == 0 {
        return true;
    }
    AssocIsDangerous(ext) == FALSE
}

/// Retail `HrAttachDataFromBodyPart` (RVA `0x8ce40`).
pub unsafe extern "win64" fn HrAttachDataFromBodyPart(
    p_msg: LPVOID,
    h_body: HBODY,
    pp_attach: *mut LPVOID,
    _f_unsafe: BOOL,
) -> HRESULT {
    if p_msg.is_null()
        || h_body.is_null()
        || pp_attach.is_null()
        || !valid_bytes(pp_attach.cast(), size_of::<LPVOID>(), true)
        || !valid_com_slot(p_msg, 16)
    {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pp_attach, null_mut());

    let raw = CoTaskMemAlloc(size_of::<AttachData>()) as *mut AttachData;
    if raw.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut data: AttachData = std::mem::zeroed();

    // 1. Try IMimeMessageTree::BindToObject(h_body, IID_IMimeBodyW, &pBodyW) -> GetDisplayNameW (slot 44).
    let mut p_body_w: LPVOID = null_mut();
    let hr_bw = safe_com_call(
        p_msg,
        16,
        &[
            h_body as u64,
            &IID_IMIME_BODY_W as *const Guid as u64,
            &mut p_body_w as *mut LPVOID as u64,
        ],
    );
    if hr_bw == S_OK && !p_body_w.is_null() {
        let mut pwsz_disp: LPWSTR = null_mut();
        if safe_com_call(p_body_w, 44, &[&mut pwsz_disp as *mut LPWSTR as u64]) == S_OK
            && !pwsz_disp.is_null()
        {
            if let Ok(Some(units)) = read_wide_checked(pwsz_disp, MAX_WIDE_SCAN) {
                copy_wide_into_fixed(&units, &mut data.sz_display);
            }
            CoTaskMemFree(pwsz_disp.cast());
        }
        safe_com_release(p_body_w);
    } else {
        // Fallback for IMimeBody (ANSI GetDisplayName at slot 30).
        let mut p_body: LPVOID = null_mut();
        let hr_b = safe_com_call(
            p_msg,
            16,
            &[
                h_body as u64,
                &IID_IMimeBody as *const Guid as u64,
                &mut p_body as *mut LPVOID as u64,
            ],
        );
        if hr_b == S_OK && !p_body.is_null() {
            let mut psz_disp: LPSTR = null_mut();
            if safe_com_call(p_body, 30, &[&mut psz_disp as *mut LPSTR as u64]) == S_OK
                && !psz_disp.is_null()
            {
                if let Ok(bytes) = read_terminated_bytes::<1>(psz_disp as usize, MAX_WIDE_SCAN) {
                    let units: Vec<u16> = String::from_utf8_lossy(&bytes).encode_utf16().collect();
                    copy_wide_into_fixed(&units, &mut data.sz_display);
                }
                CoTaskMemFree(psz_disp.cast());
            }
            safe_com_release(p_body);
        }
    }

    // 2. Query filename property (PID_ATT_GENFNAME 0x2e, fallback 41/44).
    let mut fname_units = Vec::new();
    if let Some(pwsz_fname) = query_body_filename_w(p_msg, h_body) {
        if let Ok(Some(units)) = read_wide_checked(pwsz_fname, MAX_WIDE_SCAN) {
            copy_wide_into_fixed(&units, &mut data.sz_file_name);
            fname_units = units;
        }
        CoTaskMemFree(pwsz_fname.cast());
    }

    // 3. Extract attachment icon via HrGetAttachIcon.
    let mut h_icon: HANDLE = null_mut();
    let _ = HrGetAttachIcon(p_msg, h_body, FALSE, &mut h_icon);
    data.h_icon = h_icon as usize;
    data.h_attach = h_body;
    data.f_safe = if is_safe_attachment_filename(&fname_units) {
        TRUE
    } else {
        FALSE
    };

    publish_attachment(raw, data, pp_attach)
}

unsafe fn publish_attachment(raw: *mut AttachData, data: AttachData, out: *mut LPVOID) -> HRESULT {
    // Guest COM methods can reenter the runtime and invalidate the output slot.
    if !valid_bytes(out.cast(), size_of::<LPVOID>(), true) {
        if data.h_icon != 0 {
            DestroyIcon(data.h_icon);
        }
        if !data.pstm.is_null() {
            safe_com_release(data.pstm);
        }
        CoTaskMemFree(raw.cast());
        return E_INVALIDARG;
    }
    ATTACHMENTS
        .lock()
        .unwrap()
        .insert(raw as usize, (data.pstm as usize, data.h_icon));
    ptr::write_unaligned(raw, data);
    ptr::write_unaligned(out, raw.cast());
    S_OK
}

/// Retail `HrFreeAttachData` (RVA `0x8d570`, helper `0x8cacc`).
pub unsafe extern "win64" fn HrFreeAttachData(p_attach: LPVOID) -> HRESULT {
    if p_attach.is_null() {
        return S_OK;
    }
    let Some((stream, icon)) = ATTACHMENTS.lock().unwrap().remove(&(p_attach as usize)) else {
        return E_INVALIDARG;
    };
    CoTaskMemFree(p_attach);
    if icon != 0 {
        DestroyIcon(icon);
    }
    if stream != 0 {
        safe_com_release(stream as LPVOID);
    }
    S_OK
}

/// Retail helper `0x18008cbe4`: resolves `CSIDL_PERSONAL` inside the guest VFS
/// and caches it in `LAST_OPEN_DIR`.
pub(super) unsafe fn ensure_last_open_dir() -> Vec<u16> {
    let lock = LAST_OPEN_DIR.get_or_init(|| Mutex::new(Vec::new()));
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let needs_refresh = guard.is_empty() || {
        let mut z = guard.clone();
        z.push(0);
        PathFileExistsW(z.as_ptr()) == FALSE
    };
    if needs_refresh {
        let mut pidl: *mut u8 = null_mut();
        let hr = SHGetFolderLocation(null_mut(), CSIDL_PERSONAL, null_mut(), 0, &mut pidl);
        if hr >= 0 && !pidl.is_null() {
            let mut wbuf = [0u16; MAX_PATH_WCHARS];
            if SHGetPathFromIDListW(pidl, wbuf.as_mut_ptr()) != FALSE {
                let len = wbuf.iter().position(|&u| u == 0).unwrap_or(MAX_PATH_WCHARS);
                guard.clear();
                guard.extend_from_slice(&wbuf[..len]);
            }
            CoTaskMemFree(pidl.cast());
        }
    }
    guard.clone()
}

pub(super) fn set_last_open_dir(units: Vec<u16>) {
    let lock = LAST_OPEN_DIR.get_or_init(|| Mutex::new(Vec::new()));
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = units;
}

/// Retail `HrGetLastOpenFileDirectoryW` (RVA `0x8d840`).
pub unsafe extern "win64" fn HrGetLastOpenFileDirectoryW(cch_max: i32, psz_dir: LPWSTR) -> HRESULT {
    if cch_max <= 0
        || psz_dir.is_null()
        || !(cch_max as usize)
            .checked_mul(2)
            .is_some_and(|bytes| valid_bytes(psz_dir.cast(), bytes, true))
    {
        return E_INVALIDARG;
    }
    let dir = ensure_last_open_dir();
    write_wide_slice(psz_dir, cch_max as usize, &dir);
    S_OK
}

/// Retail `HrGetLastOpenFileDirectory` (RVA `0x8d7a0`).
pub unsafe extern "win64" fn HrGetLastOpenFileDirectory(cch_max: i32, psz_dir: LPSTR) -> HRESULT {
    if cch_max <= 0 || psz_dir.is_null() || !valid_bytes(psz_dir, cch_max as usize, true) {
        return E_INVALIDARG;
    }
    let dir = ensure_last_open_dir();
    let cap = cch_max as usize;
    let mut tmp = vec![0u8; cap];
    if !dir.is_empty() && cap > 1 {
        let written = WideCharToMultiByte(
            0, // CP_ACP
            0,
            dir.as_ptr(),
            dir.len() as i32,
            tmp.as_mut_ptr(),
            (cap - 1) as i32,
            null(),
            null_mut(),
        );
        if written > 0 && (written as usize) < cap {
            tmp[written as usize] = 0;
        } else {
            // Fall back to bounded ASCII/UTF-8 truncation on small buffers.
            let text = String::from_utf16_lossy(&dir);
            let bytes = text.as_bytes();
            let n = bytes.len().min(cap - 1);
            tmp[..n].copy_from_slice(&bytes[..n]);
            tmp[n] = 0;
        }
    }
    tmp[cap - 1] = 0;
    ptr::copy_nonoverlapping(tmp.as_ptr(), psz_dir, cap);
    S_OK
}

unsafe fn istream_read(stm: LPVOID, buf: &mut [u8]) -> Result<usize, HRESULT> {
    let mut read = 0u32;
    let hr = safe_com_call(
        stm,
        3,
        &[
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
            &mut read as *mut u32 as u64,
        ],
    );
    if hr < 0 {
        return Err(hr);
    }
    let n = read as usize;
    if n > buf.len() {
        return Err(E_FAIL);
    }
    Ok(n)
}

unsafe fn istream_write_all(stm: LPVOID, data: &[u8]) -> Result<(), HRESULT> {
    let mut written_total = 0usize;
    while written_total < data.len() {
        let slice = &data[written_total..];
        let mut written = 0u32;
        let hr = safe_com_call(
            stm,
            4,
            &[
                slice.as_ptr() as u64,
                slice.len() as u64,
                &mut written as *mut u32 as u64,
            ],
        );
        if hr < 0 {
            return Err(hr);
        }
        let n = written as usize;
        if n == 0 || n > slice.len() {
            return Err(E_FAIL);
        }
        written_total += n;
    }
    Ok(())
}

unsafe fn istream_rewind(stm: LPVOID) -> Result<(), HRESULT> {
    let mut new_pos = 0u64;
    let hr = safe_com_call(
        stm,
        5,
        &[
            0u64, // dlibMove = 0
            0u64, // STREAM_SEEK_SET = 0
            &mut new_pos as *mut u64 as u64,
        ],
    );
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn is_html_target_path(path_z: &[u16]) -> bool {
    let text_html = to_wide_z("text/html");
    if PathIsContentTypeW(path_z.as_ptr(), text_html.as_ptr()) != FALSE {
        return true;
    }
    let without_nul = path_z.strip_suffix(&[0]).unwrap_or(path_z);
    let ext = wide_extension_slice(without_nul);
    let ext_ascii: Option<String> = ext
        .iter()
        .map(|&u| {
            u8::try_from(u)
                .ok()
                .map(|b| (b as char).to_ascii_lowercase())
        })
        .collect();
    matches!(ext_ascii.as_deref(), Some(".htm" | ".html"))
}

/// Retail `HrSaveAttachToFile` (RVA `0x8d8a0`).
pub unsafe extern "win64" fn HrSaveAttachToFile(
    p_msg: LPVOID,
    h_attach: HBODY,
    psz_file: LPCWSTR,
) -> HRESULT {
    if p_msg.is_null() || h_attach.is_null() || psz_file.is_null() || !valid_com_slot(p_msg, 16) {
        return E_INVALIDARG;
    }
    let Ok(Some(file_units)) = read_wide_checked(psz_file, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };
    if file_units.is_empty() {
        return E_INVALIDARG;
    }
    let mut file_z = Vec::with_capacity(file_units.len() + 1);
    file_z.extend_from_slice(&file_units);
    file_z.push(0);

    // 1. Bind source body to IStream (with fallback to IMimeBody::GetData(IET_BINARY)).
    let mut p_src: LPVOID = null_mut();
    let mut hr = safe_com_call(
        p_msg,
        16,
        &[
            h_attach as u64,
            &IID_IStream as *const Guid as u64,
            &mut p_src as *mut LPVOID as u64,
        ],
    );
    if hr == E_NOINTERFACE || p_src.is_null() {
        let mut p_body: LPVOID = null_mut();
        let hr_body = safe_com_call(
            p_msg,
            16,
            &[
                h_attach as u64,
                &IID_IMimeBody as *const Guid as u64,
                &mut p_body as *mut LPVOID as u64,
            ],
        );
        if hr_body >= 0 && !p_body.is_null() {
            // IMimeBody::GetData is vtable slot 36; IET_BINARY = 0.
            hr = safe_com_call(p_body, 36, &[0u64, &mut p_src as *mut LPVOID as u64]);
            safe_com_release(p_body);
        } else if hr >= 0 {
            hr = hr_body;
        }
    }
    if hr < 0 || p_src.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    if !valid_com_slot(p_src, 3) || !valid_com_slot(p_src, 5) {
        safe_com_release(p_src);
        return E_INVALIDARG;
    }

    // 2. Open destination guest VFS file stream.
    let mut p_dst: LPVOID = null_mut();
    let hr_open = SHCreateStreamOnFileEx(
        file_z.as_ptr(),
        STGM_WRITE | STGM_CREATE | STGM_SHARE_DENY_NONE,
        FILE_ATTRIBUTE_NORMAL,
        TRUE,
        null_mut(),
        &mut p_dst,
    );
    if hr_open < 0 || p_dst.is_null() {
        safe_com_release(p_src);
        return if hr_open < 0 { hr_open } else { E_FAIL };
    }

    // 3. If destination is HTML, preserve BOM and prepend retail Mark-of-the-Web comment.
    let copy_result: Result<(), HRESULT> = (|| {
        if is_html_target_path(&file_z) {
            let mut probe = [0u8; 3];
            let n = istream_read(p_src, &mut probe)?;
            if n >= 2 && probe[0] == 0xFF && probe[1] == 0xFE {
                // UTF-16 LE BOM + UTF-16 LE MOTW (0x6c bytes) + any 3rd byte read.
                istream_write_all(p_dst, &[0xFF, 0xFE])?;
                let mut motw_w = Vec::with_capacity(MOTW_ASCII.len() * 2);
                for &b in MOTW_ASCII {
                    motw_w.push(b);
                    motw_w.push(0);
                }
                istream_write_all(p_dst, &motw_w)?;
                if n == 3 {
                    istream_write_all(p_dst, &probe[2..3])?;
                }
            } else if n == 3 && probe == [0xEF, 0xBB, 0xBF] {
                // UTF-8 BOM + ASCII MOTW (0x36 bytes).
                istream_write_all(p_dst, &[0xEF, 0xBB, 0xBF])?;
                istream_write_all(p_dst, MOTW_ASCII)?;
            } else {
                // Rewind (or write probed prefix if seek is unsupported) after ASCII MOTW.
                istream_write_all(p_dst, MOTW_ASCII)?;
                if istream_rewind(p_src).is_err() && n > 0 {
                    istream_write_all(p_dst, &probe[..n])?;
                }
            }
        }

        let mut chunk = [0u8; 4096];
        let mut total = 0usize;
        loop {
            let n = istream_read(p_src, &mut chunk)?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n);
            if total > MAX_ATTACH_STREAM_BYTES {
                return Err(E_OUTOFMEMORY);
            }
            istream_write_all(p_dst, &chunk[..n])?;
        }
        Ok(())
    })();

    safe_com_release(p_dst);
    safe_com_release(p_src);
    match copy_result {
        Ok(()) => S_OK,
        Err(err_hr) => err_hr,
    }
}

// ---------------------------------------------------------------------------
// Native unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{CreateFileW, DeleteFileW, GetTempPathW, ReadFile, WriteFile};
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::inetcomm::{MimeOleCreateMessage, MimeOleCreateVirtualStream};
    use crate::strings::{from_ansi, from_wide};
    use crate::user32::window::{CreateWindowExA, DestroyWindow};
    use std::sync::atomic::{AtomicU32, Ordering};

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const WS_CHILD: u32 = 0x4000_0000;
    const CBS_DROPDOWNLIST: u32 = 0x0003;
    const BS_AUTOCHECKBOX: u32 = 0x0003;

    unsafe fn make_temp_file_path(suffix: &str) -> Vec<u16> {
        static SEQ: AtomicU32 = AtomicU32::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut dir = [0u16; MAX_PATH_WCHARS];
        let len = GetTempPathW(MAX_PATH_WCHARS as u32, dir.as_mut_ptr()) as usize;
        assert!(len > 0 && len < MAX_PATH_WCHARS - 64);
        let mut base = from_wide(dir.as_ptr());
        if !base.ends_with('\\') {
            base.push('\\');
        }
        base.push_str(&format!("inetcomm_retail_{id}_{suffix}"));
        to_wide_z(&base)
    }

    unsafe fn write_guest_file(path_z: &[u16], bytes: &[u8]) {
        let h = CreateFileW(
            path_z.as_ptr(),
            GENERIC_WRITE,
            0,
            null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        assert_ne!(h, crate::types::INVALID_HANDLE_VALUE);
        let mut written = 0u32;
        assert_eq!(
            WriteFile(
                h,
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                &mut written,
                null_mut()
            ),
            TRUE
        );
        assert_eq!(written as usize, bytes.len());
        CloseHandle(h);
    }

    unsafe fn read_guest_file(path_z: &[u16]) -> Vec<u8> {
        let h = CreateFileW(
            path_z.as_ptr(),
            GENERIC_READ,
            1,
            null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        assert_ne!(h, crate::types::INVALID_HANDLE_VALUE);
        let mut out = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            let mut got = 0u32;
            assert_eq!(
                ReadFile(
                    h,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut got,
                    null_mut()
                ),
                TRUE
            );
            if got == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..got as usize]);
        }
        CloseHandle(h);
        out
    }

    #[test]
    fn smime_cap_lifecycle_intersection_alg_name_and_strength() {
        unsafe {
            // Negative checks.
            assert_eq!(MimeOleSMimeCapInit(null(), 0, null_mut()), E_INVALIDARG);
            assert_eq!(
                MimeOleSMimeCapAddSMimeCap(null(), 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                MimeOleSMimeCapAddCert(null(), 0, TRUE, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                MimeOleSMimeCapGetEncAlg(null_mut(), null_mut(), null_mut(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                MimeOleSMimeCapGetHashAlg(null_mut(), null_mut(), null_mut(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                MimeOleSMimeCapsFull(null_mut(), TRUE, TRUE, null_mut(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                MimeOleAlgNameFromSMimeCap(null(), 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                MimeOleAlgStrengthFromSMimeCap(null(), 0, FALSE, null_mut()),
                E_INVALIDARG
            );

            // Default CSP init -> 3DES (168) + SHA-1 (160).
            let mut pv: LPVOID = null_mut();
            assert_eq!(MimeOleSMimeCapInit(null(), 0, &mut pv), S_OK);
            assert!(!pv.is_null());

            let mut cb_enc = 0u32;
            let mut bits = 0u32;
            assert_eq!(
                MimeOleSMimeCapGetEncAlg(pv, null_mut(), &mut cb_enc, &mut bits),
                S_OK
            );
            assert!(cb_enc > 0);
            assert_eq!(bits, 168);

            // Undersized buffer returns S_FALSE and updates required byte count.
            let mut tiny = [0xAAu8; 4];
            let mut small_cb = 2u32;
            assert_eq!(
                MimeOleSMimeCapGetEncAlg(pv, tiny.as_mut_ptr(), &mut small_cb, &mut bits),
                S_FALSE
            );
            assert_eq!(small_cb, cb_enc);
            assert_eq!(tiny, [0xAA; 4]);

            // Exact buffer into unaligned odd-offset storage.
            let mut enc_storage = vec![0x5Au8; cb_enc as usize + 3];
            let mut got_cb = cb_enc;
            assert_eq!(
                MimeOleSMimeCapGetEncAlg(
                    pv,
                    enc_storage.as_mut_ptr().add(1),
                    &mut got_cb,
                    &mut bits
                ),
                S_OK
            );
            assert_eq!(enc_storage[0], 0x5A);
            assert_eq!(enc_storage[1 + cb_enc as usize], 0x5A);

            let mut name_ptr: LPCSTR = null();
            assert_eq!(
                MimeOleAlgNameFromSMimeCap(enc_storage.as_ptr().add(1), got_cb, &mut name_ptr),
                S_OK
            );
            assert_eq!(from_ansi(name_ptr), "3DES");

            let mut strength = 0u32;
            assert_eq!(
                MimeOleAlgStrengthFromSMimeCap(
                    enc_storage.as_ptr().add(1),
                    got_cb,
                    FALSE,
                    &mut strength
                ),
                S_OK
            );
            assert_eq!(strength, 168);

            // Default CSP max strengths when blob is NULL.
            let mut max_enc = 0u32;
            let mut max_hash = 0u32;
            assert_eq!(
                MimeOleAlgStrengthFromSMimeCap(null(), 0, FALSE, &mut max_enc),
                S_OK
            );
            assert_eq!(
                MimeOleAlgStrengthFromSMimeCap(null(), 0, TRUE, &mut max_hash),
                S_OK
            );
            assert_eq!(max_enc, 168);
            assert_eq!(max_hash, 160);

            // MimeOleSMimeCapAddCert(fParanoid = FALSE) drops 3DES/RC2-128/64/DES, keeps RC2-40.
            assert_eq!(MimeOleSMimeCapAddCert(null(), 0, FALSE, pv), S_FALSE);
            let mut cb_rc2 = 0u32;
            assert_eq!(
                MimeOleSMimeCapGetEncAlg(pv, null_mut(), &mut cb_rc2, &mut bits),
                S_OK
            );
            assert_eq!(bits, 40);
            let mut rc2_blob = vec![0u8; cb_rc2 as usize];
            assert_eq!(
                MimeOleSMimeCapGetEncAlg(pv, rc2_blob.as_mut_ptr(), &mut cb_rc2, &mut bits),
                S_OK
            );
            assert_eq!(
                MimeOleAlgNameFromSMimeCap(rc2_blob.as_ptr(), cb_rc2, &mut name_ptr),
                S_OK
            );
            assert_eq!(from_ansi(name_ptr), "RC2 (40-bit)");

            // MimeOleSMimeCapAddSMimeCap intersects with a hash-only cap (SHA-1 + PREFER_SIGNED_DATA).
            let hash_and_pref =
                encode_smime_capabilities(&[(OID_SHA1, &[]), (OID_PREFER_SIGNED_DATA, &[])])
                    .unwrap();
            let mut pv2: LPVOID = null_mut();
            assert_eq!(
                MimeOleSMimeCapInit(hash_and_pref.as_ptr(), hash_and_pref.len() as u32, &mut pv2),
                S_FALSE
            );
            let mut opaque_flag = 0u32;
            let mut cb_hash = 0u32;
            assert_eq!(
                MimeOleSMimeCapGetHashAlg(pv2, null_mut(), &mut cb_hash, &mut opaque_flag),
                S_OK
            );
            assert_eq!(opaque_flag, 1);
            let mut hash_blob = vec![0u8; cb_hash as usize];
            assert_eq!(
                MimeOleSMimeCapGetHashAlg(
                    pv2,
                    hash_blob.as_mut_ptr(),
                    &mut cb_hash,
                    &mut opaque_flag
                ),
                S_OK
            );
            assert_eq!(
                MimeOleAlgNameFromSMimeCap(hash_blob.as_ptr(), cb_hash, &mut name_ptr),
                S_OK
            );
            assert_eq!(from_ansi(name_ptr), "SHA1");

            // No encryption alg remains in pv2 -> GetEncAlg returns S_FALSE and zeros outputs.
            let mut none_cb = 99u32;
            let mut none_bits = 99u32;
            assert_eq!(
                MimeOleSMimeCapGetEncAlg(pv2, null_mut(), &mut none_cb, &mut none_bits),
                S_FALSE
            );
            assert_eq!(none_cb, 0);
            assert_eq!(none_bits, 0);

            // Corrupt DER input -> AlgName returns "Unknown" + S_FALSE, AlgStrength & AddSMimeCap fail.
            let corrupt = [0x30u8, 0xFF, 0x01];
            assert_eq!(
                MimeOleAlgNameFromSMimeCap(corrupt.as_ptr(), corrupt.len() as u32, &mut name_ptr),
                S_FALSE
            );
            assert_eq!(from_ansi(name_ptr), "Unknown");
            assert!(
                MimeOleAlgStrengthFromSMimeCap(
                    corrupt.as_ptr(),
                    corrupt.len() as u32,
                    FALSE,
                    &mut strength
                ) < 0
            );
            assert!(MimeOleSMimeCapAddSMimeCap(corrupt.as_ptr(), corrupt.len() as u32, pv) < 0);

            // MimeOleSMimeCapsFull: full=FALSE produces RC2-40 + sha1RSA; tiny buffer -> E_FAIL.
            let mut cb_full = 0u32;
            assert_eq!(
                MimeOleSMimeCapsFull(null_mut(), FALSE, FALSE, null_mut(), &mut cb_full),
                S_OK
            );
            let mut short_full = 2u32;
            assert_eq!(
                MimeOleSMimeCapsFull(null_mut(), FALSE, FALSE, tiny.as_mut_ptr(), &mut short_full),
                E_FAIL
            );
            assert_eq!(short_full, cb_full);
            let mut full_buf = vec![0u8; cb_full as usize];
            assert_eq!(
                MimeOleSMimeCapsFull(
                    null_mut(),
                    FALSE,
                    FALSE,
                    full_buf.as_mut_ptr(),
                    &mut cb_full
                ),
                S_OK
            );
            let full_decoded = decode_smime_capabilities(&full_buf).unwrap();
            assert_eq!(full_decoded.len(), 2);
            assert_eq!(full_decoded[0].oid, OID_RC2);
            assert_eq!(full_decoded[0].param, RC2_PARAM_40);
            assert_eq!(full_decoded[1].oid, OID_SHA1_RSA_OIW);

            // RC2-CBC-Parameters fallback in MimeOleAlgStrengthFromSMimeCap (version 0x78 -> 64-bit).
            let rc2_cbc_64 = [
                0x30u8, 0x0D, // SEQUENCE
                0x02, 0x01, 0x78, // INTEGER 120 (64-bit)
                0x04, 0x08, 1, 2, 3, 4, 5, 6, 7, 8, // IV
            ];
            let rc2_cbc_blob = encode_smime_capabilities(&[(OID_RC2, &rc2_cbc_64)]).unwrap();
            assert_eq!(
                MimeOleAlgStrengthFromSMimeCap(
                    rc2_cbc_blob.as_ptr(),
                    rc2_cbc_blob.len() as u32,
                    FALSE,
                    &mut strength
                ),
                S_FALSE
            );
            assert_eq!(strength, 64);

            assert_eq!(MimeOleSMimeCapRelease(pv), S_OK);
            assert_eq!(MimeOleSMimeCapRelease(pv2), S_OK);
            assert_eq!(MimeOleSMimeCapRelease(null_mut()), S_OK);
        }
    }

    #[test]
    fn smime_caps_dialog_roundtrip() {
        unsafe {
            let parent = CreateWindowExA(
                0,
                b"STATIC\0".as_ptr(),
                b"dlg\0".as_ptr(),
                0,
                0,
                0,
                200,
                200,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!parent.is_null());
            let enc_cb = CreateWindowExA(
                0,
                b"COMBOBOX\0".as_ptr(),
                b"\0".as_ptr(),
                WS_CHILD | CBS_DROPDOWNLIST,
                0,
                0,
                100,
                100,
                parent,
                101,
                null_mut(),
                null_mut(),
            );
            let hash_cb = CreateWindowExA(
                0,
                b"COMBOBOX\0".as_ptr(),
                b"\0".as_ptr(),
                WS_CHILD | CBS_DROPDOWNLIST,
                0,
                0,
                100,
                100,
                parent,
                102,
                null_mut(),
                null_mut(),
            );
            let pref_chk = CreateWindowExA(
                0,
                b"BUTTON\0".as_ptr(),
                b"Opaque\0".as_ptr(),
                WS_CHILD | BS_AUTOCHECKBOX,
                0,
                0,
                100,
                20,
                parent,
                103,
                null_mut(),
                null_mut(),
            );
            assert!(!enc_cb.is_null() && !hash_cb.is_null() && !pref_chk.is_null());

            let seed = encode_smime_capabilities(&[
                (OID_DES, &[]),
                (OID_MD5, &[]),
                (OID_PREFER_SIGNED_DATA, &[]),
            ])
            .unwrap();
            assert_eq!(
                MimeOleSMimeCapsToDlg(
                    seed.as_ptr(),
                    seed.len() as u32,
                    0,
                    null(),
                    parent,
                    101,
                    102,
                    103
                ),
                S_OK
            );
            assert_eq!(SendDlgItemMessageA(parent, 103, BM_GETCHECK, 0, 0), 1);

            let mut out_cb = 0u32;
            assert_eq!(
                MimeOleSMimeCapsFromDlg(parent, 101, 102, 103, null_mut(), &mut out_cb),
                S_OK
            );
            assert!(out_cb > 0);
            let mut out_blob = vec![0u8; out_cb as usize];
            assert_eq!(
                MimeOleSMimeCapsFromDlg(parent, 101, 102, 103, out_blob.as_mut_ptr(), &mut out_cb),
                S_OK
            );
            let decoded = decode_smime_capabilities(&out_blob).unwrap();
            assert_eq!(decoded[0].oid, OID_DES);
            assert!(decoded.iter().any(|c| c.oid == OID_MD5));
            assert!(decoded.iter().any(|c| c.oid == OID_PREFER_SIGNED_DATA));

            // Negative checks.
            assert_eq!(
                MimeOleSMimeCapsFromDlg(parent, 101, 102, 103, null_mut(), null_mut()),
                E_INVALIDARG
            );
            assert!(
                MimeOleSMimeCapsToDlg([0x30u8, 0xFF].as_ptr(), 2, 0, null(), parent, 101, 102, 103)
                    < 0
            );

            DestroyWindow(parent);
        }
    }

    #[test]
    fn display_name_icons_attach_data_last_dir_and_save_html() {
        unsafe {
            let mut temp = [0u16; MAX_PATH_WCHARS];
            let len = GetTempPathW(temp.len() as u32, temp.as_mut_ptr()) as usize;
            assert!((1..temp.len()).contains(&len));
            let _mount = crate::path::tests::temp_mount(&from_wide(temp.as_ptr()));
            // 1. HrGetDisplayNameWithSizeForFile on existing & missing files + truncation.
            let txt_path = make_temp_file_path("report_summary.txt");
            write_guest_file(&txt_path, &[b'x'; 2048]);

            let mut disp = [0u16; 128];
            assert_eq!(
                HrGetDisplayNameWithSizeForFile(txt_path.as_ptr(), disp.as_mut_ptr(), disp.len()),
                S_OK
            );
            let disp_str = from_wide(disp.as_ptr());
            assert!(disp_str.contains("report_summary.txt"), "got {disp_str}");
            assert!(
                disp_str.contains("2.00 KB") || disp_str.contains("KB"),
                "got {disp_str}"
            );

            // Missing file omits size and ellipsizes cleanly with STRSAFE_S_TRUNCATED.
            let missing = to_wide_z(r"C:\missing\very_long_attachment_filename.txt");
            let mut tight = [0u16; 16];
            assert_eq!(
                HrGetDisplayNameWithSizeForFile(missing.as_ptr(), tight.as_mut_ptr(), tight.len()),
                STRSAFE_S_TRUNCATED
            );
            let tight_str = from_wide(tight.as_ptr());
            assert!(
                tight_str.ends_with("....txt")
                    || tight_str.ends_with("...txt")
                    || tight_str.contains("...")
            );
            assert!(tight_str.len() < tight.len());

            // Negative checks.
            assert_eq!(
                HrGetDisplayNameWithSizeForFile(null(), disp.as_mut_ptr(), disp.len()),
                E_INVALIDARG
            );
            assert_eq!(disp[0], 0);
            assert_eq!(
                HrGetDisplayNameWithSizeForFile(txt_path.as_ptr(), null_mut(), 32),
                E_INVALIDARG
            );

            // 2. HrGetAttachIconByFile & HrAttachDataFromFile & HrFreeAttachData.
            let mut h_icon: HANDLE = null_mut();
            assert_eq!(
                HrGetAttachIconByFile(txt_path.as_ptr(), FALSE, &mut h_icon),
                S_OK
            );
            assert!(!h_icon.is_null());
            assert_eq!(DestroyIcon(h_icon as usize), TRUE);
            assert_eq!(
                HrGetAttachIconByFile(txt_path.as_ptr(), FALSE, null_mut()),
                E_INVALIDARG
            );

            let mut p_stm: LPVOID = null_mut();
            assert_eq!(MimeOleCreateVirtualStream(&mut p_stm), S_OK);
            let mut p_attach: LPVOID = null_mut();
            assert_eq!(
                HrAttachDataFromFile(p_stm, txt_path.as_ptr(), &mut p_attach),
                S_OK
            );
            assert!(!p_attach.is_null());
            let snap = ptr::read_unaligned(p_attach as *const AttachData);
            assert_eq!(snap.pstm, p_stm);
            assert_ne!(snap.h_icon, 0);
            assert!(from_wide(snap.sz_display.as_ptr()).contains("report_summary.txt"));
            assert_eq!(HrFreeAttachData(p_attach), S_OK);
            assert_eq!(HrFreeAttachData(null_mut()), S_OK);
            safe_com_release(p_stm);

            // 3. HrGetLastOpenFileDirectory(A/W).
            let mut dir_w = [0u16; MAX_PATH_WCHARS];
            let mut dir_a = [0u8; MAX_PATH_WCHARS];
            assert_eq!(
                HrGetLastOpenFileDirectoryW(MAX_PATH_WCHARS as i32, dir_w.as_mut_ptr()),
                S_OK
            );
            assert_eq!(
                HrGetLastOpenFileDirectory(MAX_PATH_WCHARS as i32, dir_a.as_mut_ptr()),
                S_OK
            );
            assert!(!from_wide(dir_w.as_ptr()).is_empty());
            assert_eq!(from_wide(dir_w.as_ptr()), from_ansi(dir_a.as_ptr()));
            assert_eq!(
                HrGetLastOpenFileDirectoryW(0, dir_w.as_mut_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                HrGetLastOpenFileDirectory(0, dir_a.as_mut_ptr()),
                E_INVALIDARG
            );

            // 4. IMimeMessage -> HrGetAttachIcon, HrAttachDataFromBodyPart, HrSaveAttachToFile (plain + HTML MOTW).
            let raw_msg = concat!(
                "MIME-Version: 1.0\r\n",
                "Content-Type: text/html; name=\"page.html\"\r\n",
                "Content-Disposition: attachment; filename=\"page.html\"\r\n",
                "\r\n",
                "<html><body>hi</body></html>"
            );
            let mut msg: LPVOID = null_mut();
            let mut vstm: LPVOID = null_mut();
            assert_eq!(MimeOleCreateMessage(null_mut(), &mut msg), S_OK);
            assert_eq!(MimeOleCreateVirtualStream(&mut vstm), S_OK);
            istream_write_all(vstm, raw_msg.as_bytes()).unwrap();
            istream_rewind(vstm).unwrap();
            // IPersistStreamInit::Load is slot 5 on IMimeMessage.
            assert_eq!(safe_com_call(msg, 5, &[vstm as u64]), S_OK);
            safe_com_release(vstm);

            // IMimeMessageTree::GetBody(IBL_ROOT=0, NULL, &hRoot) is slot 19.
            let mut h_root: HBODY = null_mut();
            assert_eq!(
                safe_com_call(msg, 19, &[0u64, 0u64, &mut h_root as *mut HBODY as u64]),
                S_OK
            );
            assert!(!h_root.is_null());

            let mut msg_icon: HANDLE = null_mut();
            assert_eq!(HrGetAttachIcon(msg, h_root, FALSE, &mut msg_icon), S_OK);
            assert!(!msg_icon.is_null());
            assert_eq!(DestroyIcon(msg_icon as usize), TRUE);

            let mut body_attach: LPVOID = null_mut();
            assert_eq!(
                HrAttachDataFromBodyPart(msg, h_root, &mut body_attach, TRUE),
                S_OK
            );
            let bsnap = ptr::read_unaligned(body_attach as *const AttachData);
            assert_eq!(bsnap.h_attach, h_root);
            assert_eq!(bsnap.f_safe, TRUE);
            assert_eq!(from_wide(bsnap.sz_file_name.as_ptr()), "page.html");
            assert_eq!(HrFreeAttachData(body_attach), S_OK);

            // Dangerous extension body part sets f_safe == FALSE.
            let raw_exe = concat!(
                "MIME-Version: 1.0\r\n",
                "Content-Type: application/octet-stream; name=\"dropper.exe\"\r\n",
                "Content-Disposition: attachment; filename=\"dropper.exe\"\r\n",
                "\r\n",
                "MZ"
            );
            let mut msg_exe: LPVOID = null_mut();
            let mut vstm_exe: LPVOID = null_mut();
            assert_eq!(MimeOleCreateMessage(null_mut(), &mut msg_exe), S_OK);
            assert_eq!(MimeOleCreateVirtualStream(&mut vstm_exe), S_OK);
            istream_write_all(vstm_exe, raw_exe.as_bytes()).unwrap();
            istream_rewind(vstm_exe).unwrap();
            assert_eq!(safe_com_call(msg_exe, 5, &[vstm_exe as u64]), S_OK);
            safe_com_release(vstm_exe);
            let mut h_exe_root: HBODY = null_mut();
            assert_eq!(
                safe_com_call(
                    msg_exe,
                    19,
                    &[0u64, 0u64, &mut h_exe_root as *mut HBODY as u64]
                ),
                S_OK
            );
            let mut exe_attach: LPVOID = null_mut();
            assert_eq!(
                HrAttachDataFromBodyPart(msg_exe, h_exe_root, &mut exe_attach, TRUE),
                S_OK
            );
            let esnap = ptr::read_unaligned(exe_attach as *const AttachData);
            assert_eq!(esnap.f_safe, FALSE);
            assert_eq!(HrFreeAttachData(exe_attach), S_OK);
            safe_com_release(msg_exe);

            // HrAttachDataFromFile(NULL, file) must NOT delete original file on HrFreeAttachData.
            let mut file_attach: LPVOID = null_mut();
            assert_eq!(
                HrAttachDataFromFile(null_mut(), txt_path.as_ptr(), &mut file_attach),
                S_OK
            );
            assert_eq!(HrFreeAttachData(file_attach), S_OK);
            assert_ne!(
                GetFileAttributesW(txt_path.as_ptr()),
                INVALID_FILE_ATTRIBUTES
            );

            // Save to .html -> prepends Mark-of-the-Web comment.
            let out_html = make_temp_file_path("saved.html");
            assert_eq!(HrSaveAttachToFile(msg, h_root, out_html.as_ptr()), S_OK);
            let saved_html = read_guest_file(&out_html);
            assert!(saved_html.starts_with(MOTW_ASCII));
            assert!(saved_html.ends_with(b"<html><body>hi</body></html>"));

            // UTF-8 BOM HTML -> preserves BOM before ASCII MOTW.
            let mut raw_u8 = b"MIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n".to_vec();
            raw_u8.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            raw_u8.extend_from_slice(b"<p>utf8</p>");
            let mut msg_u8: LPVOID = null_mut();
            let mut vstm_u8: LPVOID = null_mut();
            assert_eq!(MimeOleCreateMessage(null_mut(), &mut msg_u8), S_OK);
            assert_eq!(MimeOleCreateVirtualStream(&mut vstm_u8), S_OK);
            istream_write_all(vstm_u8, &raw_u8).unwrap();
            istream_rewind(vstm_u8).unwrap();
            assert_eq!(safe_com_call(msg_u8, 5, &[vstm_u8 as u64]), S_OK);
            safe_com_release(vstm_u8);
            let mut h_u8_root: HBODY = null_mut();
            assert_eq!(
                safe_com_call(
                    msg_u8,
                    19,
                    &[0u64, 0u64, &mut h_u8_root as *mut HBODY as u64]
                ),
                S_OK
            );
            let out_u8_html = make_temp_file_path("saved_u8.html");
            assert_eq!(
                HrSaveAttachToFile(msg_u8, h_u8_root, out_u8_html.as_ptr()),
                S_OK
            );
            let saved_u8 = read_guest_file(&out_u8_html);
            assert!(saved_u8.starts_with(&[0xEF, 0xBB, 0xBF]));
            assert_eq!(&saved_u8[3..3 + MOTW_ASCII.len()], MOTW_ASCII);
            assert_eq!(&saved_u8[3 + MOTW_ASCII.len()..], b"<p>utf8</p>");
            safe_com_release(msg_u8);
            let _ = DeleteFileW(out_u8_html.as_ptr());

            // Save to .txt -> raw bytes without MOTW.
            let out_txt = make_temp_file_path("saved.txt");
            assert_eq!(HrSaveAttachToFile(msg, h_root, out_txt.as_ptr()), S_OK);
            let saved_txt = read_guest_file(&out_txt);
            assert_eq!(saved_txt, b"<html><body>hi</body></html>");

            // Negative checks (including bad/low COM pointer).
            assert_eq!(
                HrSaveAttachToFile(null_mut(), h_root, out_txt.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                HrSaveAttachToFile(0x1234usize as LPVOID, h_root, out_txt.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                HrSaveAttachToFile(msg, null_mut(), out_txt.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(HrSaveAttachToFile(msg, h_root, null()), E_INVALIDARG);

            safe_com_release(msg);
            let _ = DeleteFileW(txt_path.as_ptr());
            let _ = DeleteFileW(out_html.as_ptr());
            let _ = DeleteFileW(out_txt.as_ptr());
        }
    }
}
