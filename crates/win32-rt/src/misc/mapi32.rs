// Ported from Wine 11.23 dlls/mapi32/ (LGPL-2.1-or-later)
//! `mapi32.dll`: Extended & Simple MAPI runtime, linked buffer allocator
//! (`MAPIAllocateBuffer` / `MAPIAllocateMore` / `MAPIFreeBuffer`), default
//! `IMalloc` (`MAPIGetDefaultMalloc`), `IPropData` (`CreateIProp`), property
//! sizing/copy/comparison/validation helpers, FILETIME arithmetic, hex/swap
//! utilities, and Simple MAPI session management.

use crate::com::{
    com_call_add_ref, com_call_release, guid, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IMalloc, IID_IUnknown,
};
use crate::heap::process_heap;
use crate::kernel32::memory::{HeapAlloc, HeapFree, LocalAlloc, LocalFree, LocalReAlloc, LocalSize};
use crate::kernel32::string::{CompareStringW, MultiByteToWideChar, WideCharToMultiByte};
use crate::misc::ole32::CreateStreamOnHGlobal;
use crate::strings;
use crate::types::{
    BOOL, BYTE, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY,
    E_POINTER, FALSE, GUID, HRESULT, INT, LONG, LONGLONG, LPCSTR, LPCWSTR, LPSTR, LPVOID, LPWSTR,
    SIZE_T, S_FALSE, S_OK, TRUE, UINT, ULONG, ULONG_PTR, WCHAR, WORD,
};
const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

// Wine 12.0-rc2 declares only decorated names for these fixed slots.
// Keep the implementations out of the automatic undecorated export scan.
mod advise;
pub(super) mod omi196;
mod mailbox;
mod cmc;
pub(crate) use cmc::{cmc_free, cmc_logon, cmc_logoff, cmc_act_on, cmc_list, cmc_read, cmc_look_up, cmc_send, cmc_send_documents};
mod tnef;
pub(crate) use tnef::{GetTnefStreamCodepage, OpenTnefStream, OpenTnefStreamEx};
mod message;
// ulCallerData and ulFlags occupy distinct Win64 stack slots.
crate::win64_bridge!(fn OpenIMsgOnIStg(
    LPVOID, LPVOID, LPVOID, LPVOID, LPVOID, LPVOID, LPVOID, LPVOID,
    u32, u32, *mut LPVOID
) -> HRESULT);
pub(super) const MESSAGE_ENTRY: crate::Ptr = crate::Ptr(crate::bridge_entry!(OpenIMsgOnIStg));
pub(crate) use message::{OpenIMsgSession, CloseIMsgSession, MapStorageSCode, OpenIMsgOnIStg, GetAttribIMsgOnIStg, SetAttribIMsgOnIStg};
mod display_table;
pub(crate) use display_table::BuildDisplayTable;
mod forms;
pub(crate) use forms::MAPIOpenFormMgr;
mod session;
pub(crate) use session::{ScMAPIXFromCMC, ScMAPIXFromSMAPI};
mod subtree;
pub(crate) use subtree::HrValidateIPMSubtree;
mod utility;
pub(crate) use utility::{
    HrComposeEID, HrComposeMsgID, HrDecomposeEID, HrDecomposeMsgID, HrEntryIDFromSz,
    HrSzFromEntryID, ScLocalPathFromUNC, ScUNCFromLocalPath,
};
mod table;
pub(crate) use table::{CreateTable};
mod rtf;
pub(crate) use rtf::{RTFSync};
mod columns;
mod conversation;
mod idle;
mod notifications;
mod store_entry;
mod threaded;
mod validation;
mod values;
pub(super) use super::ole32::HrIStorageFromStream;
pub(crate) use advise::HrAllocAdviseSink;
pub(crate) use columns::{HrAddColumns, HrAddColumnsEx};
pub(crate) use conversation::ScCreateConversationIndex;
pub(crate) use idle::{
    ChangeIdleRoutine, DeregisterIdleRoutine, EnableIdleRoutine, FtgRegisterIdleRoutine,
    MAPIDeinitIdle, MAPIInitIdle,
};
pub(crate) use notifications::{ScCopyNotifications, ScCountNotifications, ScRelocNotifications};
pub(crate) use store_entry::WrapStoreEntryID;
pub(crate) use validation::{FBadRestriction, FBadRglpNameID, FBadSortOrderSet};

// ---------------------------------------------------------------------------
// MAPI constants & status codes (mapidefs.h, mapicode.h, mapi.h)
// ---------------------------------------------------------------------------

pub type SCODE = HRESULT;
pub type LHANDLE = ULONG_PTR;

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const SUCCESS_SUCCESS: ULONG = 0;
const MAPI_E_FAILURE: ULONG = 2;
const MAPI_E_INSUFFICIENT_MEMORY: ULONG = 5;
const MAPI_E_UNKNOWN_RECIPIENT: ULONG = 14;
const MAPI_E_NO_MESSAGES: ULONG = 16;
const MAPI_E_INVALID_MESSAGE: ULONG = 17;
const MAPI_E_INVALID_SESSION: ULONG = 19;
const MAPI_E_NOT_SUPPORTED: ULONG = 26;

const MAPI_E_NO_SUPPORT: SCODE = 0x8004_0102u32 as i32;
const MAPI_E_NOT_FOUND: SCODE = 0x8004_010Fu32 as i32;
const MAPI_E_LOGON_FAILED: SCODE = 0x8004_0111u32 as i32;
const MAPI_E_TABLE_TOO_BIG: SCODE = 0x8004_0403u32 as i32;
const MAPI_E_INVALID_PARAMETER: SCODE = E_INVALIDARG;
const MAPI_E_INTERFACE_NOT_SUPPORTED: SCODE = E_NOINTERFACE;
const MAPI_E_NOT_ENOUGH_MEMORY: SCODE = E_OUTOFMEMORY;
const MAPI_E_CALL_FAILED: SCODE = E_FAIL;
const MAPI_E_NO_ACCESS: SCODE = E_ACCESSDENIED;
const MAPI_W_ERRORS_RETURNED: SCODE = 0x0004_0380;

const MAPI_UNICODE: ULONG = 0x8000_0000;
const SOF_UNIQUEFILENAME: ULONG = 0x8000_0000;
const LMEM_FIXED: DWORD = 0x0000;
const LMEM_MOVEABLE: DWORD = 0x0002;

const MNID_ID: ULONG = 0;
const MNID_STRING: ULONG = 1;

// Property types
const PT_UNSPECIFIED: ULONG = 0;
const PT_NULL: ULONG = 1;
const PT_I2: ULONG = 2;
const PT_LONG: ULONG = 3;
const PT_R4: ULONG = 4;
const PT_DOUBLE: ULONG = 5;
const PT_CURRENCY: ULONG = 6;
const PT_APPTIME: ULONG = 7;
const PT_ERROR: ULONG = 10;
const PT_BOOLEAN: ULONG = 11;
const PT_OBJECT: ULONG = 13;
const PT_I8: ULONG = 20;
const PT_STRING8: ULONG = 30;
const PT_UNICODE: ULONG = 31;
const PT_SYSTIME: ULONG = 64;
const PT_CLSID: ULONG = 72;
const PT_BINARY: ULONG = 258;

const MV_FLAG: ULONG = 0x1000;
const PROP_TYPE_MASK: ULONG = 0xFFFF;
const PROP_ID_NULL: ULONG = 0;
const PROP_ID_INVALID: ULONG = 0xFFFF;

const PT_MV_I2: ULONG = MV_FLAG | PT_I2;
const PT_MV_LONG: ULONG = MV_FLAG | PT_LONG;
const PT_MV_R4: ULONG = MV_FLAG | PT_R4;
const PT_MV_DOUBLE: ULONG = MV_FLAG | PT_DOUBLE;
const PT_MV_CURRENCY: ULONG = MV_FLAG | PT_CURRENCY;
const PT_MV_APPTIME: ULONG = MV_FLAG | PT_APPTIME;
const PT_MV_SYSTIME: ULONG = MV_FLAG | PT_SYSTIME;
const PT_MV_STRING8: ULONG = MV_FLAG | PT_STRING8;
const PT_MV_BINARY: ULONG = MV_FLAG | PT_BINARY;
const PT_MV_UNICODE: ULONG = MV_FLAG | PT_UNICODE;
const PT_MV_CLSID: ULONG = MV_FLAG | PT_CLSID;
const PT_MV_I8: ULONG = MV_FLAG | PT_I8;

const FL_SUBSTRING: ULONG = 0x00001;
const FL_PREFIX: ULONG = 0x00002;
const FL_IGNORECASE: ULONG = 0x10000;
const FL_IGNORENONSPACE: ULONG = 0x20000;
const FL_LOOSE: ULONG = 0x40000;

const RELOP_LT: ULONG = 0;
const RELOP_LE: ULONG = 1;
const RELOP_GT: ULONG = 2;
const RELOP_GE: ULONG = 3;
const RELOP_EQ: ULONG = 4;
const RELOP_NE: ULONG = 5;
const RELOP_RE: ULONG = 6;

const IPROP_READONLY: ULONG = 0x0000_0001;
const IPROP_READWRITE: ULONG = 0x0000_0002;
const IPROP_CLEAN: ULONG = 0x0001_0000;
const IPROP_DIRTY: ULONG = 0x0002_0000;

const IID_IMAPIProp: Guid = guid("00020303-0000-0000-c000-000000000046");
const IID_IMAPIPropData: Guid = guid("0002031a-0000-0000-c000-000000000046");

#[inline]
const fn prop_type(tag: ULONG) -> ULONG {
    tag & PROP_TYPE_MASK
}

#[inline]
const fn prop_id(tag: ULONG) -> ULONG {
    tag >> 16
}

#[inline]
const fn change_prop_type(tag: ULONG, new_ty: ULONG) -> ULONG {
    (tag & 0xFFFF_0000) | (new_ty & 0xFFFF)
}

// ---------------------------------------------------------------------------
// ABI structures (Win64 LLP64)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SBinary {
    pub cb: ULONG,
    pub _pad: ULONG,
    pub lpb: *mut BYTE,
}
const _: () = assert!(std::mem::size_of::<SBinary>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SBinaryArray {
    pub cValues: ULONG,
    pub _pad: ULONG,
    pub lpbin: *mut SBinary,
}
const _: () = assert!(std::mem::size_of::<SBinaryArray>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SMvArray {
    pub cValues: ULONG,
    pub _pad: ULONG,
    pub ptr: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<SMvArray>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SPropValue {
    pub ulPropTag: ULONG,
    pub dwAlignPad: ULONG,
    pub value: [u8; 16],
}
const _: () = assert!(std::mem::size_of::<SPropValue>() == 24);

impl SPropValue {
    #[inline]
    fn i2(&self) -> i16 {
        i16::from_le_bytes([self.value[0], self.value[1]])
    }
    #[inline]
    fn u16_val(&self) -> u16 {
        u16::from_le_bytes([self.value[0], self.value[1]])
    }
    #[inline]
    fn i4(&self) -> i32 {
        i32::from_le_bytes([self.value[0], self.value[1], self.value[2], self.value[3]])
    }
    #[inline]
    fn u4(&self) -> u32 {
        u32::from_le_bytes([self.value[0], self.value[1], self.value[2], self.value[3]])
    }
    #[inline]
    fn f4(&self) -> f32 {
        f32::from_le_bytes([self.value[0], self.value[1], self.value[2], self.value[3]])
    }
    #[inline]
    fn i8_val(&self) -> i64 {
        i64::from_le_bytes(self.value[0..8].try_into().unwrap())
    }
    #[inline]
    fn u8_val(&self) -> u64 {
        u64::from_le_bytes(self.value[0..8].try_into().unwrap())
    }
    #[inline]
    fn f8(&self) -> f64 {
        f64::from_le_bytes(self.value[0..8].try_into().unwrap())
    }
    #[inline]
    fn ptr0(&self) -> *mut c_void {
        usize::from_le_bytes(self.value[0..8].try_into().unwrap()) as *mut c_void
    }
    #[inline]
    fn set_ptr0(&mut self, p: *mut c_void) {
        self.value[0..8].copy_from_slice(&(p as usize).to_le_bytes());
    }
    #[inline]
    fn bin(&self) -> SBinary {
        SBinary {
            cb: u32::from_le_bytes(self.value[0..4].try_into().unwrap()),
            _pad: 0,
            lpb: usize::from_le_bytes(self.value[8..16].try_into().unwrap()) as *mut BYTE,
        }
    }
    #[inline]
    fn set_bin(&mut self, cb: ULONG, lpb: *mut BYTE) {
        self.value[0..4].copy_from_slice(&cb.to_le_bytes());
        self.value[4..8].fill(0);
        self.value[8..16].copy_from_slice(&(lpb as usize).to_le_bytes());
    }
    #[inline]
    fn mv(&self) -> SMvArray {
        SMvArray {
            cValues: u32::from_le_bytes(self.value[0..4].try_into().unwrap()),
            _pad: 0,
            ptr: usize::from_le_bytes(self.value[8..16].try_into().unwrap()) as *mut c_void,
        }
    }
    #[inline]
    fn set_mv(&mut self, c_values: ULONG, ptr: *mut c_void) {
        self.value[0..4].copy_from_slice(&c_values.to_le_bytes());
        self.value[4..8].fill(0);
        self.value[8..16].copy_from_slice(&(ptr as usize).to_le_bytes());
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SRow {
    pub ulAdrEntryPad: ULONG,
    pub cValues: ULONG,
    pub lpProps: *mut SPropValue,
}
const _: () = assert!(std::mem::size_of::<SRow>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SRowSet {
    pub cRows: ULONG,
    pub _pad: ULONG,
    pub aRow: [SRow; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SPropTagArray {
    pub cValues: ULONG,
    pub aulPropTag: [ULONG; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SPropProblem {
    pub ulIndex: ULONG,
    pub ulPropTag: ULONG,
    pub scode: SCODE,
}
const _: () = assert!(std::mem::size_of::<SPropProblem>() == 12);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SPropProblemArray {
    pub cProblem: ULONG,
    pub aProblem: [SPropProblem; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MAPINAMEID {
    pub lpguid: *mut GUID,
    pub ulKind: ULONG,
    pub _pad: ULONG,
    pub kind_raw: u64,
}
const _: () = assert!(std::mem::size_of::<MAPINAMEID>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MapiRecipDesc {
    pub ulReserved: ULONG,
    pub ulRecipClass: ULONG,
    pub lpszName: LPSTR,
    pub lpszAddress: LPSTR,
    pub ulEIDSize: ULONG,
    pub _pad: ULONG,
    pub lpEntryID: LPVOID,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MapiMessage {
    pub ulReserved: ULONG,
    pub _pad0: ULONG,
    pub lpszSubject: LPSTR,
    pub lpszNoteText: LPSTR,
    pub lpszMessageType: LPSTR,
    pub lpszDateReceived: LPSTR,
    pub lpszConversationID: LPSTR,
    pub flFlags: ULONG,
    pub _pad1: ULONG,
    pub lpOriginator: *mut MapiRecipDesc,
    pub nRecipCount: ULONG,
    pub _pad2: ULONG,
    pub lpRecips: *mut MapiRecipDesc,
    pub nFileCount: ULONG,
    pub _pad3: ULONG,
    pub lpFiles: LPVOID,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MapiMessageW {
    pub ulReserved: ULONG,
    pub _pad0: ULONG,
    pub lpszSubject: LPWSTR,
    pub lpszNoteText: LPWSTR,
    pub lpszMessageType: LPWSTR,
    pub lpszDateReceived: LPWSTR,
    pub lpszConversationID: LPWSTR,
    pub flFlags: ULONG,
    pub _pad1: ULONG,
    pub lpOriginator: LPVOID,
    pub nRecipCount: ULONG,
    pub _pad2: ULONG,
    pub lpRecips: LPVOID,
    pub nFileCount: ULONG,
    pub _pad3: ULONG,
    pub lpFiles: LPVOID,
}

// ---------------------------------------------------------------------------
// Global state: linked MAPI allocations, init refcount, object count, sessions
// ---------------------------------------------------------------------------

static MAPI_OBJECT_COUNT: AtomicI32 = AtomicI32::new(0);
static MAPI_INIT_COUNT: AtomicU32 = AtomicU32::new(0);
static MAPI_UTIL_INIT_COUNT: AtomicU32 = AtomicU32::new(0);
static NEXT_SESSION_ID: AtomicUsize = AtomicUsize::new(1);

#[derive(Default)]
struct MapiAllocTable {
    /// Maps head pointer -> linked child pointers allocated via `MAPIAllocateMore`.
    cmc_roots: std::collections::HashSet<usize>,
    chains: HashMap<usize, Vec<usize>>,
    /// Maps any linked child pointer back to its chain head pointer.
    child_to_head: HashMap<usize, usize>,
}

fn alloc_table() -> &'static Mutex<MapiAllocTable> {
    static TABLE: OnceLock<Mutex<MapiAllocTable>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(MapiAllocTable::default()))
}

use mailbox::StoredSimpleMail;

#[derive(Default)]
struct SimpleMapiState {
    sessions: HashMap<LHANDLE, Vec<StoredSimpleMail>>,
    next_msg_seq: u64,
}

fn simple_mapi_state() -> &'static Mutex<SimpleMapiState> {
    static STATE: OnceLock<Mutex<SimpleMapiState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(SimpleMapiState::default()))
}

// ---------------------------------------------------------------------------
// Safe unaligned helpers & callback dispatchers
// ---------------------------------------------------------------------------

unsafe fn copy_bytes(src: *const u8, dst: *mut u8, len: usize) {
    if len > 0 && !src.is_null() && !dst.is_null() {
        ptr::copy_nonoverlapping(src, dst, len);
    }
}

unsafe fn cstr_len(p: *const u8) -> usize {
    if p.is_null() {
        return 0;
    }
    let mut n = 0usize;
    while ptr::read_unaligned(p.add(n)) != 0 {
        n += 1;
    }
    n
}

unsafe fn wstr_len(p: *const u16) -> usize {
    if p.is_null() {
        return 0;
    }
    let mut n = 0usize;
    while ptr::read_unaligned(p.add(n)) != 0 {
        n += 1;
    }
    n
}

unsafe fn cmp_ansi(a: *const u8, b: *const u8) -> i32 {
    if a == b {
        return 0;
    }
    if a.is_null() {
        return -1;
    }
    if b.is_null() {
        return 1;
    }
    let mut i = 0usize;
    loop {
        let ca = ptr::read_unaligned(a.add(i));
        let cb = ptr::read_unaligned(b.add(i));
        if ca != cb {
            return (ca as i32) - (cb as i32);
        }
        if ca == 0 {
            return 0;
        }
        i += 1;
    }
}

unsafe fn cmp_wide(a: *const u16, b: *const u16) -> i32 {
    if a == b {
        return 0;
    }
    if a.is_null() {
        return -1;
    }
    if b.is_null() {
        return 1;
    }
    let mut i = 0usize;
    loop {
        let ca = ptr::read_unaligned(a.add(i));
        let cb = ptr::read_unaligned(b.add(i));
        if ca != cb {
            return (ca as i32) - (cb as i32);
        }
        if ca == 0 {
            return 0;
        }
        i += 1;
    }
}

unsafe fn call_allocate_buffer(fn_ptr: LPVOID, cb: ULONG, out: *mut LPVOID) -> SCODE {
    if fn_ptr.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    if fn_ptr as usize == MAPIAllocateBuffer as *const () as usize {
        return MAPIAllocateBuffer(cb, out);
    }
    crate::call_guest8(fn_ptr as usize, cb as u64, out as u64, 0, 0, 0, 0, 0, 0) as i32
}

unsafe fn call_allocate_more(fn_ptr: LPVOID, cb: ULONG, orig: LPVOID, out: *mut LPVOID) -> SCODE {
    if fn_ptr.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    if fn_ptr as usize == MAPIAllocateMore as *const () as usize {
        return MAPIAllocateMore(cb, orig, out);
    }
    crate::call_guest8(fn_ptr as usize, cb as u64, orig as u64, out as u64, 0, 0, 0, 0, 0) as i32
}

unsafe fn call_free_buffer(fn_ptr: LPVOID, buf: LPVOID) -> ULONG {
    if fn_ptr.is_null() {
        return S_OK as ULONG;
    }
    if fn_ptr as usize == MAPIFreeBuffer as *const () as usize {
        return MAPIFreeBuffer(buf);
    }
    crate::call_guest8(fn_ptr as usize, buf as u64, 0, 0, 0, 0, 0, 0, 0) as ULONG
}

unsafe fn com_call_slot(obj: LPVOID, slot: usize, args: &[u64]) -> Option<u64> {
    if obj.is_null() {
        return None;
    }
    let vtbl = ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return None;
    }
    let method = ptr::read_unaligned(vtbl.add(slot));
    if method == 0 {
        return None;
    }
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    Some(crate::call_guest8(
        method,
        obj as u64,
        a(0),
        a(1),
        a(2),
        a(3),
        a(4),
        a(5),
        a(6),
    ))
}

// ---------------------------------------------------------------------------
// Exported extra aliases (@N stdcall decorations) & ordinals
// ---------------------------------------------------------------------------

pub(super) mod mail54;
pub(super) mod legacy65;
pub(super) mod unk98;
pub(super) mod mapi132;
pub(super) mod details270;
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#8", ptr: crate::Ptr(omi196::ordinal8 as *const ()) },
    crate::Export { name: "LAUNCHWIZARD", ptr: crate::Ptr(omi196::launch_wizard as *const ()) },
    crate::Export { name: "LaunchWizard@20", ptr: crate::Ptr(omi196::launch_wizard as *const ()) },
    crate::Export { name: "InstallFilterHook@4", ptr: crate::Ptr(omi196::install_filter_hook as *const ()) },
    crate::Export { name: "PRProviderInit", ptr: crate::Ptr(omi196::PRProviderInit as *const ()) },
    crate::Export { name: "HrGetOmiProvidersFlags", ptr: crate::Ptr(omi196::HrGetOmiProvidersFlags as *const ()) },
    crate::Export { name: "HrGetOmiProvidersFlags@8", ptr: crate::Ptr(omi196::HrGetOmiProvidersFlags as *const ()) },
    crate::Export { name: "HrSetOmiProvidersFlagsInvalid", ptr: crate::Ptr(omi196::HrSetOmiProvidersFlagsInvalid as *const ()) },
    crate::Export { name: "HrSetOmiProvidersFlagsInvalid@4", ptr: crate::Ptr(omi196::HrSetOmiProvidersFlagsInvalid as *const ()) },
    crate::Export { name: "BMAPISendMail", ptr: crate::Ptr(mapi132::send339::BMAPISendMail as *const ()) },
    crate::Export { name: "BMAPIAddress", ptr: mapi132::address351::ADDRESS_ENTRY },
    crate::Export { name: "BMAPIGetAddress", ptr: crate::Ptr(mapi132::address351::BMAPIGetAddress as *const ()) },
    crate::Export { name: "BMAPISaveMail", ptr: crate::Ptr(mapi132::BMAPISaveMail as *const ()) },
    crate::Export { name: "BMAPIReadMail", ptr: crate::Ptr(mapi132::BMAPIReadMail as *const ()) },
    crate::Export { name: "BMAPIGetReadMail", ptr: crate::Ptr(mapi132::BMAPIGetReadMail as *const ()) },
    crate::Export { name: "BMAPIDetails", ptr: crate::Ptr(details270::BMAPIDetails as *const ()) },
    crate::Export { name: "BMAPIFindNext", ptr: crate::Ptr(mapi132::BMAPIFindNext as *const ()) },
    crate::Export { name: "BMAPIResolveName", ptr: crate::Ptr(mapi132::BMAPIResolveName as *const ()) },
    crate::Export { name: "FtDivFtBogus@20", ptr: crate::Ptr(unk98::FtDivFtBogus as *const ()) },
    crate::Export { name: "UNKOBJ_ScAllocate@12", ptr: crate::Ptr(unk98::UNKOBJ_ScAllocate as *const ()) },
    crate::Export { name: "UNKOBJ_ScAllocateMore@16", ptr: crate::Ptr(unk98::UNKOBJ_ScAllocateMore as *const ()) },
    crate::Export { name: "UNKOBJ_Free@8", ptr: crate::Ptr(unk98::UNKOBJ_Free as *const ()) },
    crate::Export { name: "UNKOBJ_FreeRows@8", ptr: crate::Ptr(unk98::UNKOBJ_FreeRows as *const ()) },
    crate::Export { name: "UNKOBJ_ScCOAllocate@12", ptr: crate::Ptr(unk98::UNKOBJ_ScCOAllocate as *const ()) },
    crate::Export { name: "UNKOBJ_ScCOReallocate@12", ptr: crate::Ptr(unk98::UNKOBJ_ScCOReallocate as *const ()) },
    crate::Export { name: "UNKOBJ_COFree@8", ptr: crate::Ptr(unk98::UNKOBJ_COFree as *const ()) },
    crate::Export { name: "UNKOBJ_ScSzFromIdsAlloc@20", ptr: crate::Ptr(unk98::UNKOBJ_ScSzFromIdsAlloc as *const ()) },
    crate::Export { name: "EncodeID@12", ptr: crate::Ptr(unk98::EncodeID as *const ()) },
    crate::Export { name: "FDecodeID@12", ptr: crate::Ptr(unk98::FDecodeID as *const ()) },
    crate::Export { name: "CchOfEncoding@4", ptr: crate::Ptr(unk98::CchOfEncoding as *const ()) },
    crate::Export { name: "FixMAPI", ptr: crate::Ptr(legacy65::FixMAPI as *const ()) },
    crate::Export { name: "FixMAPI@0", ptr: crate::Ptr(legacy65::FixMAPI as *const ()) },
    crate::Export { name: "__ValidateParameters@8", ptr: crate::Ptr(mail54::__ValidateParameters as *const ()) },
    crate::Export { name: "__CPPValidateParameters@8", ptr: crate::Ptr(mail54::__CPPValidateParameters as *const ()) },
    crate::Export { name: "HrValidateParameters@8", ptr: crate::Ptr(mail54::HrValidateParameters as *const ()) },
    crate::Export { name: "RTFSync@12", ptr: crate::Ptr(RTFSync as *const ()) },
    crate::Export { name: "RTFSync", ptr: crate::Ptr(RTFSync as *const ()) },
    crate::Export { name: "CreateTable@36", ptr: crate::Ptr(CreateTable as *const ()) },
    crate::Export { name: "BuildDisplayTable@40", ptr: crate::Ptr(BuildDisplayTable as *const ()) },
    crate::Export { name: "HrSzFromEntryID@12", ptr: crate::Ptr(HrSzFromEntryID as *const ()) },
    crate::Export { name: "HrEntryIDFromSz@12", ptr: crate::Ptr(HrEntryIDFromSz as *const ()) },
    crate::Export { name: "HrComposeEID@28", ptr: crate::Ptr(HrComposeEID as *const ()) },
    crate::Export { name: "HrDecomposeEID@28", ptr: crate::Ptr(HrDecomposeEID as *const ()) },
    crate::Export { name: "HrComposeMsgID@24", ptr: crate::Ptr(HrComposeMsgID as *const ()) },
    crate::Export { name: "HrDecomposeMsgID@24", ptr: crate::Ptr(HrDecomposeMsgID as *const ()) },
    crate::Export { name: "HrValidateIPMSubtree@20", ptr: crate::Ptr(HrValidateIPMSubtree as *const ()) },
    crate::Export { name: "ScUNCFromLocalPath@12", ptr: crate::Ptr(ScUNCFromLocalPath as *const ()) },
    crate::Export { name: "ScLocalPathFromUNC@12", ptr: crate::Ptr(ScLocalPathFromUNC as *const ()) },
    crate::Export { name: "OpenIMsgSession@12", ptr: crate::Ptr(OpenIMsgSession as *const ()) },
    crate::Export { name: "CloseIMsgSession@4", ptr: crate::Ptr(CloseIMsgSession as *const ()) },
    crate::Export { name: "OpenIMsgOnIStg@44", ptr: MESSAGE_ENTRY },
    crate::Export { name: "SetAttribIMsgOnIStg@16", ptr: crate::Ptr(SetAttribIMsgOnIStg as *const ()) },
    crate::Export { name: "GetAttribIMsgOnIStg@12", ptr: crate::Ptr(GetAttribIMsgOnIStg as *const ()) },
    crate::Export { name: "MapStorageSCode@4", ptr: crate::Ptr(MapStorageSCode as *const ()) },
    crate::Export { name: "OpenTnefStream@28", ptr: crate::Ptr(OpenTnefStream as *const ()) },
    crate::Export { name: "OpenTnefStream", ptr: crate::Ptr(OpenTnefStream as *const ()) },
    crate::Export { name: "OpenTnefStreamEx@32", ptr: crate::Ptr(OpenTnefStreamEx as *const ()) },
    crate::Export { name: "OpenTnefStreamEx", ptr: crate::Ptr(OpenTnefStreamEx as *const ()) },
    crate::Export { name: "GetTnefStreamCodepage@12", ptr: crate::Ptr(GetTnefStreamCodepage as *const ()) },
    crate::Export { name: "GetTnefStreamCodepage", ptr: crate::Ptr(GetTnefStreamCodepage as *const ()) },
    crate::Export { name: "cmc_act_on", ptr: crate::Ptr(cmc_act_on as *const ()) },
    crate::Export { name: "cmc_free", ptr: crate::Ptr(cmc_free as *const ()) },
    crate::Export { name: "cmc_list", ptr: crate::Ptr(cmc_list as *const ()) },
    crate::Export { name: "cmc_logoff", ptr: crate::Ptr(cmc_logoff as *const ()) },
    crate::Export { name: "cmc_logon", ptr: crate::Ptr(cmc_logon as *const ()) },
    crate::Export { name: "cmc_look_up", ptr: crate::Ptr(cmc_look_up as *const ()) },
    crate::Export { name: "cmc_read", ptr: crate::Ptr(cmc_read as *const ()) },
    crate::Export { name: "cmc_send", ptr: crate::Ptr(cmc_send as *const ()) },
    crate::Export { name: "cmc_send_documents", ptr: crate::Ptr(cmc_send_documents as *const ()) },
    crate::Export { name: "MAPILogonEx@20", ptr: crate::Ptr(MAPILogonEx as *const ()) },
    crate::Export { name: "MAPIAllocateBuffer@8", ptr: crate::Ptr(MAPIAllocateBuffer as *const ()) },
    crate::Export { name: "MAPIAllocateMore@12", ptr: crate::Ptr(MAPIAllocateMore as *const ()) },
    crate::Export { name: "MAPIFreeBuffer@4", ptr: crate::Ptr(MAPIFreeBuffer as *const ()) },
    crate::Export { name: "MAPIAdminProfiles@8", ptr: crate::Ptr(MAPIAdminProfiles as *const ()) },
    crate::Export { name: "MAPIInitialize@4", ptr: crate::Ptr(MAPIInitialize as *const ()) },
    crate::Export { name: "MAPIUninitialize@0", ptr: crate::Ptr(MAPIUninitialize as *const ()) },
    crate::Export { name: "MAPIOpenFormMgr", ptr: crate::Ptr(MAPIOpenFormMgr as *const ()) },
    crate::Export { name: "MAPIOpenFormMgr@8", ptr: crate::Ptr(MAPIOpenFormMgr as *const ()) },
    crate::Export {
        name: "MAPIOpenLocalFormContainer@4",
        ptr: crate::Ptr(MAPIOpenLocalFormContainer as *const ()),
    },
    crate::Export { name: "ScInitMapiUtil@4", ptr: crate::Ptr(ScInitMapiUtil as *const ()) },
    crate::Export { name: "DeinitMapiUtil@0", ptr: crate::Ptr(DeinitMapiUtil as *const ()) },
    crate::Export { name: "ScGenerateMuid@4", ptr: crate::Ptr(ScGenerateMuid as *const ()) },
    crate::Export { name: "HrAllocAdviseSink@12", ptr: crate::Ptr(HrAllocAdviseSink as *const ()) },
    crate::Export { name: "WrapProgress@20", ptr: crate::Ptr(WrapProgress as *const ()) },
    crate::Export {
        name: "HrThisThreadAdviseSink@8",
        ptr: crate::Ptr(HrThisThreadAdviseSink as *const ()),
    },
    crate::Export {
        name: "ScBinFromHexBounded@12",
        ptr: crate::Ptr(ScBinFromHexBounded as *const ()),
    },
    crate::Export { name: "FBinFromHex@8", ptr: crate::Ptr(FBinFromHex as *const ()) },
    crate::Export { name: "HexFromBin@12", ptr: crate::Ptr(HexFromBin as *const ()) },
    crate::Export { name: "SwapPlong@8", ptr: crate::Ptr(SwapPlong as *const ()) },
    crate::Export { name: "SwapPword@8", ptr: crate::Ptr(SwapPword as *const ()) },
    crate::Export { name: "MAPIInitIdle@4", ptr: crate::Ptr(MAPIInitIdle as *const ()) },
    crate::Export { name: "MAPIDeinitIdle@0", ptr: crate::Ptr(MAPIDeinitIdle as *const ()) },
    crate::Export { name: "FtgRegisterIdleRoutine@20", ptr: crate::Ptr(FtgRegisterIdleRoutine as *const ()) },
    crate::Export { name: "EnableIdleRoutine@8", ptr: crate::Ptr(EnableIdleRoutine as *const ()) },
    crate::Export { name: "DeregisterIdleRoutine@4", ptr: crate::Ptr(DeregisterIdleRoutine as *const ()) },
    crate::Export { name: "ChangeIdleRoutine@28", ptr: crate::Ptr(ChangeIdleRoutine as *const ()) },
    crate::Export {
        name: "MAPIGetDefaultMalloc@0",
        ptr: crate::Ptr(MAPIGetDefaultMalloc as *const ()),
    },
    crate::Export { name: "CreateIProp@24", ptr: crate::Ptr(CreateIProp as *const ()) },
    crate::Export { name: "MNLS_lstrlenW@4", ptr: crate::Ptr(MNLS_lstrlenW as *const ()) },
    crate::Export { name: "MNLS_lstrcmpW@8", ptr: crate::Ptr(MNLS_lstrcmpW as *const ()) },
    crate::Export { name: "MNLS_lstrcpyW@8", ptr: crate::Ptr(MNLS_lstrcpyW as *const ()) },
    crate::Export {
        name: "MNLS_CompareStringW@24",
        ptr: crate::Ptr(MNLS_CompareStringW as *const ()),
    },
    crate::Export {
        name: "MNLS_MultiByteToWideChar@24",
        ptr: crate::Ptr(MNLS_MultiByteToWideChar as *const ()),
    },
    crate::Export {
        name: "MNLS_WideCharToMultiByte@32",
        ptr: crate::Ptr(MNLS_WideCharToMultiByte as *const ()),
    },
    crate::Export {
        name: "MNLS_IsBadStringPtrW@8",
        ptr: crate::Ptr(MNLS_IsBadStringPtrW as *const ()),
    },
    crate::Export { name: "FEqualNames@8", ptr: crate::Ptr(FEqualNames as *const ()) },
    crate::Export { name: "WrapStoreEntryID@24", ptr: crate::Ptr(WrapStoreEntryID as *const ()) },
    crate::Export {
        name: "IsBadBoundedStringPtr@8",
        ptr: crate::Ptr(IsBadBoundedStringPtr as *const ()),
    },
    crate::Export { name: "HrQueryAllRows@24", ptr: crate::Ptr(HrQueryAllRows as *const ()) },
    crate::Export { name: "PropCopyMore@16", ptr: crate::Ptr(PropCopyMore as *const ()) },
    crate::Export { name: "UlPropSize@4", ptr: crate::Ptr(UlPropSize as *const ()) },
    crate::Export {
        name: "FPropContainsProp@12",
        ptr: crate::Ptr(FPropContainsProp as *const ()),
    },
    crate::Export { name: "FPropCompareProp@12", ptr: crate::Ptr(FPropCompareProp as *const ()) },
    crate::Export { name: "LPropCompareProp@8", ptr: crate::Ptr(LPropCompareProp as *const ()) },
    crate::Export { name: "HrAddColumns@16", ptr: crate::Ptr(HrAddColumns as *const ()) },
    crate::Export { name: "HrAddColumnsEx@20", ptr: crate::Ptr(HrAddColumnsEx as *const ()) },
    crate::Export { name: "FtAddFt@16", ptr: crate::Ptr(FtAddFt as *const ()) },
    crate::Export { name: "FtAdcFt@20", ptr: crate::Ptr(FtAdcFt as *const ()) },
    crate::Export { name: "FtSubFt@16", ptr: crate::Ptr(FtSubFt as *const ()) },
    crate::Export { name: "FtMulDw@12", ptr: crate::Ptr(FtMulDw as *const ()) },
    crate::Export { name: "FtMulDwDw@8", ptr: crate::Ptr(FtMulDwDw as *const ()) },
    crate::Export { name: "FtNegFt@8", ptr: crate::Ptr(FtNegFt as *const ()) },
    crate::Export { name: "UlAddRef@4", ptr: crate::Ptr(UlAddRef as *const ()) },
    crate::Export { name: "UlRelease@4", ptr: crate::Ptr(UlRelease as *const ()) },
    crate::Export { name: "SzFindCh@8", ptr: crate::Ptr(SzFindCh as *const ()) },
    crate::Export { name: "SzFindLastCh@8", ptr: crate::Ptr(SzFindLastCh as *const ()) },
    crate::Export { name: "SzFindSz@8", ptr: crate::Ptr(SzFindSz as *const ()) },
    crate::Export { name: "UFromSz@4", ptr: crate::Ptr(UFromSz as *const ()) },
    crate::Export { name: "HrGetOneProp@12", ptr: crate::Ptr(HrGetOneProp as *const ()) },
    crate::Export { name: "HrSetOneProp@8", ptr: crate::Ptr(HrSetOneProp as *const ()) },
    crate::Export { name: "FPropExists@8", ptr: crate::Ptr(FPropExists as *const ()) },
    crate::Export { name: "PpropFindProp@12", ptr: crate::Ptr(PpropFindProp as *const ()) },
    crate::Export { name: "FreePadrlist@4", ptr: crate::Ptr(FreePadrlist as *const ()) },
    crate::Export { name: "FreeProws@4", ptr: crate::Ptr(FreeProws as *const ()) },
    crate::Export { name: "OpenStreamOnFile@24", ptr: crate::Ptr(OpenStreamOnFile as *const ()) },
    crate::Export { name: "UlFromSzHex@4", ptr: crate::Ptr(UlFromSzHex as *const ()) },
    crate::Export { name: "ScCountNotifications@12", ptr: crate::Ptr(ScCountNotifications as *const ()) },
    crate::Export { name: "ScCopyNotifications@16", ptr: crate::Ptr(ScCopyNotifications as *const ()) },
    crate::Export { name: "ScRelocNotifications@20", ptr: crate::Ptr(ScRelocNotifications as *const ()) },
    crate::Export { name: "ScCountProps@12", ptr: crate::Ptr(ScCountProps as *const ()) },
    crate::Export { name: "ScCopyProps@16", ptr: crate::Ptr(ScCopyProps as *const ()) },
    crate::Export { name: "ScRelocProps@20", ptr: crate::Ptr(ScRelocProps as *const ()) },
    crate::Export { name: "LpValFindProp@12", ptr: crate::Ptr(LpValFindProp as *const ()) },
    crate::Export { name: "ScDupPropset@16", ptr: crate::Ptr(ScDupPropset as *const ()) },
    crate::Export { name: "FBadRglpszA@8", ptr: crate::Ptr(FBadRglpszA as *const ()) },
    crate::Export { name: "FBadRglpszW@8", ptr: crate::Ptr(FBadRglpszW as *const ()) },
    crate::Export { name: "FBadRowSet@4", ptr: crate::Ptr(FBadRowSet as *const ()) },
    crate::Export { name: "FBadRglpNameID@8", ptr: crate::Ptr(FBadRglpNameID as *const ()) },
    crate::Export { name: "FBadPropTag@4", ptr: crate::Ptr(FBadPropTag as *const ()) },
    crate::Export { name: "FBadRow@4", ptr: crate::Ptr(FBadRow as *const ()) },
    crate::Export { name: "FBadProp@4", ptr: crate::Ptr(FBadProp as *const ()) },
    crate::Export { name: "FBadColumnSet@4", ptr: crate::Ptr(FBadColumnSet as *const ()) },
    crate::Export {
        name: "WrapCompressedRTFStream@12",
        ptr: crate::Ptr(WrapCompressedRTFStream as *const ()),
    },
    crate::Export { name: "FBadSortOrderSet@4", ptr: crate::Ptr(FBadSortOrderSet as *const ()) },
    crate::Export { name: "FBadEntryList@4", ptr: crate::Ptr(FBadEntryList as *const ()) },
    crate::Export { name: "FBadRestriction@4", ptr: crate::Ptr(FBadRestriction as *const ()) },
    crate::Export { name: "HrIStorageFromStream@16", ptr: crate::Ptr(HrIStorageFromStream as *const ()) },
    crate::Export { name: "ScMAPIXFromCMC", ptr: crate::Ptr(ScMAPIXFromCMC as *const ()) },
    crate::Export { name: "ScMAPIXFromSMAPI", ptr: crate::Ptr(ScMAPIXFromSMAPI as *const ()) },
    crate::Export { name: "CbOfEncoded@4", ptr: crate::Ptr(CbOfEncoded as *const ()) },
    crate::Export {
        name: "HrDispatchNotifications@4",
        ptr: crate::Ptr(HrDispatchNotifications as *const ()),
    },
    crate::Export { name: "ScCreateConversationIndex@16", ptr: crate::Ptr(ScCreateConversationIndex as *const ()) },
    crate::Export { name: "FGetComponentPath@20", ptr: crate::Ptr(FGetComponentPath as *const ()) },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (8, "#8"),
    (10, "MAPILogonEx"),
    (11, "MAPILogonEx@20"),
    (12, "MAPIAllocateBuffer"),
    (13, "MAPIAllocateBuffer@8"),
    (14, "MAPIAllocateMore"),
    (15, "MAPIAllocateMore@12"),
    (16, "MAPIFreeBuffer"),
    (17, "MAPIFreeBuffer@4"),
    (18, "MAPIAdminProfiles"),
    (19, "MAPIAdminProfiles@8"),
    (20, "MAPIInitialize"),
    (21, "MAPIInitialize@4"),
    (22, "MAPIUninitialize"),
    (23, "MAPIUninitialize@0"),
    (24, "PRProviderInit"),
    (25, "LAUNCHWIZARD"),
    (26, "LaunchWizard@20"),
    (27, "DllGetClassObject"),
    (28, "DllCanUnloadNow"),
    (29, "MAPIOpenFormMgr"),
    (30, "MAPIOpenFormMgr@8"),
    (31, "MAPIOpenLocalFormContainer"),
    (32, "MAPIOpenLocalFormContainer@4"),
    (33, "ScInitMapiUtil@4"),
    (34, "DeinitMapiUtil@0"),
    (35, "ScGenerateMuid@4"),
    (36, "HrAllocAdviseSink@12"),
    (41, "WrapProgress@20"),
    (42, "HrThisThreadAdviseSink@8"),
    (43, "ScBinFromHexBounded@12"),
    (44, "FBinFromHex@8"),
    (45, "HexFromBin@12"),
    (46, "BuildDisplayTable@40"),
    (47, "SwapPlong@8"),
    (48, "SwapPword@8"),
    (49, "MAPIInitIdle@4"),
    (50, "MAPIDeinitIdle@0"),
    (51, "InstallFilterHook@4"),
    (52, "FtgRegisterIdleRoutine@20"),
    (53, "EnableIdleRoutine@8"),
    (54, "DeregisterIdleRoutine@4"),
    (55, "ChangeIdleRoutine@28"),
    (59, "MAPIGetDefaultMalloc@0"),
    (60, "CreateIProp@24"),
    (61, "CreateTable@36"),
    (62, "MNLS_lstrlenW@4"),
    (63, "MNLS_lstrcmpW@8"),
    (64, "MNLS_lstrcpyW@8"),
    (65, "MNLS_CompareStringW@24"),
    (66, "MNLS_MultiByteToWideChar@24"),
    (67, "MNLS_WideCharToMultiByte@32"),
    (68, "MNLS_IsBadStringPtrW@8"),
    (72, "FEqualNames@8"),
    (73, "WrapStoreEntryID@24"),
    (74, "IsBadBoundedStringPtr@8"),
    (75, "HrQueryAllRows@24"),
    (76, "PropCopyMore@16"),
    (77, "UlPropSize@4"),
    (78, "FPropContainsProp@12"),
    (79, "FPropCompareProp@12"),
    (80, "LPropCompareProp@8"),
    (81, "HrAddColumns@16"),
    (82, "HrAddColumnsEx@20"),
    (121, "FtAddFt@16"),
    (122, "FtAdcFt@20"),
    (123, "FtSubFt@16"),
    (124, "FtMulDw@12"),
    (125, "FtMulDwDw@8"),
    (126, "FtNegFt@8"),
    (127, "FtDivFtBogus@20"),
    (156, "UNKOBJ_ScAllocate@12"),
    (157, "UNKOBJ_ScAllocateMore@16"),
    (158, "UNKOBJ_Free@8"),
    (159, "UNKOBJ_FreeRows@8"),
    (160, "UNKOBJ_ScCOAllocate@12"),
    (161, "UNKOBJ_ScCOReallocate@12"),
    (162, "UNKOBJ_COFree@8"),
    (163, "UNKOBJ_ScSzFromIdsAlloc@20"),
    (204, "EncodeID@12"),
    (205, "FDecodeID@12"),
    (206, "CchOfEncoding@4"),
    (128, "UlAddRef@4"),
    (129, "UlRelease@4"),
    (130, "SzFindCh@8"),
    (131, "SzFindLastCh@8"),
    (132, "SzFindSz@8"),
    (133, "UFromSz@4"),
    (135, "HrGetOneProp@12"),
    (136, "HrSetOneProp@8"),
    (137, "FPropExists@8"),
    (138, "PpropFindProp@12"),
    (139, "FreePadrlist@4"),
    (140, "FreeProws@4"),
    (141, "HrSzFromEntryID@12"),
    (142, "HrEntryIDFromSz@12"),
    (143, "HrComposeEID@28"),
    (144, "HrDecomposeEID@28"),
    (145, "HrComposeMsgID@24"),
    (146, "HrDecomposeMsgID@24"),
    (147, "OpenStreamOnFile@24"),
    (148, "OpenStreamOnFile"),
    (149, "OpenTnefStream@28"),
    (150, "OpenTnefStream"),
    (151, "OpenTnefStreamEx@32"),
    (152, "OpenTnefStreamEx"),
    (153, "GetTnefStreamCodepage@12"),
    (154, "GetTnefStreamCodepage"),
    (155, "UlFromSzHex@4"),
    (164, "ScCountNotifications@12"),
    (165, "ScCopyNotifications@16"),
    (166, "ScRelocNotifications@20"),
    (170, "ScCountProps@12"),
    (171, "ScCopyProps@16"),
    (172, "ScRelocProps@20"),
    (173, "LpValFindProp@12"),
    (174, "ScDupPropset@16"),
    (175, "FBadRglpszA@8"),
    (176, "FBadRglpszW@8"),
    (177, "FBadRowSet@4"),
    (178, "FBadRglpNameID@8"),
    (179, "FBadPropTag@4"),
    (180, "FBadRow@4"),
    (181, "FBadProp@4"),
    (182, "FBadColumnSet@4"),
    (183, "RTFSync@12"),
    (184, "RTFSync"),
    (185, "WrapCompressedRTFStream@12"),
    (186, "WrapCompressedRTFStream"),
    (187, "__ValidateParameters@8"),
    (188, "__CPPValidateParameters@8"),
    (189, "FBadSortOrderSet@4"),
    (190, "FBadEntryList@4"),
    (191, "FBadRestriction@4"),
    (192, "ScUNCFromLocalPath@12"),
    (193, "ScLocalPathFromUNC@12"),
    (194, "HrIStorageFromStream@16"),
    (195, "HrValidateIPMSubtree@20"),
    (196, "OpenIMsgSession@12"),
    (197, "CloseIMsgSession@4"),
    (198, "OpenIMsgOnIStg@44"),
    (199, "SetAttribIMsgOnIStg@16"),
    (200, "GetAttribIMsgOnIStg@12"),
    (201, "MapStorageSCode@4"),
    (202, "ScMAPIXFromCMC"),
    (203, "ScMAPIXFromSMAPI"),
    (207, "CbOfEncoded@4"),
    (208, "MAPISendDocuments"),
    (209, "MAPILogon"),
    (210, "MAPILogoff"),
    (211, "MAPISendMail"),
    (212, "MAPISaveMail"),
    (213, "MAPIReadMail"),
    (214, "MAPIFindNext"),
    (215, "MAPIDeleteMail"),
    (217, "MAPIAddress"),
    (218, "MAPIDetails"),
    (219, "MAPIResolveName"),
    (220, "BMAPISendMail"),
    (221, "BMAPISaveMail"),
    (222, "BMAPIReadMail"),
    (223, "BMAPIGetReadMail"),
    (224, "BMAPIFindNext"),
    (225, "BMAPIAddress"),
    (226, "BMAPIGetAddress"),
    (227, "BMAPIDetails"),
    (228, "BMAPIResolveName"),
    (229, "cmc_act_on"),
    (230, "cmc_free"),
    (231, "cmc_list"),
    (232, "cmc_logoff"),
    (233, "cmc_logon"),
    (234, "cmc_look_up"),
    (235, "cmc_query_configuration"),
    (236, "cmc_read"),
    (237, "cmc_send"),
    (238, "cmc_send_documents"),
    (239, "HrDispatchNotifications@4"),
    (241, "HrValidateParameters@8"),
    (244, "ScCreateConversationIndex@16"),
    (246, "HrGetOmiProvidersFlags"),
    (247, "HrGetOmiProvidersFlags@8"),
    (248, "HrSetOmiProvidersFlagsInvalid"),
    (249, "HrSetOmiProvidersFlagsInvalid@4"),
    (252, "FixMAPI"),
    (253, "FixMAPI@0"),
    (254, "FGetComponentPath"),
    (255, "FGetComponentPath@20"),
    (256, "MAPISendMailW"),
];

// ---------------------------------------------------------------------------
// 1. Memory allocation & default IMalloc
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MAPIAllocateBuffer(cb_size: ULONG, lpp_buffer: *mut LPVOID) -> SCODE {
    if lpp_buffer.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let alloc_len = (cb_size as usize).max(1);
    let p = HeapAlloc(process_heap(), 0, alloc_len);
    if p.is_null() {
        write_null_out(lpp_buffer);
        return MAPI_E_NOT_ENOUGH_MEMORY;
    }
    {
        let mut tbl = alloc_table().lock().unwrap_or_else(|e| e.into_inner());
        tbl.chains.insert(p as usize, Vec::new());
    }
    ptr::write_unaligned(lpp_buffer, p);
    S_OK
}

pub unsafe extern "win64" fn MAPIAllocateMore(
    cb_size: ULONG,
    lp_orig: LPVOID,
    lpp_buffer: *mut LPVOID,
) -> SCODE {
    if lpp_buffer.is_null() || lp_orig.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let head = {
        let tbl = alloc_table().lock().unwrap_or_else(|e| e.into_inner());
        let key = lp_orig as usize;
        if tbl.chains.contains_key(&key) {
            Some(key)
        } else {
            tbl.child_to_head.get(&key).copied()
        }
    };
    let Some(head_key) = head else {
        write_null_out(lpp_buffer);
        return MAPI_E_INVALID_PARAMETER;
    };
    let alloc_len = (cb_size as usize).max(1);
    let p = HeapAlloc(process_heap(), 0, alloc_len);
    if p.is_null() {
        write_null_out(lpp_buffer);
        return MAPI_E_NOT_ENOUGH_MEMORY;
    }
    {
        let mut tbl = alloc_table().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(children) = tbl.chains.get_mut(&head_key) {
            children.push(p as usize);
            tbl.child_to_head.insert(p as usize, head_key);
        } else {
            // Head disappeared concurrently; free the newly allocated block.
            drop(tbl);
            HeapFree(process_heap(), 0, p);
            write_null_out(lpp_buffer);
            return MAPI_E_INVALID_PARAMETER;
        }
    }
    ptr::write_unaligned(lpp_buffer, p);
    S_OK
}

pub unsafe extern "win64" fn MAPIFreeBuffer(lp_buffer: LPVOID) -> ULONG {
    if lp_buffer.is_null() {
        return S_OK as ULONG;
    }
    let key = lp_buffer as usize;
    let to_free = {
        let mut tbl = alloc_table().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(children) = tbl.chains.remove(&key) {
            tbl.cmc_roots.remove(&key);
            for &child in &children {
                tbl.child_to_head.remove(&child);
            }
            Some(children)
        } else {
            None
        }
    };
    if let Some(children) = to_free {
        let heap = process_heap();
        for child in children {
            HeapFree(heap, 0, child as LPVOID);
        }
        HeapFree(heap, 0, lp_buffer);
    }
    S_OK as ULONG
}

// Default IMalloc singleton returned by MAPIGetDefaultMalloc
#[repr(C)]
struct MapiMallocObj {
    vtbl: *const usize,
}

unsafe impl Send for MapiMallocObj {}
unsafe impl Sync for MapiMallocObj {}

unsafe extern "win64" fn mapi_malloc_qi(
    this: LPVOID,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IMalloc {
        ptr::write_unaligned(ppv, this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn mapi_malloc_add_ref(_this: LPVOID) -> ULONG {
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    1
}

unsafe extern "win64" fn mapi_malloc_release(_this: LPVOID) -> ULONG {
    MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
    1
}

unsafe extern "win64" fn mapi_malloc_alloc(_this: LPVOID, cb: SIZE_T) -> LPVOID {
    LocalAlloc(LMEM_FIXED, cb)
}

unsafe extern "win64" fn mapi_malloc_realloc(_this: LPVOID, pv: LPVOID, cb: SIZE_T) -> LPVOID {
    if pv.is_null() {
        return LocalAlloc(LMEM_FIXED, cb);
    }
    if cb != 0 {
        return LocalReAlloc(pv, cb, LMEM_MOVEABLE);
    }
    LocalFree(pv);
    ptr::null_mut()
}

unsafe extern "win64" fn mapi_malloc_free(_this: LPVOID, pv: LPVOID) {
    if !pv.is_null() {
        LocalFree(pv);
    }
}

unsafe extern "win64" fn mapi_malloc_get_size(_this: LPVOID, pv: LPVOID) -> SIZE_T {
    LocalSize(pv)
}

unsafe extern "win64" fn mapi_malloc_did_alloc(_this: LPVOID, _pv: LPVOID) -> INT {
    -1
}

unsafe extern "win64" fn mapi_malloc_heap_minimize(_this: LPVOID) {}

fn mapi_malloc_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mapi_malloc_qi as *const () as usize,
            mapi_malloc_add_ref as *const () as usize,
            mapi_malloc_release as *const () as usize,
            mapi_malloc_alloc as *const () as usize,
            mapi_malloc_realloc as *const () as usize,
            mapi_malloc_free as *const () as usize,
            mapi_malloc_get_size as *const () as usize,
            mapi_malloc_did_alloc as *const () as usize,
            mapi_malloc_heap_minimize as *const () as usize,
        ]
    })
}

fn mapi_malloc_singleton() -> LPVOID {
    static OBJ: OnceLock<MapiMallocObj> = OnceLock::new();
    let r = OBJ.get_or_init(|| MapiMallocObj { vtbl: mapi_malloc_vtbl() });
    (r as *const MapiMallocObj) as LPVOID
}

pub unsafe extern "win64" fn MAPIGetDefaultMalloc() -> LPVOID {
    let p = mapi_malloc_singleton();
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    p
}

// ---------------------------------------------------------------------------
// 2. Initialization, COM DLL hooks & Simple/Extended MAPI sessions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if MAPI_OBJECT_COUNT.load(Ordering::Acquire) <= 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn MAPIInitialize(lp_init: LPVOID) -> HRESULT {
    if !lp_init.is_null() {
        let version = ptr::read_unaligned(lp_init as *const ULONG);
        if version != 0 {
            return MAPI_E_INVALID_PARAMETER;
        }
    }
    MAPI_INIT_COUNT.fetch_add(1, Ordering::AcqRel);
    S_OK
}

pub unsafe extern "win64" fn MAPIUninitialize() {
    let old = MAPI_INIT_COUNT.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
        Some(c.saturating_sub(1))
    });
    if old == Ok(1) {
        threaded::shutdown();
    }
}

pub unsafe extern "win64" fn ScInitMapiUtil(ul_reserved: ULONG) -> SCODE {
    if ul_reserved != 0 {
        return MAPI_E_INVALID_PARAMETER;
    }
    MAPI_UTIL_INIT_COUNT.fetch_add(1, Ordering::AcqRel);
    S_OK
}

pub unsafe extern "win64" fn DeinitMapiUtil() {
    let _ = MAPI_UTIL_INIT_COUNT.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
        if c > 0 { Some(c - 1) } else { Some(0) }
    });
}

pub unsafe extern "win64" fn ScGenerateMuid(lp_muid: *mut u8) -> SCODE {
    if lp_muid.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let g = crate::misc::new_guid();
    copy_bytes(g.as_ptr(), lp_muid, 16);
    S_OK
}

pub unsafe extern "win64" fn MAPILogon(
    _ui_param: ULONG_PTR,
    _profile: LPSTR,
    _password: LPSTR,
    _flags: ULONG,
    _reserved: ULONG,
    session: *mut LHANDLE,
) -> ULONG {
    if session.is_null() {
        return MAPI_E_FAILURE;
    }
    let id = NEXT_SESSION_ID.fetch_add(1, Ordering::AcqRel);
    {
        let mut st = simple_mapi_state().lock().unwrap_or_else(|e| e.into_inner());
        st.sessions.insert(id, Vec::new());
    }
    ptr::write_unaligned(session, id);
    SUCCESS_SUCCESS
}

pub unsafe extern "win64" fn MAPILogoff(
    session: LHANDLE,
    _ui_param: ULONG_PTR,
    _flags: ULONG,
    _reserved: ULONG,
) -> ULONG {
    if session != 0 {
        let mut st = simple_mapi_state().lock().unwrap_or_else(|e| e.into_inner());
        st.sessions.remove(&session);
    }
    SUCCESS_SUCCESS
}

pub unsafe extern "win64" fn MAPILogonEx(
    _ui_param: ULONG_PTR,
    _profile: LPWSTR,
    _password: LPWSTR,
    _flags: ULONG,
    session: *mut LPVOID,
) -> HRESULT {
    write_null_out(session);
    MAPI_E_LOGON_FAILED
}

pub unsafe extern "win64" fn MAPIAdminProfiles(_flags: ULONG, lpp_prof_admin: *mut LPVOID) -> HRESULT {
    write_null_out(lpp_prof_admin);
    MAPI_E_NO_SUPPORT
}

pub unsafe extern "win64" fn MAPIOpenLocalFormContainer(lpp_fcnt: *mut LPVOID) -> HRESULT {
    forms::open_local_form_container(lpp_fcnt)
}

pub unsafe extern "win64" fn MAPISendMail(
    _session: LHANDLE,
    _ui_param: ULONG_PTR,
    message: *mut MapiMessage,
    _flags: ULONG,
    _reserved: ULONG,
) -> ULONG {
    if message.is_null() {
        return MAPI_E_INVALID_MESSAGE;
    }
    MAPI_E_NOT_SUPPORTED
}

pub unsafe extern "win64" fn MAPISendMailW(
    _session: LHANDLE,
    _ui_param: ULONG_PTR,
    message: *mut MapiMessageW,
    _flags: ULONG,
    _reserved: ULONG,
) -> ULONG {
    if message.is_null() {
        return MAPI_E_INVALID_MESSAGE;
    }
    MAPI_E_NOT_SUPPORTED
}

pub unsafe extern "win64" fn MAPISendDocuments(
    _ui_param: ULONG_PTR,
    _delim: LPSTR,
    _paths: LPSTR,
    _filenames: LPSTR,
    _reserved: ULONG,
) -> ULONG {
    MAPI_E_NOT_SUPPORTED
}

pub unsafe extern "win64" fn MAPISaveMail(
    session: LHANDLE,
    _ui_param: ULONG_PTR,
    message: *mut MapiMessage,
    _flags: ULONG,
    _reserved: ULONG,
    msg_id: LPSTR,
) -> ULONG {
    mailbox::save(session, message, msg_id)
}

pub unsafe extern "win64" fn MAPIFindNext(
    session: LHANDLE,
    _ui_param: ULONG_PTR,
    msg_type: LPSTR,
    seed_msg_id: LPSTR,
    flags: ULONG,
    _reserved: ULONG,
    msg_id: LPSTR,
) -> ULONG {
    mailbox::find(session, msg_type, seed_msg_id, flags, msg_id)
}

pub unsafe extern "win64" fn MAPIReadMail(
    session: LHANDLE,
    _ui_param: ULONG_PTR,
    msg_id: LPSTR,
    flags: ULONG,
    _reserved: ULONG,
    lpp_message: *mut *mut MapiMessage,
) -> ULONG {
    mailbox::read(session, msg_id, flags, lpp_message)
}

pub unsafe extern "win64" fn MAPIDeleteMail(
    session: LHANDLE,
    _ui_param: ULONG_PTR,
    msg_id: LPSTR,
    _flags: ULONG,
    _reserved: ULONG,
) -> ULONG {
    if msg_id.is_null() {
        return MAPI_E_INVALID_MESSAGE;
    }
    let Some(id) = mailbox::ansi(msg_id) else { return MAPI_E_INVALID_MESSAGE; };
    let mut st = simple_mapi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(msgs) = st.sessions.get_mut(&session) else {
        return MAPI_E_INVALID_SESSION;
    };
    if let Some(pos) = msgs.iter().position(|m| m.id == id) {
        msgs.remove(pos);
        SUCCESS_SUCCESS
    } else {
        MAPI_E_INVALID_MESSAGE
    }
}

pub unsafe extern "win64" fn MAPIResolveName(
    _session: LHANDLE,
    _ui_param: ULONG_PTR,
    name: LPSTR,
    _flags: ULONG,
    _reserved: ULONG,
    lpp_recip: *mut *mut MapiRecipDesc,
) -> ULONG {
    if lpp_recip.is_null() {
        return MAPI_E_FAILURE;
    }
    write_null_out(lpp_recip);
    if name.is_null() {
        return MAPI_E_UNKNOWN_RECIPIENT;
    }
    let raw = strings::from_ansi(name);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return MAPI_E_UNKNOWN_RECIPIENT;
    }
    // Resolve SMTP-style addresses directly into an allocated MapiRecipDesc.
    if !trimmed.contains('@') {
        return MAPI_E_UNKNOWN_RECIPIENT;
    }
    let addr = if trimmed.to_ascii_uppercase().starts_with("SMTP:") {
        trimmed.to_string()
    } else {
        format!("SMTP:{trimmed}")
    };
    let mut base: LPVOID = ptr::null_mut();
    if MAPIAllocateBuffer(std::mem::size_of::<MapiRecipDesc>() as ULONG, &mut base) != S_OK {
        return MAPI_E_INSUFFICIENT_MEMORY;
    }
    let mut name_buf: LPVOID = ptr::null_mut();
    let mut addr_buf: LPVOID = ptr::null_mut();
    let name_bytes = trimmed.as_bytes();
    let addr_bytes = addr.as_bytes();
    if MAPIAllocateMore((name_bytes.len() + 1) as ULONG, base, &mut name_buf) != S_OK
        || MAPIAllocateMore((addr_bytes.len() + 1) as ULONG, base, &mut addr_buf) != S_OK
    {
        MAPIFreeBuffer(base);
        return MAPI_E_INSUFFICIENT_MEMORY;
    }
    copy_bytes(name_bytes.as_ptr(), name_buf as *mut u8, name_bytes.len());
    ptr::write_unaligned((name_buf as *mut u8).add(name_bytes.len()), 0);
    copy_bytes(addr_bytes.as_ptr(), addr_buf as *mut u8, addr_bytes.len());
    ptr::write_unaligned((addr_buf as *mut u8).add(addr_bytes.len()), 0);
    ptr::write_unaligned(
        base as *mut MapiRecipDesc,
        MapiRecipDesc {
            ulReserved: 0,
            ulRecipClass: 1, // MAPI_TO
            lpszName: name_buf as LPSTR,
            lpszAddress: addr_buf as LPSTR,
            ulEIDSize: 0,
            _pad: 0,
            lpEntryID: ptr::null_mut(),
        },
    );
    ptr::write_unaligned(lpp_recip, base as *mut MapiRecipDesc);
    SUCCESS_SUCCESS
}

pub unsafe extern "win64" fn MAPIAddress(
    _session: LHANDLE,
    _ui_param: ULONG_PTR,
    _caption: LPSTR,
    _edit_fields: ULONG,
    _labels: LPSTR,
    _n_recips: ULONG,
    _lp_recips: *mut MapiRecipDesc,
    _flags: ULONG,
    _reserved: ULONG,
    new_recips: *mut ULONG,
    lpp_new_recips: *mut *mut MapiRecipDesc,
) -> ULONG {
    if !new_recips.is_null() {
        ptr::write_unaligned(new_recips, 0);
    }
    write_null_out(lpp_new_recips);
    MAPI_E_NOT_SUPPORTED
}

pub unsafe extern "win64" fn MAPIDetails(
    _session: LHANDLE,
    _ui_param: ULONG_PTR,
    _recip: *mut MapiRecipDesc,
    _flags: ULONG,
    _reserved: ULONG,
) -> ULONG {
    MAPI_E_NOT_SUPPORTED
}

pub unsafe extern "win64" fn cmc_query_configuration(
    session: ULONG,
    item: i32,
    reference: LPVOID,
    extensions: LPVOID,
) -> ULONG {
    cmc::cmc_query_configuration(session, item, reference, extensions)
}

// ---------------------------------------------------------------------------
// 3. Utility functions: Hex, Swap, FILETIME math, Strings, NLS, Advise, Stream
// ---------------------------------------------------------------------------

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

pub unsafe extern "win64" fn FBinFromHex(lpsz_hex: LPWSTR, lp_out: *mut BYTE) -> BOOL {
    if lpsz_hex.is_null() || lp_out.is_null() {
        return FALSE;
    }
    let mut src = lpsz_hex as *const u8;
    let mut dst = lp_out;
    loop {
        let b0 = ptr::read_unaligned(src);
        if b0 == 0 {
            break;
        }
        let b1 = ptr::read_unaligned(src.add(1));
        let (Some(hi), Some(lo)) = (hex_nibble(b0), hex_nibble(b1)) else {
            return FALSE;
        };
        ptr::write_unaligned(dst, (hi << 4) | lo);
        dst = dst.add(1);
        src = src.add(2);
    }
    TRUE
}

pub unsafe extern "win64" fn ScBinFromHexBounded(
    lpsz_hex: LPSTR,
    lp_out: *mut BYTE,
    cb_max: ULONG,
) -> SCODE {
    if lpsz_hex.is_null() || lp_out.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let mut src = lpsz_hex as *const u8;
    let mut written = 0u32;
    loop {
        let b0 = ptr::read_unaligned(src);
        if b0 == 0 {
            break;
        }
        if written >= cb_max {
            return MAPI_E_INVALID_PARAMETER;
        }
        let b1 = ptr::read_unaligned(src.add(1));
        let (Some(hi), Some(lo)) = (hex_nibble(b0), hex_nibble(b1)) else {
            return MAPI_E_INVALID_PARAMETER;
        };
        ptr::write_unaligned(lp_out.add(written as usize), (hi << 4) | lo);
        written += 1;
        src = src.add(2);
    }
    S_OK
}

pub unsafe extern "win64" fn HexFromBin(lp_hex: *const BYTE, i_count: INT, lpsz_out: LPWSTR) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    if lpsz_out.is_null() {
        return;
    }
    let mut dst = lpsz_out as *mut u8;
    if !lp_hex.is_null() && i_count > 0 {
        for i in 0..(i_count as usize) {
            let b = ptr::read_unaligned(lp_hex.add(i));
            ptr::write_unaligned(dst, HEX[(b >> 4) as usize]);
            ptr::write_unaligned(dst.add(1), HEX[(b & 0x0F) as usize]);
            dst = dst.add(2);
        }
    }
    ptr::write_unaligned(dst, 0);
}

pub unsafe extern "win64" fn SwapPlong(lp_data: *mut ULONG, ul_len: ULONG) {
    if lp_data.is_null() {
        return;
    }
    for i in 0..(ul_len as usize) {
        let p = lp_data.add(i);
        let v = ptr::read_unaligned(p).swap_bytes();
        ptr::write_unaligned(p, v);
    }
}

pub unsafe extern "win64" fn SwapPword(lp_data: *mut WORD, ul_len: ULONG) {
    if lp_data.is_null() {
        return;
    }
    for i in 0..(ul_len as usize) {
        let p = lp_data.add(i);
        let v = ptr::read_unaligned(p).swap_bytes();
        ptr::write_unaligned(p, v);
    }
}

pub unsafe extern "win64" fn FtAddFt(ft_left: LONGLONG, ft_right: LONGLONG) -> LONGLONG {
    ft_left.wrapping_add(ft_right)
}

pub unsafe extern "win64" fn FtAdcFt(
    ft_left: LONGLONG,
    ft_right: LONGLONG,
    pw_carry: *mut WORD,
) -> LONGLONG {
    let carry_in = if pw_carry.is_null() {
        0u64
    } else {
        ptr::read_unaligned(pw_carry) as u64
    };
    let (s1, c1) = (ft_left as u64).overflowing_add(ft_right as u64);
    let (s2, c2) = s1.overflowing_add(carry_in);
    if !pw_carry.is_null() {
        ptr::write_unaligned(pw_carry, if c1 || c2 { 1 } else { 0 });
    }
    s2 as LONGLONG
}

pub unsafe extern "win64" fn FtSubFt(ft_left: LONGLONG, ft_right: LONGLONG) -> LONGLONG {
    ft_left.wrapping_sub(ft_right)
}

pub unsafe extern "win64" fn FtMulDw(dw_left: DWORD, ft_right: LONGLONG) -> LONGLONG {
    (dw_left as i64).wrapping_mul(ft_right)
}

pub unsafe extern "win64" fn FtMulDwDw(dw_left: DWORD, dw_right: DWORD) -> LONGLONG {
    ((dw_left as u64).wrapping_mul(dw_right as u64)) as LONGLONG
}

pub unsafe extern "win64" fn FtNegFt(ft: LONGLONG) -> LONGLONG {
    ft.wrapping_neg()
}

pub unsafe extern "win64" fn UlAddRef(lp_unk: LPVOID) -> ULONG {
    if lp_unk.is_null() {
        return 0;
    }
    com_call_add_ref(lp_unk)
}

pub unsafe extern "win64" fn UlRelease(lp_unk: LPVOID) -> ULONG {
    if lp_unk.is_null() {
        return 0;
    }
    com_call_release(lp_unk)
}

pub unsafe extern "win64" fn WrapProgress(
    _u1: LPVOID,
    _u2: LPVOID,
    _u3: LPVOID,
    _u4: LPVOID,
    _u5: LPVOID,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}

pub unsafe extern "win64" fn HrDispatchNotifications(flags: ULONG) -> HRESULT {
    threaded::dispatch(flags)
}

pub unsafe extern "win64" fn HrThisThreadAdviseSink(
    lp_sink: LPVOID,
    lpp_new_sink: *mut LPVOID,
) -> HRESULT {
    threaded::wrap(lp_sink, lpp_new_sink)
}

pub unsafe extern "win64" fn MNLS_lstrlenW(lpsz_str: LPCWSTR) -> ULONG {
    wstr_len(lpsz_str) as ULONG
}

pub unsafe extern "win64" fn MNLS_lstrcmpW(lpsz_left: LPCWSTR, lpsz_right: LPCWSTR) -> INT {
    cmp_wide(lpsz_left, lpsz_right)
}

pub unsafe extern "win64" fn MNLS_lstrcpyW(lpsz_dest: LPWSTR, lpsz_src: LPCWSTR) -> ULONG {
    if lpsz_dest.is_null() || lpsz_src.is_null() {
        return 0;
    }
    let len_bytes = (wstr_len(lpsz_src) + 1) * std::mem::size_of::<WCHAR>();
    copy_bytes(lpsz_src as *const u8, lpsz_dest as *mut u8, len_bytes);
    len_bytes as ULONG
}

pub unsafe extern "win64" fn MNLS_CompareStringW(
    lcid: DWORD,
    dw_flags: DWORD,
    pstr1: LPCWSTR,
    cch1: INT,
    pstr2: LPCWSTR,
    cch2: INT,
) -> INT {
    CompareStringW(lcid, dw_flags, pstr1, cch1, pstr2, cch2)
}

pub unsafe extern "win64" fn MNLS_MultiByteToWideChar(
    cp: UINT,
    flags: DWORD,
    src: LPCSTR,
    n: INT,
    dst: LPWSTR,
    cap: INT,
) -> INT {
    MultiByteToWideChar(cp, flags, src, n, dst, cap)
}

pub unsafe extern "win64" fn MNLS_WideCharToMultiByte(
    cp: UINT,
    flags: DWORD,
    src: LPCWSTR,
    n: INT,
    dst: LPSTR,
    cap: INT,
    def: LPCSTR,
    used: *mut BOOL,
) -> INT {
    WideCharToMultiByte(cp, flags, src, n, dst, cap, def, used)
}

pub unsafe extern "win64" fn MNLS_IsBadStringPtrW(lpsz: LPCWSTR, ucch_max: ULONG_PTR) -> BOOL {
    if lpsz.is_null() || ucch_max == 0 {
        return TRUE;
    }
    FALSE
}

pub unsafe extern "win64" fn SzFindCh(lpsz: LPCSTR, ch: WORD) -> LPSTR {
    if lpsz.is_null() {
        return ptr::null_mut();
    }
    let target = (ch & 0xFF) as u8;
    let mut i = 0usize;
    loop {
        let c = ptr::read_unaligned(lpsz.add(i));
        if c == target {
            return lpsz.add(i) as LPSTR;
        }
        if c == 0 {
            return ptr::null_mut();
        }
        i += 1;
    }
}

pub unsafe extern "win64" fn SzFindLastCh(lpsz: LPCSTR, ch: WORD) -> LPSTR {
    if lpsz.is_null() {
        return ptr::null_mut();
    }
    let target = (ch & 0xFF) as u8;
    let mut found: LPSTR = ptr::null_mut();
    let mut i = 0usize;
    loop {
        let c = ptr::read_unaligned(lpsz.add(i));
        if c == target {
            found = lpsz.add(i) as LPSTR;
        }
        if c == 0 {
            return found;
        }
        i += 1;
    }
}

pub unsafe extern "win64" fn SzFindSz(lpsz: LPCSTR, lpsz_key: LPCSTR) -> LPSTR {
    if lpsz.is_null() || lpsz_key.is_null() {
        return ptr::null_mut();
    }
    let h_len = cstr_len(lpsz);
    let n_len = cstr_len(lpsz_key);
    if n_len == 0 {
        return lpsz as LPSTR;
    }
    if n_len > h_len {
        return ptr::null_mut();
    }
    let hay = std::slice::from_raw_parts(lpsz, h_len);
    let needle = std::slice::from_raw_parts(lpsz_key, n_len);
    hay.windows(n_len)
        .position(|w| w == needle)
        .map_or(ptr::null_mut(), |pos| lpsz.add(pos) as LPSTR)
}

pub unsafe extern "win64" fn UFromSz(lpsz_str: LPCSTR) -> UINT {
    if lpsz_str.is_null() {
        return 0;
    }
    let mut ret: u32 = 0;
    let mut i = 0usize;
    loop {
        let c = ptr::read_unaligned(lpsz_str.add(i));
        if !c.is_ascii_digit() {
            break;
        }
        ret = ret.wrapping_mul(10).wrapping_add((c - b'0') as u32);
        i += 1;
    }
    ret
}

pub unsafe extern "win64" fn UlFromSzHex(lpsz_hex: LPCWSTR) -> ULONG {
    if lpsz_hex.is_null() {
        return 0;
    }
    let mut src = lpsz_hex as *const u8;
    let mut ret: ULONG = 0;
    loop {
        let b = ptr::read_unaligned(src);
        let Some(nibble) = hex_nibble(b) else {
            break;
        };
        ret = ret.wrapping_mul(16).wrapping_add(nibble as ULONG);
        src = src.add(1);
    }
    ret
}

pub unsafe extern "win64" fn CbOfEncoded(lpsz_enc: LPCSTR) -> ULONG {
    if lpsz_enc.is_null() {
        return 0;
    }
    let len = cstr_len(lpsz_enc) as ULONG;
    (((len | 3) >> 2) + 1) * 3
}

pub unsafe extern "win64" fn IsBadBoundedStringPtr(lpsz_str: LPCSTR, ul_len: ULONG) -> BOOL {
    if lpsz_str.is_null() || ul_len == 0 {
        return TRUE;
    }
    for i in 0..(ul_len as usize) {
        if ptr::read_unaligned(lpsz_str.add(i)) == 0 {
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn FEqualNames(
    lp_name1: *const MAPINAMEID,
    lp_name2: *const MAPINAMEID,
) -> BOOL {
    if lp_name1.is_null() || lp_name2.is_null() {
        return FALSE;
    }
    let n1 = ptr::read_unaligned(lp_name1);
    let n2 = ptr::read_unaligned(lp_name2);
    if n1.lpguid.is_null() || n2.lpguid.is_null() {
        return FALSE;
    }
    let g1 = ptr::read_unaligned(n1.lpguid as *const Guid);
    let g2 = ptr::read_unaligned(n2.lpguid as *const Guid);
    if g1 != g2 || n1.ulKind != n2.ulKind {
        return FALSE;
    }
    if n1.ulKind == MNID_STRING {
        let s1 = n1.kind_raw as usize as *const u16;
        let s2 = n2.kind_raw as usize as *const u16;
        if s1.is_null() || s2.is_null() {
            return if s1 == s2 { TRUE } else { FALSE };
        }
        return if cmp_wide(s1, s2) == 0 { TRUE } else { FALSE };
    }
    if n1.ulKind == MNID_ID {
        return if (n1.kind_raw as i32) == (n2.kind_raw as i32) {
            TRUE
        } else {
            FALSE
        };
    }
    if (n1.kind_raw as i32) == (n2.kind_raw as i32) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn OpenStreamOnFile(
    _lp_alloc: LPVOID,
    _lp_free: LPVOID,
    ul_flags: ULONG,
    lpsz_path: LPWSTR,
    _lpsz_prefix: LPWSTR,
    lpp_stream: *mut LPVOID,
) -> HRESULT {
    write_null_out(lpp_stream);
    if (ul_flags & SOF_UNIQUEFILENAME) != 0 || lpsz_path.is_null() || lpp_stream.is_null() {
        return E_INVALIDARG;
    }
    let win_path = if (ul_flags & MAPI_UNICODE) != 0 {
        strings::from_wide(lpsz_path)
    } else {
        strings::from_ansi(lpsz_path as *const u8)
    };
    let data = crate::path::to_host(&win_path)
        .and_then(|p| std::fs::read(p).ok())
        .or_else(|| std::fs::read(&win_path).ok())
        .unwrap_or_default();
    let hr = CreateStreamOnHGlobal(ptr::null_mut(), TRUE, lpp_stream);
    let stream = ptr::read_unaligned(lpp_stream);
    if hr != S_OK || stream.is_null() {
        return hr;
    }
    if !data.is_empty() {
        let mut written: ULONG = 0;
        let _ = com_call_slot(
            stream,
            4, // ISequentialStream::Write
            &[data.as_ptr() as u64, data.len() as u64, &mut written as *mut ULONG as u64],
        );
        // Seek back to 0 (IStream::Seek slot 5)
        let _ = com_call_slot(stream, 5, &[0, 0, 0]);
    }
    S_OK
}

pub unsafe extern "win64" fn WrapCompressedRTFStream(
    _compressed: LPVOID,
    _flags: ULONG,
    uncompressed: *mut LPVOID,
) -> HRESULT {
    write_null_out(uncompressed);
    MAPI_E_NO_SUPPORT
}

pub unsafe extern "win64" fn FGetComponentPath(
    _component: LPCSTR,
    _qualifier: LPCSTR,
    dll_path: LPSTR,
    dll_path_length: DWORD,
    _install: BOOL,
) -> BOOL {
    if !dll_path.is_null() && dll_path_length > 0 {
        ptr::write_unaligned(dll_path, 0);
    }
    FALSE
}

// ---------------------------------------------------------------------------
// 4. Property validation, sizing, copying, relocation & comparison
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FBadPropTag(ul_prop_tag: ULONG) -> ULONG {
    match ul_prop_tag & (!MV_FLAG & PROP_TYPE_MASK) {
        PT_UNSPECIFIED | PT_NULL | PT_I2 | PT_LONG | PT_R4 | PT_DOUBLE | PT_CURRENCY
        | PT_APPTIME | PT_ERROR | PT_BOOLEAN | PT_OBJECT | PT_I8 | PT_STRING8 | PT_UNICODE
        | PT_SYSTIME | PT_CLSID | PT_BINARY => FALSE as ULONG,
        _ => TRUE as ULONG,
    }
}

pub unsafe extern "win64" fn FBadRglpszA(lppsz_strs: *mut LPSTR, ul_count: ULONG) -> BOOL {
    if ul_count == 0 {
        return FALSE;
    }
    if lppsz_strs.is_null() {
        return TRUE;
    }
    for i in 0..(ul_count as usize) {
        let s = ptr::read_unaligned(lppsz_strs.add(i));
        if s.is_null() {
            return TRUE;
        }
    }
    FALSE
}

pub unsafe extern "win64" fn FBadRglpszW(lppsz_strs: *mut LPWSTR, ul_count: ULONG) -> BOOL {
    if ul_count == 0 {
        return FALSE;
    }
    if lppsz_strs.is_null() {
        return TRUE;
    }
    for i in 0..(ul_count as usize) {
        let s = ptr::read_unaligned(lppsz_strs.add(i));
        if s.is_null() {
            return TRUE;
        }
    }
    FALSE
}

pub unsafe extern "win64" fn FBadEntryList(lp_entry_list: *const SBinaryArray) -> BOOL {
    if lp_entry_list.is_null() {
        return TRUE;
    }
    let list = ptr::read_unaligned(lp_entry_list);
    if list.cValues > 0 && list.lpbin.is_null() {
        return TRUE;
    }
    for i in 0..(list.cValues as usize) {
        let bin = ptr::read_unaligned(list.lpbin.add(i));
        if bin.cb > 0 && bin.lpb.is_null() {
            return TRUE;
        }
    }
    FALSE
}

pub unsafe extern "win64" fn FBadProp(lp_prop: *const SPropValue) -> ULONG {
    if lp_prop.is_null() {
        return TRUE as ULONG;
    }
    let prop = ptr::read_unaligned(lp_prop);
    if FBadPropTag(prop.ulPropTag) != 0 {
        return TRUE as ULONG;
    }
    match prop_type(prop.ulPropTag) {
        PT_STRING8 | PT_UNICODE | PT_CLSID => {
            if prop.ptr0().is_null() {
                return TRUE as ULONG;
            }
        }
        PT_BINARY => {
            let b = prop.bin();
            if b.cb > 0 && b.lpb.is_null() {
                return TRUE as ULONG;
            }
        }
        PT_MV_I2 | PT_MV_LONG | PT_MV_I8 | PT_MV_R4 | PT_MV_SYSTIME | PT_MV_APPTIME
        | PT_MV_DOUBLE | PT_MV_CURRENCY | PT_MV_CLSID => {
            let mv = prop.mv();
            if mv.cValues > 0 && mv.ptr.is_null() {
                return TRUE as ULONG;
            }
        }
        PT_MV_STRING8 => {
            let mv = prop.mv();
            return FBadRglpszA(mv.ptr as *mut LPSTR, mv.cValues) as ULONG;
        }
        PT_MV_UNICODE => {
            let mv = prop.mv();
            return FBadRglpszW(mv.ptr as *mut LPWSTR, mv.cValues) as ULONG;
        }
        PT_MV_BINARY => {
            let mv = prop.mv();
            let arr = SBinaryArray { cValues: mv.cValues, _pad: 0, lpbin: mv.ptr as *mut SBinary };
            return FBadEntryList(&arr) as ULONG;
        }
        _ => {}
    }
    FALSE as ULONG
}

pub unsafe extern "win64" fn FBadRow(lp_row: *const SRow) -> ULONG {
    if lp_row.is_null() {
        return TRUE as ULONG;
    }
    let row = ptr::read_unaligned(lp_row);
    if row.lpProps.is_null() {
        return TRUE as ULONG;
    }
    for i in 0..(row.cValues as usize) {
        if FBadProp(row.lpProps.add(i)) != 0 {
            return TRUE as ULONG;
        }
    }
    FALSE as ULONG
}

pub unsafe extern "win64" fn FBadRowSet(lp_row_set: *const SRowSet) -> BOOL {
    if lp_row_set.is_null() {
        return TRUE;
    }
    let c_rows = ptr::read_unaligned(lp_row_set as *const ULONG);
    let rows_base = (lp_row_set as *const u8).add(8) as *const SRow;
    for i in 0..(c_rows as usize) {
        if FBadRow(rows_base.add(i)) != 0 {
            return TRUE;
        }
    }
    FALSE
}

pub unsafe extern "win64" fn FBadColumnSet(lp_cols: *const SPropTagArray) -> ULONG {
    if lp_cols.is_null() {
        return TRUE as ULONG;
    }
    let c_values = ptr::read_unaligned(lp_cols as *const ULONG);
    let tags = (lp_cols as *const u8).add(4) as *const ULONG;
    for i in 0..(c_values as usize) {
        let tag = ptr::read_unaligned(tags.add(i));
        if prop_type(tag) == PT_ERROR || FBadPropTag(tag) != 0 {
            return TRUE as ULONG;
        }
    }
    FALSE as ULONG
}

pub unsafe extern "win64" fn UlPropSize(lp_prop: *const SPropValue) -> ULONG {
    if lp_prop.is_null() {
        return 0;
    }
    let prop = ptr::read_unaligned(lp_prop);
    match prop_type(prop.ulPropTag) {
        PT_BOOLEAN | PT_I2 => 2,
        PT_MV_I2 => prop.mv().cValues.saturating_mul(2),
        PT_ERROR | PT_LONG => 4,
        PT_MV_LONG => prop.mv().cValues.saturating_mul(4),
        PT_R4 => 4,
        PT_MV_R4 => prop.mv().cValues.saturating_mul(4),
        PT_I8 | PT_DOUBLE | PT_APPTIME | PT_CURRENCY | PT_SYSTIME => 8,
        PT_MV_I8 | PT_MV_DOUBLE | PT_MV_APPTIME | PT_MV_CURRENCY | PT_MV_SYSTIME => {
            prop.mv().cValues.saturating_mul(8)
        }
        PT_CLSID => 16,
        PT_MV_CLSID => prop.mv().cValues.saturating_mul(16),
        PT_STRING8 => {
            let p = prop.ptr0() as *const u8;
            if p.is_null() { 0 } else { (cstr_len(p) + 1) as ULONG }
        }
        PT_MV_STRING8 => {
            let mv = prop.mv();
            if mv.ptr.is_null() {
                return 0;
            }
            let arr = mv.ptr as *const LPSTR;
            let mut total = 0u32;
            for i in 0..(mv.cValues as usize) {
                let s = ptr::read_unaligned(arr.add(i));
                if !s.is_null() {
                    total = total.saturating_add((cstr_len(s) + 1) as u32);
                }
            }
            total
        }
        PT_UNICODE => {
            let p = prop.ptr0() as *const u16;
            if p.is_null() { 0 } else { ((wstr_len(p) + 1) * 2) as ULONG }
        }
        PT_MV_UNICODE => {
            let mv = prop.mv();
            if mv.ptr.is_null() {
                return 0;
            }
            let arr = mv.ptr as *const LPWSTR;
            let mut total = 0u32;
            for i in 0..(mv.cValues as usize) {
                let s = ptr::read_unaligned(arr.add(i));
                if !s.is_null() {
                    total = total.saturating_add(((wstr_len(s) + 1) * 2) as u32);
                }
            }
            total
        }
        PT_BINARY => prop.bin().cb,
        PT_MV_BINARY => {
            let mv = prop.mv();
            if mv.ptr.is_null() {
                return 0;
            }
            let arr = mv.ptr as *const SBinary;
            let mut total = 0u32;
            for i in 0..(mv.cValues as usize) {
                total = total.saturating_add(ptr::read_unaligned(arr.add(i)).cb);
            }
            total
        }
        _ => 0,
    }
}

pub unsafe extern "win64" fn PropCopyMore(
    lp_dest: *mut SPropValue,
    lp_src: *const SPropValue,
    lp_more: LPVOID,
    lp_orig: LPVOID,
) -> SCODE {
    if lp_dest.is_null() || FBadProp(lp_src) != 0 || lp_more.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let src = ptr::read_unaligned(lp_src);
    let mut dst = src;
    let ty = prop_type(src.ulPropTag);
    let mut sc = S_OK;

    match ty {
        PT_CLSID => {
            let mut buf: LPVOID = ptr::null_mut();
            sc = call_allocate_more(lp_more, 16, lp_orig, &mut buf);
            if sc >= 0 && !buf.is_null() {
                copy_bytes(src.ptr0() as *const u8, buf as *mut u8, 16);
                dst.set_ptr0(buf);
            }
        }
        PT_STRING8 => {
            let s = src.ptr0() as *const u8;
            let len = cstr_len(s) + 1;
            let mut buf: LPVOID = ptr::null_mut();
            sc = call_allocate_more(lp_more, len as ULONG, lp_orig, &mut buf);
            if sc >= 0 && !buf.is_null() {
                copy_bytes(s, buf as *mut u8, len);
                dst.set_ptr0(buf);
            }
        }
        PT_UNICODE => {
            let s = src.ptr0() as *const u16;
            let len_bytes = (wstr_len(s) + 1) * 2;
            let mut buf: LPVOID = ptr::null_mut();
            sc = call_allocate_more(lp_more, len_bytes as ULONG, lp_orig, &mut buf);
            if sc >= 0 && !buf.is_null() {
                copy_bytes(s as *const u8, buf as *mut u8, len_bytes);
                dst.set_ptr0(buf);
            }
        }
        PT_BINARY => {
            let b = src.bin();
            let mut buf: LPVOID = ptr::null_mut();
            sc = call_allocate_more(lp_more, b.cb, lp_orig, &mut buf);
            if sc >= 0 && !buf.is_null() {
                copy_bytes(b.lpb, buf as *mut u8, b.cb as usize);
                dst.set_bin(b.cb, buf as *mut u8);
            }
        }
        _ if (src.ulPropTag & MV_FLAG) != 0 => {
            let mv = src.mv();
            let data_len = UlPropSize(lp_src) as usize;
            let ptr_table_len = match ty {
                PT_MV_STRING8 | PT_MV_UNICODE => (mv.cValues as usize) * std::mem::size_of::<usize>(),
                PT_MV_BINARY => (mv.cValues as usize) * std::mem::size_of::<SBinary>(),
                _ => 0,
            };
            let total = data_len + ptr_table_len;
            let mut buf: LPVOID = ptr::null_mut();
            sc = call_allocate_more(lp_more, total as ULONG, lp_orig, &mut buf);
            if sc >= 0 && !buf.is_null() {
                dst.set_mv(mv.cValues, buf);
                match ty {
                    PT_MV_STRING8 => {
                        let src_arr = mv.ptr as *const LPSTR;
                        let dst_arr = buf as *mut LPSTR;
                        let mut cur = (buf as *mut u8).add(ptr_table_len);
                        for i in 0..(mv.cValues as usize) {
                            let s = ptr::read_unaligned(src_arr.add(i));
                            let slen = cstr_len(s) + 1;
                            ptr::write_unaligned(dst_arr.add(i), cur);
                            copy_bytes(s, cur, slen);
                            cur = cur.add(slen);
                        }
                    }
                    PT_MV_UNICODE => {
                        let src_arr = mv.ptr as *const LPWSTR;
                        let dst_arr = buf as *mut LPWSTR;
                        let mut cur = (buf as *mut u8).add(ptr_table_len);
                        for i in 0..(mv.cValues as usize) {
                            let s = ptr::read_unaligned(src_arr.add(i));
                            let slen = (wstr_len(s) + 1) * 2;
                            ptr::write_unaligned(dst_arr.add(i), cur as LPWSTR);
                            copy_bytes(s as *const u8, cur, slen);
                            cur = cur.add(slen);
                        }
                    }
                    PT_MV_BINARY => {
                        let src_arr = mv.ptr as *const SBinary;
                        let dst_arr = buf as *mut SBinary;
                        let mut cur = (buf as *mut u8).add(ptr_table_len);
                        for i in 0..(mv.cValues as usize) {
                            let sb = ptr::read_unaligned(src_arr.add(i));
                            ptr::write_unaligned(
                                dst_arr.add(i),
                                SBinary { cb: sb.cb, _pad: 0, lpb: cur },
                            );
                            copy_bytes(sb.lpb, cur, sb.cb as usize);
                            cur = cur.add(sb.cb as usize);
                        }
                    }
                    _ => {
                        copy_bytes(mv.ptr as *const u8, buf as *mut u8, data_len);
                    }
                }
            }
        }
        _ => {}
    }

    ptr::write_unaligned(lp_dest, dst);
    sc
}

pub unsafe extern "win64" fn LPropCompareProp(
    lp_left: *const SPropValue,
    lp_right: *const SPropValue,
) -> LONG {
    if lp_left.is_null() || lp_right.is_null() {
        return (lp_left as usize).cmp(&(lp_right as usize)) as LONG;
    }
    let l = ptr::read_unaligned(lp_left);
    let r = ptr::read_unaligned(lp_right);
    let lt = prop_type(l.ulPropTag);
    let rt = prop_type(r.ulPropTag);
    if lt != rt {
        return (lt as LONG) - (rt as LONG);
    }
    match lt {
        PT_UNSPECIFIED | PT_NULL => 0,
        PT_I2 => (l.i2() as LONG) - (r.i2() as LONG),
        PT_LONG => l.i4().wrapping_sub(r.i4()),
        PT_I8 | PT_CURRENCY => l.i8_val().cmp(&r.i8_val()) as LONG,
        PT_R4 => {
            let a = l.f4();
            let b = r.f4();
            if a > b { 1 } else if a == b { 0 } else { -1 }
        }
        PT_APPTIME | PT_DOUBLE => {
            let a = l.f8();
            let b = r.f8();
            if a > b { 1 } else if a == b { 0 } else { -1 }
        }
        PT_SYSTIME => l.u8_val().cmp(&r.u8_val()) as LONG,
        PT_BOOLEAN => {
            let lb = if l.u16_val() != 0 { 1 } else { 0 };
            let rb = if r.u16_val() != 0 { 1 } else { 0 };
            lb - rb
        }
        PT_BINARY => {
            let lb = l.bin();
            let rb = r.bin();
            let min_len = (lb.cb as usize).min(rb.cb as usize);
            for i in 0..min_len {
                let a = ptr::read_unaligned(lb.lpb.add(i));
                let b = ptr::read_unaligned(rb.lpb.add(i));
                if a != b {
                    return (a as LONG) - (b as LONG);
                }
            }
            (lb.cb as LONG).wrapping_sub(rb.cb as LONG)
        }
        PT_STRING8 => cmp_ansi(l.ptr0() as *const u8, r.ptr0() as *const u8),
        PT_UNICODE => cmp_wide(l.ptr0() as *const u16, r.ptr0() as *const u16),
        PT_ERROR => l.u4().cmp(&r.u4()) as LONG,
        PT_CLSID => {
            let a = l.ptr0() as *const u8;
            let b = r.ptr0() as *const u8;
            for i in 0..16 {
                let ba = ptr::read_unaligned(a.add(i));
                let bb = ptr::read_unaligned(b.add(i));
                if ba != bb {
                    return (ba as LONG) - (bb as LONG);
                }
            }
            0
        }
        _ => 0,
    }
}

pub unsafe extern "win64" fn FPropCompareProp(
    lp_left: *const SPropValue,
    ul_op: ULONG,
    lp_right: *const SPropValue,
) -> BOOL {
    if ul_op > RELOP_RE || FBadProp(lp_left) != 0 || FBadProp(lp_right) != 0 {
        return FALSE;
    }
    if ul_op == RELOP_RE {
        return FALSE;
    }
    let cmp = LPropCompareProp(lp_left, lp_right);
    let ok = match ul_op {
        RELOP_LT => cmp < 0,
        RELOP_LE => cmp <= 0,
        RELOP_GT => cmp > 0,
        RELOP_GE => cmp >= 0,
        RELOP_EQ => cmp == 0,
        RELOP_NE => cmp != 0,
        _ => false,
    };
    if ok { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn FPropContainsProp(
    lp_haystack: *const SPropValue,
    lp_needle: *const SPropValue,
    ul_fuzzy: ULONG,
) -> BOOL {
    if FBadProp(lp_haystack) != 0 || FBadProp(lp_needle) != 0 {
        return FALSE;
    }
    let hay = ptr::read_unaligned(lp_haystack);
    let needle = ptr::read_unaligned(lp_needle);
    let ty = prop_type(hay.ulPropTag);
    if ty != prop_type(needle.ulPropTag) {
        return FALSE;
    }
    let mode = ul_fuzzy & (FL_SUBSTRING | FL_PREFIX);
    let ignore_case = (ul_fuzzy & (FL_IGNORECASE | FL_LOOSE)) != 0;
    let ignore_nonspace = (ul_fuzzy & (FL_IGNORENONSPACE | FL_LOOSE)) != 0;

    if ty == PT_STRING8 || ty == PT_UNICODE {
        let mut h = if ty == PT_STRING8 {
            strings::from_ansi(hay.ptr0() as *const u8)
        } else {
            strings::from_wide(hay.ptr0() as *const u16)
        };
        let mut n = if ty == PT_STRING8 {
            strings::from_ansi(needle.ptr0() as *const u8)
        } else {
            strings::from_wide(needle.ptr0() as *const u16)
        };
        if ignore_case {
            h = h.to_lowercase();
            n = n.to_lowercase();
        }
        if ignore_nonspace {
            h.retain(|c| !c.is_whitespace());
            n.retain(|c| !c.is_whitespace());
        }
        let matched = if mode == FL_PREFIX {
            h.starts_with(&n)
        } else if mode == FL_SUBSTRING {
            h.contains(&n)
        } else {
            h == n
        };
        return if matched { TRUE } else { FALSE };
    }
    if ty == PT_BINARY {
        let hb = hay.bin();
        let nb = needle.bin();
        let hs = if hb.cb == 0 { &[] } else { std::slice::from_raw_parts(hb.lpb, hb.cb as usize) };
        let ns = if nb.cb == 0 { &[] } else { std::slice::from_raw_parts(nb.lpb, nb.cb as usize) };
        let matched = if mode == FL_PREFIX {
            hs.starts_with(ns)
        } else if mode == FL_SUBSTRING {
            ns.is_empty() || hs.windows(ns.len()).any(|w| w == ns)
        } else {
            hs == ns
        };
        return if matched { TRUE } else { FALSE };
    }
    FALSE
}

pub unsafe extern "win64" fn PpropFindProp(
    lp_props: *mut SPropValue,
    c_values: ULONG,
    ul_prop_tag: ULONG,
) -> *mut SPropValue {
    if lp_props.is_null() || c_values == 0 {
        return ptr::null_mut();
    }
    let want_unspec = prop_type(ul_prop_tag) == PT_UNSPECIFIED;
    let want_id = prop_id(ul_prop_tag);
    for i in 0..(c_values as usize) {
        let p = lp_props.add(i);
        let tag = ptr::read_unaligned(p).ulPropTag;
        if FBadPropTag(tag) == 0 && (tag == ul_prop_tag || (want_unspec && prop_id(tag) == want_id)) {
            return p;
        }
    }
    ptr::null_mut()
}

pub unsafe extern "win64" fn LpValFindProp(
    ul_prop_tag: ULONG,
    c_values: ULONG,
    lp_props: *mut SPropValue,
) -> *mut SPropValue {
    if lp_props.is_null() || c_values == 0 {
        return ptr::null_mut();
    }
    let want_id = prop_id(ul_prop_tag);
    for i in 0..(c_values as usize) {
        let p = lp_props.add(i);
        let tag = ptr::read_unaligned(p).ulPropTag;
        if prop_id(tag) == want_id {
            return p;
        }
    }
    ptr::null_mut()
}

pub unsafe extern "win64" fn FreeProws(lp_row_set: *mut SRowSet) {
    if lp_row_set.is_null() {
        return;
    }
    let c_rows = ptr::read_unaligned(lp_row_set as *const ULONG);
    let rows_base = (lp_row_set as *const u8).add(8) as *const SRow;
    for i in 0..(c_rows as usize) {
        let row = ptr::read_unaligned(rows_base.add(i));
        if !row.lpProps.is_null() {
            MAPIFreeBuffer(row.lpProps as LPVOID);
        }
    }
    MAPIFreeBuffer(lp_row_set as LPVOID);
}

pub unsafe extern "win64" fn FreePadrlist(lp_addrs: *mut SRowSet) {
    FreeProws(lp_addrs);
}

pub unsafe extern "win64" fn ScCountProps(
    i_count: INT,
    lp_props: *const SPropValue,
    pc_bytes: *mut ULONG,
) -> SCODE {
    if i_count <= 0 || lp_props.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let prop_sz = std::mem::size_of::<SPropValue>() as ULONG;
    let ptr_sz = std::mem::size_of::<usize>() as ULONG;
    let bin_sz = std::mem::size_of::<SBinary>() as ULONG;
    let mut total: ULONG = 0;

    for i in 0..(i_count as usize) {
        let p_ptr = lp_props.add(i);
        if FBadProp(p_ptr) != 0 {
            return MAPI_E_INVALID_PARAMETER;
        }
        let prop = ptr::read_unaligned(p_ptr);
        if prop.ulPropTag == PROP_ID_NULL || prop.ulPropTag == PROP_ID_INVALID {
            return MAPI_E_INVALID_PARAMETER;
        }
        let ty = prop_type(prop.ulPropTag);
        let mut sz = 0u32;
        if ty != PT_OBJECT {
            sz = UlPropSize(p_ptr);
            if sz == 0 && ty != PT_BINARY && ty != PT_MV_BINARY && (prop.ulPropTag & MV_FLAG) == 0 {
                return MAPI_E_INVALID_PARAMETER;
            }
        }
        let item_bytes = match ty {
            PT_STRING8 | PT_UNICODE | PT_CLSID | PT_BINARY | PT_MV_I2 | PT_MV_LONG | PT_MV_I8
            | PT_MV_R4 | PT_MV_DOUBLE | PT_MV_CURRENCY | PT_MV_SYSTIME | PT_MV_APPTIME => {
                sz.saturating_add(prop_sz)
            }
            PT_MV_CLSID => sz.saturating_add(prop_sz),
            PT_MV_STRING8 | PT_MV_UNICODE => {
                sz.saturating_add(prop.mv().cValues.saturating_mul(ptr_sz)).saturating_add(prop_sz)
            }
            PT_MV_BINARY => {
                sz.saturating_add(prop.mv().cValues.saturating_mul(bin_sz)).saturating_add(prop_sz)
            }
            _ => prop_sz,
        };
        total = total.saturating_add(item_bytes);
    }

    if !pc_bytes.is_null() {
        ptr::write_unaligned(pc_bytes, total);
    }
    S_OK
}

pub unsafe extern "win64" fn ScCopyProps(
    c_values: INT,
    lp_props: *const SPropValue,
    lp_dst: LPVOID,
    lp_count: *mut ULONG,
) -> SCODE {
    if lp_props.is_null() || c_values < 0 || lp_dst.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let count = c_values as usize;
    let dst_props = lp_dst as *mut SPropValue;
    let mut data_cursor = (lp_dst as *mut u8).add(count * std::mem::size_of::<SPropValue>());

    for idx in 0..count {
        let src = ptr::read_unaligned(lp_props.add(idx));
        let mut dst = src;
        let ty = prop_type(src.ulPropTag);
        match ty {
            PT_CLSID => {
                dst.set_ptr0(data_cursor as LPVOID);
                copy_bytes(src.ptr0() as *const u8, data_cursor, 16);
                data_cursor = data_cursor.add(16);
            }
            PT_STRING8 => {
                let s = src.ptr0() as *const u8;
                let slen = cstr_len(s) + 1;
                dst.set_ptr0(data_cursor as LPVOID);
                copy_bytes(s, data_cursor, slen);
                data_cursor = data_cursor.add(slen);
            }
            PT_UNICODE => {
                let s = src.ptr0() as *const u16;
                let slen = (wstr_len(s) + 1) * 2;
                dst.set_ptr0(data_cursor as LPVOID);
                copy_bytes(s as *const u8, data_cursor, slen);
                data_cursor = data_cursor.add(slen);
            }
            PT_BINARY => {
                let b = src.bin();
                dst.set_bin(b.cb, data_cursor);
                copy_bytes(b.lpb, data_cursor, b.cb as usize);
                data_cursor = data_cursor.add(b.cb as usize);
            }
            _ if (src.ulPropTag & MV_FLAG) != 0 => {
                let mv = src.mv();
                dst.set_mv(mv.cValues, data_cursor as LPVOID);
                match ty {
                    PT_MV_STRING8 => {
                        let src_arr = mv.ptr as *const LPSTR;
                        let dst_arr = data_cursor as *mut LPSTR;
                        data_cursor =
                            data_cursor.add((mv.cValues as usize) * std::mem::size_of::<LPSTR>());
                        for i in 0..(mv.cValues as usize) {
                            let s = ptr::read_unaligned(src_arr.add(i));
                            let slen = cstr_len(s) + 1;
                            ptr::write_unaligned(dst_arr.add(i), data_cursor);
                            copy_bytes(s, data_cursor, slen);
                            data_cursor = data_cursor.add(slen);
                        }
                    }
                    PT_MV_UNICODE => {
                        let src_arr = mv.ptr as *const LPWSTR;
                        let dst_arr = data_cursor as *mut LPWSTR;
                        data_cursor =
                            data_cursor.add((mv.cValues as usize) * std::mem::size_of::<LPWSTR>());
                        for i in 0..(mv.cValues as usize) {
                            let s = ptr::read_unaligned(src_arr.add(i));
                            let slen = (wstr_len(s) + 1) * 2;
                            ptr::write_unaligned(dst_arr.add(i), data_cursor as LPWSTR);
                            copy_bytes(s as *const u8, data_cursor, slen);
                            data_cursor = data_cursor.add(slen);
                        }
                    }
                    PT_MV_BINARY => {
                        let src_arr = mv.ptr as *const SBinary;
                        let dst_arr = data_cursor as *mut SBinary;
                        data_cursor =
                            data_cursor.add((mv.cValues as usize) * std::mem::size_of::<SBinary>());
                        for i in 0..(mv.cValues as usize) {
                            let sb = ptr::read_unaligned(src_arr.add(i));
                            ptr::write_unaligned(
                                dst_arr.add(i),
                                SBinary { cb: sb.cb, _pad: 0, lpb: data_cursor },
                            );
                            copy_bytes(sb.lpb, data_cursor, sb.cb as usize);
                            data_cursor = data_cursor.add(sb.cb as usize);
                        }
                    }
                    _ => {
                        let data_len = UlPropSize(lp_props.add(idx)) as usize;
                        copy_bytes(mv.ptr as *const u8, data_cursor, data_len);
                        data_cursor = data_cursor.add(data_len);
                    }
                }
            }
            _ => {}
        }
        ptr::write_unaligned(dst_props.add(idx), dst);
    }

    if !lp_count.is_null() {
        let written = (data_cursor as usize).saturating_sub(lp_dst as usize) as ULONG;
        ptr::write_unaligned(lp_count, written);
    }
    S_OK
}

pub unsafe extern "win64" fn ScRelocProps(
    c_values: INT,
    lp_props: *mut SPropValue,
    lp_old: LPVOID,
    lp_new: LPVOID,
    lp_count: *mut ULONG,
) -> SCODE {
    if lp_props.is_null() || c_values < 0 || lp_old.is_null() || lp_new.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let delta = (lp_new as isize).wrapping_sub(lp_old as isize);
    let reloc = |p: usize| -> usize { (p as isize).wrapping_add(delta) as usize };
    let count = c_values as usize;
    let mut total = (count * std::mem::size_of::<SPropValue>()) as ULONG;

    for idx in 0..count {
        let p_ptr = lp_props.add(idx);
        let mut prop = ptr::read_unaligned(p_ptr);
        let ty = prop_type(prop.ulPropTag);
        match ty {
            PT_CLSID => {
                prop.set_ptr0(reloc(prop.ptr0() as usize) as LPVOID);
                total = total.saturating_add(16);
            }
            PT_STRING8 => {
                let np = reloc(prop.ptr0() as usize) as *mut u8;
                prop.set_ptr0(np as LPVOID);
                total = total.saturating_add((cstr_len(np) + 1) as ULONG);
            }
            PT_UNICODE => {
                let np = reloc(prop.ptr0() as usize) as *mut u16;
                prop.set_ptr0(np as LPVOID);
                total = total.saturating_add(((wstr_len(np) + 1) * 2) as ULONG);
            }
            PT_BINARY => {
                let b = prop.bin();
                let np = reloc(b.lpb as usize) as *mut u8;
                prop.set_bin(b.cb, np);
                total = total.saturating_add(b.cb);
            }
            _ if (prop.ulPropTag & MV_FLAG) != 0 => {
                let mv = prop.mv();
                let new_arr = reloc(mv.ptr as usize) as LPVOID;
                prop.set_mv(mv.cValues, new_arr);
                match ty {
                    PT_MV_STRING8 => {
                        let arr = new_arr as *mut LPSTR;
                        total = total.saturating_add(
                            (mv.cValues as usize * std::mem::size_of::<LPSTR>()) as ULONG,
                        );
                        for i in 0..(mv.cValues as usize) {
                            let s = reloc(ptr::read_unaligned(arr.add(i)) as usize) as LPSTR;
                            ptr::write_unaligned(arr.add(i), s);
                            total = total.saturating_add((cstr_len(s) + 1) as ULONG);
                        }
                    }
                    PT_MV_UNICODE => {
                        let arr = new_arr as *mut LPWSTR;
                        total = total.saturating_add(
                            (mv.cValues as usize * std::mem::size_of::<LPWSTR>()) as ULONG,
                        );
                        for i in 0..(mv.cValues as usize) {
                            let s = reloc(ptr::read_unaligned(arr.add(i)) as usize) as LPWSTR;
                            ptr::write_unaligned(arr.add(i), s);
                            total = total.saturating_add(((wstr_len(s) + 1) * 2) as ULONG);
                        }
                    }
                    PT_MV_BINARY => {
                        let arr = new_arr as *mut SBinary;
                        total = total.saturating_add(
                            (mv.cValues as usize * std::mem::size_of::<SBinary>()) as ULONG,
                        );
                        for i in 0..(mv.cValues as usize) {
                            let mut sb = ptr::read_unaligned(arr.add(i));
                            sb.lpb = reloc(sb.lpb as usize) as *mut u8;
                            ptr::write_unaligned(arr.add(i), sb);
                            total = total.saturating_add(sb.cb);
                        }
                    }
                    _ => {
                        ptr::write_unaligned(p_ptr, prop);
                        total = total.saturating_add(UlPropSize(p_ptr));
                        continue;
                    }
                }
            }
            _ => {}
        }
        ptr::write_unaligned(p_ptr, prop);
    }

    if !lp_count.is_null() {
        ptr::write_unaligned(lp_count, total);
    }
    S_OK
}

pub unsafe extern "win64" fn ScDupPropset(
    c_values: INT,
    lp_props: *const SPropValue,
    lp_alloc: LPVOID,
    lp_new_prop: *mut *mut SPropValue,
) -> SCODE {
    if lp_alloc.is_null() || lp_new_prop.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lp_new_prop);
    let mut cb: ULONG = 0;
    let sc = ScCountProps(c_values, lp_props, &mut cb);
    if sc < 0 {
        return sc;
    }
    let mut buf: LPVOID = ptr::null_mut();
    let sc = call_allocate_buffer(lp_alloc, cb, &mut buf);
    if sc < 0 {
        return sc;
    }
    let sc = ScCopyProps(c_values, lp_props, buf, &mut cb);
    if sc < 0 {
        return sc;
    }
    ptr::write_unaligned(lp_new_prop, buf as *mut SPropValue);
    S_OK
}

// ---------------------------------------------------------------------------
// 5. IMAPIProp / IMAPITable COM helpers (HrGetOneProp, HrSetOneProp, FPropExists, HrQueryAllRows)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn HrGetOneProp(
    lp_iprop: LPVOID,
    ul_prop_tag: ULONG,
    lpp_prop: *mut *mut SPropValue,
) -> HRESULT {
    if lp_iprop.is_null() || lpp_prop.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_prop);
    let pta = SPropTagArray { cValues: 1, aulPropTag: [ul_prop_tag] };
    let mut count: ULONG = 0;
    let Some(raw) = com_call_slot(
        lp_iprop,
        5, // IMAPIProp::GetProps
        &[
            &pta as *const SPropTagArray as u64,
            0,
            &mut count as *mut ULONG as u64,
            lpp_prop as u64,
        ],
    ) else {
        return MAPI_E_INVALID_PARAMETER;
    };
    let hr = raw as i32;
    if hr == MAPI_W_ERRORS_RETURNED {
        let p = ptr::read_unaligned(lpp_prop);
        MAPIFreeBuffer(p as LPVOID);
        write_null_out(lpp_prop);
        return MAPI_E_NOT_FOUND;
    }
    hr
}

pub unsafe extern "win64" fn HrSetOneProp(lp_iprop: LPVOID, lp_prop: *const SPropValue) -> HRESULT {
    if lp_iprop.is_null() || lp_prop.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let Some(raw) = com_call_slot(
        lp_iprop,
        8, // IMAPIProp::SetProps
        &[1, lp_prop as u64, 0],
    ) else {
        return MAPI_E_INVALID_PARAMETER;
    };
    raw as i32
}

pub unsafe extern "win64" fn FPropExists(lp_iprop: LPVOID, ul_prop_tag: ULONG) -> BOOL {
    if lp_iprop.is_null() {
        return FALSE;
    }
    let mut lp_tags: *mut SPropTagArray = ptr::null_mut();
    let Some(raw) = com_call_slot(
        lp_iprop,
        6, // IMAPIProp::GetPropList
        &[0, &mut lp_tags as *mut *mut SPropTagArray as u64],
    ) else {
        return FALSE;
    };
    if (raw as i32) < 0 || lp_tags.is_null() {
        return FALSE;
    }
    let c_values = ptr::read_unaligned(lp_tags as *const ULONG);
    let tags = (lp_tags as *const u8).add(4) as *const ULONG;
    let want_unspec = prop_type(ul_prop_tag) == PT_UNSPECIFIED;
    let want_id = prop_id(ul_prop_tag);
    let mut found = FALSE;
    for i in 0..(c_values as usize) {
        let t = ptr::read_unaligned(tags.add(i));
        if FBadPropTag(t) == 0 && (t == ul_prop_tag || (want_unspec && prop_id(t) == want_id)) {
            found = TRUE;
            break;
        }
    }
    MAPIFreeBuffer(lp_tags as LPVOID);
    found
}

pub unsafe extern "win64" fn HrQueryAllRows(
    lp_table: LPVOID,
    lp_prop_tags: *const SPropTagArray,
    lp_restriction: LPVOID,
    lp_sort_order_set: LPVOID,
    crows_max: LONG,
    lpp_rows: *mut *mut SRowSet,
) -> HRESULT {
    if lpp_rows.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_rows);
    if lp_table.is_null() || crows_max < 0 {
        return MAPI_E_INVALID_PARAMETER;
    }
    if !lp_prop_tags.is_null() {
        let Some(hr) = com_call_slot(lp_table, 7, &[lp_prop_tags as u64, 0]) else {
            return MAPI_E_CALL_FAILED;
        };
        if (hr as i32) < 0 {
            return hr as i32;
        }
    }
    if !lp_restriction.is_null() {
        let Some(hr) = com_call_slot(lp_table, 14, &[lp_restriction as u64, 0]) else {
            return MAPI_E_CALL_FAILED;
        };
        if (hr as i32) < 0 {
            return hr as i32;
        }
    }
    if !lp_sort_order_set.is_null() {
        let Some(hr) = com_call_slot(lp_table, 17, &[lp_sort_order_set as u64, 0]) else {
            return MAPI_E_CALL_FAILED;
        };
        if (hr as i32) < 0 {
            return hr as i32;
        }
    }

    let limit = if crows_max == 0 { usize::MAX } else { crows_max as usize };
    let mut collected: Vec<SRow> = Vec::new();
    let batch_size: LONG = if crows_max > 0 { crows_max.min(64) } else { 64 };

    loop {
        let mut chunk: *mut SRowSet = ptr::null_mut();
        let Some(raw) = com_call_slot(
            lp_table,
            19, // IMAPITable::QueryRows
            &[batch_size as u64, 0, &mut chunk as *mut *mut SRowSet as u64],
        ) else {
            for r in &collected {
                MAPIFreeBuffer(r.lpProps as LPVOID);
            }
            return MAPI_E_CALL_FAILED;
        };
        let hr = raw as i32;
        if hr < 0 {
            if !chunk.is_null() {
                FreeProws(chunk);
            }
            for r in &collected {
                MAPIFreeBuffer(r.lpProps as LPVOID);
            }
            return hr;
        }
        if chunk.is_null() {
            break;
        }
        let n = ptr::read_unaligned(chunk as *const ULONG) as usize;
        if n == 0 {
            MAPIFreeBuffer(chunk as LPVOID);
            break;
        }
        let rows_base = (chunk as *const u8).add(8) as *const SRow;
        if collected.len().saturating_add(n) > limit {
            FreeProws(chunk);
            for r in &collected {
                MAPIFreeBuffer(r.lpProps as LPVOID);
            }
            return MAPI_E_TABLE_TOO_BIG;
        }
        for i in 0..n {
            collected.push(ptr::read_unaligned(rows_base.add(i)));
        }
        // Only free the outer chunk shell; row lpProps ownership moved to `collected`.
        MAPIFreeBuffer(chunk as LPVOID);
        if (n as LONG) < batch_size {
            break;
        }
    }

    let total_bytes = 8 + collected.len() * std::mem::size_of::<SRow>();
    let mut out_buf: LPVOID = ptr::null_mut();
    let sc = MAPIAllocateBuffer(total_bytes as ULONG, &mut out_buf);
    if sc < 0 {
        for r in &collected {
            MAPIFreeBuffer(r.lpProps as LPVOID);
        }
        return sc;
    }
    ptr::write_unaligned(out_buf as *mut ULONG, collected.len() as ULONG);
    ptr::write_unaligned((out_buf as *mut ULONG).add(1), 0);
    let out_rows = (out_buf as *mut u8).add(8) as *mut SRow;
    for (i, row) in collected.iter().enumerate() {
        ptr::write_unaligned(out_rows.add(i), *row);
    }
    ptr::write_unaligned(lpp_rows, out_buf as *mut SRowSet);
    S_OK
}

// ---------------------------------------------------------------------------
// 6. IPropData COM object (`CreateIProp`)
// ---------------------------------------------------------------------------

struct PropDataItem {
    access: ULONG,
    value: *mut SPropValue,
}

struct PropDataState {
    obj_access: ULONG,
    items: Vec<PropDataItem>,
}

struct PropDataInner {
    lp_alloc: LPVOID,
    lp_more: LPVOID,
    lp_free: LPVOID,
    state: Mutex<PropDataState>,
}

unsafe impl Send for PropDataInner {}
unsafe impl Sync for PropDataInner {}

impl Drop for PropDataInner {
    fn drop(&mut self) {
        let items = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut st.items)
        };
        for item in items {
            unsafe {
                call_free_buffer(self.lp_free, item.value as LPVOID);
            }
        }
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

fn is_bad_prop_access(access: ULONG) -> bool {
    !matches!(
        access,
        x if x == (IPROP_READONLY | IPROP_CLEAN)
            || x == (IPROP_READONLY | IPROP_DIRTY)
            || x == (IPROP_READWRITE | IPROP_CLEAN)
            || x == (IPROP_READWRITE | IPROP_DIRTY)
    )
}

unsafe extern "win64" fn iprop_qi(
    this: *mut ComObj<PropDataInner>,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || riid.is_null() || ppv.is_null() {
        write_null_out(ppv);
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return MAPI_E_INVALID_PARAMETER;
    };
    if iid == IID_IUnknown || iid == IID_IMAPIProp || iid == IID_IMAPIPropData {
        ComObj::add_ref(this);
        ptr::write_unaligned(ppv, this as LPVOID);
        return S_OK;
    }
    MAPI_E_INTERFACE_NOT_SUPPORTED
}

unsafe extern "win64" fn iprop_add_ref(this: *mut ComObj<PropDataInner>) -> ULONG {
    ComObj::add_ref(this)
}

unsafe extern "win64" fn iprop_release(this: *mut ComObj<PropDataInner>) -> ULONG {
    ComObj::release(this)
}

unsafe extern "win64" fn iprop_get_last_error(
    _this: *mut ComObj<PropDataInner>,
    h_res: HRESULT,
    ul_flags: ULONG,
    lpp_error: *mut LPVOID,
) -> HRESULT {
    if lpp_error.is_null() || h_res >= 0 || (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_error);
    S_OK
}

unsafe extern "win64" fn iprop_save_changes(
    _this: *mut ComObj<PropDataInner>,
    _ul_flags: ULONG,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iprop_get_props(
    this: *mut ComObj<PropDataInner>,
    lp_tags: *const SPropTagArray,
    ul_flags: ULONG,
    lp_count: *mut ULONG,
    lpp_props: *mut *mut SPropValue,
) -> HRESULT {
    if this.is_null()
        || (ul_flags & !MAPI_UNICODE) != 0
        || lp_tags.is_null()
        || lp_count.is_null()
        || lpp_props.is_null()
    {
        return MAPI_E_INVALID_PARAMETER;
    }
    let count = ptr::read_unaligned(lp_tags as *const ULONG);
    ptr::write_unaligned(lp_count, count);
    write_null_out(lpp_props);
    if count == 0 {
        return S_OK;
    }
    let inner = &(*this).inner;
    let lp_more = inner.lp_more;
    let mut out_buf: LPVOID = ptr::null_mut();
    let sc = call_allocate_buffer(
        inner.lp_alloc,
        (count as usize * std::mem::size_of::<SPropValue>()) as ULONG,
        &mut out_buf,
    );
    if sc < 0 || out_buf.is_null() {
        return if sc < 0 { sc } else { MAPI_E_NOT_ENOUGH_MEMORY };
    }
    let out_arr = out_buf as *mut SPropValue;
    let tags = (lp_tags as *const u8).add(4) as *const ULONG;

    // Snapshot matching source pointers under the lock, then copy outside lock (Rule 9).
    let matches: Vec<(ULONG, Option<*const SPropValue>)> = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut v = Vec::with_capacity(count as usize);
        for i in 0..(count as usize) {
            let req_tag = ptr::read_unaligned(tags.add(i));
            let found = st
                .items
                .iter()
                .find(|it| prop_id(ptr::read_unaligned(it.value).ulPropTag) == prop_id(req_tag))
                .map(|it| it.value as *const SPropValue);
            v.push((req_tag, found));
        }
        v
    };

    let mut hr = S_OK;
    for (i, (req_tag, found)) in matches.into_iter().enumerate() {
        let copy_hr = match found {
            Some(src) => PropCopyMore(out_arr.add(i), src, lp_more, out_buf),
            None => E_INVALIDARG,
        };
        if copy_hr < 0 {
            hr = MAPI_W_ERRORS_RETURNED;
            let mut err_prop = SPropValue {
                ulPropTag: change_prop_type(req_tag, PT_ERROR),
                dwAlignPad: 0,
                value: [0u8; 16],
            };
            err_prop.value[0..4].copy_from_slice(&(MAPI_E_NOT_FOUND as u32).to_le_bytes());
            ptr::write_unaligned(out_arr.add(i), err_prop);
        }
    }
    ptr::write_unaligned(lpp_props, out_arr);
    hr
}

unsafe extern "win64" fn iprop_get_prop_list(
    this: *mut ComObj<PropDataInner>,
    ul_flags: ULONG,
    lpp_tags: *mut *mut SPropTagArray,
) -> HRESULT {
    if this.is_null() || (ul_flags & !MAPI_UNICODE) != 0 || lpp_tags.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_tags);
    let tags: Vec<ULONG> = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.items.iter().map(|it| ptr::read_unaligned(it.value).ulPropTag).collect()
    };
    let bytes = 4 + tags.len() * 4;
    let mut buf: LPVOID = ptr::null_mut();
    let sc = call_allocate_buffer((*this).inner.lp_alloc, bytes as ULONG, &mut buf);
    if sc < 0 || buf.is_null() {
        return if sc < 0 { sc } else { MAPI_E_NOT_ENOUGH_MEMORY };
    }
    ptr::write_unaligned(buf as *mut ULONG, tags.len() as ULONG);
    let dst = (buf as *mut u8).add(4) as *mut ULONG;
    for (i, tag) in tags.iter().enumerate() {
        ptr::write_unaligned(dst.add(i), *tag);
    }
    ptr::write_unaligned(lpp_tags, buf as *mut SPropTagArray);
    S_OK
}

unsafe extern "win64" fn iprop_open_property(
    _this: *mut ComObj<PropDataInner>,
    _ul_prop_tag: ULONG,
    _iid: *const Guid,
    _ul_opts: ULONG,
    _ul_flags: ULONG,
    lp_unk: *mut LPVOID,
) -> HRESULT {
    write_null_out(lp_unk);
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn iprop_set_props(
    this: *mut ComObj<PropDataInner>,
    ul_values: ULONG,
    lp_props: *const SPropValue,
    lpp_probs: *mut *mut SPropProblemArray,
) -> HRESULT {
    if this.is_null() || lp_props.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_probs);
    for i in 0..(ul_values as usize) {
        let p = lp_props.add(i);
        if FBadProp(p) != 0 {
            return MAPI_E_INVALID_PARAMETER;
        }
        let ty = prop_type(ptr::read_unaligned(p).ulPropTag);
        if ty == PT_OBJECT || ty == PT_NULL {
            return MAPI_E_INVALID_PARAMETER;
        }
    }
    let inner = &(*this).inner;
    let mut hr = S_OK;
    for i in 0..(ul_values as usize) {
        let src = lp_props.add(i);
        let src_tag = ptr::read_unaligned(src).ulPropTag;
        // Allocate and deep-copy outside lock (allocator may be guest callback).
        let mut new_mem: LPVOID = ptr::null_mut();
        let sc = call_allocate_buffer(
            inner.lp_alloc,
            std::mem::size_of::<SPropValue>() as ULONG,
            &mut new_mem,
        );
        if sc < 0 || new_mem.is_null() {
            hr = MAPI_E_NOT_ENOUGH_MEMORY;
            continue;
        }
        let sc2 = PropCopyMore(new_mem as *mut SPropValue, src, inner.lp_more, new_mem);
        if sc2 < 0 {
            call_free_buffer(inner.lp_free, new_mem);
            hr = sc2;
            continue;
        }
        let old_to_free = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = st
                .items
                .iter_mut()
                .find(|it| prop_id(ptr::read_unaligned(it.value).ulPropTag) == prop_id(src_tag))
            {
                let old = existing.value;
                existing.value = new_mem as *mut SPropValue;
                Some(old)
            } else {
                st.items.push(PropDataItem {
                    access: IPROP_READWRITE | IPROP_DIRTY,
                    value: new_mem as *mut SPropValue,
                });
                None
            }
        };
        if let Some(old) = old_to_free {
            call_free_buffer(inner.lp_free, old as LPVOID);
        }
    }
    hr
}

unsafe extern "win64" fn iprop_delete_props(
    this: *mut ComObj<PropDataInner>,
    lp_tags: *const SPropTagArray,
    lpp_probs: *mut *mut SPropProblemArray,
) -> HRESULT {
    if this.is_null() || lp_tags.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_probs);
    let c_values = ptr::read_unaligned(lp_tags as *const ULONG);
    let tags = (lp_tags as *const u8).add(4) as *const ULONG;
    for i in 0..(c_values as usize) {
        let tag = ptr::read_unaligned(tags.add(i));
        let ty = prop_type(tag);
        if FBadPropTag(tag) != 0 || ty == PT_OBJECT || ty == PT_NULL {
            return MAPI_E_INVALID_PARAMETER;
        }
    }

    let inner = &(*this).inner;
    let mut freed_ptrs: Vec<*mut SPropValue> = Vec::new();
    let mut probs: Vec<SPropProblem> = Vec::new();
    {
        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.obj_access != IPROP_READWRITE {
            return MAPI_E_NO_ACCESS;
        }
        for i in 0..(c_values as usize) {
            let tag = ptr::read_unaligned(tags.add(i));
            if let Some(pos) = st
                .items
                .iter()
                .position(|it| prop_id(ptr::read_unaligned(it.value).ulPropTag) == prop_id(tag))
            {
                if (st.items[pos].access & IPROP_READWRITE) != 0 {
                    let removed = st.items.remove(pos);
                    freed_ptrs.push(removed.value);
                } else if !lpp_probs.is_null() {
                    probs.push(SPropProblem {
                        ulIndex: i as ULONG,
                        ulPropTag: tag,
                        scode: MAPI_E_NO_ACCESS,
                    });
                }
            }
        }
    }

    for p in freed_ptrs {
        call_free_buffer(inner.lp_free, p as LPVOID);
    }

    if !lpp_probs.is_null() && !probs.is_empty() {
        let bytes = 4 + probs.len() * std::mem::size_of::<SPropProblem>();
        let mut buf: LPVOID = ptr::null_mut();
        let sc = call_allocate_buffer(inner.lp_alloc, bytes as ULONG, &mut buf);
        if sc < 0 || buf.is_null() {
            return if sc < 0 { sc } else { MAPI_E_NOT_ENOUGH_MEMORY };
        }
        ptr::write_unaligned(buf as *mut ULONG, probs.len() as ULONG);
        let dst = (buf as *mut u8).add(4) as *mut SPropProblem;
        for (i, pr) in probs.iter().enumerate() {
            ptr::write_unaligned(dst.add(i), *pr);
        }
        ptr::write_unaligned(lpp_probs, buf as *mut SPropProblemArray);
    }
    S_OK
}

unsafe extern "win64" fn iprop_copy_to(
    _this: *mut ComObj<PropDataInner>,
    _niids: ULONG,
    _lpiid_excl: *const Guid,
    _lp_props_excl: *const SPropTagArray,
    _ul_param: ULONG_PTR,
    _lp_progress: LPVOID,
    _lp_iface_iid: *const Guid,
    _lp_dst_obj: LPVOID,
    _ul_flags: ULONG,
    lpp_probs: *mut *mut SPropProblemArray,
) -> HRESULT {
    write_null_out(lpp_probs);
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn iprop_copy_props(
    _this: *mut ComObj<PropDataInner>,
    _lp_incl_props: *const SPropTagArray,
    _ul_param: ULONG_PTR,
    _lp_progress: LPVOID,
    _lp_iface: *const Guid,
    _lp_dst_obj: LPVOID,
    _ul_flags: ULONG,
    lpp_probs: *mut *mut SPropProblemArray,
) -> HRESULT {
    write_null_out(lpp_probs);
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn iprop_get_names_from_ids(
    _this: *mut ComObj<PropDataInner>,
    _lpp_prop_tags: *mut *mut SPropTagArray,
    _iid: *mut Guid,
    _ul_flags: ULONG,
    _lp_count: *mut ULONG,
    _lppp_names: *mut *mut *mut MAPINAMEID,
) -> HRESULT {
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn iprop_get_ids_from_names(
    _this: *mut ComObj<PropDataInner>,
    _ul_names: ULONG,
    _lpp_names: *mut *mut MAPINAMEID,
    _ul_flags: ULONG,
    lpp_prop_tags: *mut *mut SPropTagArray,
) -> HRESULT {
    write_null_out(lpp_prop_tags);
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn iprop_set_obj_access(
    this: *mut ComObj<PropDataInner>,
    ul_access: ULONG,
) -> HRESULT {
    if this.is_null() || ul_access < IPROP_READONLY || ul_access > IPROP_READWRITE {
        return MAPI_E_INVALID_PARAMETER;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.obj_access = ul_access;
    S_OK
}

unsafe extern "win64" fn iprop_set_prop_access(
    this: *mut ComObj<PropDataInner>,
    lp_tags: *const SPropTagArray,
    lp_access: *const ULONG,
) -> HRESULT {
    if this.is_null() || lp_tags.is_null() || lp_access.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let c_values = ptr::read_unaligned(lp_tags as *const ULONG);
    let tags = (lp_tags as *const u8).add(4) as *const ULONG;
    for i in 0..(c_values as usize) {
        let tag = ptr::read_unaligned(tags.add(i));
        let acc = ptr::read_unaligned(lp_access.add(i));
        if FBadPropTag(tag) != 0 || is_bad_prop_access(acc) {
            return MAPI_E_INVALID_PARAMETER;
        }
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..(c_values as usize) {
        let tag = ptr::read_unaligned(tags.add(i));
        let acc = ptr::read_unaligned(lp_access.add(i));
        if let Some(it) = st
            .items
            .iter_mut()
            .find(|it| prop_id(ptr::read_unaligned(it.value).ulPropTag) == prop_id(tag))
        {
            it.access = acc;
        }
    }
    S_OK
}

unsafe extern "win64" fn iprop_get_prop_access(
    this: *mut ComObj<PropDataInner>,
    lpp_tags: *mut *mut SPropTagArray,
    lpp_access: *mut *mut ULONG,
) -> HRESULT {
    if this.is_null() || lpp_tags.is_null() || lpp_access.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_tags);
    write_null_out(lpp_access);
    let inner = &(*this).inner;
    let snapshot: Vec<(ULONG, ULONG)> = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.items
            .iter()
            .map(|it| (ptr::read_unaligned(it.value).ulPropTag, it.access))
            .collect()
    };
    let n = snapshot.len();
    let mut tags_mem: LPVOID = ptr::null_mut();
    let sc = call_allocate_buffer(inner.lp_alloc, (4 + n * 4) as ULONG, &mut tags_mem);
    if sc < 0 || tags_mem.is_null() {
        return MAPI_E_NOT_ENOUGH_MEMORY;
    }
    let mut acc_mem: LPVOID = ptr::null_mut();
    let sc = call_allocate_buffer(inner.lp_alloc, (n * 4).max(4) as ULONG, &mut acc_mem);
    if sc < 0 || acc_mem.is_null() {
        call_free_buffer(inner.lp_free, tags_mem);
        return MAPI_E_NOT_ENOUGH_MEMORY;
    }
    ptr::write_unaligned(tags_mem as *mut ULONG, n as ULONG);
    let dst_tags = (tags_mem as *mut u8).add(4) as *mut ULONG;
    let dst_acc = acc_mem as *mut ULONG;
    for (i, (tag, acc)) in snapshot.iter().enumerate() {
        ptr::write_unaligned(dst_tags.add(i), *tag);
        ptr::write_unaligned(dst_acc.add(i), *acc);
    }
    ptr::write_unaligned(lpp_tags, tags_mem as *mut SPropTagArray);
    ptr::write_unaligned(lpp_access, dst_acc);
    S_OK
}

unsafe extern "win64" fn iprop_add_obj_props(
    this: *mut ComObj<PropDataInner>,
    lp_tags: *const SPropTagArray,
    lpp_probs: *mut *mut SPropProblemArray,
) -> HRESULT {
    write_null_out(lpp_probs);
    if this.is_null() || lp_tags.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    S_OK
}

fn iprop_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            iprop_qi as *const () as usize,
            iprop_add_ref as *const () as usize,
            iprop_release as *const () as usize,
            iprop_get_last_error as *const () as usize,
            iprop_save_changes as *const () as usize,
            iprop_get_props as *const () as usize,
            iprop_get_prop_list as *const () as usize,
            iprop_open_property as *const () as usize,
            iprop_set_props as *const () as usize,
            iprop_delete_props as *const () as usize,
            iprop_copy_to as *const () as usize,
            iprop_copy_props as *const () as usize,
            iprop_get_names_from_ids as *const () as usize,
            iprop_get_ids_from_names as *const () as usize,
            iprop_set_obj_access as *const () as usize,
            iprop_set_prop_access as *const () as usize,
            iprop_get_prop_access as *const () as usize,
            iprop_add_obj_props as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn CreateIProp(
    iid: *const Guid,
    lp_alloc: LPVOID,
    lp_more: LPVOID,
    lp_free: LPVOID,
    lp_reserved: LPVOID,
    lpp_prop_data: *mut LPVOID,
) -> SCODE {
    write_null_out(lpp_prop_data);
    if !iid.is_null() {
        let Some(g) = read_guid(iid) else {
            return MAPI_E_INVALID_PARAMETER;
        };
        if g != IID_IMAPIPropData {
            return MAPI_E_INTERFACE_NOT_SUPPORTED;
        }
    }
    if lp_alloc.is_null()
        || lp_more.is_null()
        || lp_free.is_null()
        || !lp_reserved.is_null()
        || lpp_prop_data.is_null()
    {
        return MAPI_E_INVALID_PARAMETER;
    }
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        iprop_vtbl(),
        PropDataInner {
            lp_alloc,
            lp_more,
            lp_free,
            state: Mutex::new(PropDataState {
                obj_access: IPROP_READWRITE,
                items: Vec::new(),
            }),
        },
    );
    ptr::write_unaligned(lpp_prop_data, obj as LPVOID);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_mapi32_table() {
        for sym in [
            "MAPIAllocateBuffer",
            "MAPIAllocateBuffer@8",
            "MAPIAllocateMore",
            "MAPIAllocateMore@12",
            "MAPIFreeBuffer",
            "MAPIFreeBuffer@4",
            "MAPIInitialize",
            "MAPIUninitialize",
            "MAPILogon",
            "MAPILogonEx",
            "MAPILogoff",
            "MAPISendMail",
            "MAPISendMailW",
            "MAPIResolveName",
            "MAPIFindNext",
            "MAPIReadMail",
            "MAPIDeleteMail",
            "ScInitMapiUtil",
            "ScInitMapiUtil@4",
            "DeinitMapiUtil",
            "DeinitMapiUtil@0",
            "UlAddRef",
            "UlRelease",
            "HrQueryAllRows",
            "FreeProws",
            "FEqualNames",
            "PropCopyMore",
            "PpropFindProp",
            "ScCopyProps",
            "ScCountProps",
            "HexFromBin",
            "FBinFromHex",
            "FPropCompareProp",
            "LPropCompareProp",
            "FtAddFt",
            "FtSubFt",
            "FtMulDw",
            "FtMulDwDw",
            "FtNegFt",
            "SwapPlong",
            "SwapPword",
            "CreateIProp",
            "MAPIGetDefaultMalloc",
            "MAPIOpenFormMgr",
            "MAPIOpenFormMgr@8",
            "MAPIOpenLocalFormContainer",
            "MAPIOpenLocalFormContainer@4",
            "ScMAPIXFromCMC",
            "ScMAPIXFromSMAPI",
        ] {
            assert!(
                crate::lookup("mapi32.dll", sym).is_some(),
                "missing mapi32.dll!{sym}"
            );
        }
    }

    #[test]
    fn linked_alloc_free_and_default_imalloc() {
        unsafe {
            let mut head: LPVOID = ptr::null_mut();
            let mut child1: LPVOID = ptr::null_mut();
            let mut child2: LPVOID = ptr::null_mut();
            assert_eq!(MAPIAllocateBuffer(64, &mut head), S_OK);
            assert!(!head.is_null());
            assert_eq!(MAPIAllocateMore(32, head, &mut child1), S_OK);
            assert_eq!(MAPIAllocateMore(16, child1, &mut child2), S_OK);
            assert!(!child1.is_null() && !child2.is_null());
            assert_eq!(MAPIFreeBuffer(head), S_OK as ULONG);
            assert_eq!(MAPIFreeBuffer(ptr::null_mut()), S_OK as ULONG);
            // Invalid orig must fail cleanly
            let mut bad: LPVOID = ptr::null_mut();
            assert_eq!(MAPIAllocateMore(16, 0x1234 as LPVOID, &mut bad), MAPI_E_INVALID_PARAMETER);

            // Default IMalloc
            let malloc = MAPIGetDefaultMalloc();
            assert!(!malloc.is_null());
            let mut qi_out: LPVOID = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    malloc,
                    0,
                    &[&IID_IMalloc as *const Guid as u64, &mut qi_out as *mut LPVOID as u64]
                ),
                Some(S_OK as u64)
            );
            assert_eq!(qi_out, malloc);
            let mem = com_call_slot(malloc, 3, &[64]).unwrap() as LPVOID;
            assert!(!mem.is_null());
            assert!(com_call_slot(malloc, 6, &[mem as u64]).unwrap() >= 64);
            assert_eq!(com_call_slot(malloc, 7, &[mem as u64]).unwrap() as i32, -1);
            let _ = com_call_slot(malloc, 5, &[mem as u64]);
            assert_eq!(UlAddRef(malloc), 1);
            assert_eq!(UlRelease(malloc), 1);
            assert_eq!(UlRelease(malloc), 1);
        }
    }

    #[test]
    fn hex_swap_filetime_and_strings() {
        unsafe {
            let bin = [0x00u8, 0xAB, 0xCD, 0xEF, 0x12];
            let mut hex_buf = [0u16; 16];
            HexFromBin(bin.as_ptr(), bin.len() as INT, hex_buf.as_mut_ptr());
            let hex_s = strings::from_ansi(hex_buf.as_ptr() as *const u8);
            assert_eq!(hex_s, "00ABCDEF12");

            let mut out = [0u8; 5];
            assert_eq!(FBinFromHex(hex_buf.as_mut_ptr(), out.as_mut_ptr()), TRUE);
            assert_eq!(out, bin);
            let bad_hex = b"0Z\0";
            assert_eq!(FBinFromHex(bad_hex.as_ptr() as LPWSTR, out.as_mut_ptr()), FALSE);

            let mut words = [0xFF01u16, 0x10FF, 0x2001];
            SwapPword(words.as_mut_ptr(), 2);
            assert_eq!(words, [0x01FF, 0xFF10, 0x2001]);

            let mut longs = [0xFFFF_0001u32, 0x1000_FFFF, 0x2000_0001];
            SwapPlong(longs.as_mut_ptr(), 2);
            assert_eq!(longs, [0x0100_FFFF, 0xFFFF_0010, 0x2000_0001]);

            assert_eq!(FtAddFt(100, 250), 350);
            assert_eq!(FtSubFt(500, 120), 380);
            assert_eq!(FtMulDw(7, 1000), 7000);
            assert_eq!(FtMulDwDw(0x10000, 0x10000), 0x1_0000_0000);
            assert_eq!(FtNegFt(42), -42);

            assert_eq!(UFromSz(b"105679abc\0".as_ptr()), 105679);
            assert_eq!(UFromSz(b" 4\0".as_ptr()), 0);
            assert_eq!(UlFromSzHex(b"fF\0".as_ptr() as LPCWSTR), 0xFF);
            assert_eq!(UlFromSzHex(b"0102\0".as_ptr() as LPCWSTR), 0x0102);
            assert_eq!(UlFromSzHex(b"1234\0".as_ptr() as LPCWSTR), 0x1234);
            assert_eq!(UlFromSzHex(b"F\0".as_ptr() as LPCWSTR), 0xF);
            assert_eq!(UlFromSzHex(b"1a2Bz\0".as_ptr() as LPCWSTR), 0x1A2B);
            assert_eq!(IsBadBoundedStringPtr(b"TEST\0".as_ptr(), 4), TRUE);
            assert_eq!(IsBadBoundedStringPtr(b"TEST\0".as_ptr(), 5), FALSE);

            // MNLS_CompareStringW 6-param Win64 ABI (matching CompareStringW)
            let w_abc = strings::to_wide_z("Abc");
            let w_abc_lo = strings::to_wide_z("abc");
            let w_def = strings::to_wide_z("def");
            assert_eq!(MNLS_CompareStringW(0, 0, w_abc.as_ptr(), -1, w_abc.as_ptr(), -1), 2);
            assert_eq!(MNLS_CompareStringW(0, 1, w_abc.as_ptr(), -1, w_abc_lo.as_ptr(), -1), 2);
            assert_eq!(MNLS_CompareStringW(0, 0, w_abc_lo.as_ptr(), -1, w_def.as_ptr(), -1), 1);
            assert_eq!(MNLS_CompareStringW(0, 0, w_def.as_ptr(), -1, w_abc_lo.as_ptr(), -1), 3);

            // SzFindLastCh 2-param Win64 ABI (SzFindLastCh@8)
            let hay = b"ab/cd/ef\0";
            let last_slash = SzFindLastCh(hay.as_ptr(), b'/' as WORD);
            assert_eq!(last_slash as usize - hay.as_ptr() as usize, 5);
            assert!(SzFindLastCh(hay.as_ptr(), b'z' as WORD).is_null());

            // OpenStreamOnFile unaligned out pointer safety
            let mut unaligned_buf = [0u8; std::mem::size_of::<LPVOID>() + 4];
            let unaligned_out = unaligned_buf.as_mut_ptr().add(1) as *mut LPVOID;
            let nonexistent = b"C:\\nonexistent_mapi_stream_test.bin\0";
            let hr_stream = OpenStreamOnFile(
                MAPIAllocateBuffer as *const () as LPVOID,
                MAPIFreeBuffer as *const () as LPVOID,
                0,
                nonexistent.as_ptr() as LPWSTR,
                ptr::null_mut(),
                unaligned_out,
            );
            assert_eq!(hr_stream, S_OK);
            let stream = ptr::read_unaligned(unaligned_out);
            assert!(!stream.is_null());
            assert_eq!(UlRelease(stream), 0);
        }
    }

    #[test]
    fn props_copy_count_compare_and_ipropdata() {
        unsafe {
            let mut s_val = b"Hello MAPI!\0".to_vec();
            let mut p1 = SPropValue { ulPropTag: (0x0037 << 16) | PT_STRING8, dwAlignPad: 0, value: [0; 16] };
            p1.set_ptr0(s_val.as_mut_ptr() as LPVOID);

            let mut p2 = SPropValue { ulPropTag: (0x0E07 << 16) | PT_LONG, dwAlignPad: 0, value: [0; 16] };
            p2.value[0..4].copy_from_slice(&42i32.to_le_bytes());

            let props = [p1, p2];
            let mut cb = 0u32;
            assert_eq!(ScCountProps(2, props.as_ptr(), &mut cb), S_OK);
            assert_eq!(cb as usize, 2 * std::mem::size_of::<SPropValue>() + s_val.len());

            let mut copied_ptr: *mut SPropValue = ptr::null_mut();
            assert_eq!(
                ScDupPropset(
                    2,
                    props.as_ptr(),
                    MAPIAllocateBuffer as *const () as LPVOID,
                    &mut copied_ptr
                ),
                S_OK
            );
            assert!(!copied_ptr.is_null());
            let found = PpropFindProp(copied_ptr, 2, (0x0037 << 16) | PT_UNSPECIFIED);
            assert!(!found.is_null());
            assert_eq!(LPropCompareProp(found, &p1), 0);
            assert_eq!(FPropCompareProp(found, RELOP_EQ, &p1), TRUE);

            let mut needle_s = b"mapi\0".to_vec();
            let mut needle = SPropValue { ulPropTag: PT_STRING8, dwAlignPad: 0, value: [0; 16] };
            needle.set_ptr0(needle_s.as_mut_ptr() as LPVOID);
            assert_eq!(FPropContainsProp(found, &needle, FL_SUBSTRING | FL_IGNORECASE), TRUE);
            MAPIFreeBuffer(copied_ptr as LPVOID);

            // IPropData end-to-end
            let mut iprop: LPVOID = ptr::null_mut();
            assert_eq!(
                CreateIProp(
                    &IID_IMAPIPropData,
                    MAPIAllocateBuffer as *const () as LPVOID,
                    MAPIAllocateMore as *const () as LPVOID,
                    MAPIFreeBuffer as *const () as LPVOID,
                    ptr::null_mut(),
                    &mut iprop
                ),
                S_OK
            );
            assert_eq!(HrSetOneProp(iprop, &p1), S_OK);
            assert_eq!(HrSetOneProp(iprop, &p2), S_OK);
            assert_eq!(FPropExists(iprop, p1.ulPropTag), TRUE);

            let mut got: *mut SPropValue = ptr::null_mut();
            assert_eq!(HrGetOneProp(iprop, p1.ulPropTag, &mut got), S_OK);
            assert!(!got.is_null());
            assert_eq!(LPropCompareProp(got, &p1), 0);
            MAPIFreeBuffer(got as LPVOID);

            let mut missing: *mut SPropValue = ptr::null_mut();
            assert_eq!(HrGetOneProp(iprop, (0x9999 << 16) | PT_LONG, &mut missing), MAPI_E_NOT_FOUND);
            assert!(missing.is_null());
            assert_eq!(UlRelease(iprop), 0);
        }
    }

    #[test]
    fn simple_mapi_session_and_messages() {
        unsafe {
            assert_eq!(ScInitMapiUtil(0), S_OK);
            assert_eq!(ScInitMapiUtil(1), MAPI_E_INVALID_PARAMETER);
            assert_eq!(MAPIInitialize(ptr::null_mut()), S_OK);

            let mut sess: LHANDLE = 0;
            assert_eq!(MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut sess), SUCCESS_SUCCESS);
            assert_ne!(sess, 0);

            let mut subj = b"Test Subject\0".to_vec();
            let mut body = b"Body text\0".to_vec();
            let mut msg = MapiMessage {
                ulReserved: 0,
                _pad0: 0,
                lpszSubject: subj.as_mut_ptr(),
                lpszNoteText: body.as_mut_ptr(),
                lpszMessageType: ptr::null_mut(),
                lpszDateReceived: ptr::null_mut(),
                lpszConversationID: ptr::null_mut(),
                flFlags: 0,
                _pad1: 0,
                lpOriginator: ptr::null_mut(),
                nRecipCount: 0,
                _pad2: 0,
                lpRecips: ptr::null_mut(),
                nFileCount: 0,
                _pad3: 0,
                lpFiles: ptr::null_mut(),
            };
            let mut id_buf = [0u8; 64];
            assert_eq!(MAPISaveMail(sess, 0, &mut msg, 0, 0, id_buf.as_mut_ptr()), SUCCESS_SUCCESS);
            assert!(!strings::from_ansi(id_buf.as_ptr()).is_empty());

            let mut found_id = [0u8; 64];
            assert_eq!(
                MAPIFindNext(sess, 0, ptr::null_mut(), ptr::null_mut(), 0, 0, found_id.as_mut_ptr()),
                SUCCESS_SUCCESS
            );
            assert_eq!(strings::from_ansi(found_id.as_ptr()), strings::from_ansi(id_buf.as_ptr()));

            let mut read_msg: *mut MapiMessage = ptr::null_mut();
            assert_eq!(MAPIReadMail(sess, 0, found_id.as_mut_ptr(), 0, 0, &mut read_msg), SUCCESS_SUCCESS);
            assert!(!read_msg.is_null());
            assert_eq!(strings::from_ansi(ptr::read_unaligned(read_msg).lpszSubject), "Test Subject");
            MAPIFreeBuffer(read_msg as LPVOID);

            assert_eq!(MAPIDeleteMail(sess, 0, found_id.as_mut_ptr(), 0, 0), SUCCESS_SUCCESS);
            assert_eq!(
                MAPIFindNext(sess, 0, ptr::null_mut(), ptr::null_mut(), 0, 0, found_id.as_mut_ptr()),
                MAPI_E_NO_MESSAGES
            );

            let mut recip: *mut MapiRecipDesc = ptr::null_mut();
            let mut addr = b"alice@example.com\0".to_vec();
            assert_eq!(MAPIResolveName(sess, 0, addr.as_mut_ptr(), 0, 0, &mut recip), SUCCESS_SUCCESS);
            assert!(!recip.is_null());
            assert_eq!(strings::from_ansi(ptr::read_unaligned(recip).lpszAddress), "SMTP:alice@example.com");
            MAPIFreeBuffer(recip as LPVOID);

            assert_eq!(MAPILogoff(sess, 0, 0, 0), SUCCESS_SUCCESS);
            MAPIUninitialize();
            DeinitMapiUtil();
        }
    }
}
