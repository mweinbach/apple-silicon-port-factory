//! Verified S/MIME ESS (RFC 2634 / RFC 2633) ASN.1 DER codecs for `inetcomm.dll`.
//!
//! Static ABI, struct layout, and ASN.1 schema evidence from read-only
//! `xcrun llvm-objdump -p -d --no-show-raw-insn` inspection of the SHA-256
//! verified retail Windows 10 x64 `inetcomm.dll` (`ImageBase = 0x180000000`,
//! ESS ASN.1 module table at `0x1800d9e50`/`0x1800d9ea0` via `0x180096910`),
//! corroborated with internal callers in `inetcomm.dll` (`0x3e950..0x3eb30`,
//! `0x56350..0x5677c`) and RFC 2634 / RFC 2633:
//!
//! # Implemented ESS ASN.1 codecs (12)
//! All 12 exports implement the standard CryptoAPI `PFN_CRYPT_ENCODE_OBJECT_EX`
//! (7 arguments) and `PFN_CRYPT_DECODE_OBJECT_EX` (8 arguments) Win64 ABI,
//! supporting caller-provided sizing/fill buffers, `ERROR_MORE_DATA` (`234`),
//! `CRYPT_ENCODE_ALLOC_FLAG` / `CRYPT_DECODE_ALLOC_FLAG` (`0x8000`) with
//! `LocalAlloc` or `CRYPT_ENCODE_PARA` / `CRYPT_DECODE_PARA` custom allocators,
//! and `CRYPT_DECODE_NOCOPY_FLAG` (`0x0001`):
//!
//! 1. `EssContentHintDecodeEx` (`0x8fb40`, cb `0x8fba0`) /
//!    `EssContentHintEncodeEx` (`0x8fc40`) — PDU 1 (`0x93bf0`/`0x95490`),
//!    RFC 2634 §2.9 (`id-aa-contentHint`, `1.2.840.113549.1.9.16.2.4`):
//!    `SEQUENCE { contentDescription UTF8String OPTIONAL, contentType OID }`.
//!    C struct (`0x10` B): `{ LPWSTR pwszContentDescription (+0x00), LPSTR pszContentType (+0x08) }`.
//!    (Encodes the exact UTF-16 string length without retail's `wcslen * 2`
//!    overread bug at `0x8fcb7`.)
//! 2. `EssKeyExchPreferenceDecodeEx` (`0x8fd50`, cb `0x8fdb0`) /
//!    `EssKeyExchPreferenceEncodeEx` (`0x8ff80`) — PDU 8 (`0x94e20`/`0x96030`),
//!    RFC 2633 §3.2.1 (`id-aa-encrypKeyPref`, `1.2.840.113549.1.9.16.2.11`):
//!    `CHOICE { [0] IMPLICIT IssuerAndSerialNumber, [1] IMPLICIT RecipientKeyIdentifier,
//!    [2] IMPLICIT SubjectKeyIdentifier }`.
//!    C struct (`0x38` B): `{ DWORD dwChoice (+0x00: 1|2|3), CRYPT_DATA_BLOB Blob (+0x08),
//!    CRYPT_INTEGER_BLOB SerialNumber (+0x18), FILETIME Date (+0x28),
//!    ESS_OTHER_KEY_ATTRIBUTE *pOther (+0x30) }`;
//!    `ESS_OTHER_KEY_ATTRIBUTE` (`0x18` B): `{ LPSTR pszKeyAttrId (+0x00),
//!    CRYPT_DATA_BLOB KeyAttr (+0x08) }`.
//! 3. `EssMLHistoryDecodeEx` (`0x900f0`, cb `0x90150`) /
//!    `EssMLHistoryEncodeEx` (`0x90320`) — PDU 4 (`0x943b0`/`0x95a20`),
//!    RFC 2634 §4.4 (`id-aa-mlExpandHistory`, `1.2.840.113549.1.9.16.2.3`),
//!    verified with caller at `0x3ea2d..0x3eae0`:
//!    `SEQUENCE OF MLData` (`MLData ::= SEQUENCE { EntityIdentifier, GeneralizedTime,
//!    MLReceiptPolicy OPTIONAL }`).
//!    C struct (`0x10` B): `{ DWORD cMLData (+0x00), ESS_MLDATA *rgMLData (+0x08) }`;
//!    `ESS_MLDATA` (`0x50` B): `{ DWORD dwChoice (+0x00: 1=IssuerAndSerial, 2=SubjectKeyId),
//!    CRYPT_INTEGER_BLOB SerialNumber (+0x08), CERT_NAME_BLOB Issuer (+0x18),
//!    CRYPT_DATA_BLOB SubjectKeyId (+0x28), FILETIME ExpandTime (+0x38),
//!    DWORD dwPolicyChoice (+0x40: 0=none/absent, 1=none[0], 2=insteadOf[1], 3=inAdditionTo[2]),
//!    DWORD cNames (+0x44), CRYPT_DATA_BLOB *rgNames (+0x48) }`.
//! 4. `EssReceiptDecodeEx` (`0x90580`, cb `0x905e0`) /
//!    `EssReceiptEncodeEx` (`0x906e0`) — PDU 0 (`0x94890`/`0x95c90`),
//!    RFC 2634 §2.7 (`id-ct-receipt`, `1.2.840.113549.1.9.16.1.1`),
//!    verified with caller at `0x56748..0x5677c`:
//!    `SEQUENCE { version INTEGER, contentType OID, signedContentIdentifier OCTET STRING,
//!    originatorSignatureValue OCTET STRING }`.
//!    C struct (`0x30` B): `{ DWORD Version (+0x00), LPSTR pszContentType (+0x08),
//!    CRYPT_DATA_BLOB SignedContentIdentifier (+0x10),
//!    CRYPT_DATA_BLOB OriginatorSignatureValue (+0x20) }`.
//! 5. `EssReceiptRequestDecodeEx` (`0x907f0`, cb `0x90850`) /
//!    `EssReceiptRequestEncodeEx` (`0x90a30`) — PDU 7 (`0x94980`/`0x95d70`),
//!    RFC 2634 §2.8 (`id-aa-receiptRequest`, `1.2.840.113549.1.9.16.2.1`),
//!    verified with caller at `0x566e5..0x56743`:
//!    `SEQUENCE { signedContentIdentifier OCTET STRING,
//!    receiptsFrom ([0] INTEGER | [1] SEQUENCE OF GeneralNames),
//!    receiptsTo SEQUENCE OF GeneralNames }`.
//!    C struct (`0x30` B): `{ CRYPT_DATA_BLOB SignedContentIdentifier (+0x00),
//!    DWORD AllOrFirstTier (+0x10), DWORD cReceiptsFrom (+0x14),
//!    CRYPT_DATA_BLOB *rgReceiptsFrom (+0x18), DWORD cReceiptsTo (+0x20),
//!    CRYPT_DATA_BLOB *rgReceiptsTo (+0x28) }`.
//! 6. `EssSecurityLabelDecodeEx` (`0x90c00`, cb `0x90c60`) /
//!    `EssSecurityLabelEncodeEx` (`0x90e40`) — PDU 9 (`0x93f10`/`0x956b0`),
//!    RFC 2634 §3.2 (`id-aa-securityLabel`, `1.2.840.113549.1.9.16.2.2`),
//!    verified with caller at `0x56448..0x5649b`:
//!    `SET { security-policy-identifier OID, security-classification INTEGER OPTIONAL,
//!    privacy-mark (PrintableString | UTF8String) OPTIONAL,
//!    security-categories SET OF SecurityCategory OPTIONAL }`,
//!    `SecurityCategory ::= SEQUENCE { [0] IMPLICIT OID, [1] EXPLICIT ANY }`.
//!    C struct (`0x28` B): `{ LPSTR pszObjId (+0x00), BOOL fHasClassification (+0x08),
//!    DWORD dwClassification (+0x0c), LPWSTR pwszPrivacyMark (+0x10),
//!    DWORD cCategories (+0x18), ESS_SECURITY_CATEGORY *rgCategories (+0x20) }`;
//!    `ESS_SECURITY_CATEGORY` (`0x18` B): `{ LPSTR pszObjId (+0x00),
//!    CRYPT_DATA_BLOB Value (+0x08) }`.
//!
//! # Intentionally withheld `inetcomm.dll` ESS exports (2)
//! - `EssSignCertificateDecodeEx` (`0x91020`, cb `0x91080`) and
//!   `EssSignCertificateEncodeEx` (`0x910e0`): in retail Windows 10 x64
//!   `inetcomm.dll`, `EssSignCertificateEncodeEx` never reads `pvStructInfo`
//!   and always encodes a zeroed 40-byte PDU 5 (`SigningCertificate`) as
//!   `30 02 30 00`; `EssSignCertificateDecodeEx` decodes PDU 5 (`0x952b0`)
//!   then runs an unfinished copy-paste of `EssContentHintDecodeEx` (`0x91080`)
//!   that reads `policies.count` at `+0x18` and `+0x1c` (padding, pointer, and
//!   out-of-bounds heap memory) as an `ASN1objectidentifier2_t`. No SDK header
//!   or caller defines a C struct ABI for these two exports.

use crate::kernel32::memory::{LocalAlloc, LocalFree};
use crate::kernel32::threadpool::valid_callback;
use crate::kernel32::time::{FileTimeToSystemTime, SystemTimeToFileTime};
use crate::teb::set_last_error;
use crate::types::{err, BOOL, FALSE, FILETIME, SYSTEMTIME, TRUE};
use crate::user32::guest;
use std::ffi::c_void;
use std::ptr;

// ---------------------------------------------------------------------------
// Constants & verified retail struct sizes / offsets
// ---------------------------------------------------------------------------

const CRYPT_DECODE_NOCOPY_FLAG: u32 = 0x0000_0001;
const CRYPT_ENCODE_ALLOC_FLAG: u32 = 0x0000_8000;
const CRYPT_DECODE_ALLOC_FLAG: u32 = 0x0000_8000;

const CRYPT_E_ASN1_CORRUPT: u32 = 0x8009_3101;
const CRYPT_E_ASN1_EOD: u32 = 0x8009_3102;
const CRYPT_E_ASN1_OVERFLOW: u32 = 0x8009_3107;
const CRYPT_E_ASN1_BADTAG: u32 = 0x8009_310B;
const E_OUTOFMEMORY_U32: u32 = 0x8007_000E;

const TAG_INTEGER: u8 = 0x02;
const TAG_OCTET_STRING: u8 = 0x04;
const TAG_OID: u8 = 0x06;
const TAG_UTF8_STRING: u8 = 0x0C;
const TAG_PRINTABLE_STRING: u8 = 0x13;
const TAG_GENERALIZED_TIME: u8 = 0x18;
const TAG_SEQUENCE: u8 = 0x30;
const TAG_SET: u8 = 0x31;
const TAG_CTX_PRIM_0: u8 = 0x80;
const TAG_CTX_PRIM_2: u8 = 0x82;
const TAG_CTX_CONS_0: u8 = 0xA0;
const TAG_CTX_CONS_1: u8 = 0xA1;
const TAG_CTX_CONS_2: u8 = 0xA2;

const MAX_ENCODED_BYTES: usize = 4 * 1024 * 1024;
const MAX_SEQ_ELEMENTS: usize = 4096;
const MAX_OID_STR_LEN: usize = 512;
const MAX_WSTR_UNITS: usize = 32_768;
const MAX_OID_ARCS: usize = 64;

const BLOB_SIZE: usize = 0x10;
const CONTENT_HINTS_SIZE: usize = 0x10;
const OTHER_KEY_ATTR_SIZE: usize = 0x18;
const KEY_EXCH_PREF_SIZE: usize = 0x38;
const ML_HISTORY_SIZE: usize = 0x10;
const ML_DATA_SIZE: usize = 0x50;
const RECEIPT_SIZE: usize = 0x30;
const RECEIPT_REQUEST_SIZE: usize = 0x30;
const SECURITY_CATEGORY_SIZE: usize = 0x18;
const SECURITY_LABEL_SIZE: usize = 0x28;

const KEY_EXCH_CHOICE_ISSUER_SERIAL: u32 = 1;
const KEY_EXCH_CHOICE_RECIPIENT_KEY_ID: u32 = 2;
const KEY_EXCH_CHOICE_SUBJECT_ALT_KEY_ID: u32 = 3;

const ML_ID_ISSUER_SERIAL: u32 = 1;
const ML_ID_SUBJECT_KEY_ID: u32 = 2;

const ML_POLICY_ABSENT: u32 = 0;
const ML_POLICY_NONE: u32 = 1;
const ML_POLICY_INSTEAD_OF: u32 = 2;
const ML_POLICY_IN_ADDITION_TO: u32 = 3;

// ---------------------------------------------------------------------------
// Guest memory & allocation helpers
// ---------------------------------------------------------------------------

unsafe fn guest_valid(addr: usize, len: usize, write: bool) -> bool {
    if len == 0 {
        return true;
    }
    guest::valid(addr, len, write)
}

unsafe fn read_u32(base: *const u8, off: usize) -> u32 {
    ptr::read_unaligned(base.add(off) as *const u32)
}

unsafe fn read_i32(base: *const u8, off: usize) -> i32 {
    ptr::read_unaligned(base.add(off) as *const i32)
}

unsafe fn read_usize(base: *const u8, off: usize) -> usize {
    ptr::read_unaligned(base.add(off) as *const usize)
}

unsafe fn read_filetime(base: *const u8, off: usize) -> FILETIME {
    FILETIME {
        dwLowDateTime: read_u32(base, off),
        dwHighDateTime: read_u32(base, off + 4),
    }
}

unsafe fn read_guest_bytes(ptr_addr: usize, len: usize) -> Result<Vec<u8>, u32> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if len > MAX_ENCODED_BYTES || !guest_valid(ptr_addr, len, false) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(std::slice::from_raw_parts(ptr_addr as *const u8, len).to_vec())
}

unsafe fn read_guest_blob(base: *const u8, off: usize) -> Result<Vec<u8>, u32> {
    let cb = read_u32(base, off) as usize;
    let pb = read_usize(base, off + 8);
    read_guest_bytes(pb, cb)
}

unsafe fn read_guest_cstr(ptr_addr: usize) -> Result<String, u32> {
    if ptr_addr == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    guest::text(ptr_addr as *const u8, true, MAX_OID_STR_LEN).ok_or(err::ERROR_INVALID_PARAMETER)
}

unsafe fn read_guest_wstr(ptr_addr: usize) -> Result<String, u32> {
    if ptr_addr == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    guest::text(ptr_addr as *const u8, false, MAX_WSTR_UNITS).ok_or(err::ERROR_INVALID_PARAMETER)
}

unsafe fn resolve_alloc_para(para: *const c_void) -> Result<(usize, usize), u32> {
    if para.is_null() {
        return Ok((0, 0));
    }
    let addr = para as usize;
    if !guest_valid(addr, 4, false) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let cb_size = ptr::read_unaligned(para as *const u32);
    let mut pfn_alloc = 0usize;
    let mut pfn_free = 0usize;
    if cb_size >= 16 {
        if !guest_valid(addr, 16, false) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        pfn_alloc = read_usize(para as *const u8, 8);
        if pfn_alloc != 0 && !valid_callback(pfn_alloc) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
    }
    if cb_size >= 24 {
        if !guest_valid(addr, 24, false) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        pfn_free = read_usize(para as *const u8, 16);
        if pfn_free != 0 && !valid_callback(pfn_free) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
    }
    if (pfn_alloc == 0) != (pfn_free == 0) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok((pfn_alloc, pfn_free))
}

unsafe fn guest_alloc(pfn_alloc: usize, size: usize) -> *mut u8 {
    let count = size.max(1);
    if pfn_alloc != 0 {
        crate::call_guest8(pfn_alloc, count as u64, 0, 0, 0, 0, 0, 0, 0) as *mut u8
    } else {
        LocalAlloc(0, count) as *mut u8
    }
}

unsafe fn guest_free(pfn_free: usize, mem: *mut u8) {
    if mem.is_null() {
        return;
    }
    if pfn_free != 0 {
        crate::call_guest8(pfn_free, mem as u64, 0, 0, 0, 0, 0, 0, 0);
    } else {
        LocalFree(mem.cast());
    }
}

unsafe fn fail_output(
    dw_flags: u32,
    alloc_flag: u32,
    pv_out: *mut c_void,
    pcb_out: *mut u32,
    code: u32,
) -> BOOL {
    if (dw_flags & alloc_flag) != 0 && !pv_out.is_null() && guest_valid(pv_out as usize, 8, true) {
        ptr::write_unaligned(pv_out as *mut usize, 0);
    }
    if !pcb_out.is_null() && guest_valid(pcb_out as usize, 4, true) {
        ptr::write_unaligned(pcb_out, 0);
    }
    set_last_error(code);
    FALSE
}

unsafe fn finish_encode(
    der: &[u8],
    dw_flags: u32,
    p_encode_para: *const c_void,
    pv_encoded: *mut c_void,
    pcb_encoded: *mut u32,
) -> BOOL {
    let Ok(need) = u32::try_from(der.len()) else {
        return fail_output(
            dw_flags,
            CRYPT_ENCODE_ALLOC_FLAG,
            pv_encoded,
            pcb_encoded,
            CRYPT_E_ASN1_OVERFLOW,
        );
    };
    if (dw_flags & CRYPT_ENCODE_ALLOC_FLAG) != 0 {
        if pv_encoded.is_null() || !guest_valid(pv_encoded as usize, 8, true) {
            return fail_output(
                dw_flags,
                CRYPT_ENCODE_ALLOC_FLAG,
                pv_encoded,
                pcb_encoded,
                err::ERROR_INVALID_PARAMETER,
            );
        }
        let (pfn_alloc, pfn_free) = match resolve_alloc_para(p_encode_para) {
            Ok(pair) => pair,
            Err(e) => {
                return fail_output(dw_flags, CRYPT_ENCODE_ALLOC_FLAG, pv_encoded, pcb_encoded, e);
            }
        };
        let mem = guest_alloc(pfn_alloc, der.len());
        if mem.is_null() {
            return fail_output(
                dw_flags,
                CRYPT_ENCODE_ALLOC_FLAG,
                pv_encoded,
                pcb_encoded,
                E_OUTOFMEMORY_U32,
            );
        }
        if !guest_valid(mem as usize, der.len(), true)
            || !guest_valid(pv_encoded as usize, 8, true)
            || !guest_valid(pcb_encoded as usize, 4, true)
        {
            guest_free(pfn_free, mem);
            return fail_output(
                dw_flags,
                CRYPT_ENCODE_ALLOC_FLAG,
                pv_encoded,
                pcb_encoded,
                err::ERROR_INVALID_PARAMETER,
            );
        }
        if !der.is_empty() {
            ptr::copy_nonoverlapping(der.as_ptr(), mem, der.len());
        }
        ptr::write_unaligned(pv_encoded as *mut *mut u8, mem);
        ptr::write_unaligned(pcb_encoded, need);
        return TRUE;
    }

    if pv_encoded.is_null() {
        ptr::write_unaligned(pcb_encoded, need);
        return TRUE;
    }
    let cap = ptr::read_unaligned(pcb_encoded);
    if cap < need {
        ptr::write_unaligned(pcb_encoded, need);
        set_last_error(err::ERROR_MORE_DATA);
        return FALSE;
    }
    if !guest_valid(pv_encoded as usize, der.len(), true) {
        return fail_output(
            dw_flags,
            CRYPT_ENCODE_ALLOC_FLAG,
            pv_encoded,
            pcb_encoded,
            err::ERROR_INVALID_PARAMETER,
        );
    }
    if !der.is_empty() {
        ptr::copy_nonoverlapping(der.as_ptr(), pv_encoded as *mut u8, der.len());
    }
    ptr::write_unaligned(pcb_encoded, need);
    TRUE
}

// ---------------------------------------------------------------------------
// Single-buffer relocating DecodeArena for Ess*DecodeEx
// ---------------------------------------------------------------------------

struct DecodeArena {
    buf: Vec<u8>,
    relocs: Vec<usize>,
    nocopy: bool,
    root_guest_addr: usize,
}

impl DecodeArena {
    fn new(dw_flags: u32, root_guest_addr: usize) -> Self {
        Self {
            buf: Vec::with_capacity(256),
            relocs: Vec::with_capacity(16),
            nocopy: (dw_flags & CRYPT_DECODE_NOCOPY_FLAG) != 0,
            root_guest_addr,
        }
    }

    fn alloc_aligned(&mut self, size: usize, align: usize) -> usize {
        let a = align.max(1);
        let rem = self.buf.len() % a;
        if rem != 0 {
            self.buf.resize(self.buf.len() + (a - rem), 0);
        }
        let off = self.buf.len();
        self.buf.resize(off + size, 0);
        off
    }

    fn push_bytes(&mut self, data: &[u8], align: usize) -> Option<usize> {
        if data.is_empty() {
            return None;
        }
        let off = self.alloc_aligned(data.len(), align);
        self.buf[off..off + data.len()].copy_from_slice(data);
        Some(off)
    }

    fn push_cstr(&mut self, s: &str) -> usize {
        let off = self.buf.len();
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        off
    }

    fn push_wstr(&mut self, s: &str) -> usize {
        let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let off = self.alloc_aligned(units.len() * 2, 2);
        for (i, u) in units.iter().enumerate() {
            let b = u.to_le_bytes();
            self.buf[off + i * 2] = b[0];
            self.buf[off + i * 2 + 1] = b[1];
        }
        off
    }

    fn write_u32(&mut self, off: usize, v: u32) {
        self.buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn write_i32(&mut self, off: usize, v: i32) {
        self.buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn write_u64(&mut self, off: usize, v: u64) {
        self.buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    fn write_filetime(&mut self, off: usize, ft: FILETIME) {
        self.write_u32(off, ft.dwLowDateTime);
        self.write_u32(off + 4, ft.dwHighDateTime);
    }

    fn write_ptr(&mut self, field_off: usize, target_off: Option<usize>) {
        if let Some(t) = target_off {
            self.write_u64(field_off, t as u64);
            self.relocs.push(field_off);
        } else {
            self.write_u64(field_off, 0);
        }
    }

    fn write_blob_copy(&mut self, blob_off: usize, data: &[u8], align: usize) {
        self.write_u32(blob_off, data.len() as u32);
        let ptr_off = self.push_bytes(data, align);
        self.write_ptr(blob_off + 8, ptr_off);
    }

    fn write_blob_maybe_nocopy(&mut self, blob_off: usize, data: &[u8], root_offset: usize) {
        self.write_u32(blob_off, data.len() as u32);
        if data.is_empty() {
            self.write_u64(blob_off + 8, 0);
            return;
        }
        if self.nocopy {
            let guest_ptr = self.root_guest_addr.wrapping_add(root_offset);
            self.write_u64(blob_off + 8, guest_ptr as u64);
        } else {
            let ptr_off = self.push_bytes(data, 8);
            self.write_ptr(blob_off + 8, ptr_off);
        }
    }

    unsafe fn copy_relocated_into(&self, dst: *mut u8) {
        if !self.buf.is_empty() {
            ptr::copy_nonoverlapping(self.buf.as_ptr(), dst, self.buf.len());
        }
        let base = dst as u64;
        for &field_off in &self.relocs {
            let rel = u64::from_le_bytes(
                self.buf[field_off..field_off + 8]
                    .try_into()
                    .unwrap_or([0; 8]),
            );
            ptr::write_unaligned(dst.add(field_off) as *mut u64, base.wrapping_add(rel));
        }
    }

    unsafe fn finish(
        &self,
        dw_flags: u32,
        p_decode_para: *const c_void,
        pv_struct_info: *mut c_void,
        pcb_struct_info: *mut u32,
    ) -> BOOL {
        let Ok(need) = u32::try_from(self.buf.len()) else {
            return fail_output(
                dw_flags,
                CRYPT_DECODE_ALLOC_FLAG,
                pv_struct_info,
                pcb_struct_info,
                CRYPT_E_ASN1_OVERFLOW,
            );
        };
        if (dw_flags & CRYPT_DECODE_ALLOC_FLAG) != 0 {
            if pv_struct_info.is_null() || !guest_valid(pv_struct_info as usize, 8, true) {
                return fail_output(
                    dw_flags,
                    CRYPT_DECODE_ALLOC_FLAG,
                    pv_struct_info,
                    pcb_struct_info,
                    err::ERROR_INVALID_PARAMETER,
                );
            }
            let (pfn_alloc, pfn_free) = match resolve_alloc_para(p_decode_para) {
                Ok(pair) => pair,
                Err(e) => {
                    return fail_output(
                        dw_flags,
                        CRYPT_DECODE_ALLOC_FLAG,
                        pv_struct_info,
                        pcb_struct_info,
                        e,
                    );
                }
            };
            let mem = guest_alloc(pfn_alloc, self.buf.len());
            if mem.is_null() {
                return fail_output(
                    dw_flags,
                    CRYPT_DECODE_ALLOC_FLAG,
                    pv_struct_info,
                    pcb_struct_info,
                    E_OUTOFMEMORY_U32,
                );
            }
            if !guest_valid(mem as usize, self.buf.len(), true)
                || !guest_valid(pv_struct_info as usize, 8, true)
                || !guest_valid(pcb_struct_info as usize, 4, true)
            {
                guest_free(pfn_free, mem);
                return fail_output(
                    dw_flags,
                    CRYPT_DECODE_ALLOC_FLAG,
                    pv_struct_info,
                    pcb_struct_info,
                    err::ERROR_INVALID_PARAMETER,
                );
            }
            self.copy_relocated_into(mem);
            ptr::write_unaligned(pv_struct_info as *mut *mut u8, mem);
            ptr::write_unaligned(pcb_struct_info, need);
            return TRUE;
        }

        if pv_struct_info.is_null() {
            ptr::write_unaligned(pcb_struct_info, need);
            return TRUE;
        }
        let cap = ptr::read_unaligned(pcb_struct_info);
        if cap < need {
            ptr::write_unaligned(pcb_struct_info, need);
            set_last_error(err::ERROR_MORE_DATA);
            return FALSE;
        }
        if !guest_valid(pv_struct_info as usize, self.buf.len(), true) {
            return fail_output(
                dw_flags,
                CRYPT_DECODE_ALLOC_FLAG,
                pv_struct_info,
                pcb_struct_info,
                err::ERROR_INVALID_PARAMETER,
            );
        }
        self.copy_relocated_into(pv_struct_info as *mut u8);
        ptr::write_unaligned(pcb_struct_info, need);
        TRUE
    }
}

// ---------------------------------------------------------------------------
// ASN.1 DER primitives
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct DerTlv<'a> {
    tag: u8,
    raw: &'a [u8],
    val: &'a [u8],
    raw_off: usize,
    val_off: usize,
}

fn parse_der_tlv(buf: &[u8], base_off: usize) -> Result<(DerTlv<'_>, &[u8], usize), u32> {
    if buf.len() < 2 {
        return Err(CRYPT_E_ASN1_EOD);
    }
    let tag = buf[0];
    let lb = buf[1];
    let (hdr, len) = if (lb & 0x80) == 0 {
        (2usize, lb as usize)
    } else {
        let n = (lb & 0x7F) as usize;
        if n == 0 || n > 4 {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        if buf.len() < 2 + n {
            return Err(CRYPT_E_ASN1_EOD);
        }
        let mut v = 0usize;
        for &b in &buf[2..2 + n] {
            v = (v << 8) | (b as usize);
        }
        (2 + n, v)
    };
    let end = hdr.checked_add(len).ok_or(CRYPT_E_ASN1_OVERFLOW)?;
    if end > buf.len() {
        return Err(CRYPT_E_ASN1_EOD);
    }
    let item = DerTlv {
        tag,
        raw: &buf[..end],
        val: &buf[hdr..end],
        raw_off: base_off,
        val_off: base_off + hdr,
    };
    Ok((item, &buf[end..], base_off + end))
}

fn parse_der_children<'a>(
    val: &'a [u8],
    val_off: usize,
) -> Result<Vec<DerTlv<'a>>, u32> {
    let mut out = Vec::new();
    let mut rem = val;
    let mut off = val_off;
    while !rem.is_empty() {
        if out.len() >= MAX_SEQ_ELEMENTS {
            return Err(CRYPT_E_ASN1_OVERFLOW);
        }
        let (item, next, next_off) = parse_der_tlv(rem, off)?;
        out.push(item);
        rem = next;
        off = next_off;
    }
    Ok(out)
}

fn validate_open_type(raw: &[u8]) -> Result<(), u32> {
    if raw.is_empty() {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let (_, rest, _) = parse_der_tlv(raw, 0)?;
    if !rest.is_empty() {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    Ok(())
}

fn der_tlv(tag: u8, val: &[u8]) -> Vec<u8> {
    let len = val.len();
    let mut out = Vec::with_capacity(len + 6);
    out.push(tag);
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xFF {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xFFFF {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push(len as u8);
    } else if len <= 0xFF_FFFF {
        out.push(0x83);
        out.push((len >> 16) as u8);
        out.push((len >> 8) as u8);
        out.push(len as u8);
    } else {
        out.push(0x84);
        out.push((len >> 24) as u8);
        out.push((len >> 16) as u8);
        out.push((len >> 8) as u8);
        out.push(len as u8);
    }
    out.extend_from_slice(val);
    out
}

fn encode_oid_body(oid: &str) -> Result<Vec<u8>, u32> {
    if oid.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut arcs = Vec::new();
    for part in oid.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let val: u32 = part.parse().map_err(|_| err::ERROR_INVALID_PARAMETER)?;
        arcs.push(val);
        if arcs.len() > MAX_OID_ARCS {
            return Err(CRYPT_E_ASN1_OVERFLOW);
        }
    }
    if arcs.len() < 2 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let a0 = arcs[0];
    let a1 = arcs[1];
    if a0 > 2 || (a0 < 2 && a1 >= 40) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let first = (a0 as u64) * 40 + (a1 as u64);
    let mut body = Vec::with_capacity(arcs.len() * 2);
    encode_oid_subid(first, &mut body);
    for &arc in &arcs[2..] {
        encode_oid_subid(arc as u64, &mut body);
    }
    Ok(body)
}

fn encode_oid_subid(mut v: u64, out: &mut Vec<u8>) {
    let mut tmp = [0u8; 10];
    let mut n = 0usize;
    tmp[n] = (v & 0x7F) as u8;
    n += 1;
    v >>= 7;
    while v != 0 {
        tmp[n] = ((v & 0x7F) as u8) | 0x80;
        n += 1;
        v >>= 7;
    }
    while n > 0 {
        n -= 1;
        out.push(tmp[n]);
    }
}

fn decode_oid_body(val: &[u8]) -> Result<String, u32> {
    if val.is_empty() || (val[val.len() - 1] & 0x80) != 0 {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let mut arcs = Vec::new();
    let mut i = 0usize;
    while i < val.len() {
        if val[i] == 0x80 {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        let mut sub: u64 = 0;
        loop {
            let b = val[i];
            i += 1;
            sub = sub
                .checked_shl(7)
                .ok_or(CRYPT_E_ASN1_OVERFLOW)?
                | ((b & 0x7F) as u64);
            if (b & 0x80) == 0 {
                break;
            }
            if i >= val.len() {
                return Err(CRYPT_E_ASN1_EOD);
            }
        }
        if arcs.is_empty() {
            if sub < 40 {
                arcs.push(0u64);
                arcs.push(sub);
            } else if sub < 80 {
                arcs.push(1u64);
                arcs.push(sub - 40);
            } else {
                arcs.push(2u64);
                arcs.push(sub - 80);
            }
        } else {
            arcs.push(sub);
        }
        if arcs.len() > MAX_OID_ARCS {
            return Err(CRYPT_E_ASN1_OVERFLOW);
        }
    }
    if arcs.len() < 2 {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let mut s = String::new();
    for (idx, arc) in arcs.iter().enumerate() {
        if idx > 0 {
            s.push('.');
        }
        s.push_str(&arc.to_string());
    }
    Ok(s)
}

fn encode_i32_body(v: i32) -> Vec<u8> {
    let bytes = v.to_be_bytes();
    let mut start = 0usize;
    while start + 1 < bytes.len() {
        let cur = bytes[start];
        let next = bytes[start + 1];
        if (cur == 0x00 && (next & 0x80) == 0) || (cur == 0xFF && (next & 0x80) != 0) {
            start += 1;
        } else {
            break;
        }
    }
    bytes[start..].to_vec()
}

fn decode_i32_body(val: &[u8]) -> Result<i32, u32> {
    if val.is_empty() {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    if val.len() > 4 {
        return Err(CRYPT_E_ASN1_OVERFLOW);
    }
    let mut acc: i32 = if (val[0] & 0x80) != 0 { -1 } else { 0 };
    for &b in val {
        acc = (acc << 8) | (b as i32);
    }
    Ok(acc)
}

fn encode_u32_body(v: u32) -> Vec<u8> {
    let bytes = v.to_be_bytes();
    let mut start = 0usize;
    while start + 1 < bytes.len() && bytes[start] == 0 {
        start += 1;
    }
    let mut out = Vec::with_capacity(5);
    if (bytes[start] & 0x80) != 0 {
        out.push(0);
    }
    out.extend_from_slice(&bytes[start..]);
    out
}

fn decode_u16_body(val: &[u8]) -> Result<u16, u32> {
    if val.is_empty() || (val[0] & 0x80) != 0 {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let mut acc: u64 = 0;
    for &b in val {
        acc = (acc << 8) | (b as u64);
        if acc > u16::MAX as u64 {
            return Err(CRYPT_E_ASN1_OVERFLOW);
        }
    }
    Ok(acc as u16)
}

fn encode_le_int_body(le: &[u8]) -> Vec<u8> {
    if le.is_empty() {
        return vec![0];
    }
    let mut be: Vec<u8> = le.iter().rev().copied().collect();
    let mut start = 0usize;
    while start + 1 < be.len() {
        let cur = be[start];
        let next = be[start + 1];
        if (cur == 0x00 && (next & 0x80) == 0) || (cur == 0xFF && (next & 0x80) != 0) {
            start += 1;
        } else {
            break;
        }
    }
    if start > 0 {
        be.drain(..start);
    }
    be
}

fn decode_le_int_body(val: &[u8]) -> Result<Vec<u8>, u32> {
    if val.is_empty() {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    Ok(val.iter().rev().copied().collect())
}

fn parse_ascii_digits(bytes: &[u8]) -> Option<u16> {
    if bytes.is_empty() {
        return None;
    }
    let mut v: u32 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (b - b'0') as u32;
    }
    u16::try_from(v).ok()
}

unsafe fn filetime_to_gentime(ft: FILETIME) -> Result<Vec<u8>, u32> {
    let mut st = SYSTEMTIME::default();
    if FileTimeToSystemTime(&ft, &mut st) == FALSE {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let s = format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}Z",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    );
    Ok(s.into_bytes())
}

unsafe fn gentime_to_filetime(val: &[u8]) -> Result<FILETIME, u32> {
    if val.len() < 14 {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let year = parse_ascii_digits(&val[0..4]).ok_or(CRYPT_E_ASN1_CORRUPT)?;
    let month = parse_ascii_digits(&val[4..6]).ok_or(CRYPT_E_ASN1_CORRUPT)?;
    let day = parse_ascii_digits(&val[6..8]).ok_or(CRYPT_E_ASN1_CORRUPT)?;
    let hour = parse_ascii_digits(&val[8..10]).ok_or(CRYPT_E_ASN1_CORRUPT)?;
    let minute = parse_ascii_digits(&val[10..12]).ok_or(CRYPT_E_ASN1_CORRUPT)?;
    let second = parse_ascii_digits(&val[12..14]).ok_or(CRYPT_E_ASN1_CORRUPT)?;
    if year < 1601 || !(1..=12).contains(&month) || !(1..=31).contains(&day)
        || hour > 23 || minute > 59 || second > 59
    {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }

    let mut pos = 14usize;
    let mut millis = 0u16;
    if pos < val.len() && (val[pos] == b'.' || val[pos] == b',') {
        pos += 1;
        let frac_start = pos;
        while pos < val.len() && val[pos].is_ascii_digit() {
            pos += 1;
        }
        let frac = &val[frac_start..pos];
        if frac.is_empty() {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        let d0 = (frac[0] - b'0') as u16;
        let d1 = if frac.len() > 1 { (frac[1] - b'0') as u16 } else { 0 };
        let d2 = if frac.len() > 2 { (frac[2] - b'0') as u16 } else { 0 };
        millis = d0 * 100 + d1 * 10 + d2;
    }

    let mut tz_sign: i32 = 0;
    let mut tz_minutes: u64 = 0;
    if pos < val.len() {
        match val[pos] {
            b'Z' => {
                if pos + 1 != val.len() {
                    return Err(CRYPT_E_ASN1_CORRUPT);
                }
            }
            b'+' | b'-' => {
                tz_sign = if val[pos] == b'+' { 1 } else { -1 };
                let rem = &val[pos + 1..];
                let (th, tm) = if rem.len() == 4 {
                    (
                        parse_ascii_digits(&rem[0..2]).ok_or(CRYPT_E_ASN1_CORRUPT)?,
                        parse_ascii_digits(&rem[2..4]).ok_or(CRYPT_E_ASN1_CORRUPT)?,
                    )
                } else if rem.len() == 2 {
                    (
                        parse_ascii_digits(&rem[0..2]).ok_or(CRYPT_E_ASN1_CORRUPT)?,
                        0u16,
                    )
                } else {
                    return Err(CRYPT_E_ASN1_CORRUPT);
                };
                if th > 23 || tm > 59 {
                    return Err(CRYPT_E_ASN1_CORRUPT);
                }
                tz_minutes = (th as u64) * 60 + (tm as u64);
            }
            _ => return Err(CRYPT_E_ASN1_CORRUPT),
        }
    }

    let st = SYSTEMTIME {
        wYear: year,
        wMonth: month,
        wDayOfWeek: 0,
        wDay: day,
        wHour: hour,
        wMinute: minute,
        wSecond: second,
        wMilliseconds: millis,
    };
    let mut ft = FILETIME::default();
    if SystemTimeToFileTime(&st, &mut ft) == FALSE {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    if tz_sign != 0 && tz_minutes != 0 {
        let delta = tz_minutes * 60 * 10_000_000;
        let raw = ft.to_u64();
        let adjusted = if tz_sign > 0 {
            raw.checked_sub(delta).ok_or(CRYPT_E_ASN1_OVERFLOW)?
        } else {
            raw.checked_add(delta).ok_or(CRYPT_E_ASN1_OVERFLOW)?
        };
        ft = FILETIME::from_u64(adjusted);
    }
    Ok(ft)
}

// ---------------------------------------------------------------------------
// Common entry-point dispatch wrappers
// ---------------------------------------------------------------------------

unsafe fn run_encode<F>(
    pv_struct_info: *const c_void,
    struct_size: usize,
    dw_flags: u32,
    p_encode_para: *const c_void,
    pv_encoded: *mut c_void,
    pcb_encoded: *mut u32,
    encode_fn: F,
) -> BOOL
where
    F: FnOnce(*const u8) -> Result<Vec<u8>, u32>,
{
    if pcb_encoded.is_null() || !guest_valid(pcb_encoded as usize, 4, true) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if pv_struct_info.is_null() || !guest_valid(pv_struct_info as usize, struct_size, false) {
        return fail_output(
            dw_flags,
            CRYPT_ENCODE_ALLOC_FLAG,
            pv_encoded,
            pcb_encoded,
            err::ERROR_INVALID_PARAMETER,
        );
    }
    match encode_fn(pv_struct_info as *const u8) {
        Ok(der) if der.len() > MAX_ENCODED_BYTES => fail_output(
            dw_flags, CRYPT_ENCODE_ALLOC_FLAG, pv_encoded, pcb_encoded, CRYPT_E_ASN1_OVERFLOW,
        ),
        Ok(der) => finish_encode(&der, dw_flags, p_encode_para, pv_encoded, pcb_encoded),
        Err(code) => fail_output(
            dw_flags,
            CRYPT_ENCODE_ALLOC_FLAG,
            pv_encoded,
            pcb_encoded,
            code,
        ),
    }
}

unsafe fn run_decode<F>(
    pb_encoded: *const u8,
    cb_encoded: u32,
    dw_flags: u32,
    p_decode_para: *const c_void,
    pv_struct_info: *mut c_void,
    pcb_struct_info: *mut u32,
    decode_fn: F,
) -> BOOL
where
    F: FnOnce(&[u8], &mut DecodeArena) -> Result<(), u32>,
{
    if pcb_struct_info.is_null() || !guest_valid(pcb_struct_info as usize, 4, true) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let len = cb_encoded as usize;
    if pb_encoded.is_null() || len == 0 || len > MAX_ENCODED_BYTES || !guest_valid(pb_encoded as usize, len, false) {
        return fail_output(
            dw_flags,
            CRYPT_DECODE_ALLOC_FLAG,
            pv_struct_info,
            pcb_struct_info,
            if len == 0 { CRYPT_E_ASN1_EOD } else { err::ERROR_INVALID_PARAMETER },
        );
    }
    let raw = std::slice::from_raw_parts(pb_encoded, len).to_vec();
    let mut arena = DecodeArena::new(dw_flags, pb_encoded as usize);
    match decode_fn(&raw, &mut arena) {
        Ok(()) => arena.finish(dw_flags, p_decode_para, pv_struct_info, pcb_struct_info),
        Err(code) => fail_output(
            dw_flags,
            CRYPT_DECODE_ALLOC_FLAG,
            pv_struct_info,
            pcb_struct_info,
            code,
        ),
    }
}

// ---------------------------------------------------------------------------
// Sub-structure helpers: IssuerAndSerialNumber & OpenType lists
// ---------------------------------------------------------------------------

fn encode_issuer_and_serial(outer_tag: u8, issuer: &[u8], serial_le: &[u8]) -> Result<Vec<u8>, u32> {
    validate_open_type(issuer)?;
    let serial_der = der_tlv(TAG_INTEGER, &encode_le_int_body(serial_le));
    let mut body = Vec::with_capacity(issuer.len() + serial_der.len());
    body.extend_from_slice(issuer);
    body.extend_from_slice(&serial_der);
    Ok(der_tlv(outer_tag, &body))
}

fn decode_issuer_and_serial<'a>(
    tlv: DerTlv<'a>,
) -> Result<(DerTlv<'a>, Vec<u8>), u32> {
    let kids = parse_der_children(tlv.val, tlv.val_off)?;
    if kids.len() != 2 {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let issuer = kids[0];
    let serial = kids[1];
    if serial.tag != TAG_INTEGER {
        return Err(CRYPT_E_ASN1_BADTAG);
    }
    let serial_le = decode_le_int_body(serial.val)?;
    Ok((issuer, serial_le))
}

unsafe fn encode_open_type_seq(
    outer_tag: u8,
    count: u32,
    rg_addr: usize,
) -> Result<Vec<u8>, u32> {
    let n = count as usize;
    if n > MAX_SEQ_ELEMENTS {
        return Err(CRYPT_E_ASN1_OVERFLOW);
    }
    if n == 0 {
        return Ok(der_tlv(outer_tag, &[]));
    }
    let array_bytes = n.checked_mul(BLOB_SIZE).ok_or(CRYPT_E_ASN1_OVERFLOW)?;
    if rg_addr == 0 || !guest_valid(rg_addr, array_bytes, false) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut body = Vec::new();
    let base = rg_addr as *const u8;
    for i in 0..n {
        let blob = read_guest_blob(base, i * BLOB_SIZE)?;
        validate_open_type(&blob)?;
        if body.len() + blob.len() > MAX_ENCODED_BYTES {
            return Err(CRYPT_E_ASN1_OVERFLOW);
        }
        body.extend_from_slice(&blob);
    }
    Ok(der_tlv(outer_tag, &body))
}

fn decode_open_type_seq_into(
    tlv: DerTlv<'_>,
    arena: &mut DecodeArena,
    count_field_off: usize,
    ptr_field_off: usize,
) -> Result<(), u32> {
    let kids = parse_der_children(tlv.val, tlv.val_off)?;
    let n = kids.len();
    arena.write_u32(count_field_off, n as u32);
    if n == 0 {
        arena.write_ptr(ptr_field_off, None);
        return Ok(());
    }
    let arr_off = arena.alloc_aligned(n * BLOB_SIZE, 8);
    arena.write_ptr(ptr_field_off, Some(arr_off));
    for (i, item) in kids.iter().enumerate() {
        arena.write_blob_maybe_nocopy(arr_off + i * BLOB_SIZE, item.raw, item.raw_off);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. EssContentHintDecodeEx / EssContentHintEncodeEx (PDU 1, RFC 2634 §2.9)
// ---------------------------------------------------------------------------

/// Retail `EssContentHintDecodeEx` (`inetcomm.dll`, RVA `0x8fb40`, PDU 1).
pub unsafe extern "win64" fn EssContentHintDecodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pb_encoded: *const u8,
    cb_encoded: u32,
    dw_flags: u32,
    p_decode_para: *const c_void,
    pv_struct_info: *mut c_void,
    pcb_struct_info: *mut u32,
) -> BOOL {
    run_decode(
        pb_encoded,
        cb_encoded,
        dw_flags,
        p_decode_para,
        pv_struct_info,
        pcb_struct_info,
        |raw, arena| {
            let (seq, _, _) = parse_der_tlv(raw, 0)?;
            if seq.tag != TAG_SEQUENCE {
                return Err(CRYPT_E_ASN1_BADTAG);
            }
            let kids = parse_der_children(seq.val, seq.val_off)?;
            let (desc_opt, oid_tlv) = match kids.as_slice() {
                [oid] => (None, *oid),
                [desc, oid] => {
                    if desc.tag != TAG_UTF8_STRING {
                        return Err(CRYPT_E_ASN1_BADTAG);
                    }
                    let text = std::str::from_utf8(desc.val).map_err(|_| CRYPT_E_ASN1_CORRUPT)?;
                    (Some(text), *oid)
                }
                _ => return Err(CRYPT_E_ASN1_CORRUPT),
            };
            if oid_tlv.tag != TAG_OID {
                return Err(CRYPT_E_ASN1_BADTAG);
            }
            let oid_str = decode_oid_body(oid_tlv.val)?;
            let root = arena.alloc_aligned(CONTENT_HINTS_SIZE, 8);
            if let Some(desc) = desc_opt {
                let off = arena.push_wstr(desc);
                arena.write_ptr(root, Some(off));
            }
            let oid_off = arena.push_cstr(&oid_str);
            arena.write_ptr(root + 0x08, Some(oid_off));
            Ok(())
        },
    )
}

/// Retail `EssContentHintEncodeEx` (`inetcomm.dll`, RVA `0x8fc40`, PDU 1).
pub unsafe extern "win64" fn EssContentHintEncodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pv_struct_info: *const c_void,
    dw_flags: u32,
    p_encode_para: *const c_void,
    pv_encoded: *mut c_void,
    pcb_encoded: *mut u32,
) -> BOOL {
    run_encode(
        pv_struct_info,
        CONTENT_HINTS_SIZE,
        dw_flags,
        p_encode_para,
        pv_encoded,
        pcb_encoded,
        |src| {
            let desc_ptr = read_usize(src, 0x00);
            let oid_ptr = read_usize(src, 0x08);
            let mut body = Vec::new();
            if desc_ptr != 0 {
                let desc = read_guest_wstr(desc_ptr)?;
                body.extend_from_slice(&der_tlv(TAG_UTF8_STRING, desc.as_bytes()));
            }
            let oid_str = read_guest_cstr(oid_ptr)?;
            let oid_body = encode_oid_body(&oid_str)?;
            body.extend_from_slice(&der_tlv(TAG_OID, &oid_body));
            Ok(der_tlv(TAG_SEQUENCE, &body))
        },
    )
}

// ---------------------------------------------------------------------------
// 2. EssKeyExchPreferenceDecodeEx / EssKeyExchPreferenceEncodeEx (PDU 8)
// ---------------------------------------------------------------------------

/// Retail `EssKeyExchPreferenceDecodeEx` (`inetcomm.dll`, RVA `0x8fd50`, PDU 8).
pub unsafe extern "win64" fn EssKeyExchPreferenceDecodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pb_encoded: *const u8,
    cb_encoded: u32,
    dw_flags: u32,
    p_decode_para: *const c_void,
    pv_struct_info: *mut c_void,
    pcb_struct_info: *mut u32,
) -> BOOL {
    run_decode(
        pb_encoded,
        cb_encoded,
        dw_flags,
        p_decode_para,
        pv_struct_info,
        pcb_struct_info,
        |raw, arena| {
            let (top, _, _) = parse_der_tlv(raw, 0)?;
            let root = arena.alloc_aligned(KEY_EXCH_PREF_SIZE, 8);
            match top.tag {
                TAG_CTX_CONS_0 => {
                    let (issuer, serial_le) = decode_issuer_and_serial(top)?;
                    arena.write_u32(root, KEY_EXCH_CHOICE_ISSUER_SERIAL);
                    arena.write_blob_maybe_nocopy(root + 0x08, issuer.raw, issuer.raw_off);
                    arena.write_blob_copy(root + 0x18, &serial_le, 8);
                    Ok(())
                }
                TAG_CTX_CONS_1 => {
                    let kids = parse_der_children(top.val, top.val_off)?;
                    if kids.is_empty() || kids.len() > 3 {
                        return Err(CRYPT_E_ASN1_CORRUPT);
                    }
                    let skid = kids[0];
                    if skid.tag != TAG_OCTET_STRING {
                        return Err(CRYPT_E_ASN1_BADTAG);
                    }
                    arena.write_u32(root, KEY_EXCH_CHOICE_RECIPIENT_KEY_ID);
                    arena.write_blob_maybe_nocopy(root + 0x08, skid.val, skid.val_off);

                    let mut idx = 1usize;
                    if idx < kids.len() && kids[idx].tag == TAG_GENERALIZED_TIME {
                        let ft = gentime_to_filetime(kids[idx].val)?;
                        arena.write_filetime(root + 0x28, ft);
                        idx += 1;
                    }
                    if idx < kids.len() && kids[idx].tag == TAG_SEQUENCE {
                        let other_kids = parse_der_children(kids[idx].val, kids[idx].val_off)?;
                        if other_kids.is_empty() || other_kids.len() > 2 {
                            return Err(CRYPT_E_ASN1_CORRUPT);
                        }
                        if other_kids[0].tag != TAG_OID {
                            return Err(CRYPT_E_ASN1_BADTAG);
                        }
                        let oid_str = decode_oid_body(other_kids[0].val)?;
                        let other_off = arena.alloc_aligned(OTHER_KEY_ATTR_SIZE, 8);
                        arena.write_ptr(root + 0x30, Some(other_off));
                        let oid_off = arena.push_cstr(&oid_str);
                        arena.write_ptr(other_off, Some(oid_off));
                        if other_kids.len() == 2 {
                            arena.write_blob_maybe_nocopy(
                                other_off + 0x08,
                                other_kids[1].raw,
                                other_kids[1].raw_off,
                            );
                        }
                        idx += 1;
                    }
                    if idx != kids.len() {
                        return Err(CRYPT_E_ASN1_BADTAG);
                    }
                    Ok(())
                }
                TAG_CTX_PRIM_2 => {
                    arena.write_u32(root, KEY_EXCH_CHOICE_SUBJECT_ALT_KEY_ID);
                    arena.write_blob_maybe_nocopy(root + 0x08, top.val, top.val_off);
                    Ok(())
                }
                _ => Err(CRYPT_E_ASN1_BADTAG),
            }
        },
    )
}

/// Retail `EssKeyExchPreferenceEncodeEx` (`inetcomm.dll`, RVA `0x8ff80`, PDU 8).
pub unsafe extern "win64" fn EssKeyExchPreferenceEncodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pv_struct_info: *const c_void,
    dw_flags: u32,
    p_encode_para: *const c_void,
    pv_encoded: *mut c_void,
    pcb_encoded: *mut u32,
) -> BOOL {
    run_encode(
        pv_struct_info,
        KEY_EXCH_PREF_SIZE,
        dw_flags,
        p_encode_para,
        pv_encoded,
        pcb_encoded,
        |src| {
            let choice = read_u32(src, 0x00);
            match choice {
                KEY_EXCH_CHOICE_ISSUER_SERIAL => {
                    let issuer = read_guest_blob(src, 0x08)?;
                    let serial_le = read_guest_blob(src, 0x18)?;
                    encode_issuer_and_serial(TAG_CTX_CONS_0, &issuer, &serial_le)
                }
                KEY_EXCH_CHOICE_RECIPIENT_KEY_ID => {
                    let skid = read_guest_blob(src, 0x08)?;
                    let date = read_filetime(src, 0x28);
                    let p_other = read_usize(src, 0x30);

                    let mut body = der_tlv(TAG_OCTET_STRING, &skid);
                    if date.dwLowDateTime != 0 || date.dwHighDateTime != 0 {
                        let gt = filetime_to_gentime(date)?;
                        body.extend_from_slice(&der_tlv(TAG_GENERALIZED_TIME, &gt));
                    }
                    if p_other != 0 {
                        if !guest_valid(p_other, OTHER_KEY_ATTR_SIZE, false) {
                            return Err(err::ERROR_INVALID_PARAMETER);
                        }
                        let other_base = p_other as *const u8;
                        let oid_str = read_guest_cstr(read_usize(other_base, 0x00))?;
                        let oid_body = encode_oid_body(&oid_str)?;
                        let mut other_body = der_tlv(TAG_OID, &oid_body);
                        let key_attr = read_guest_blob(other_base, 0x08)?;
                        if !key_attr.is_empty() {
                            validate_open_type(&key_attr)?;
                            other_body.extend_from_slice(&key_attr);
                        }
                        body.extend_from_slice(&der_tlv(TAG_SEQUENCE, &other_body));
                    }
                    Ok(der_tlv(TAG_CTX_CONS_1, &body))
                }
                KEY_EXCH_CHOICE_SUBJECT_ALT_KEY_ID => {
                    let skid = read_guest_blob(src, 0x08)?;
                    Ok(der_tlv(TAG_CTX_PRIM_2, &skid))
                }
                _ => Err(err::ERROR_INVALID_PARAMETER),
            }
        },
    )
}

// ---------------------------------------------------------------------------
// 3. EssMLHistoryDecodeEx / EssMLHistoryEncodeEx (PDU 4, RFC 2634 §4.4)
// ---------------------------------------------------------------------------

/// Retail `EssMLHistoryDecodeEx` (`inetcomm.dll`, RVA `0x900f0`, PDU 4).
pub unsafe extern "win64" fn EssMLHistoryDecodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pb_encoded: *const u8,
    cb_encoded: u32,
    dw_flags: u32,
    p_decode_para: *const c_void,
    pv_struct_info: *mut c_void,
    pcb_struct_info: *mut u32,
) -> BOOL {
    run_decode(
        pb_encoded,
        cb_encoded,
        dw_flags,
        p_decode_para,
        pv_struct_info,
        pcb_struct_info,
        |raw, arena| {
            let (seq, _, _) = parse_der_tlv(raw, 0)?;
            if seq.tag != TAG_SEQUENCE {
                return Err(CRYPT_E_ASN1_BADTAG);
            }
            let entries = parse_der_children(seq.val, seq.val_off)?;
            let root = arena.alloc_aligned(ML_HISTORY_SIZE, 8);
            arena.write_u32(root, entries.len() as u32);
            if entries.is_empty() {
                arena.write_ptr(root + 0x08, None);
                return Ok(());
            }
            let arr_off = arena.alloc_aligned(entries.len() * ML_DATA_SIZE, 8);
            arena.write_ptr(root + 0x08, Some(arr_off));

            for (i, entry_tlv) in entries.iter().enumerate() {
                if entry_tlv.tag != TAG_SEQUENCE {
                    return Err(CRYPT_E_ASN1_BADTAG);
                }
                let kids = parse_der_children(entry_tlv.val, entry_tlv.val_off)?;
                if kids.len() < 2 || kids.len() > 3 {
                    return Err(CRYPT_E_ASN1_CORRUPT);
                }
                let eoff = arr_off + i * ML_DATA_SIZE;

                // Field 0: EntityIdentifier CHOICE
                match kids[0].tag {
                    TAG_OCTET_STRING => {
                        arena.write_u32(eoff, ML_ID_SUBJECT_KEY_ID);
                        arena.write_blob_maybe_nocopy(eoff + 0x28, kids[0].val, kids[0].val_off);
                    }
                    TAG_SEQUENCE => {
                        let (issuer, serial_le) = decode_issuer_and_serial(kids[0])?;
                        arena.write_u32(eoff, ML_ID_ISSUER_SERIAL);
                        arena.write_blob_copy(eoff + 0x08, &serial_le, 8);
                        arena.write_blob_maybe_nocopy(eoff + 0x18, issuer.raw, issuer.raw_off);
                    }
                    _ => return Err(CRYPT_E_ASN1_BADTAG),
                }

                // Field 1: expandTime GeneralizedTime
                if kids[1].tag != TAG_GENERALIZED_TIME {
                    return Err(CRYPT_E_ASN1_BADTAG);
                }
                let ft = gentime_to_filetime(kids[1].val)?;
                arena.write_filetime(eoff + 0x38, ft);

                // Field 2 (optional): MLReceiptPolicy CHOICE
                if kids.len() == 3 {
                    let pol = kids[2];
                    match pol.tag {
                        TAG_CTX_PRIM_0 => {
                            if !pol.val.is_empty() {
                                return Err(CRYPT_E_ASN1_CORRUPT);
                            }
                            arena.write_u32(eoff + 0x40, ML_POLICY_NONE);
                        }
                        TAG_CTX_CONS_1 => {
                            arena.write_u32(eoff + 0x40, ML_POLICY_INSTEAD_OF);
                            decode_open_type_seq_into(pol, arena, eoff + 0x44, eoff + 0x48)?;
                        }
                        TAG_CTX_CONS_2 => {
                            arena.write_u32(eoff + 0x40, ML_POLICY_IN_ADDITION_TO);
                            decode_open_type_seq_into(pol, arena, eoff + 0x44, eoff + 0x48)?;
                        }
                        _ => return Err(CRYPT_E_ASN1_BADTAG),
                    }
                } else {
                    arena.write_u32(eoff + 0x40, ML_POLICY_ABSENT);
                }
            }
            Ok(())
        },
    )
}

/// Retail `EssMLHistoryEncodeEx` (`inetcomm.dll`, RVA `0x90320`, PDU 4).
pub unsafe extern "win64" fn EssMLHistoryEncodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pv_struct_info: *const c_void,
    dw_flags: u32,
    p_encode_para: *const c_void,
    pv_encoded: *mut c_void,
    pcb_encoded: *mut u32,
) -> BOOL {
    run_encode(
        pv_struct_info,
        ML_HISTORY_SIZE,
        dw_flags,
        p_encode_para,
        pv_encoded,
        pcb_encoded,
        |src| {
            let count = read_u32(src, 0x00) as usize;
            let rg_addr = read_usize(src, 0x08);
            if count > MAX_SEQ_ELEMENTS {
                return Err(CRYPT_E_ASN1_OVERFLOW);
            }
            if count == 0 {
                return Ok(der_tlv(TAG_SEQUENCE, &[]));
            }
            let arr_bytes = count.checked_mul(ML_DATA_SIZE).ok_or(CRYPT_E_ASN1_OVERFLOW)?;
            if rg_addr == 0 || !guest_valid(rg_addr, arr_bytes, false) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            let mut seq_body = Vec::new();
            let base = rg_addr as *const u8;
            for i in 0..count {
                let entry = base.add(i * ML_DATA_SIZE);
                let mut item_body = Vec::new();

                match read_u32(entry, 0x00) {
                    ML_ID_ISSUER_SERIAL => {
                        let serial_le = read_guest_blob(entry, 0x08)?;
                        let issuer = read_guest_blob(entry, 0x18)?;
                        item_body.extend_from_slice(&encode_issuer_and_serial(
                            TAG_SEQUENCE,
                            &issuer,
                            &serial_le,
                        )?);
                    }
                    ML_ID_SUBJECT_KEY_ID => {
                        let skid = read_guest_blob(entry, 0x28)?;
                        item_body.extend_from_slice(&der_tlv(TAG_OCTET_STRING, &skid));
                    }
                    _ => return Err(err::ERROR_INVALID_PARAMETER),
                }

                let expand_time = read_filetime(entry, 0x38);
                let gt = filetime_to_gentime(expand_time)?;
                item_body.extend_from_slice(&der_tlv(TAG_GENERALIZED_TIME, &gt));

                let pol_choice = read_u32(entry, 0x40);
                match pol_choice {
                    ML_POLICY_ABSENT => {}
                    ML_POLICY_NONE => {
                        item_body.extend_from_slice(&der_tlv(TAG_CTX_PRIM_0, &[]));
                    }
                    ML_POLICY_INSTEAD_OF => {
                        let c_names = read_u32(entry, 0x44);
                        let rg_names = read_usize(entry, 0x48);
                        item_body.extend_from_slice(&encode_open_type_seq(
                            TAG_CTX_CONS_1,
                            c_names,
                            rg_names,
                        )?);
                    }
                    ML_POLICY_IN_ADDITION_TO => {
                        let c_names = read_u32(entry, 0x44);
                        let rg_names = read_usize(entry, 0x48);
                        item_body.extend_from_slice(&encode_open_type_seq(
                            TAG_CTX_CONS_2,
                            c_names,
                            rg_names,
                        )?);
                    }
                    _ => return Err(err::ERROR_INVALID_PARAMETER),
                }

                if seq_body.len() + item_body.len() > MAX_ENCODED_BYTES {
                    return Err(CRYPT_E_ASN1_OVERFLOW);
                }
                seq_body.extend_from_slice(&der_tlv(TAG_SEQUENCE, &item_body));
            }
            Ok(der_tlv(TAG_SEQUENCE, &seq_body))
        },
    )
}

// ---------------------------------------------------------------------------
// 4. EssReceiptDecodeEx / EssReceiptEncodeEx (PDU 0, RFC 2634 §2.7)
// ---------------------------------------------------------------------------

/// Retail `EssReceiptDecodeEx` (`inetcomm.dll`, RVA `0x90580`, PDU 0).
pub unsafe extern "win64" fn EssReceiptDecodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pb_encoded: *const u8,
    cb_encoded: u32,
    dw_flags: u32,
    p_decode_para: *const c_void,
    pv_struct_info: *mut c_void,
    pcb_struct_info: *mut u32,
) -> BOOL {
    run_decode(
        pb_encoded,
        cb_encoded,
        dw_flags,
        p_decode_para,
        pv_struct_info,
        pcb_struct_info,
        |raw, arena| {
            let (seq, _, _) = parse_der_tlv(raw, 0)?;
            if seq.tag != TAG_SEQUENCE {
                return Err(CRYPT_E_ASN1_BADTAG);
            }
            let kids = parse_der_children(seq.val, seq.val_off)?;
            if kids.len() != 4 {
                return Err(CRYPT_E_ASN1_CORRUPT);
            }
            if kids[0].tag != TAG_INTEGER
                || kids[1].tag != TAG_OID
                || kids[2].tag != TAG_OCTET_STRING
                || kids[3].tag != TAG_OCTET_STRING
            {
                return Err(CRYPT_E_ASN1_BADTAG);
            }
            let version = decode_i32_body(kids[0].val)?;
            let oid_str = decode_oid_body(kids[1].val)?;

            let root = arena.alloc_aligned(RECEIPT_SIZE, 8);
            arena.write_i32(root, version);
            let oid_off = arena.push_cstr(&oid_str);
            arena.write_ptr(root + 0x08, Some(oid_off));
            arena.write_blob_copy(root + 0x10, kids[2].val, 1);
            arena.write_blob_maybe_nocopy(root + 0x20, kids[3].val, kids[3].val_off);
            Ok(())
        },
    )
}

/// Retail `EssReceiptEncodeEx` (`inetcomm.dll`, RVA `0x906e0`, PDU 0).
pub unsafe extern "win64" fn EssReceiptEncodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pv_struct_info: *const c_void,
    dw_flags: u32,
    p_encode_para: *const c_void,
    pv_encoded: *mut c_void,
    pcb_encoded: *mut u32,
) -> BOOL {
    run_encode(
        pv_struct_info,
        RECEIPT_SIZE,
        dw_flags,
        p_encode_para,
        pv_encoded,
        pcb_encoded,
        |src| {
            let version = read_i32(src, 0x00);
            let oid_str = read_guest_cstr(read_usize(src, 0x08))?;
            let oid_body = encode_oid_body(&oid_str)?;
            let content_id = read_guest_blob(src, 0x10)?;
            let orig_sig = read_guest_blob(src, 0x20)?;

            let mut body = der_tlv(TAG_INTEGER, &encode_i32_body(version));
            body.extend_from_slice(&der_tlv(TAG_OID, &oid_body));
            body.extend_from_slice(&der_tlv(TAG_OCTET_STRING, &content_id));
            body.extend_from_slice(&der_tlv(TAG_OCTET_STRING, &orig_sig));
            Ok(der_tlv(TAG_SEQUENCE, &body))
        },
    )
}

// ---------------------------------------------------------------------------
// 5. EssReceiptRequestDecodeEx / EssReceiptRequestEncodeEx (PDU 7, §2.8)
// ---------------------------------------------------------------------------

/// Retail `EssReceiptRequestDecodeEx` (`inetcomm.dll`, RVA `0x907f0`, PDU 7).
pub unsafe extern "win64" fn EssReceiptRequestDecodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pb_encoded: *const u8,
    cb_encoded: u32,
    dw_flags: u32,
    p_decode_para: *const c_void,
    pv_struct_info: *mut c_void,
    pcb_struct_info: *mut u32,
) -> BOOL {
    run_decode(
        pb_encoded,
        cb_encoded,
        dw_flags,
        p_decode_para,
        pv_struct_info,
        pcb_struct_info,
        |raw, arena| {
            let (seq, _, _) = parse_der_tlv(raw, 0)?;
            if seq.tag != TAG_SEQUENCE {
                return Err(CRYPT_E_ASN1_BADTAG);
            }
            let kids = parse_der_children(seq.val, seq.val_off)?;
            if kids.len() != 3 {
                return Err(CRYPT_E_ASN1_CORRUPT);
            }
            if kids[0].tag != TAG_OCTET_STRING || kids[2].tag != TAG_SEQUENCE {
                return Err(CRYPT_E_ASN1_BADTAG);
            }

            let root = arena.alloc_aligned(RECEIPT_REQUEST_SIZE, 8);
            arena.write_blob_copy(root, kids[0].val, 1);

            match kids[1].tag {
                TAG_CTX_PRIM_0 => {
                    let tier = decode_i32_body(kids[1].val)?;
                    arena.write_i32(root + 0x10, tier);
                }
                TAG_CTX_CONS_1 => {
                    decode_open_type_seq_into(kids[1], arena, root + 0x14, root + 0x18)?;
                }
                _ => return Err(CRYPT_E_ASN1_BADTAG),
            }

            decode_open_type_seq_into(kids[2], arena, root + 0x20, root + 0x28)?;
            Ok(())
        },
    )
}

/// Retail `EssReceiptRequestEncodeEx` (`inetcomm.dll`, RVA `0x90a30`, PDU 7).
pub unsafe extern "win64" fn EssReceiptRequestEncodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pv_struct_info: *const c_void,
    dw_flags: u32,
    p_encode_para: *const c_void,
    pv_encoded: *mut c_void,
    pcb_encoded: *mut u32,
) -> BOOL {
    run_encode(
        pv_struct_info,
        RECEIPT_REQUEST_SIZE,
        dw_flags,
        p_encode_para,
        pv_encoded,
        pcb_encoded,
        |src| {
            let content_id = read_guest_blob(src, 0x00)?;
            let all_or_first_tier = read_i32(src, 0x10);
            let c_receipts_from = read_u32(src, 0x14);
            let rg_receipts_from = read_usize(src, 0x18);
            let c_receipts_to = read_u32(src, 0x20);
            let rg_receipts_to = read_usize(src, 0x28);

            let mut body = der_tlv(TAG_OCTET_STRING, &content_id);
            if c_receipts_from == 0 {
                body.extend_from_slice(&der_tlv(
                    TAG_CTX_PRIM_0,
                    &encode_i32_body(all_or_first_tier),
                ));
            } else {
                body.extend_from_slice(&encode_open_type_seq(
                    TAG_CTX_CONS_1,
                    c_receipts_from,
                    rg_receipts_from,
                )?);
            }
            body.extend_from_slice(&encode_open_type_seq(
                TAG_SEQUENCE,
                c_receipts_to,
                rg_receipts_to,
            )?);
            Ok(der_tlv(TAG_SEQUENCE, &body))
        },
    )
}

// ---------------------------------------------------------------------------
// 6. EssSecurityLabelDecodeEx / EssSecurityLabelEncodeEx (PDU 9, §3.2)
// ---------------------------------------------------------------------------

/// Retail `EssSecurityLabelDecodeEx` (`inetcomm.dll`, RVA `0x90c00`, PDU 9).
pub unsafe extern "win64" fn EssSecurityLabelDecodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pb_encoded: *const u8,
    cb_encoded: u32,
    dw_flags: u32,
    p_decode_para: *const c_void,
    pv_struct_info: *mut c_void,
    pcb_struct_info: *mut u32,
) -> BOOL {
    run_decode(
        pb_encoded,
        cb_encoded,
        dw_flags,
        p_decode_para,
        pv_struct_info,
        pcb_struct_info,
        |raw, arena| {
            let (set_tlv, _, _) = parse_der_tlv(raw, 0)?;
            if set_tlv.tag != TAG_SET {
                return Err(CRYPT_E_ASN1_BADTAG);
            }
            let kids = parse_der_children(set_tlv.val, set_tlv.val_off)?;

            let mut policy_oid: Option<String> = None;
            let mut classification: Option<u16> = None;
            let mut privacy_mark: Option<String> = None;
            let mut categories: Option<Vec<(String, DerTlv<'_>)>> = None;

            for item in kids {
                match item.tag {
                    TAG_OID => {
                        if policy_oid.is_some() {
                            return Err(CRYPT_E_ASN1_CORRUPT);
                        }
                        policy_oid = Some(decode_oid_body(item.val)?);
                    }
                    TAG_INTEGER => {
                        if classification.is_some() {
                            return Err(CRYPT_E_ASN1_CORRUPT);
                        }
                        classification = Some(decode_u16_body(item.val)?);
                    }
                    TAG_UTF8_STRING => {
                        if privacy_mark.is_some() {
                            return Err(CRYPT_E_ASN1_CORRUPT);
                        }
                        let s = std::str::from_utf8(item.val).map_err(|_| CRYPT_E_ASN1_CORRUPT)?;
                        privacy_mark = Some(s.to_owned());
                    }
                    TAG_PRINTABLE_STRING => {
                        if privacy_mark.is_some() {
                            return Err(CRYPT_E_ASN1_CORRUPT);
                        }
                        if item.val.iter().any(|&b| b == 0 || b >= 0x80) {
                            return Err(CRYPT_E_ASN1_CORRUPT);
                        }
                        let s = std::str::from_utf8(item.val).map_err(|_| CRYPT_E_ASN1_CORRUPT)?;
                        privacy_mark = Some(s.to_owned());
                    }
                    TAG_SET => {
                        if categories.is_some() {
                            return Err(CRYPT_E_ASN1_CORRUPT);
                        }
                        let cat_items = parse_der_children(item.val, item.val_off)?;
                        let mut parsed = Vec::with_capacity(cat_items.len());
                        for cat in cat_items {
                            if cat.tag != TAG_SEQUENCE {
                                return Err(CRYPT_E_ASN1_BADTAG);
                            }
                            let ck = parse_der_children(cat.val, cat.val_off)?;
                            if ck.len() != 2 {
                                return Err(CRYPT_E_ASN1_CORRUPT);
                            }
                            if ck[0].tag != TAG_CTX_PRIM_0 || ck[1].tag != TAG_CTX_CONS_1 {
                                return Err(CRYPT_E_ASN1_BADTAG);
                            }
                            let cat_oid = decode_oid_body(ck[0].val)?;
                            let (inner, rest, _) = parse_der_tlv(ck[1].val, ck[1].val_off)?;
                            if !rest.is_empty() {
                                return Err(CRYPT_E_ASN1_CORRUPT);
                            }
                            parsed.push((cat_oid, inner));
                        }
                        categories = Some(parsed);
                    }
                    _ => return Err(CRYPT_E_ASN1_BADTAG),
                }
            }

            let policy_oid = policy_oid.ok_or(CRYPT_E_ASN1_CORRUPT)?;
            let root = arena.alloc_aligned(SECURITY_LABEL_SIZE, 8);
            let oid_off = arena.push_cstr(&policy_oid);
            arena.write_ptr(root, Some(oid_off));

            if let Some(cls) = classification {
                arena.write_i32(root + 0x08, TRUE);
                arena.write_u32(root + 0x0c, cls as u32);
            }
            if let Some(ref mark) = privacy_mark {
                let mark_off = arena.push_wstr(mark);
                arena.write_ptr(root + 0x10, Some(mark_off));
            }
            if let Some(cats) = categories {
                arena.write_u32(root + 0x18, cats.len() as u32);
                if !cats.is_empty() {
                    let arr_off = arena.alloc_aligned(cats.len() * SECURITY_CATEGORY_SIZE, 8);
                    arena.write_ptr(root + 0x20, Some(arr_off));
                    for (i, (cat_oid, inner)) in cats.iter().enumerate() {
                        let coff = arr_off + i * SECURITY_CATEGORY_SIZE;
                        let coid_off = arena.push_cstr(cat_oid);
                        arena.write_ptr(coff, Some(coid_off));
                        arena.write_blob_maybe_nocopy(coff + 0x08, inner.raw, inner.raw_off);
                    }
                }
            }
            Ok(())
        },
    )
}

/// Retail `EssSecurityLabelEncodeEx` (`inetcomm.dll`, RVA `0x90e40`, PDU 9).
pub unsafe extern "win64" fn EssSecurityLabelEncodeEx(
    _dw_cert_encoding_type: u32,
    _lpsz_struct_type: *const u8,
    pv_struct_info: *const c_void,
    dw_flags: u32,
    p_encode_para: *const c_void,
    pv_encoded: *mut c_void,
    pcb_encoded: *mut u32,
) -> BOOL {
    run_encode(
        pv_struct_info,
        SECURITY_LABEL_SIZE,
        dw_flags,
        p_encode_para,
        pv_encoded,
        pcb_encoded,
        |src| {
            let policy_oid = read_guest_cstr(read_usize(src, 0x00))?;
            let policy_body = encode_oid_body(&policy_oid)?;
            let has_cls = read_i32(src, 0x08) != 0;
            let cls_val = read_u32(src, 0x0c);
            let mark_ptr = read_usize(src, 0x10);
            let c_cats = read_u32(src, 0x18) as usize;
            let rg_cats = read_usize(src, 0x20);

            if c_cats > MAX_SEQ_ELEMENTS {
                return Err(CRYPT_E_ASN1_OVERFLOW);
            }

            // DER SET canonical tag order: INTEGER(0x02), OID(0x06), UTF8String(0x0C), SET(0x31).
            let mut set_body = Vec::new();
            if has_cls {
                if cls_val > u16::MAX as u32 {
                    return Err(CRYPT_E_ASN1_OVERFLOW);
                }
                set_body.extend_from_slice(&der_tlv(TAG_INTEGER, &encode_u32_body(cls_val)));
            }
            set_body.extend_from_slice(&der_tlv(TAG_OID, &policy_body));
            if mark_ptr != 0 {
                let mark = read_guest_wstr(mark_ptr)?;
                set_body.extend_from_slice(&der_tlv(TAG_UTF8_STRING, mark.as_bytes()));
            }
            if c_cats > 0 {
                let arr_bytes = c_cats
                    .checked_mul(SECURITY_CATEGORY_SIZE)
                    .ok_or(CRYPT_E_ASN1_OVERFLOW)?;
                if rg_cats == 0 || !guest_valid(rg_cats, arr_bytes, false) {
                    return Err(err::ERROR_INVALID_PARAMETER);
                }
                let base = rg_cats as *const u8;
                let mut encoded_cats: Vec<Vec<u8>> = Vec::with_capacity(c_cats);
                let mut remaining = MAX_ENCODED_BYTES;
                for i in 0..c_cats {
                    let cat = base.add(i * SECURITY_CATEGORY_SIZE);
                    let cat_oid = read_guest_cstr(read_usize(cat, 0x00))?;
                    let cat_oid_body = encode_oid_body(&cat_oid)?;
                    let val_blob = read_guest_blob(cat, 0x08)?;
                    validate_open_type(&val_blob)?;

                    let mut cat_body = der_tlv(TAG_CTX_PRIM_0, &cat_oid_body);
                    cat_body.extend_from_slice(&der_tlv(TAG_CTX_CONS_1, &val_blob));
                    let encoded = der_tlv(TAG_SEQUENCE, &cat_body);
                    remaining = remaining.checked_sub(encoded.len()).ok_or(CRYPT_E_ASN1_OVERFLOW)?;
                    encoded_cats.push(encoded);
                }
                // DER SET OF canonical lexicographical sort.
                encoded_cats.sort();
                let mut cats_body = Vec::new();
                for c in encoded_cats {
                    cats_body.extend_from_slice(&c);
                }
                set_body.extend_from_slice(&der_tlv(TAG_SET, &cats_body));
            }
            Ok(der_tlv(TAG_SET, &set_body))
        },
    )
}

// ---------------------------------------------------------------------------
// Native unit tests (MUST remain at bottom for win32-rt/build.rs scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide, to_wide_z};
    use crate::teb::last_error;
    use std::mem::size_of;
    use std::ptr::{null, null_mut};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CryptDataBlob {
        cb_data: u32,
        _pad: u32,
        pb_data: *mut u8,
    }
    const _: () = assert!(size_of::<CryptDataBlob>() == BLOB_SIZE);

    #[repr(C)]
    #[derive(Default)]
    struct TestContentHints {
        desc: *mut u16,
        content_type: *mut u8,
    }
    const _: () = assert!(size_of::<TestContentHints>() == CONTENT_HINTS_SIZE);

    #[repr(C)]
    #[derive(Default)]
    struct TestOtherKeyAttr {
        oid: *mut u8,
        attr: CryptDataBlob,
    }
    const _: () = assert!(size_of::<TestOtherKeyAttr>() == OTHER_KEY_ATTR_SIZE);

    #[repr(C)]
    #[derive(Default)]
    struct TestKeyExchPref {
        choice: u32,
        _pad: u32,
        blob: CryptDataBlob,
        serial: CryptDataBlob,
        date: FILETIME,
        other: *mut TestOtherKeyAttr,
    }
    const _: () = assert!(size_of::<TestKeyExchPref>() == KEY_EXCH_PREF_SIZE);

    #[repr(C)]
    #[derive(Default)]
    struct TestMlData {
        choice: u32,
        _pad: u32,
        serial: CryptDataBlob,
        issuer: CryptDataBlob,
        skid: CryptDataBlob,
        expand_time: FILETIME,
        policy_choice: u32,
        c_names: u32,
        rg_names: *mut CryptDataBlob,
    }
    const _: () = assert!(size_of::<TestMlData>() == ML_DATA_SIZE);

    #[repr(C)]
    #[derive(Default)]
    struct TestMlHistory {
        c_ml_data: u32,
        _pad: u32,
        rg_ml_data: *mut TestMlData,
    }
    const _: () = assert!(size_of::<TestMlHistory>() == ML_HISTORY_SIZE);

    #[repr(C)]
    #[derive(Default)]
    struct TestReceipt {
        version: i32,
        _pad: u32,
        content_type: *mut u8,
        content_id: CryptDataBlob,
        orig_sig: CryptDataBlob,
    }
    const _: () = assert!(size_of::<TestReceipt>() == RECEIPT_SIZE);

    #[repr(C)]
    #[derive(Default)]
    struct TestReceiptRequest {
        content_id: CryptDataBlob,
        all_or_first_tier: i32,
        c_receipts_from: u32,
        rg_receipts_from: *mut CryptDataBlob,
        c_receipts_to: u32,
        _pad: u32,
        rg_receipts_to: *mut CryptDataBlob,
    }
    const _: () = assert!(size_of::<TestReceiptRequest>() == RECEIPT_REQUEST_SIZE);

    #[repr(C)]
    #[derive(Default)]
    struct TestSecCategory {
        oid: *mut u8,
        value: CryptDataBlob,
    }
    const _: () = assert!(size_of::<TestSecCategory>() == SECURITY_CATEGORY_SIZE);

    #[repr(C)]
    #[derive(Default)]
    struct TestSecLabel {
        oid: *mut u8,
        has_cls: BOOL,
        cls: u32,
        privacy_mark: *mut u16,
        c_cats: u32,
        _pad: u32,
        rg_cats: *mut TestSecCategory,
    }
    const _: () = assert!(size_of::<TestSecLabel>() == SECURITY_LABEL_SIZE);

    fn make_blob(slice: &mut [u8]) -> CryptDataBlob {
        CryptDataBlob {
            cb_data: slice.len() as u32,
            _pad: 0,
            pb_data: slice.as_mut_ptr(),
        }
    }

    unsafe fn make_ft(year: u16, month: u16, day: u16, hour: u16, min: u16, sec: u16) -> FILETIME {
        let st = SYSTEMTIME {
            wYear: year,
            wMonth: month,
            wDayOfWeek: 0,
            wDay: day,
            wHour: hour,
            wMinute: min,
            wSecond: sec,
            wMilliseconds: 0,
        };
        let mut ft = FILETIME::default();
        assert_eq!(SystemTimeToFileTime(&st, &mut ft), TRUE);
        ft
    }

    #[test]
    fn content_hint_round_trip_and_errors() {
        unsafe {
            let mut desc = to_wide_z("S/MIME Signed — café");
            let oid = b"1.2.840.113549.1.7.2\0";
            let input = TestContentHints {
                desc: desc.as_mut_ptr(),
                content_type: oid.as_ptr() as *mut u8,
            };

            // Sizing query + ERROR_MORE_DATA + caller buffer fill
            let mut cb = 0u32;
            assert_eq!(
                EssContentHintEncodeEx(1, null(), (&input as *const TestContentHints).cast(), 0, null(), null_mut(), &mut cb),
                TRUE
            );
            assert!(cb > 16);

            let mut small = [0u8; 4];
            let mut small_cb = small.len() as u32;
            assert_eq!(
                EssContentHintEncodeEx(1, null(), (&input as *const TestContentHints).cast(), 0, null(), small.as_mut_ptr().cast(), &mut small_cb),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_MORE_DATA);
            assert_eq!(small_cb, cb);

            let mut der = vec![0u8; cb as usize];
            let mut got = cb;
            assert_eq!(
                EssContentHintEncodeEx(1, null(), (&input as *const TestContentHints).cast(), 0, null(), der.as_mut_ptr().cast(), &mut got),
                TRUE
            );
            assert_eq!(got, cb);
            assert_eq!(der[0], TAG_SEQUENCE);

            // Decode with CRYPT_DECODE_ALLOC_FLAG
            let mut out_ptr: *mut TestContentHints = null_mut();
            let mut out_cb = 0u32;
            assert_eq!(
                EssContentHintDecodeEx(
                    1,
                    null(),
                    der.as_ptr(),
                    der.len() as u32,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut out_ptr as *mut *mut TestContentHints).cast(),
                    &mut out_cb,
                ),
                TRUE
            );
            assert!(!out_ptr.is_null());
            assert_eq!(from_wide((*out_ptr).desc), "S/MIME Signed — café");
            assert_eq!(from_ansi((*out_ptr).content_type), "1.2.840.113549.1.7.2");
            LocalFree(out_ptr.cast());

            // Optional contentDescription omitted
            let min_in = TestContentHints {
                desc: null_mut(),
                content_type: oid.as_ptr() as *mut u8,
            };
            let mut enc_ptr: *mut u8 = null_mut();
            let mut enc_cb = 0u32;
            assert_eq!(
                EssContentHintEncodeEx(
                    1,
                    null(),
                    (&min_in as *const TestContentHints).cast(),
                    CRYPT_ENCODE_ALLOC_FLAG,
                    null(),
                    (&mut enc_ptr as *mut *mut u8).cast(),
                    &mut enc_cb,
                ),
                TRUE
            );
            let mut out2: *mut TestContentHints = null_mut();
            let mut out2_cb = 0u32;
            assert_eq!(
                EssContentHintDecodeEx(
                    1,
                    null(),
                    enc_ptr,
                    enc_cb,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut out2 as *mut *mut TestContentHints).cast(),
                    &mut out2_cb,
                ),
                TRUE
            );
            assert!((*out2).desc.is_null());
            assert_eq!(from_ansi((*out2).content_type), "1.2.840.113549.1.7.2");
            LocalFree(out2.cast());
            LocalFree(enc_ptr.cast());

            // Bad OID rejected and ALLOC pointer zeroed
            let bad_oid = b"9.99\0";
            let bad_in = TestContentHints {
                desc: null_mut(),
                content_type: bad_oid.as_ptr() as *mut u8,
            };
            let mut bad_ptr = 0xDEADusize as *mut u8;
            let mut bad_cb = 99u32;
            assert_eq!(
                EssContentHintEncodeEx(
                    1,
                    null(),
                    (&bad_in as *const TestContentHints).cast(),
                    CRYPT_ENCODE_ALLOC_FLAG,
                    null(),
                    (&mut bad_ptr as *mut *mut u8).cast(),
                    &mut bad_cb,
                ),
                FALSE
            );
            assert!(bad_ptr.is_null());
            assert_eq!(bad_cb, 0);
        }
    }

    #[test]
    fn key_exch_preference_all_three_choices() {
        unsafe {
            // Choice 1: IssuerAndSerialNumber ([0] IMPLICIT SEQUENCE)
            let mut issuer = [0x30u8, 0x00];
            let mut serial = [0x80u8, 0x00]; // +128 in little-endian two's complement -> DER 02 02 00 80
            let c1 = TestKeyExchPref {
                choice: KEY_EXCH_CHOICE_ISSUER_SERIAL,
                blob: make_blob(&mut issuer),
                serial: make_blob(&mut serial),
                ..Default::default()
            };
            let mut der_ptr: *mut u8 = null_mut();
            let mut der_cb = 0u32;
            assert_eq!(
                EssKeyExchPreferenceEncodeEx(
                    1,
                    null(),
                    (&c1 as *const TestKeyExchPref).cast(),
                    CRYPT_ENCODE_ALLOC_FLAG,
                    null(),
                    (&mut der_ptr as *mut *mut u8).cast(),
                    &mut der_cb,
                ),
                TRUE
            );
            let der = std::slice::from_raw_parts(der_ptr, der_cb as usize);
            assert_eq!(der, &[0xA0, 0x06, 0x30, 0x00, 0x02, 0x02, 0x00, 0x80]);

            let mut dec1: *mut TestKeyExchPref = null_mut();
            let mut dec1_cb = 0u32;
            assert_eq!(
                EssKeyExchPreferenceDecodeEx(
                    1,
                    null(),
                    der_ptr,
                    der_cb,
                    CRYPT_DECODE_ALLOC_FLAG | CRYPT_DECODE_NOCOPY_FLAG,
                    null(),
                    (&mut dec1 as *mut *mut TestKeyExchPref).cast(),
                    &mut dec1_cb,
                ),
                TRUE
            );
            assert_eq!((*dec1).choice, KEY_EXCH_CHOICE_ISSUER_SERIAL);
            assert_eq!((*dec1).blob.cb_data, 2);
            // NOCOPY borrows directly inside der_ptr
            assert_eq!((*dec1).blob.pb_data as usize, der_ptr as usize + 2);
            assert_eq!(
                std::slice::from_raw_parts((*dec1).serial.pb_data, (*dec1).serial.cb_data as usize),
                &[0x80, 0x00]
            );
            LocalFree(dec1.cast());
            LocalFree(der_ptr.cast());

            // Choice 2: RecipientKeyIdentifier ([1] IMPLICIT SEQUENCE) with Date + OtherKeyAttribute
            let mut skid = [0xAAu8, 0xBB, 0xCC, 0xDD];
            let attr_oid = b"1.2.840.113549.1.9.16.2.11\0";
            let mut attr_val = [0x05u8, 0x00]; // ASN.1 NULL
            let mut other = TestOtherKeyAttr {
                oid: attr_oid.as_ptr() as *mut u8,
                attr: make_blob(&mut attr_val),
            };
            let ft = make_ft(2026, 6, 15, 12, 30, 45);
            let c2 = TestKeyExchPref {
                choice: KEY_EXCH_CHOICE_RECIPIENT_KEY_ID,
                blob: make_blob(&mut skid),
                date: ft,
                other: &mut other,
                ..Default::default()
            };
            let mut der2_ptr: *mut u8 = null_mut();
            let mut der2_cb = 0u32;
            assert_eq!(
                EssKeyExchPreferenceEncodeEx(
                    1,
                    null(),
                    (&c2 as *const TestKeyExchPref).cast(),
                    CRYPT_ENCODE_ALLOC_FLAG,
                    null(),
                    (&mut der2_ptr as *mut *mut u8).cast(),
                    &mut der2_cb,
                ),
                TRUE
            );
            assert_eq!(*der2_ptr, TAG_CTX_CONS_1);
            let mut dec2: *mut TestKeyExchPref = null_mut();
            let mut dec2_cb = 0u32;
            assert_eq!(
                EssKeyExchPreferenceDecodeEx(
                    1,
                    null(),
                    der2_ptr,
                    der2_cb,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut dec2 as *mut *mut TestKeyExchPref).cast(),
                    &mut dec2_cb,
                ),
                TRUE
            );
            assert_eq!((*dec2).choice, KEY_EXCH_CHOICE_RECIPIENT_KEY_ID);
            assert_eq!(
                std::slice::from_raw_parts((*dec2).blob.pb_data, (*dec2).blob.cb_data as usize),
                &skid
            );
            assert_eq!((*dec2).date.to_u64(), ft.to_u64());
            assert!(!(*dec2).other.is_null());
            assert_eq!(from_ansi((*(*dec2).other).oid), "1.2.840.113549.1.9.16.2.11");
            assert_eq!(
                std::slice::from_raw_parts(
                    (*(*dec2).other).attr.pb_data,
                    (*(*dec2).other).attr.cb_data as usize
                ),
                &[0x05, 0x00]
            );
            LocalFree(dec2.cast());
            LocalFree(der2_ptr.cast());

            // Choice 3: SubjectAltKeyId ([2] IMPLICIT OCTET STRING)
            let mut alt_skid = [0x11u8, 0x22, 0x33];
            let c3 = TestKeyExchPref {
                choice: KEY_EXCH_CHOICE_SUBJECT_ALT_KEY_ID,
                blob: make_blob(&mut alt_skid),
                ..Default::default()
            };
            let mut der3 = [0u8; 16];
            let mut der3_cb = der3.len() as u32;
            assert_eq!(
                EssKeyExchPreferenceEncodeEx(
                    1,
                    null(),
                    (&c3 as *const TestKeyExchPref).cast(),
                    0,
                    null(),
                    der3.as_mut_ptr().cast(),
                    &mut der3_cb,
                ),
                TRUE
            );
            assert_eq!(&der3[..der3_cb as usize], &[0x82, 0x03, 0x11, 0x22, 0x33]);
            let mut dec3: *mut TestKeyExchPref = null_mut();
            let mut dec3_cb = 0u32;
            assert_eq!(
                EssKeyExchPreferenceDecodeEx(
                    1,
                    null(),
                    der3.as_ptr(),
                    der3_cb,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut dec3 as *mut *mut TestKeyExchPref).cast(),
                    &mut dec3_cb,
                ),
                TRUE
            );
            assert_eq!((*dec3).choice, KEY_EXCH_CHOICE_SUBJECT_ALT_KEY_ID);
            assert_eq!(
                std::slice::from_raw_parts((*dec3).blob.pb_data, (*dec3).blob.cb_data as usize),
                &alt_skid
            );
            LocalFree(dec3.cast());
        }
    }

    #[test]
    fn ml_history_multi_entry_and_policies() {
        unsafe {
            let mut issuer = [0x30u8, 0x00];
            let mut serial = [0x09u8, 0x01]; // 0x0109
            let mut skid = [0xDEu8, 0xAD, 0xBE, 0xEF];
            let mut gn1 = [0x30u8, 0x04, 0x81, 0x02, b'a', b'b'];
            let mut gn2 = [0x30u8, 0x04, 0x81, 0x02, b'c', b'd'];
            let mut names = [make_blob(&mut gn1), make_blob(&mut gn2)];
            let ft1 = make_ft(2025, 1, 2, 3, 4, 5);
            let ft2 = make_ft(2026, 7, 8, 9, 10, 11);

            let mut entries = [
                TestMlData {
                    choice: ML_ID_ISSUER_SERIAL,
                    serial: make_blob(&mut serial),
                    issuer: make_blob(&mut issuer),
                    expand_time: ft1,
                    policy_choice: ML_POLICY_NONE,
                    ..Default::default()
                },
                TestMlData {
                    choice: ML_ID_SUBJECT_KEY_ID,
                    skid: make_blob(&mut skid),
                    expand_time: ft2,
                    policy_choice: ML_POLICY_IN_ADDITION_TO,
                    c_names: 2,
                    rg_names: names.as_mut_ptr(),
                    ..Default::default()
                },
            ];
            let hist = TestMlHistory {
                c_ml_data: 2,
                _pad: 0,
                rg_ml_data: entries.as_mut_ptr(),
            };

            let mut der_ptr: *mut u8 = null_mut();
            let mut der_cb = 0u32;
            assert_eq!(
                EssMLHistoryEncodeEx(
                    1,
                    null(),
                    (&hist as *const TestMlHistory).cast(),
                    CRYPT_ENCODE_ALLOC_FLAG,
                    null(),
                    (&mut der_ptr as *mut *mut u8).cast(),
                    &mut der_cb,
                ),
                TRUE
            );

            let mut dec: *mut TestMlHistory = null_mut();
            let mut dec_cb = 0u32;
            assert_eq!(
                EssMLHistoryDecodeEx(
                    1,
                    null(),
                    der_ptr,
                    der_cb,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut dec as *mut *mut TestMlHistory).cast(),
                    &mut dec_cb,
                ),
                TRUE
            );
            assert_eq!((*dec).c_ml_data, 2);
            let d0 = &*(*dec).rg_ml_data;
            let d1 = &*(*dec).rg_ml_data.add(1);
            assert_eq!(d0.choice, ML_ID_ISSUER_SERIAL);
            assert_eq!(
                std::slice::from_raw_parts(d0.serial.pb_data, d0.serial.cb_data as usize),
                &[0x09, 0x01]
            );
            assert_eq!(d0.expand_time.to_u64(), ft1.to_u64());
            assert_eq!(d0.policy_choice, ML_POLICY_NONE);

            assert_eq!(d1.choice, ML_ID_SUBJECT_KEY_ID);
            assert_eq!(
                std::slice::from_raw_parts(d1.skid.pb_data, d1.skid.cb_data as usize),
                &skid
            );
            assert_eq!(d1.expand_time.to_u64(), ft2.to_u64());
            assert_eq!(d1.policy_choice, ML_POLICY_IN_ADDITION_TO);
            assert_eq!(d1.c_names, 2);
            let n1 = &*d1.rg_names.add(1);
            assert_eq!(std::slice::from_raw_parts(n1.pb_data, n1.cb_data as usize), &gn2);

            LocalFree(dec.cast());
            LocalFree(der_ptr.cast());
        }
    }

    #[test]
    fn receipt_and_receipt_request_round_trip() {
        unsafe {
            // Receipt
            let oid = b"1.2.840.113549.1.7.1\0";
            let mut cid = [1u8, 2, 3, 4];
            let mut sig = [0x99u8, 0x88, 0x77, 0x66, 0x55];
            let rcpt = TestReceipt {
                version: 1,
                _pad: 0,
                content_type: oid.as_ptr() as *mut u8,
                content_id: make_blob(&mut cid),
                orig_sig: make_blob(&mut sig),
            };
            let mut der_ptr: *mut u8 = null_mut();
            let mut der_cb = 0u32;
            assert_eq!(
                EssReceiptEncodeEx(
                    1,
                    null(),
                    (&rcpt as *const TestReceipt).cast(),
                    CRYPT_ENCODE_ALLOC_FLAG,
                    null(),
                    (&mut der_ptr as *mut *mut u8).cast(),
                    &mut der_cb,
                ),
                TRUE
            );
            let mut dec: *mut TestReceipt = null_mut();
            let mut dec_cb = 0u32;
            assert_eq!(
                EssReceiptDecodeEx(
                    1,
                    null(),
                    der_ptr,
                    der_cb,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut dec as *mut *mut TestReceipt).cast(),
                    &mut dec_cb,
                ),
                TRUE
            );
            assert_eq!((*dec).version, 1);
            assert_eq!(from_ansi((*dec).content_type), "1.2.840.113549.1.7.1");
            assert_eq!(
                std::slice::from_raw_parts((*dec).content_id.pb_data, (*dec).content_id.cb_data as usize),
                &cid
            );
            assert_eq!(
                std::slice::from_raw_parts((*dec).orig_sig.pb_data, (*dec).orig_sig.cb_data as usize),
                &sig
            );
            LocalFree(dec.cast());
            LocalFree(der_ptr.cast());

            // ReceiptRequest (allOrFirstTier + receiptList)
            let mut to_gn = [0x30u8, 0x05, 0x81, 0x03, b'a', b'@', b'b'];
            let mut to_arr = [make_blob(&mut to_gn)];
            let req1 = TestReceiptRequest {
                content_id: make_blob(&mut cid),
                all_or_first_tier: 1,
                c_receipts_from: 0,
                rg_receipts_from: null_mut(),
                c_receipts_to: 1,
                _pad: 0,
                rg_receipts_to: to_arr.as_mut_ptr(),
            };
            let mut r1_ptr: *mut u8 = null_mut();
            let mut r1_cb = 0u32;
            assert_eq!(
                EssReceiptRequestEncodeEx(
                    1,
                    null(),
                    (&req1 as *const TestReceiptRequest).cast(),
                    CRYPT_ENCODE_ALLOC_FLAG,
                    null(),
                    (&mut r1_ptr as *mut *mut u8).cast(),
                    &mut r1_cb,
                ),
                TRUE
            );
            let mut dr1: *mut TestReceiptRequest = null_mut();
            let mut dr1_cb = 0u32;
            assert_eq!(
                EssReceiptRequestDecodeEx(
                    1,
                    null(),
                    r1_ptr,
                    r1_cb,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut dr1 as *mut *mut TestReceiptRequest).cast(),
                    &mut dr1_cb,
                ),
                TRUE
            );
            assert_eq!((*dr1).all_or_first_tier, 1);
            assert_eq!((*dr1).c_receipts_from, 0);
            assert_eq!((*dr1).c_receipts_to, 1);
            let to0 = &*(*dr1).rg_receipts_to;
            assert_eq!(std::slice::from_raw_parts(to0.pb_data, to0.cb_data as usize), &to_gn);
            LocalFree(dr1.cast());
            LocalFree(r1_ptr.cast());

            let mut from_gn = [0x30u8, 0x05, 0x81, 0x03, b'x', b'@', b'y'];
            let mut from_arr = [make_blob(&mut from_gn)];
            let req2 = TestReceiptRequest {
                content_id: make_blob(&mut cid),
                all_or_first_tier: 0,
                c_receipts_from: 1,
                rg_receipts_from: from_arr.as_mut_ptr(),
                c_receipts_to: 1,
                _pad: 0,
                rg_receipts_to: to_arr.as_mut_ptr(),
            };
            let mut r2_ptr: *mut u8 = null_mut();
            let mut r2_cb = 0u32;
            assert_eq!(
                EssReceiptRequestEncodeEx(
                    1,
                    null(),
                    (&req2 as *const TestReceiptRequest).cast(),
                    CRYPT_ENCODE_ALLOC_FLAG,
                    null(),
                    (&mut r2_ptr as *mut *mut u8).cast(),
                    &mut r2_cb,
                ),
                TRUE
            );
            let mut dr2: *mut TestReceiptRequest = null_mut();
            let mut dr2_cb = 0u32;
            assert_eq!(
                EssReceiptRequestDecodeEx(
                    1,
                    null(),
                    r2_ptr,
                    r2_cb,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut dr2 as *mut *mut TestReceiptRequest).cast(),
                    &mut dr2_cb,
                ),
                TRUE
            );
            assert_eq!((*dr2).c_receipts_from, 1);
            let fr0 = &*(*dr2).rg_receipts_from;
            assert_eq!(std::slice::from_raw_parts(fr0.pb_data, fr0.cb_data as usize), &from_gn);
            LocalFree(dr2.cast());
            LocalFree(r2_ptr.cast());
        }
    }

    #[test]
    fn security_label_round_trip_and_printable_mark() {
        unsafe {
            let pol_oid = b"1.2.840.113549.1.9.16.7.1\0";
            let mut mark = to_wide_z("TOP SECRET — Eyes Only");
            let cat_oid_b = b"1.2.3.5\0";
            let cat_oid_a = b"1.2.3.4\0";
            let mut cat_val_b = [0x04u8, 0x02, b'B', b'B'];
            let mut cat_val_a = [0x04u8, 0x02, b'A', b'A'];
            let mut cats = [
                TestSecCategory {
                    oid: cat_oid_b.as_ptr() as *mut u8,
                    value: make_blob(&mut cat_val_b),
                },
                TestSecCategory {
                    oid: cat_oid_a.as_ptr() as *mut u8,
                    value: make_blob(&mut cat_val_a),
                },
            ];
            let lbl = TestSecLabel {
                oid: pol_oid.as_ptr() as *mut u8,
                has_cls: TRUE,
                cls: 4,
                privacy_mark: mark.as_mut_ptr(),
                c_cats: 2,
                _pad: 0,
                rg_cats: cats.as_mut_ptr(),
            };
            let mut der_ptr: *mut u8 = null_mut();
            let mut der_cb = 0u32;
            assert_eq!(
                EssSecurityLabelEncodeEx(
                    1,
                    null(),
                    (&lbl as *const TestSecLabel).cast(),
                    CRYPT_ENCODE_ALLOC_FLAG,
                    null(),
                    (&mut der_ptr as *mut *mut u8).cast(),
                    &mut der_cb,
                ),
                TRUE
            );
            assert_eq!(*der_ptr, TAG_SET);

            let mut dec: *mut TestSecLabel = null_mut();
            let mut dec_cb = 0u32;
            assert_eq!(
                EssSecurityLabelDecodeEx(
                    1,
                    null(),
                    der_ptr,
                    der_cb,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut dec as *mut *mut TestSecLabel).cast(),
                    &mut dec_cb,
                ),
                TRUE
            );
            assert_eq!(from_ansi((*dec).oid), "1.2.840.113549.1.9.16.7.1");
            assert_eq!((*dec).has_cls, TRUE);
            assert_eq!((*dec).cls, 4);
            assert_eq!(from_wide((*dec).privacy_mark), "TOP SECRET — Eyes Only");
            assert_eq!((*dec).c_cats, 2);
            // DER SET OF canonical sort puts 1.2.3.4 before 1.2.3.5
            let c0 = &*(*dec).rg_cats;
            let c1 = &*(*dec).rg_cats.add(1);
            assert_eq!(from_ansi(c0.oid), "1.2.3.4");
            assert_eq!(std::slice::from_raw_parts(c0.value.pb_data, c0.value.cb_data as usize), &cat_val_a);
            assert_eq!(from_ansi(c1.oid), "1.2.3.5");
            assert_eq!(std::slice::from_raw_parts(c1.value.pb_data, c1.value.cb_data as usize), &cat_val_b);
            LocalFree(dec.cast());
            LocalFree(der_ptr.cast());

            // Decode PrintableString privacy-mark + out-of-order SET members
            let mut pmark_body = der_tlv(TAG_PRINTABLE_STRING, b"CONFIDENTIAL");
            pmark_body.extend_from_slice(&der_tlv(TAG_OID, &encode_oid_body("1.2.3.4").unwrap()));
            let pmark_der = der_tlv(TAG_SET, &pmark_body);
            let mut dec2: *mut TestSecLabel = null_mut();
            let mut dec2_cb = 0u32;
            assert_eq!(
                EssSecurityLabelDecodeEx(
                    1,
                    null(),
                    pmark_der.as_ptr(),
                    pmark_der.len() as u32,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut dec2 as *mut *mut TestSecLabel).cast(),
                    &mut dec2_cb,
                ),
                TRUE
            );
            assert_eq!(from_ansi((*dec2).oid), "1.2.3.4");
            assert_eq!((*dec2).has_cls, FALSE);
            assert_eq!(from_wide((*dec2).privacy_mark), "CONFIDENTIAL");
            assert_eq!((*dec2).c_cats, 0);
            LocalFree(dec2.cast());
        }
    }

    #[test]
    fn generalized_time_timezone_offsets() {
        unsafe {
            let utc = gentime_to_filetime(b"20260615100000Z").unwrap();
            let plus2 = gentime_to_filetime(b"20260615120000+0200").unwrap();
            let minus5 = gentime_to_filetime(b"20260615050000-0500").unwrap();
            assert_eq!(utc.to_u64(), plus2.to_u64());
            assert_eq!(utc.to_u64(), minus5.to_u64());
            assert!(gentime_to_filetime(b"20261301000000Z").is_err());
        }
    }

    #[test]
    fn decode_error_paths_and_para_validation() {
        unsafe {
            // Empty / truncated DER -> CRYPT_E_ASN1_EOD
            let mut cb = 123u32;
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                EssReceiptDecodeEx(
                    1,
                    null(),
                    [0x30u8, 0x10, 0x02].as_ptr(),
                    3,
                    CRYPT_DECODE_ALLOC_FLAG,
                    null(),
                    (&mut out as *mut *mut c_void).cast(),
                    &mut cb,
                ),
                FALSE
            );
            assert!(out.is_null());
            assert_eq!(cb, 0);
            assert_eq!(last_error(), CRYPT_E_ASN1_EOD);

            // Wrong outer tag -> CRYPT_E_ASN1_BADTAG
            let mut cb2 = 64u32;
            assert_eq!(
                EssSecurityLabelDecodeEx(
                    1,
                    null(),
                    [0x30u8, 0x00].as_ptr(),
                    2,
                    0,
                    null(),
                    null_mut(),
                    &mut cb2,
                ),
                FALSE
            );
            assert_eq!(last_error(), CRYPT_E_ASN1_BADTAG);

            // Invalid non-executable pfnAlloc in CRYPT_DECODE_PARA rejected
            #[repr(C)]
            struct DecodePara {
                cb_size: u32,
                _pad: u32,
                pfn_alloc: usize,
                pfn_free: usize,
            }
            let bad_para = DecodePara {
                cb_size: 24,
                _pad: 0,
                pfn_alloc: 0x1234,
                pfn_free: 0,
            };
            let valid_alt = [0x82u8, 0x02, 0xAA, 0xBB];
            let mut ptr3: *mut c_void = 0x5678usize as *mut c_void;
            let mut cb3 = 0u32;
            assert_eq!(
                EssKeyExchPreferenceDecodeEx(
                    1,
                    null(),
                    valid_alt.as_ptr(),
                    valid_alt.len() as u32,
                    CRYPT_DECODE_ALLOC_FLAG,
                    (&bad_para as *const DecodePara).cast(),
                    (&mut ptr3 as *mut *mut c_void).cast(),
                    &mut cb3,
                ),
                FALSE
            );
            assert!(ptr3.is_null());
            assert_eq!(cb3, 0);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
