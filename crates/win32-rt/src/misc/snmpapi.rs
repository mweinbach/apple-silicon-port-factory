// Ported from Wine 11.23 dlls/snmpapi/ and include/snmp.h (LGPL-2.1-or-later)
//! `snmpapi.dll`: Windows SNMP Utility API.
//!
//! Implements `#pragma pack(push, 4)` ABI-exact `AsnOctetString`,
//! `AsnObjectIdentifier`, `AsnAny`, `SnmpVarBind`, and `SnmpVarBindList`
//! allocation, deep-copy, comparison, formatting, and free helpers, plus
//! `SnmpSvcGetUptime` and `SnmpSvcGetEnterpriseOID`.

use crate::heap::process_heap;
use crate::kernel32::memory::{HeapAlloc, HeapFree, HeapReAlloc};
use crate::strings;
use crate::teb::set_last_error;
use crate::types::{BOOL, BYTE, DWORD, FALSE, INT, LONG, LPCSTR, LPSTR, LPVOID, LPWSTR, TRUE, UINT, ULONG};
use std::cell::RefCell;
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// ASN.1 & SNMP constants (include/snmp.h)
// ---------------------------------------------------------------------------

pub const SNMPAPI_NOERROR: INT = 1; // TRUE
pub const SNMPAPI_ERROR: INT = 0; // FALSE

pub const SNMP_MEM_ALLOC_ERROR: DWORD = 0;

pub const ASN_UNIVERSAL: BYTE = 0x00;
pub const ASN_APPLICATION: BYTE = 0x40;
pub const ASN_CONTEXT: BYTE = 0x80;
pub const ASN_CONSTRUCTOR: BYTE = 0x20;

pub const ASN_INTEGER: BYTE = 0x02;
pub const ASN_INTEGER32: BYTE = ASN_INTEGER;
pub const ASN_BITS: BYTE = 0x03;
pub const ASN_OCTETSTRING: BYTE = 0x04;
pub const ASN_NULL: BYTE = 0x05;
pub const ASN_OBJECTIDENTIFIER: BYTE = 0x06;
pub const ASN_SEQUENCE: BYTE = 0x30;

pub const ASN_IPADDRESS: BYTE = ASN_APPLICATION;
pub const ASN_COUNTER32: BYTE = ASN_APPLICATION | 0x01;
pub const ASN_GAUGE32: BYTE = ASN_APPLICATION | 0x02;
pub const ASN_TIMETICKS: BYTE = ASN_APPLICATION | 0x03;
pub const ASN_OPAQUE: BYTE = ASN_APPLICATION | 0x04;
pub const ASN_COUNTER64: BYTE = ASN_APPLICATION | 0x06;
pub const ASN_UNSIGNED32: BYTE = ASN_APPLICATION | 0x07;

// ---------------------------------------------------------------------------
// ABI structures (include/snmp.h uses `#pragma pack(push, 4)`)
// ---------------------------------------------------------------------------

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct AsnOctetString {
    pub stream: *mut BYTE,
    pub length: UINT,
    pub dynamic: BOOL,
}
const _: () = assert!(std::mem::size_of::<AsnOctetString>() == 16);

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct AsnObjectIdentifier {
    pub idLength: UINT,
    pub ids: *mut UINT,
}
const _: () = assert!(std::mem::size_of::<AsnObjectIdentifier>() == 12);

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct AsnAny {
    pub asnType: BYTE,
    pub _pad: [BYTE; 3],
    pub value: [BYTE; 16],
}
const _: () = assert!(std::mem::size_of::<AsnAny>() == 20);

impl AsnAny {
    pub fn zeroed() -> Self {
        Self { asnType: ASN_NULL, _pad: [0; 3], value: [0; 16] }
    }

    pub fn set_i32(&mut self, ty: BYTE, v: i32) {
        self.asnType = ty;
        self.value = [0; 16];
        self.value[0..4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn set_u32(&mut self, ty: BYTE, v: u32) {
        self.asnType = ty;
        self.value = [0; 16];
        self.value[0..4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn set_u64(&mut self, ty: BYTE, v: u64) {
        self.asnType = ty;
        self.value = [0; 16];
        self.value[0..8].copy_from_slice(&v.to_le_bytes());
    }

    pub fn as_octet_string(&self) -> AsnOctetString {
        unsafe { ptr::read_unaligned(self.value.as_ptr() as *const AsnOctetString) }
    }

    pub fn set_octet_string(&mut self, ty: BYTE, oct: AsnOctetString) {
        self.asnType = ty;
        self.value = [0; 16];
        unsafe {
            ptr::write_unaligned(self.value.as_mut_ptr() as *mut AsnOctetString, oct);
        }
    }

    pub fn as_oid(&self) -> AsnObjectIdentifier {
        unsafe { ptr::read_unaligned(self.value.as_ptr() as *const AsnObjectIdentifier) }
    }

    pub fn set_oid(&mut self, oid: AsnObjectIdentifier) {
        self.asnType = ASN_OBJECTIDENTIFIER;
        self.value = [0; 16];
        unsafe {
            ptr::write_unaligned(self.value.as_mut_ptr() as *mut AsnObjectIdentifier, oid);
        }
    }
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct SnmpVarBind {
    pub name: AsnObjectIdentifier,
    pub value: AsnAny,
}
const _: () = assert!(std::mem::size_of::<SnmpVarBind>() == 32);

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct SnmpVarBindList {
    pub list: *mut SnmpVarBind,
    pub len: UINT,
}
const _: () = assert!(std::mem::size_of::<SnmpVarBindList>() == 12);

// ---------------------------------------------------------------------------
// Global uptime, logging & enterprise OID
// ---------------------------------------------------------------------------

static START_TIME: OnceLock<Instant> = OnceLock::new();
static LOG_LEVEL: AtomicI32 = AtomicI32::new(0);
static LOG_TYPE: AtomicI32 = AtomicI32::new(0);

// Microsoft Enterprise OID: 1.3.6.1.4.1.311.1.1.3.1.1
static ENTERPRISE_IDS: [UINT; 12] = [1, 3, 6, 1, 4, 1, 311, 1, 1, 3, 1, 1];

#[repr(C, packed(4))]
struct StaticOid(AsnObjectIdentifier);
unsafe impl Send for StaticOid {}
unsafe impl Sync for StaticOid {}

static ENTERPRISE_OID: OnceLock<StaticOid> = OnceLock::new();

fn start_instant() -> Instant {
    *START_TIME.get_or_init(Instant::now)
}

// ---------------------------------------------------------------------------
// 1. Memory allocators
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SnmpUtilMemAlloc(nbytes: UINT) -> LPVOID {
    let p = HeapAlloc(process_heap(), 0x08 /* HEAP_ZERO_MEMORY */, (nbytes as usize).max(1));
    if p.is_null() {
        set_last_error(SNMP_MEM_ALLOC_ERROR);
    }
    p
}

pub unsafe extern "win64" fn SnmpUtilMemReAlloc(mem: LPVOID, nbytes: UINT) -> LPVOID {
    if mem.is_null() {
        return SnmpUtilMemAlloc(nbytes);
    }
    if nbytes == 0 {
        HeapFree(process_heap(), 0, mem);
        return ptr::null_mut();
    }
    let p = HeapReAlloc(process_heap(), 0, mem, nbytes as usize);
    if p.is_null() {
        set_last_error(SNMP_MEM_ALLOC_ERROR);
    }
    p
}

pub unsafe extern "win64" fn SnmpUtilMemFree(mem: LPVOID) {
    if !mem.is_null() {
        HeapFree(process_heap(), 0, mem);
    }
}

// ---------------------------------------------------------------------------
// 2. AsnAny copy / free
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SnmpUtilAsnAnyCpy(dst: *mut AsnAny, src: *const AsnAny) -> INT {
    if dst.is_null() {
        return SNMPAPI_ERROR;
    }
    let mut out = AsnAny::zeroed();
    if src.is_null() {
        ptr::write_unaligned(dst, out);
        return SNMPAPI_NOERROR;
    }
    let s = ptr::read_unaligned(src);
    match s.asnType {
        ASN_NULL => {
            out.asnType = ASN_NULL;
        }
        ASN_INTEGER32 | ASN_UNSIGNED32 | ASN_COUNTER32 | ASN_GAUGE32 | ASN_TIMETICKS => {
            out.asnType = s.asnType;
            out.value[0..4].copy_from_slice(&s.value[0..4]);
        }
        ASN_COUNTER64 => {
            out.asnType = ASN_COUNTER64;
            out.value[0..8].copy_from_slice(&s.value[0..8]);
        }
        ASN_OCTETSTRING | ASN_BITS | ASN_SEQUENCE | ASN_IPADDRESS | ASN_OPAQUE => {
            let oct = s.as_octet_string();
            let mut dst_oct = AsnOctetString { stream: ptr::null_mut(), length: 0, dynamic: FALSE };
            if SnmpUtilOctetsCpy(&mut dst_oct, &oct) == SNMPAPI_ERROR {
                return SNMPAPI_ERROR;
            }
            out.set_octet_string(s.asnType, dst_oct);
        }
        ASN_OBJECTIDENTIFIER => {
            let oid = s.as_oid();
            let mut dst_oid = AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() };
            if SnmpUtilOidCpy(&mut dst_oid, &oid) == SNMPAPI_ERROR {
                return SNMPAPI_ERROR;
            }
            out.set_oid(dst_oid);
        }
        _ => return SNMPAPI_ERROR,
    }
    ptr::write_unaligned(dst, out);
    SNMPAPI_NOERROR
}

pub unsafe extern "win64" fn SnmpUtilAsnAnyFree(any: *mut AsnAny) {
    if any.is_null() {
        return;
    }
    let mut val = ptr::read_unaligned(any);
    match val.asnType {
        ASN_OCTETSTRING | ASN_BITS | ASN_SEQUENCE | ASN_IPADDRESS | ASN_OPAQUE => {
            let mut oct = val.as_octet_string();
            SnmpUtilOctetsFree(&mut oct);
            val.set_octet_string(ASN_NULL, oct);
        }
        ASN_OBJECTIDENTIFIER => {
            let mut oid = val.as_oid();
            SnmpUtilOidFree(&mut oid);
            val.set_oid(oid);
            val.asnType = ASN_NULL;
        }
        _ => {
            val.asnType = ASN_NULL;
        }
    }
    ptr::write_unaligned(any, val);
}

// ---------------------------------------------------------------------------
// 3. Octet strings
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SnmpUtilOctetsCpy(
    dst: *mut AsnOctetString,
    src: *const AsnOctetString,
) -> INT {
    if dst.is_null() {
        return SNMPAPI_ERROR;
    }
    if src.is_null() {
        ptr::write_unaligned(
            dst,
            AsnOctetString { stream: ptr::null_mut(), length: 0, dynamic: FALSE },
        );
        return SNMPAPI_NOERROR;
    }
    let s = ptr::read_unaligned(src);
    let len = s.length as usize;
    let buf = SnmpUtilMemAlloc(len as UINT) as *mut BYTE;
    if buf.is_null() {
        return SNMPAPI_ERROR;
    }
    if len > 0 && !s.stream.is_null() {
        ptr::copy_nonoverlapping(s.stream, buf, len);
    }
    ptr::write_unaligned(
        dst,
        AsnOctetString { stream: buf, length: s.length, dynamic: TRUE },
    );
    SNMPAPI_NOERROR
}

pub unsafe extern "win64" fn SnmpUtilOctetsFree(octets: *mut AsnOctetString) {
    if octets.is_null() {
        return;
    }
    let o = ptr::read_unaligned(octets);
    if o.dynamic != 0 && !o.stream.is_null() {
        SnmpUtilMemFree(o.stream as LPVOID);
    }
    ptr::write_unaligned(
        octets,
        AsnOctetString { stream: ptr::null_mut(), length: 0, dynamic: FALSE },
    );
}

pub unsafe extern "win64" fn SnmpUtilOctetsNCmp(
    octets1: *const AsnOctetString,
    octets2: *const AsnOctetString,
    count: UINT,
) -> INT {
    if octets1.is_null() || octets2.is_null() {
        return 0;
    }
    let o1 = ptr::read_unaligned(octets1);
    let o2 = ptr::read_unaligned(octets2);
    let n = (count as usize).min(o1.length as usize).min(o2.length as usize);
    for i in 0..n {
        let a = ptr::read_unaligned(o1.stream.add(i));
        let b = ptr::read_unaligned(o2.stream.add(i));
        if a != b {
            return (a as INT) - (b as INT);
        }
    }
    if n < count as usize {
        if o1.length < o2.length {
            return -1;
        }
        if o1.length > o2.length {
            return 1;
        }
    }
    0
}

pub unsafe extern "win64" fn SnmpUtilOctetsCmp(
    octets1: *const AsnOctetString,
    octets2: *const AsnOctetString,
) -> INT {
    if octets1.is_null() || octets2.is_null() {
        return 0;
    }
    let o1 = ptr::read_unaligned(octets1);
    let o2 = ptr::read_unaligned(octets2);
    if o1.length < o2.length {
        return -1;
    }
    if o1.length > o2.length {
        return 1;
    }
    SnmpUtilOctetsNCmp(octets1, octets2, o1.length)
}

// ---------------------------------------------------------------------------
// 4. OIDs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SnmpUtilOidCpy(
    dst: *mut AsnObjectIdentifier,
    src: *const AsnObjectIdentifier,
) -> INT {
    if dst.is_null() {
        return SNMPAPI_ERROR;
    }
    if src.is_null() {
        ptr::write_unaligned(dst, AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() });
        return SNMPAPI_NOERROR;
    }
    let s = ptr::read_unaligned(src);
    let byte_len = (s.idLength as usize).saturating_mul(std::mem::size_of::<UINT>());
    let buf = SnmpUtilMemAlloc(byte_len as UINT) as *mut UINT;
    if buf.is_null() {
        return SNMPAPI_ERROR;
    }
    if byte_len > 0 && !s.ids.is_null() {
        ptr::copy_nonoverlapping(s.ids as *const u8, buf as *mut u8, byte_len);
    }
    ptr::write_unaligned(dst, AsnObjectIdentifier { idLength: s.idLength, ids: buf });
    SNMPAPI_NOERROR
}

pub unsafe extern "win64" fn SnmpUtilOidAppend(
    dst: *mut AsnObjectIdentifier,
    src: *const AsnObjectIdentifier,
) -> INT {
    if dst.is_null() {
        return SNMPAPI_ERROR;
    }
    if src.is_null() {
        return SNMPAPI_NOERROR;
    }
    let d = ptr::read_unaligned(dst);
    let s = ptr::read_unaligned(src);
    let new_len = d.idLength.saturating_add(s.idLength);
    let byte_len = (new_len as usize).saturating_mul(std::mem::size_of::<UINT>());
    let new_ids = SnmpUtilMemReAlloc(d.ids as LPVOID, byte_len as UINT) as *mut UINT;
    if new_ids.is_null() && byte_len > 0 {
        set_last_error(SNMP_MEM_ALLOC_ERROR);
        return SNMPAPI_ERROR;
    }
    if s.idLength > 0 && !s.ids.is_null() {
        let src_bytes = (s.idLength as usize) * std::mem::size_of::<UINT>();
        let dst_off = (d.idLength as usize) * std::mem::size_of::<UINT>();
        ptr::copy_nonoverlapping(
            s.ids as *const u8,
            (new_ids as *mut u8).add(dst_off),
            src_bytes,
        );
    }
    ptr::write_unaligned(dst, AsnObjectIdentifier { idLength: new_len, ids: new_ids });
    SNMPAPI_NOERROR
}

pub unsafe extern "win64" fn SnmpUtilOidFree(oid: *mut AsnObjectIdentifier) {
    if oid.is_null() {
        return;
    }
    let o = ptr::read_unaligned(oid);
    if !o.ids.is_null() {
        SnmpUtilMemFree(o.ids as LPVOID);
    }
    ptr::write_unaligned(oid, AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() });
}

pub unsafe extern "win64" fn SnmpUtilOidNCmp(
    oid1: *const AsnObjectIdentifier,
    oid2: *const AsnObjectIdentifier,
    count: UINT,
) -> INT {
    if oid1.is_null() || oid2.is_null() {
        return 0;
    }
    let o1 = ptr::read_unaligned(oid1);
    let o2 = ptr::read_unaligned(oid2);
    let len = (count as usize).min(o1.idLength as usize).min(o2.idLength as usize);
    for i in 0..len {
        let a = ptr::read_unaligned(o1.ids.add(i));
        let b = ptr::read_unaligned(o2.ids.add(i));
        if a > b {
            return 1;
        }
        if a < b {
            return -1;
        }
    }
    if len == count as usize {
        return 0;
    }
    if o1.idLength < o2.idLength {
        return -1;
    }
    if o1.idLength > o2.idLength {
        return 1;
    }
    0
}

pub unsafe extern "win64" fn SnmpUtilOidCmp(
    oid1: *const AsnObjectIdentifier,
    oid2: *const AsnObjectIdentifier,
) -> INT {
    if oid1.is_null() || oid2.is_null() {
        return 0;
    }
    let o1 = ptr::read_unaligned(oid1);
    let o2 = ptr::read_unaligned(oid2);
    let max_len = o1.idLength.max(o2.idLength);
    SnmpUtilOidNCmp(oid1, oid2, max_len)
}

// ---------------------------------------------------------------------------
// 5. VarBind & VarBindList
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SnmpUtilVarBindCpy(
    dst: *mut SnmpVarBind,
    src: *const SnmpVarBind,
) -> INT {
    if dst.is_null() {
        return SNMPAPI_ERROR;
    }
    if src.is_null() {
        let empty = SnmpVarBind {
            name: AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() },
            value: AsnAny::zeroed(),
        };
        ptr::write_unaligned(dst, empty);
        return SNMPAPI_NOERROR;
    }
    let s = ptr::read_unaligned(src);
    let mut name = AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() };
    if SnmpUtilOidCpy(&mut name, &s.name) == SNMPAPI_ERROR {
        return SNMPAPI_ERROR;
    }
    let mut value = AsnAny::zeroed();
    if SnmpUtilAsnAnyCpy(&mut value, &s.value) == SNMPAPI_ERROR {
        SnmpUtilOidFree(&mut name);
        return SNMPAPI_ERROR;
    }
    ptr::write_unaligned(dst, SnmpVarBind { name, value });
    SNMPAPI_NOERROR
}

pub unsafe extern "win64" fn SnmpUtilVarBindFree(vb: *mut SnmpVarBind) {
    if vb.is_null() {
        return;
    }
    let mut entry = ptr::read_unaligned(vb);
    SnmpUtilAsnAnyFree(&mut entry.value);
    SnmpUtilOidFree(&mut entry.name);
    ptr::write_unaligned(vb, entry);
}

pub unsafe extern "win64" fn SnmpUtilVarBindListCpy(
    dst: *mut SnmpVarBindList,
    src: *const SnmpVarBindList,
) -> INT {
    if dst.is_null() {
        return SNMPAPI_ERROR;
    }
    if src.is_null() {
        ptr::write_unaligned(dst, SnmpVarBindList { list: ptr::null_mut(), len: 0 });
        return SNMPAPI_NOERROR;
    }
    let s = ptr::read_unaligned(src);
    let count = s.len as usize;
    if count == 0 {
        ptr::write_unaligned(dst, SnmpVarBindList { list: ptr::null_mut(), len: 0 });
        return SNMPAPI_NOERROR;
    }
    let bytes = count.saturating_mul(std::mem::size_of::<SnmpVarBind>());
    let list = SnmpUtilMemAlloc(bytes as UINT) as *mut SnmpVarBind;
    if list.is_null() {
        return SNMPAPI_ERROR;
    }
    for i in 0..count {
        if SnmpUtilVarBindCpy(list.add(i), s.list.add(i)) == SNMPAPI_ERROR {
            for j in 0..i {
                SnmpUtilVarBindFree(list.add(j));
            }
            SnmpUtilMemFree(list as LPVOID);
            return SNMPAPI_ERROR;
        }
    }
    ptr::write_unaligned(dst, SnmpVarBindList { list, len: s.len });
    SNMPAPI_NOERROR
}

pub unsafe extern "win64" fn SnmpUtilVarBindListFree(vbl: *mut SnmpVarBindList) {
    if vbl.is_null() {
        return;
    }
    let s = ptr::read_unaligned(vbl);
    if !s.list.is_null() {
        for i in 0..(s.len as usize) {
            SnmpUtilVarBindFree(s.list.add(i));
        }
        SnmpUtilMemFree(s.list as LPVOID);
    }
    ptr::write_unaligned(vbl, SnmpVarBindList { list: ptr::null_mut(), len: 0 });
}

// ---------------------------------------------------------------------------
// 6. OID formatting, printing, service helpers & string conversions
// ---------------------------------------------------------------------------

thread_local! {
    static OID_STR_BUF: RefCell<[u8; 514]> = const { RefCell::new([0u8; 514]) };
}

static NULL_OID_CSTR: &[u8] = b"<null oid>\0";

pub unsafe extern "win64" fn SnmpUtilIdsToA(ids: *const UINT, length: UINT) -> LPSTR {
    if ids.is_null() || length == 0 {
        return NULL_OID_CSTR.as_ptr() as LPSTR;
    }
    let mut s = String::new();
    for i in 0..(length as usize) {
        if i > 0 {
            s.push('.');
        }
        let v = ptr::read_unaligned(ids.add(i));
        let part = v.to_string();
        if s.len() + part.len() >= 513 {
            break;
        }
        s.push_str(&part);
    }
    OID_STR_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let bytes = s.as_bytes();
        let n = bytes.len().min(buf.len() - 1);
        buf[..n].copy_from_slice(&bytes[..n]);
        buf[n] = 0;
        buf.as_mut_ptr()
    })
}

pub unsafe extern "win64" fn SnmpUtilOidToA(oid: *const AsnObjectIdentifier) -> LPSTR {
    if oid.is_null() {
        return NULL_OID_CSTR.as_ptr() as LPSTR;
    }
    let o = ptr::read_unaligned(oid);
    SnmpUtilIdsToA(o.ids, o.idLength)
}

pub unsafe extern "win64" fn SnmpUtilPrintOid(_oid: *const AsnObjectIdentifier) {}

pub unsafe extern "win64" fn SnmpUtilPrintAsnAny(_any: *const AsnAny) {}

pub unsafe extern "win64" fn SnmpUtilDbgPrint(_loglevel: INT, _format: LPSTR) {}

pub unsafe extern "win64" fn SnmpSvcGetEnterpriseOID() -> *mut AsnObjectIdentifier {
    let static_oid = ENTERPRISE_OID.get_or_init(|| {
        StaticOid(AsnObjectIdentifier {
            idLength: ENTERPRISE_IDS.len() as UINT,
            ids: ENTERPRISE_IDS.as_ptr() as *mut UINT,
        })
    });
    (&static_oid.0 as *const AsnObjectIdentifier) as *mut AsnObjectIdentifier
}

pub unsafe extern "win64" fn SnmpUtilGetEnterpriseOID() -> *mut AsnObjectIdentifier {
    SnmpSvcGetEnterpriseOID()
}

pub unsafe extern "win64" fn SnmpSvcGetUptime() -> DWORD {
    let ms = start_instant().elapsed().as_millis();
    (ms / 10) as DWORD
}

pub unsafe extern "win64" fn SnmpSvcInitUptime() -> DWORD {
    let _ = start_instant();
    0
}

pub unsafe extern "win64" fn SnmpSvcSetLogLevel(level: INT) {
    LOG_LEVEL.store(level, Ordering::Relaxed);
}

pub unsafe extern "win64" fn SnmpSvcSetLogType(log_type: INT) {
    LOG_TYPE.store(log_type, Ordering::Relaxed);
}

pub unsafe extern "win64" fn SnmpSvcBufRevInPlace(
    p_buf: *mut BYTE,
    n_len: DWORD,
) -> BOOL {
    if p_buf.is_null() {
        return FALSE;
    }
    let n = n_len as usize;
    for i in 0..(n / 2) {
        let a = ptr::read_unaligned(p_buf.add(i));
        let b = ptr::read_unaligned(p_buf.add(n - 1 - i));
        ptr::write_unaligned(p_buf.add(i), b);
        ptr::write_unaligned(p_buf.add(n - 1 - i), a);
    }
    TRUE
}

pub unsafe extern "win64" fn SnmpSvcBufRevAndCpy(
    p_dst: *mut BYTE,
    p_src: *const BYTE,
    n_len: DWORD,
) -> BOOL {
    if p_dst.is_null() || p_src.is_null() {
        return FALSE;
    }
    let n = n_len as usize;
    for i in 0..n {
        let b = ptr::read_unaligned(p_src.add(n - 1 - i));
        ptr::write_unaligned(p_dst.add(i), b);
    }
    TRUE
}

pub unsafe extern "win64" fn SnmpUtilStrlenW(uni_str: LPWSTR) -> UINT {
    if uni_str.is_null() {
        return 0;
    }
    let mut n = 0usize;
    while ptr::read_unaligned(uni_str.add(n)) != 0 {
        n += 1;
    }
    n as UINT
}

pub unsafe extern "win64" fn SnmpUtilAnsiToUnicode(
    p_uni: *mut LPWSTR,
    ansi: LPCSTR,
    b_alloc: BOOL,
) -> INT {
    if p_uni.is_null() || ansi.is_null() {
        return -1;
    }
    let s = strings::from_ansi(ansi);
    let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = w.len() * 2;
    let dst = if b_alloc != 0 {
        let m = SnmpUtilMemAlloc(bytes as UINT) as LPWSTR;
        if m.is_null() {
            return -1;
        }
        ptr::write_unaligned(p_uni, m);
        m
    } else {
        ptr::read_unaligned(p_uni)
    };
    if dst.is_null() {
        return -1;
    }
    ptr::copy_nonoverlapping(w.as_ptr() as *const u8, dst as *mut u8, bytes);
    0
}

pub unsafe extern "win64" fn SnmpUtilUnicodeToAnsi(
    p_ansi: *mut LPSTR,
    uni: LPWSTR,
    b_alloc: BOOL,
) -> INT {
    if p_ansi.is_null() || uni.is_null() {
        return -1;
    }
    let s = strings::from_wide(uni);
    let mut b = s.into_bytes();
    b.push(0);
    let dst = if b_alloc != 0 {
        let m = SnmpUtilMemAlloc(b.len() as UINT) as LPSTR;
        if m.is_null() {
            return -1;
        }
        ptr::write_unaligned(p_ansi, m);
        m
    } else {
        ptr::read_unaligned(p_ansi)
    };
    if dst.is_null() {
        return -1;
    }
    ptr::copy_nonoverlapping(b.as_ptr(), dst, b.len());
    0
}

pub unsafe extern "win64" fn SnmpSvcAddrIsIpx(_addr: LPCSTR, _net: *mut BYTE, _node: *mut BYTE) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn SnmpSvcReportEvent(_id: DWORD, _n: DWORD, _strs: *const LPWSTR, _level: DWORD) {}

pub unsafe extern "win64" fn SnmpSvcGenerateTrap(
    _oid: *mut AsnObjectIdentifier,
    _gen: LONG,
    _spec: LONG,
    _ts: ULONG,
    _vbl: *mut SnmpVarBindList,
) -> BOOL {
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_snmpapi_table() {
        for sym in [
            "SnmpUtilMemAlloc",
            "SnmpUtilMemReAlloc",
            "SnmpUtilMemFree",
            "SnmpUtilOidCpy",
            "SnmpUtilOidAppend",
            "SnmpUtilOidCmp",
            "SnmpUtilOidNCmp",
            "SnmpUtilOidFree",
            "SnmpUtilVarBindCpy",
            "SnmpUtilVarBindFree",
            "SnmpUtilVarBindListCpy",
            "SnmpUtilVarBindListFree",
            "SnmpUtilOctetsCpy",
            "SnmpUtilOctetsCmp",
            "SnmpUtilOctetsNCmp",
            "SnmpUtilOctetsFree",
            "SnmpUtilAsnAnyCpy",
            "SnmpUtilAsnAnyFree",
            "SnmpUtilIdsToA",
            "SnmpUtilOidToA",
            "SnmpUtilGetEnterpriseOID",
            "SnmpSvcGetEnterpriseOID",
            "SnmpSvcGetUptime",
        ] {
            assert!(
                crate::lookup("snmpapi.dll", sym).is_some(),
                "missing snmpapi.dll!{sym}"
            );
        }
    }

    #[test]
    fn oid_octets_varbind_and_formatting() {
        unsafe {
            let mut ids1 = [1u32, 3, 6, 1];
            let mut ids2 = [2u32, 1];
            let oid1 = AsnObjectIdentifier { idLength: 4, ids: ids1.as_mut_ptr() };
            let oid2 = AsnObjectIdentifier { idLength: 2, ids: ids2.as_mut_ptr() };
            let mut dst = AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() };

            assert_eq!(SnmpUtilOidCpy(&mut dst, &oid1), SNMPAPI_NOERROR);
            assert_eq!(SnmpUtilOidCmp(&dst, &oid1), 0);
            assert_eq!(SnmpUtilOidAppend(&mut dst, &oid2), SNMPAPI_NOERROR);
            assert_eq!(dst.idLength, 6);
            assert_eq!(strings::from_ansi(SnmpUtilOidToA(&dst)), "1.3.6.1.2.1");
            assert_eq!(SnmpUtilOidNCmp(&dst, &oid1, 4), 0);
            assert_eq!(SnmpUtilOidCmp(&dst, &oid1), 1);

            let mut oct_src_data = b"public".to_vec();
            let oct_src = AsnOctetString {
                stream: oct_src_data.as_mut_ptr(),
                length: 6,
                dynamic: FALSE,
            };
            let mut oct_dst = AsnOctetString { stream: ptr::null_mut(), length: 0, dynamic: FALSE };
            assert_eq!(SnmpUtilOctetsCpy(&mut oct_dst, &oct_src), SNMPAPI_NOERROR);
            assert_eq!(SnmpUtilOctetsCmp(&oct_dst, &oct_src), 0);
            assert_eq!(SnmpUtilOctetsNCmp(&oct_dst, &oct_src, 3), 0);

            let mut vb_src = SnmpVarBind { name: dst, value: AsnAny::zeroed() };
            vb_src.value.set_octet_string(ASN_OCTETSTRING, oct_dst);
            let src_list = SnmpVarBindList { list: &mut vb_src, len: 1 };
            let mut dst_list = SnmpVarBindList { list: ptr::null_mut(), len: 0 };
            assert_eq!(SnmpUtilVarBindListCpy(&mut dst_list, &src_list), SNMPAPI_NOERROR);
            assert_eq!(dst_list.len, 1);
            let copied = ptr::read_unaligned(dst_list.list);
            assert_eq!(copied.value.asnType, ASN_OCTETSTRING);
            assert_eq!(strings::from_ansi(SnmpUtilOidToA(&copied.name)), "1.3.6.1.2.1");

            SnmpUtilVarBindListFree(&mut dst_list);
            SnmpUtilOctetsFree(&mut oct_dst);
            SnmpUtilOidFree(&mut dst);

            let ent = SnmpSvcGetEnterpriseOID();
            assert_eq!(strings::from_ansi(SnmpUtilOidToA(ent)), "1.3.6.1.4.1.311.1.1.3.1.1");
            let _ = SnmpSvcGetUptime();
        }
    }
}
