//! Historical Basic MAPI (`BMAPI*`) local-mail-state exports for `mapi32.dll`
//! and `mapistub.dll`:
//! - ord 221: `BMAPISaveMail`
//! - ord 222: `BMAPIReadMail`
//! - ord 223: `BMAPIGetReadMail`
//! - ord 224: `BMAPIFindNext`
//! - ord 228: `BMAPIResolveName`
//!
//! Corroborated static Win64 ABI & behavioral evidence:
//! - Retail Windows 10/11 x64 `mapi32.dll` (`1.0.2536.0`):
//!   Win64 parameter register/stack widths and return conventions for ordinals
//!   220..=228 (`BMAPISendMail` RVA `0xc280`, `BMAPISaveMail` RVA `0xc380`,
//!   `BMAPIReadMail` RVA `0xc490`, `BMAPIGetReadMail` RVA `0xc5a0`,
//!   `BMAPIFindNext` RVA `0xc690`, `BMAPIAddress` RVA `0xc790`,
//!   `BMAPIGetAddress` RVA `0xc8b0`, `BMAPIDetails` RVA `0xc980`,
//!   `BMAPIResolveName` RVA `0xca60`).
//! - Retail Windows 10 x64 `msoe.dll` (`10.0.14393.2273`, SHA256
//!   `0b37e1c31ff6f593fdb1dfe77b01a91915c8f56b1a846086df47e97aebe5c6de`,
//!   `msoe.pdb` key `5632B114DED248DDB356271A60C7C0921`):
//!   Exact Win64 `VB_Message` (`0x40`), `VB_Recip` (`0x28`), `VB_File` (`0x28`)
//!   layouts, `SAFEARRAY**` element marshaling (UTF-16 BSTRs inside `SAFEARRAY`
//!   elements vs ANSI byte-BSTRs for direct `BSTR`/`BSTR*` parameters and
//!   top-level `VB_Message`/`VB_Recip` structs), `EncodeID`/`FDecodeID`
//!   EntryID string codec, and MAPI error codes (RVAs `0x36fb0..0x38aaa`).
//!
//! Note on unsupported `BMAPI*` exports intentionally left unresolved:
//! - `BMAPISendMail` (220), `BMAPIAddress` (225), `BMAPIGetAddress` (226), and
//!   `BMAPIDetails` (227) wrap `MAPISendMail`, `MAPIAddress`, and `MAPIDetails`,
//!   which require external mail transport or interactive UI dialogs and return
//!   `MAPI_E_NOT_SUPPORTED` in `mapi32.rs`.

use super::unk98::{CchOfEncoding, EncodeID, FDecodeID};
use super::validation::{readable, string_bytes, writable};
use super::*;
use crate::misc::oleaut32::{
    SafeArrayAccessData, SafeArrayUnaccessData, SysAllocStringByteLen, SysAllocStringLen,
    SysFreeString, SysStringByteLen,
};
use std::collections::HashSet;
use std::mem::{offset_of, size_of};

pub type BSTR = *mut u16;

const MAPI_E_TOO_MANY_RECIPIENTS: ULONG = 10;
const MAPI_E_ATTACHMENT_NOT_FOUND: ULONG = 11;
const MAPI_E_INVALID_RECIPS: ULONG = 25;

const MAPI_PEEK: ULONG = 0x0000_0080;
const MAPI_BODY_AS_FILE: ULONG = 0x0000_0200;

const FADF_AUTO: u16 = 0x0001;
const FADF_STATIC: u16 = 0x0002;
const FADF_EMBEDDED: u16 = 0x0004;
const FADF_HAVEIID: u16 = 0x0040;
const FADF_HAVEVARTYPE: u16 = 0x0080;
const FADF_BSTR: u16 = 0x0100;
const FADF_UNKNOWN: u16 = 0x0200;
const FADF_DISPATCH: u16 = 0x0400;
const FADF_VARIANT: u16 = 0x0800;
const FADF_DATADELETED: u16 = 0x1000;

const FADF_CALLER_STORAGE: u16 = FADF_AUTO | FADF_STATIC | FADF_EMBEDDED;
const FADF_FORBIDDEN_RECORD_FLAGS: u16 = FADF_DATADELETED
    | FADF_BSTR
    | FADF_UNKNOWN
    | FADF_DISPATCH
    | FADF_VARIANT
    | FADF_HAVEVARTYPE
    | FADF_HAVEIID;

const SAFEARRAY_HIDDEN_SIZE: usize = 16;

const MAX_BSTR_BYTES: usize = 16 * 1024 * 1024;
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_UNPACK_BSTR_BYTES: usize = 32 * 1024 * 1024;
const MAX_STORE_BYTES: usize = 64 * 1024 * 1024;
const MAX_RETAINED_HANDLE_BYTES: usize = 32 * 1024 * 1024;
const MAX_RECIPIENTS: usize = 4096;
const MAX_FILES: usize = 4096;
const MAX_MSG_ID_LEN: usize = 512;
const MAX_READ_HANDLES: usize = 4096;
const MAX_EID_BYTES: usize = 1024 * 1024;

// ---------------------------------------------------------------------------
// Verified Win64 Basic MAPI ABI structures (msoe.dll x64)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VbMessage {
    pub ul_reserved: ULONG,
    pub _pad0: ULONG,
    pub subject: BSTR,
    pub note_text: BSTR,
    pub message_type: BSTR,
    pub date_received: BSTR,
    pub conversation_id: BSTR,
    pub fl_flags: ULONG,
    pub n_recip_count: ULONG,
    pub n_file_count: ULONG,
    pub _pad1: ULONG,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VbRecip {
    pub ul_reserved: ULONG,
    pub ul_recip_class: ULONG,
    pub name: BSTR,
    pub address: BSTR,
    pub ul_eid_size: ULONG,
    pub _pad: ULONG,
    pub eid: BSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VbFile {
    pub ul_reserved: ULONG,
    pub fl_flags: ULONG,
    pub n_position: ULONG,
    pub _pad: ULONG,
    pub path_name: BSTR,
    pub file_name: BSTR,
    pub file_type: BSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MapiFileDesc {
    ul_reserved: ULONG,
    fl_flags: ULONG,
    n_position: ULONG,
    _pad: ULONG,
    path_name: LPSTR,
    file_name: LPSTR,
    file_type: LPVOID,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SafeArrayBound {
    c_elements: ULONG,
    l_lbound: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SafeArrayHeader {
    c_dims: u16,
    f_features: u16,
    cb_elements: ULONG,
    c_locks: ULONG,
    _pad: ULONG,
    pv_data: LPVOID,
    bound0: SafeArrayBound,
}

const _: () = {
    assert!(size_of::<VbMessage>() == 0x40);
    assert!(offset_of!(VbMessage, subject) == 0x08);
    assert!(offset_of!(VbMessage, note_text) == 0x10);
    assert!(offset_of!(VbMessage, message_type) == 0x18);
    assert!(offset_of!(VbMessage, date_received) == 0x20);
    assert!(offset_of!(VbMessage, conversation_id) == 0x28);
    assert!(offset_of!(VbMessage, fl_flags) == 0x30);
    assert!(offset_of!(VbMessage, n_recip_count) == 0x34);
    assert!(offset_of!(VbMessage, n_file_count) == 0x38);

    assert!(size_of::<VbRecip>() == 0x28);
    assert!(offset_of!(VbRecip, ul_recip_class) == 0x04);
    assert!(offset_of!(VbRecip, name) == 0x08);
    assert!(offset_of!(VbRecip, address) == 0x10);
    assert!(offset_of!(VbRecip, ul_eid_size) == 0x18);
    assert!(offset_of!(VbRecip, eid) == 0x20);

    assert!(size_of::<VbFile>() == 0x28);
    assert!(offset_of!(VbFile, fl_flags) == 0x04);
    assert!(offset_of!(VbFile, n_position) == 0x08);
    assert!(offset_of!(VbFile, path_name) == 0x10);
    assert!(offset_of!(VbFile, file_name) == 0x18);
    assert!(offset_of!(VbFile, file_type) == 0x20);

    assert!(size_of::<MapiFileDesc>() == 0x28);
    assert!(size_of::<SafeArrayHeader>() == 0x20);
    assert!(offset_of!(SafeArrayHeader, cb_elements) == 0x04);
    assert!(offset_of!(SafeArrayHeader, pv_data) == 0x10);
    assert!(offset_of!(SafeArrayHeader, bound0) == 0x18);
};

// ---------------------------------------------------------------------------
// Bounded span, overlap, and aggregate byte-budget helpers
// ---------------------------------------------------------------------------

fn ranges_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a_start.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_len) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

unsafe fn span_readable(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if addr == 0 || addr.checked_add(len).is_none() || !readable(addr, len) {
        return false;
    }
    if let Some(sz) = crate::heap::size(addr as *mut c_void) {
        if len > sz {
            return false;
        }
    }
    true
}

unsafe fn span_rw(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if addr == 0
        || addr.checked_add(len).is_none()
        || !readable(addr, len)
        || !writable(addr, len)
    {
        return false;
    }
    if let Some(sz) = crate::heap::size(addr as *mut c_void) {
        if len > sz {
            return false;
        }
    }
    true
}

struct ByteBudget {
    used: usize,
    limit: usize,
}

impl ByteBudget {
    fn new(limit: usize) -> Self {
        Self { used: 0, limit }
    }

    fn check(&self, extra: usize) -> Result<(), ULONG> {
        self.used
            .checked_add(extra)
            .filter(|&total| total <= self.limit)
            .map(|_| ())
            .ok_or(MAPI_E_INSUFFICIENT_MEMORY)
    }

    fn reserve(&mut self, extra: usize) -> Result<(), ULONG> {
        let next = self
            .used
            .checked_add(extra)
            .filter(|&total| total <= self.limit)
            .ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
        self.used = next;
        Ok(())
    }
}

fn stored_recip_bytes(r: &mailbox::Recipient) -> usize {
    size_of::<MapiRecipDesc>()
        .saturating_add(r.name.len())
        .saturating_add(r.address.len())
        .saturating_add(r.entry_id.len())
}

fn stored_mail_bytes(m: &mailbox::StoredSimpleMail) -> usize {
    let mut total = size_of::<MapiMessage>()
        .saturating_add(m.id.len())
        .saturating_add(m.subject.len())
        .saturating_add(m.note_text.len())
        .saturating_add(m.msg_type.len())
        .saturating_add(m.date_received.len())
        .saturating_add(m.conversation_id.len());
    if let Some(ref orig) = m.originator {
        total = total.saturating_add(stored_recip_bytes(orig));
    }
    for r in &m.recipients {
        total = total.saturating_add(stored_recip_bytes(r));
    }
    total
}

fn check_store_budget(
    session: LHANDLE,
    existing_id: &[u8],
    incoming_bytes: usize,
) -> Result<(), ULONG> {
    let st = simple_mapi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(session_msgs) = st.sessions.get(&session) else {
        return Err(MAPI_E_INVALID_SESSION);
    };
    let mut current_total = 0usize;
    for msgs in st.sessions.values() {
        for m in msgs {
            current_total = current_total.saturating_add(stored_mail_bytes(m));
        }
    }
    let replaced_bytes = if existing_id.is_empty() {
        0
    } else {
        let Some(existing) = session_msgs.iter().find(|m| m.id == existing_id) else {
            return Err(MAPI_E_INVALID_MESSAGE);
        };
        stored_mail_bytes(existing)
    };
    let projected = current_total
        .saturating_sub(replaced_bytes)
        .checked_add(incoming_bytes)
        .ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
    if projected > MAX_STORE_BYTES {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Bounded 32-bit handle table for BMAPIReadMail -> BMAPIGetReadMail
// ---------------------------------------------------------------------------
//
// Retail `mapi32.dll` (`0xc5b8`) and `msoe.dll` (`0x3727f`) pass the message
// handle to `BMAPIGetReadMail` in 32-bit `ecx` (`ULONG`), while `BMAPIReadMail`
// writes a 64-bit `LHANDLE` slot (`*mut ULONG_PTR`). Storing an opaque 32-bit
// token (zero-extended into `*lplMessage`) avoids 64-bit pointer truncation on
// Win64, prevents forged-pointer dereferences or double-frees, and bounds both
// handle count and aggregate retained heap bytes.

struct ReadHandleEntry {
    buf: usize,
    bytes: usize,
}

struct ReadHandleTable {
    next_id: u32,
    total_bytes: usize,
    entries: HashMap<u32, ReadHandleEntry>,
}

impl Default for ReadHandleTable {
    fn default() -> Self {
        Self {
            next_id: 1,
            total_bytes: 0,
            entries: HashMap::new(),
        }
    }
}

fn read_handles() -> &'static Mutex<ReadHandleTable> {
    static TABLE: OnceLock<Mutex<ReadHandleTable>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(ReadHandleTable::default()))
}

struct OwnedMapiBuffer(LPVOID);

impl Drop for OwnedMapiBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                MAPIFreeBuffer(self.0);
            }
        }
    }
}

unsafe fn retained_mapi_buffer_bytes(root: LPVOID) -> usize {
    if root.is_null() {
        return 0;
    }
    let key = root as usize;
    let children: Vec<usize> = {
        let tbl = alloc_table().lock().unwrap_or_else(|e| e.into_inner());
        tbl.chains.get(&key).cloned().unwrap_or_default()
    };
    let mut total = crate::heap::size(root).unwrap_or(0);
    for child in children {
        total = total.saturating_add(crate::heap::size(child as LPVOID).unwrap_or(0));
    }
    total.max(size_of::<MapiMessage>())
}

fn insert_read_handle(buf: OwnedMapiBuffer, bytes: usize) -> Result<u32, ULONG> {
    let mut table = read_handles().lock().unwrap_or_else(|e| e.into_inner());
    if table.entries.len() >= MAX_READ_HANDLES {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    let next_total = table
        .total_bytes
        .checked_add(bytes)
        .filter(|&t| t <= MAX_RETAINED_HANDLE_BYTES)
        .ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
    let mut id = table.next_id;
    let mut attempts = 0usize;
    while id == 0 || table.entries.contains_key(&id) {
        id = id.wrapping_add(1);
        attempts += 1;
        if attempts > MAX_READ_HANDLES + 2 {
            return Err(MAPI_E_INSUFFICIENT_MEMORY);
        }
    }
    if table.entries.try_reserve(1).is_err() {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    table.next_id = id.wrapping_add(1);
    if table.next_id == 0 {
        table.next_id = 1;
    }
    table.total_bytes = next_total;
    table.entries.insert(
        id,
        ReadHandleEntry {
            buf: buf.0 as usize,
            bytes,
        },
    );
    std::mem::forget(buf);
    Ok(id)
}

fn take_read_handle(token: u32) -> Option<OwnedMapiBuffer> {
    let mut table = read_handles().lock().unwrap_or_else(|e| e.into_inner());
    table.entries.remove(&token).map(|entry| {
        table.total_bytes = table.total_bytes.saturating_sub(entry.bytes);
        OwnedMapiBuffer(entry.buf as LPVOID)
    })
}

// ---------------------------------------------------------------------------
// Safe BSTR ownership, staging, SAFEARRAY, and EntryID helpers
// ---------------------------------------------------------------------------

struct OwnedBstr(BSTR);

impl OwnedBstr {
    fn null() -> Self {
        Self(ptr::null_mut())
    }

    fn as_ptr(&self) -> BSTR {
        self.0
    }

    fn into_raw(self) -> BSTR {
        let p = self.0;
        std::mem::forget(self);
        p
    }
}

impl Drop for OwnedBstr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                SysFreeString(self.0);
            }
        }
    }
}

/// Validates that `bstr` is a live process-heap allocation matching oleaut32's
/// exact BSTR layout (`[u32 byte_len][payload][2 + (byte_len & 1) NUL bytes]`)
/// and returns its backing heap span `(base, alloc_size)`.
unsafe fn freeable_bstr_span(bstr: BSTR) -> Option<(usize, usize)> {
    if bstr.is_null() {
        return None;
    }
    let addr = bstr as usize;
    let base = addr.checked_sub(4)?;
    let alloc_len = crate::heap::size_in(process_heap(), 0, base as *const c_void)?;
    if alloc_len < 6 || !readable(base, alloc_len) || !writable(base, alloc_len) {
        return None;
    }
    let byte_len = ptr::read_unaligned(base as *const u32) as usize;
    let pad = 2 + (byte_len & 1);
    let expected = 4usize.checked_add(byte_len)?.checked_add(pad)?;
    if alloc_len != expected {
        return None;
    }
    for i in 0..pad {
        if ptr::read_unaligned((addr + byte_len + i) as *const u8) != 0 {
            return None;
        }
    }
    Some((base, alloc_len))
}

struct OldBstrSet {
    ptrs: HashSet<usize>,
}

impl OldBstrSet {
    fn new() -> Self {
        Self {
            ptrs: HashSet::new(),
        }
    }

    unsafe fn record(&mut self, bstr: BSTR, protected_spans: &[(usize, usize)]) {
        if let Some((base, len)) = freeable_bstr_span(bstr) {
            if protected_spans
                .iter()
                .all(|&(s, l)| !ranges_overlap(base, len, s, l))
            {
                let addr = bstr as usize;
                if !self.ptrs.contains(&addr) && self.ptrs.try_reserve(1).is_ok() {
                    self.ptrs.insert(addr);
                }
            }
        }
    }

    fn exclude(&mut self, bstr: BSTR) {
        if !bstr.is_null() {
            self.ptrs.remove(&(bstr as usize));
        }
    }

    fn is_empty(&self) -> bool {
        self.ptrs.is_empty()
    }

    unsafe fn free_all(self) {
        for addr in self.ptrs {
            SysFreeString(addr as BSTR);
        }
    }
}

/// Reads an ANSI byte-BSTR (allocated with `SysAllocStringByteLen`), returning
/// `Ok(None)` for NULL or zero-length BSTRs, or a NUL-terminated byte vector.
/// Matches `msoe.dll` `LpstrFromBstrA` (`0x384cc`).
unsafe fn read_bstr_ansi(bstr: BSTR, budget: &mut ByteBudget) -> Result<Option<Vec<u8>>, ULONG> {
    if bstr.is_null() {
        return Ok(None);
    }
    let addr = bstr as usize;
    let Some(base) = addr.checked_sub(4) else {
        return Err(MAPI_E_FAILURE);
    };
    // Every valid BSTR (including a 0-byte BSTR) has a readable 4-byte byte-length
    // prefix at `bstr - 4` followed by at least a 2-byte NUL terminator at `bstr`.
    // Validate both halves before reading `byte_len` so a non-readable `bstr` at a
    // page boundary (where `bstr - 4` lies in a readable preceding page) cannot
    // masquerade as an empty or oversized BSTR.
    if !span_readable(base, 6) {
        return Err(MAPI_E_FAILURE);
    }
    let byte_len = ptr::read_unaligned(base as *const u32) as usize;
    let needed = 4usize.checked_add(byte_len).ok_or(MAPI_E_FAILURE)?;
    if let Some(alloc_sz) = crate::heap::size(base as *mut c_void) {
        if needed > alloc_sz {
            return Err(MAPI_E_FAILURE);
        }
    }
    if byte_len == 0 {
        return Ok(None);
    }
    if addr.checked_add(byte_len).is_none() {
        return Err(MAPI_E_FAILURE);
    }
    if !readable(addr, byte_len.min(MAX_BSTR_BYTES + 1)) {
        return Err(MAPI_E_FAILURE);
    }
    if byte_len > MAX_BSTR_BYTES {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    let alloc_len = byte_len.checked_add(1).ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
    budget.reserve(alloc_len)?;
    let mut out = Vec::new();
    if out.try_reserve_exact(alloc_len).is_err() {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    out.resize(alloc_len, 0);
    ptr::copy_nonoverlapping(bstr.cast::<u8>(), out.as_mut_ptr(), byte_len);
    out[byte_len] = 0;
    Ok(Some(out))
}

/// Reads a UTF-16 Unicode BSTR (used inside `SAFEARRAY` elements) and converts
/// it to a NUL-terminated CP_ACP ANSI byte vector.
/// Matches `msoe.dll` `LpstrFromBstr` (`0x38420`).
unsafe fn read_bstr_wide_to_ansi(
    bstr: BSTR,
    budget: &mut ByteBudget,
) -> Result<Option<Vec<u8>>, ULONG> {
    if bstr.is_null() {
        return Ok(None);
    }
    let addr = bstr as usize;
    let Some(base) = addr.checked_sub(4) else {
        return Err(MAPI_E_FAILURE);
    };
    if !span_readable(base, 6) {
        return Err(MAPI_E_FAILURE);
    }
    let byte_len = ptr::read_unaligned(base as *const u32) as usize;
    let wchar_len = byte_len / 2;
    let wide_bytes = wchar_len.checked_mul(2).ok_or(MAPI_E_FAILURE)?;
    let needed_hdr = 4usize.checked_add(wide_bytes).ok_or(MAPI_E_FAILURE)?;
    if let Some(alloc_sz) = crate::heap::size(base as *mut c_void) {
        if needed_hdr > alloc_sz {
            return Err(MAPI_E_FAILURE);
        }
    }
    if wchar_len == 0 {
        return Ok(None);
    }
    if addr.checked_add(wide_bytes).is_none() {
        return Err(MAPI_E_FAILURE);
    }
    if !readable(addr, wide_bytes.min(MAX_BSTR_BYTES + 2)) {
        return Err(MAPI_E_FAILURE);
    }
    if byte_len > MAX_BSTR_BYTES {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    // Bound temporary UTF-16 scratch buffer before allocating it.
    budget.check(wide_bytes)?;
    let mut wide = Vec::new();
    if wide.try_reserve_exact(wchar_len).is_err() {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    let raw = bstr.cast::<u8>();
    for i in 0..wchar_len {
        let ch = ptr::read_unaligned(raw.add(i * 2).cast::<u16>());
        if ch == 0 {
            break;
        }
        wide.push(ch);
    }
    if wide.is_empty() {
        return Ok(None);
    }
    let needed = WideCharToMultiByte(
        0, // CP_ACP
        0,
        wide.as_ptr(),
        wide.len() as i32,
        ptr::null_mut(),
        0,
        ptr::null(),
        ptr::null_mut(),
    );
    if needed <= 0 || (needed as usize) > MAX_BSTR_BYTES {
        return Err(MAPI_E_FAILURE);
    }
    let out_len = needed as usize;
    let alloc_len = out_len.checked_add(1).ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
    budget.reserve(alloc_len)?;
    let mut out = Vec::new();
    if out.try_reserve_exact(alloc_len).is_err() {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    out.resize(alloc_len, 0);
    let written = WideCharToMultiByte(
        0,
        0,
        wide.as_ptr(),
        wide.len() as i32,
        out.as_mut_ptr(),
        needed,
        ptr::null(),
        ptr::null_mut(),
    );
    if written <= 0 || (written as usize) > out_len {
        return Err(MAPI_E_FAILURE);
    }
    out[written as usize] = 0;
    out.truncate(written as usize + 1);
    Ok(Some(out))
}

/// Allocates an ANSI byte-BSTR from `src` (`SysAllocStringByteLen`), returning
/// an RAII `OwnedBstr` without mutating any caller slot yet.
/// Matches `msoe.dll` `ErrLpstrToBstrA` (`0x38770`).
unsafe fn alloc_bstr_a(src: LPCSTR, budget: &mut ByteBudget) -> Result<OwnedBstr, ULONG> {
    let len = if src.is_null() {
        0
    } else {
        let Some(bytes_with_nul) = string_bytes(src as usize, false) else {
            return Err(MAPI_E_FAILURE);
        };
        bytes_with_nul - 1
    };
    if len > MAX_BSTR_BYTES {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    let bstr_alloc = 4usize
        .checked_add(len)
        .and_then(|v| v.checked_add(2 + (len & 1)))
        .ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
    budget.reserve(bstr_alloc)?;
    let new_bstr = SysAllocStringByteLen(
        if len == 0 { ptr::null() } else { src },
        len as u32,
    );
    if new_bstr.is_null() {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    Ok(OwnedBstr(new_bstr))
}

/// Allocates an ANSI byte-BSTR from `src` when non-NULL, or returns a NULL
/// `OwnedBstr` when `src` is NULL.
unsafe fn alloc_opt_bstr_a(src: LPCSTR, budget: &mut ByteBudget) -> Result<OwnedBstr, ULONG> {
    if src.is_null() {
        Ok(OwnedBstr::null())
    } else {
        alloc_bstr_a(src, budget)
    }
}

/// Converts CP_ACP ANSI `src` into a UTF-16 Unicode BSTR wrapped in `OwnedBstr`.
/// If `src` is NULL, returns `OwnedBstr::null()`.
/// Matches `msoe.dll` `ErrLpstrToBstr` (`0x389bc`).
unsafe fn alloc_bstr_w(src: LPCSTR, budget: &mut ByteBudget) -> Result<OwnedBstr, ULONG> {
    if src.is_null() {
        return Ok(OwnedBstr::null());
    }
    let Some(bytes_with_nul) = string_bytes(src as usize, false) else {
        return Err(MAPI_E_FAILURE);
    };
    let len = bytes_with_nul - 1;
    if len > MAX_BSTR_BYTES {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    let new_bstr = if len == 0 {
        budget.reserve(6)?;
        SysAllocStringLen(ptr::null(), 0)
    } else {
        let needed = MultiByteToWideChar(0, 0, src, len as i32, ptr::null_mut(), 0);
        if needed <= 0 || (needed as usize) > MAX_BSTR_BYTES / 2 {
            return Err(MAPI_E_FAILURE);
        }
        let wide_bytes = (needed as usize)
            .checked_mul(2)
            .ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
        let bstr_alloc = 4usize
            .checked_add(wide_bytes)
            .and_then(|v| v.checked_add(2))
            .ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
        budget.reserve(bstr_alloc)?;
        let mut wide = Vec::new();
        if wide.try_reserve_exact(needed as usize).is_err() {
            return Err(MAPI_E_INSUFFICIENT_MEMORY);
        }
        wide.resize(needed as usize, 0u16);
        let written = MultiByteToWideChar(0, 0, src, len as i32, wide.as_mut_ptr(), needed);
        if written <= 0 || (written as usize) > wide.len() {
            return Err(MAPI_E_FAILURE);
        }
        SysAllocStringLen(wide.as_ptr(), written as u32)
    };
    if new_bstr.is_null() {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    Ok(OwnedBstr(new_bstr))
}

unsafe fn encode_eid_to_ascii(eid: LPVOID, cb: ULONG, budget: &ByteBudget) -> Result<Vec<u8>, ULONG> {
    let n = cb as usize;
    if n == 0 || n > MAX_EID_BYTES || eid.is_null() || !span_readable(eid as usize, n) {
        return Err(MAPI_E_INVALID_RECIPS);
    }
    let cap = CchOfEncoding(cb) as usize;
    if cap == 0 || cap > MAX_BSTR_BYTES {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    budget.check(cap)?;
    let mut buf = Vec::new();
    if buf.try_reserve_exact(cap).is_err() {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    buf.resize(cap, 0u8);
    EncodeID(eid.cast::<u8>(), cb, buf.as_mut_ptr());
    let actual = cstr_len(buf.as_ptr());
    buf.truncate(actual + 1);
    Ok(buf)
}

unsafe fn decode_ascii_to_eid(ascii_nul: &[u8], budget: &mut ByteBudget) -> Result<Vec<u8>, ULONG> {
    let text_len = ascii_nul.iter().position(|&b| b == 0).unwrap_or(ascii_nul.len());
    if text_len == 0 {
        return Ok(Vec::new());
    }
    let cap = (text_len / 4)
        .checked_add(1)
        .and_then(|v| v.checked_mul(3))
        .ok_or(MAPI_E_INVALID_RECIPS)?;
    if cap > MAX_EID_BYTES {
        return Err(MAPI_E_INVALID_RECIPS);
    }
    let alloc_cap = cap.max(4);
    budget.check(alloc_cap)?;
    let mut out = Vec::new();
    if out.try_reserve_exact(alloc_cap).is_err() {
        return Err(MAPI_E_INSUFFICIENT_MEMORY);
    }
    out.resize(alloc_cap, 0u8);
    let mut decoded: ULONG = 0;
    if FDecodeID(ascii_nul.as_ptr(), out.as_mut_ptr(), &mut decoded) == FALSE
        || (decoded as usize) > out.len()
    {
        return Err(MAPI_E_INVALID_RECIPS);
    }
    out.truncate(decoded as usize);
    budget.reserve(out.len())?;
    Ok(out)
}

struct SafeArrayAccess {
    psa: *mut u8,
    data: *mut u8,
    c_elements: usize,
    elem_size: usize,
    desc_start: usize,
    desc_len: usize,
    heap_owned_desc: bool,
    prior_locks: u32,
}

impl Drop for SafeArrayAccess {
    fn drop(&mut self) {
        unsafe {
            let desc_alive = if self.heap_owned_desc {
                crate::heap::size_in(process_heap(), 0, self.desc_start as *const c_void)
                    .is_some_and(|sz| sz >= self.desc_len)
            } else {
                true
            };
            if desc_alive
                && span_rw(self.psa as usize, size_of::<SafeArrayHeader>())
                && ptr::read_unaligned(self.psa.add(8).cast::<u32>()) > self.prior_locks
            {
                let _ = SafeArrayUnaccessData(self.psa);
            }
        }
    }
}

impl SafeArrayAccess {
    fn descriptor_span(&self) -> (usize, usize) {
        (self.desc_start, self.desc_len)
    }

    fn active_data_span(&self, count: usize) -> (usize, usize) {
        (self.data as usize, count.saturating_mul(self.elem_size))
    }

    unsafe fn open(
        ppsa: *mut *mut u8,
        needed: usize,
        elem_size: usize,
        for_write: bool,
        bounds_err: ULONG,
    ) -> Result<Option<Self>, ULONG> {
        if needed == 0 {
            if !ppsa.is_null() && !span_readable(ppsa as usize, size_of::<usize>()) {
                return Err(MAPI_E_FAILURE);
            }
            return Ok(None);
        }
        if ppsa.is_null() || !span_readable(ppsa as usize, size_of::<usize>()) {
            return Err(MAPI_E_FAILURE);
        }
        let psa = ptr::read_unaligned(ppsa);
        if psa.is_null() || !span_rw(psa as usize, size_of::<SafeArrayHeader>()) {
            return Err(MAPI_E_FAILURE);
        }
        let hdr = ptr::read_unaligned(psa.cast::<SafeArrayHeader>());
        if hdr.c_dims != 1
            || hdr.cb_elements as usize != elem_size
            || (hdr.f_features & FADF_FORBIDDEN_RECORD_FLAGS) != 0
            || hdr.c_locks >= u16::MAX as u32
        {
            return Err(MAPI_E_FAILURE);
        }

        let caller_storage = (hdr.f_features & FADF_CALLER_STORAGE) != 0;
        let expected_ole_desc = SAFEARRAY_HIDDEN_SIZE + size_of::<SafeArrayHeader>();
        let (desc_start, desc_len, heap_owned_desc) = if !caller_storage {
            // Standard oleaut32 1D descriptor owns a 16-byte hidden prefix on
            // the process heap. Reject destroyed or forged descriptors.
            let Some(hidden_base) = (psa as usize).checked_sub(SAFEARRAY_HIDDEN_SIZE) else {
                return Err(MAPI_E_FAILURE);
            };
            let Some(alloc_sz) =
                crate::heap::size_in(process_heap(), 0, hidden_base as *const c_void)
            else {
                return Err(MAPI_E_FAILURE);
            };
            if alloc_sz < expected_ole_desc || !readable(hidden_base, alloc_sz) {
                return Err(MAPI_E_FAILURE);
            }
            (hidden_base, alloc_sz, true)
        } else {
            (psa as usize, size_of::<SafeArrayHeader>(), false)
        };

        if ranges_overlap(desc_start, desc_len, ppsa as usize, size_of::<usize>()) {
            return Err(MAPI_E_FAILURE);
        }

        let c_elements = hdr.bound0.c_elements as usize;
        let alloc_bytes = c_elements
            .checked_mul(elem_size)
            .ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;
        let total_bytes = needed
            .checked_mul(elem_size)
            .ok_or(MAPI_E_INSUFFICIENT_MEMORY)?;

        if hdr.pv_data.is_null() || c_elements < needed {
            return Err(bounds_err);
        }

        let data_addr = hdr.pv_data as usize;
        if !caller_storage {
            let Some(data_heap_sz) =
                crate::heap::size_in(process_heap(), 0, hdr.pv_data as *const c_void)
            else {
                return Err(MAPI_E_FAILURE);
            };
            if data_heap_sz < alloc_bytes {
                return Err(MAPI_E_FAILURE);
            }
        } else if let Some(data_heap_sz) = crate::heap::size(hdr.pv_data) {
            if data_heap_sz < alloc_bytes {
                return Err(MAPI_E_FAILURE);
            }
        }

        let data_ok = if for_write {
            span_rw(data_addr, total_bytes)
        } else {
            span_readable(data_addr, total_bytes)
        };
        if !data_ok {
            return Err(MAPI_E_FAILURE);
        }

        if ranges_overlap(data_addr, total_bytes, desc_start, desc_len)
            || (for_write
                && ranges_overlap(data_addr, total_bytes, ppsa as usize, size_of::<usize>()))
        {
            return Err(MAPI_E_FAILURE);
        }

        let mut raw_data: LPVOID = ptr::null_mut();
        if SafeArrayAccessData(psa, &mut raw_data) < 0 {
            return Err(MAPI_E_FAILURE);
        }
        let guard = Self {
            psa,
            data: raw_data.cast::<u8>(),
            c_elements,
            elem_size,
            desc_start,
            desc_len,
            heap_owned_desc,
            prior_locks: hdr.c_locks,
        };
        if raw_data != hdr.pv_data {
            return Err(MAPI_E_FAILURE);
        }
        Ok(Some(guard))
    }
}

struct StagedVbFile {
    ul_reserved: ULONG,
    fl_flags: ULONG,
    n_position: ULONG,
    path_name: OwnedBstr,
    file_name: OwnedBstr,
    file_type: OwnedBstr,
}

struct StagedVbRecip {
    ul_reserved: ULONG,
    ul_recip_class: ULONG,
    name: OwnedBstr,
    address: OwnedBstr,
    ul_eid_size: ULONG,
    eid: OwnedBstr,
}

struct StagedVbMessage {
    ul_reserved: ULONG,
    fl_flags: ULONG,
    n_recip_count: ULONG,
    n_file_count: ULONG,
    subject: OwnedBstr,
    note_text: OwnedBstr,
    message_type: OwnedBstr,
    date_received: OwnedBstr,
    conversation_id: OwnedBstr,
}

fn map_recip_bstr_err(err: ULONG) -> ULONG {
    if err == MAPI_E_INSUFFICIENT_MEMORY {
        MAPI_E_INSUFFICIENT_MEMORY
    } else {
        MAPI_E_INVALID_RECIPS
    }
}

/// Stages one `MapiRecipDesc` into owned BSTRs before any caller memory is
/// mutated. When `wide_bstr` is true (SAFEARRAY element), strings and EntryID
/// are UTF-16 Unicode BSTRs; when false (standalone `VB_Recip` such as
/// `BMAPIResolveName` or `BMAPIGetReadMail` originator), strings and EntryID
/// are ANSI byte-BSTRs while `ul_eid_size` reports the encoded UTF-16 byte
/// length + 2 (matching `msoe.dll` `0x3738d..0x373af` and `0x380d9..0x38132`).
unsafe fn stage_mapi_recip_to_vb(
    src: &MapiRecipDesc,
    wide_bstr: bool,
    force_originator_class: bool,
    budget: &mut ByteBudget,
) -> Result<StagedVbRecip, ULONG> {
    let name = if wide_bstr {
        alloc_bstr_w(src.lpszName, budget).map_err(map_recip_bstr_err)?
    } else if !src.lpszName.is_null() || !force_originator_class {
        alloc_bstr_a(src.lpszName, budget).map_err(map_recip_bstr_err)?
    } else {
        OwnedBstr::null()
    };

    let address = if wide_bstr {
        alloc_bstr_w(src.lpszAddress, budget).map_err(map_recip_bstr_err)?
    } else if !src.lpszAddress.is_null() || !force_originator_class {
        alloc_bstr_a(src.lpszAddress, budget).map_err(map_recip_bstr_err)?
    } else {
        OwnedBstr::null()
    };

    let (ul_eid_size, eid) = if src.ulEIDSize > 0 {
        let encoded = encode_eid_to_ascii(src.lpEntryID, src.ulEIDSize, budget)?;
        if wide_bstr {
            let wide = alloc_bstr_w(encoded.as_ptr(), budget).map_err(map_recip_bstr_err)?;
            let eid_byte_len = SysStringByteLen(wide.as_ptr()).saturating_add(2);
            (eid_byte_len, wide)
        } else {
            // `EncodeID` emits pure ASCII (`0x20..=0x60`) + NUL, so UTF-16 byte
            // length including NUL is exact `encoded.len() * 2`.
            let eid_byte_len = (encoded.len().saturating_mul(2)).min(u32::MAX as usize) as ULONG;
            let ansi = alloc_bstr_a(encoded.as_ptr(), budget).map_err(map_recip_bstr_err)?;
            (eid_byte_len, ansi)
        }
    } else {
        (0, OwnedBstr::null())
    };

    Ok(StagedVbRecip {
        ul_reserved: src.ulReserved,
        ul_recip_class: if force_originator_class {
            0
        } else {
            src.ulRecipClass
        },
        name,
        address,
        ul_eid_size,
        eid,
    })
}

unsafe fn commit_vb_file(staged: StagedVbFile, dst: *mut VbFile) {
    let base = dst.cast::<u8>();
    ptr::write_unaligned(base.cast::<ULONG>(), staged.ul_reserved);
    ptr::write_unaligned(
        base.add(offset_of!(VbFile, fl_flags)).cast::<ULONG>(),
        staged.fl_flags,
    );
    ptr::write_unaligned(
        base.add(offset_of!(VbFile, n_position)).cast::<ULONG>(),
        staged.n_position,
    );
    ptr::write_unaligned(
        base.add(offset_of!(VbFile, path_name)).cast::<BSTR>(),
        staged.path_name.into_raw(),
    );
    ptr::write_unaligned(
        base.add(offset_of!(VbFile, file_name)).cast::<BSTR>(),
        staged.file_name.into_raw(),
    );
    ptr::write_unaligned(
        base.add(offset_of!(VbFile, file_type)).cast::<BSTR>(),
        staged.file_type.into_raw(),
    );
}

unsafe fn commit_vb_recip(staged: StagedVbRecip, dst: *mut VbRecip) {
    let base = dst.cast::<u8>();
    ptr::write_unaligned(base.cast::<ULONG>(), staged.ul_reserved);
    ptr::write_unaligned(
        base.add(offset_of!(VbRecip, ul_recip_class)).cast::<ULONG>(),
        staged.ul_recip_class,
    );
    ptr::write_unaligned(
        base.add(offset_of!(VbRecip, name)).cast::<BSTR>(),
        staged.name.into_raw(),
    );
    ptr::write_unaligned(
        base.add(offset_of!(VbRecip, address)).cast::<BSTR>(),
        staged.address.into_raw(),
    );
    ptr::write_unaligned(
        base.add(offset_of!(VbRecip, ul_eid_size)).cast::<ULONG>(),
        staged.ul_eid_size,
    );
    ptr::write_unaligned(
        base.add(offset_of!(VbRecip, eid)).cast::<BSTR>(),
        staged.eid.into_raw(),
    );
}

unsafe fn commit_vb_msg(staged: StagedVbMessage, dst: *mut VbMessage) {
    let mbase = dst.cast::<u8>();
    ptr::write_unaligned(mbase.cast::<ULONG>(), staged.ul_reserved);
    ptr::write_unaligned(
        mbase.add(offset_of!(VbMessage, fl_flags)).cast::<ULONG>(),
        staged.fl_flags,
    );
    ptr::write_unaligned(
        mbase
            .add(offset_of!(VbMessage, n_recip_count))
            .cast::<ULONG>(),
        staged.n_recip_count,
    );
    ptr::write_unaligned(
        mbase
            .add(offset_of!(VbMessage, n_file_count))
            .cast::<ULONG>(),
        staged.n_file_count,
    );
    ptr::write_unaligned(
        mbase.add(offset_of!(VbMessage, subject)).cast::<BSTR>(),
        staged.subject.into_raw(),
    );
    ptr::write_unaligned(
        mbase.add(offset_of!(VbMessage, note_text)).cast::<BSTR>(),
        staged.note_text.into_raw(),
    );
    ptr::write_unaligned(
        mbase
            .add(offset_of!(VbMessage, message_type))
            .cast::<BSTR>(),
        staged.message_type.into_raw(),
    );
    ptr::write_unaligned(
        mbase
            .add(offset_of!(VbMessage, date_received))
            .cast::<BSTR>(),
        staged.date_received.into_raw(),
    );
    ptr::write_unaligned(
        mbase
            .add(offset_of!(VbMessage, conversation_id))
            .cast::<BSTR>(),
        staged.conversation_id.into_raw(),
    );
}

// ---------------------------------------------------------------------------
// Exported Basic MAPI operations (ordinals 221, 222, 223, 224, 228)
// ---------------------------------------------------------------------------

/// `BMAPISaveMail` (ord 221): converts Visual Basic message, recipient array,
/// file array, and ANSI BSTR message ID into Simple MAPI structures, saves or
/// updates the draft in the process-local session store via `MAPISaveMail`, and
/// writes the assigned ANSI BSTR message ID back to `*pbstr_msg_id`.
pub(crate) unsafe extern "win64" fn BMAPISaveMail(
    session: LHANDLE,
    ui_param: ULONG,
    vb_msg: *mut VbMessage,
    pp_recips: *mut *mut u8,
    pp_files: *mut *mut u8,
    flags: ULONG,
    reserved: ULONG,
    pbstr_msg_id: *mut BSTR,
) -> ULONG {
    if pbstr_msg_id.is_null() || !span_rw(pbstr_msg_id as usize, size_of::<BSTR>()) {
        return MAPI_E_INVALID_MESSAGE;
    }
    let mut budget = ByteBudget::new(MAX_MESSAGE_BYTES);
    let old_id_bstr = ptr::read_unaligned(pbstr_msg_id);
    let existing_id = match read_bstr_ansi(old_id_bstr, &mut budget) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut id_buf = [0u8; MAX_MSG_ID_LEN + 1];
    let mut existing_id_len = 0usize;
    if let Some(id_bytes) = existing_id {
        let text_len = id_bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(id_bytes.len());
        if text_len > MAX_MSG_ID_LEN {
            return MAPI_E_INVALID_MESSAGE;
        }
        id_buf[..text_len].copy_from_slice(&id_bytes[..text_len]);
        id_buf[text_len] = 0;
        existing_id_len = text_len;
    }

    if vb_msg.is_null() || !span_readable(vb_msg as usize, size_of::<VbMessage>()) {
        return MAPI_E_FAILURE;
    }
    let msg_addr = vb_msg as usize;
    let id_slot_addr = pbstr_msg_id as usize;
    let vm_bstr_offsets = [
        offset_of!(VbMessage, subject),
        offset_of!(VbMessage, note_text),
        offset_of!(VbMessage, message_type),
        offset_of!(VbMessage, date_received),
        offset_of!(VbMessage, conversation_id),
    ];
    if ranges_overlap(id_slot_addr, size_of::<BSTR>(), msg_addr, size_of::<VbMessage>())
        && !vm_bstr_offsets
            .iter()
            .any(|&off| msg_addr.wrapping_add(off) == id_slot_addr)
    {
        return MAPI_E_FAILURE;
    }

    let vm = ptr::read_unaligned(vb_msg);
    let n_recips = vm.n_recip_count as usize;
    let n_files = vm.n_file_count as usize;
    if n_recips > MAX_RECIPIENTS {
        return MAPI_E_TOO_MANY_RECIPIENTS;
    }
    if n_files > MAX_FILES {
        return MAPI_E_INSUFFICIENT_MEMORY;
    }

    let mut protected_spans: Vec<(usize, usize)> = vec![
        (id_slot_addr, size_of::<BSTR>()),
        (msg_addr, size_of::<VbMessage>()),
    ];
    let mut retained_inputs: HashSet<usize> = HashSet::new();
    let record_retained = |set: &mut HashSet<usize>, slot_addr: usize, ptr_val: BSTR| {
        if !ptr_val.is_null() && slot_addr != id_slot_addr {
            let key = ptr_val as usize;
            if !set.contains(&key) && set.try_reserve(1).is_ok() {
                set.insert(key);
            }
        }
    };

    let mut owned_strings: Vec<Vec<u8>> = Vec::new();
    let mut owned_eids: Vec<Vec<u8>> = Vec::new();

    // Validate and convert VB_File SAFEARRAY first (matching msoe.dll order).
    let mut mapi_files: Vec<MapiFileDesc> = Vec::new();
    let mut file_indices: Vec<(Option<usize>, Option<usize>, Option<usize>)> = Vec::new();
    {
        let files_sa = match SafeArrayAccess::open(
            pp_files,
            n_files,
            size_of::<VbFile>(),
            false,
            MAPI_E_ATTACHMENT_NOT_FOUND,
        ) {
            Ok(sa) => sa,
            Err(e) => return e,
        };
        if let Some(sa) = files_sa {
            let desc_span = sa.descriptor_span();
            let data_span = sa.active_data_span(n_files);
            if ranges_overlap(id_slot_addr, size_of::<BSTR>(), desc_span.0, desc_span.1)
                || ranges_overlap(id_slot_addr, size_of::<BSTR>(), data_span.0, data_span.1)
            {
                return MAPI_E_FAILURE;
            }
            protected_spans.push(desc_span);
            protected_spans.push(data_span);
            let array_bytes = match n_files.checked_mul(size_of::<MapiFileDesc>()) {
                Some(b) => b,
                None => return MAPI_E_INSUFFICIENT_MEMORY,
            };
            if budget.reserve(array_bytes).is_err()
                || mapi_files.try_reserve_exact(n_files).is_err()
                || file_indices.try_reserve_exact(n_files).is_err()
            {
                return MAPI_E_INSUFFICIENT_MEMORY;
            }
            for i in 0..n_files {
                let elem_addr = (sa.data as usize) + i * size_of::<VbFile>();
                let vf = ptr::read_unaligned((elem_addr as *const u8).cast::<VbFile>());
                record_retained(
                    &mut retained_inputs,
                    elem_addr + offset_of!(VbFile, path_name),
                    vf.path_name,
                );
                record_retained(
                    &mut retained_inputs,
                    elem_addr + offset_of!(VbFile, file_name),
                    vf.file_name,
                );
                record_retained(
                    &mut retained_inputs,
                    elem_addr + offset_of!(VbFile, file_type),
                    vf.file_type,
                );
                let path_idx = match read_bstr_wide_to_ansi(vf.path_name, &mut budget) {
                    Ok(Some(s)) => {
                        owned_strings.push(s);
                        Some(owned_strings.len() - 1)
                    }
                    Ok(None) => None,
                    Err(e) => return e,
                };
                let name_idx = match read_bstr_wide_to_ansi(vf.file_name, &mut budget) {
                    Ok(Some(s)) => {
                        owned_strings.push(s);
                        Some(owned_strings.len() - 1)
                    }
                    Ok(None) => None,
                    Err(e) => return e,
                };
                let type_idx = match read_bstr_wide_to_ansi(vf.file_type, &mut budget) {
                    Ok(Some(s)) => {
                        owned_strings.push(s);
                        Some(owned_strings.len() - 1)
                    }
                    Ok(None) => None,
                    Err(e) => return e,
                };
                file_indices.push((path_idx, name_idx, type_idx));
                mapi_files.push(MapiFileDesc {
                    ul_reserved: vf.ul_reserved,
                    fl_flags: vf.fl_flags,
                    n_position: vf.n_position,
                    _pad: 0,
                    path_name: ptr::null_mut(),
                    file_name: ptr::null_mut(),
                    file_type: ptr::null_mut(),
                });
            }
        }
    }

    // Validate and convert VB_Recip SAFEARRAY (UTF-16 BSTRs + FDecodeID EID).
    let mut mapi_recips: Vec<MapiRecipDesc> = Vec::new();
    let mut recip_indices: Vec<(Option<usize>, Option<usize>, Option<usize>)> = Vec::new();
    {
        let recips_sa = match SafeArrayAccess::open(
            pp_recips,
            n_recips,
            size_of::<VbRecip>(),
            false,
            MAPI_E_INVALID_RECIPS,
        ) {
            Ok(sa) => sa,
            Err(e) => return e,
        };
        if let Some(sa) = recips_sa {
            let desc_span = sa.descriptor_span();
            let data_span = sa.active_data_span(n_recips);
            if ranges_overlap(id_slot_addr, size_of::<BSTR>(), desc_span.0, desc_span.1)
                || ranges_overlap(id_slot_addr, size_of::<BSTR>(), data_span.0, data_span.1)
            {
                return MAPI_E_FAILURE;
            }
            protected_spans.push(desc_span);
            protected_spans.push(data_span);
            let array_bytes = match n_recips.checked_mul(size_of::<MapiRecipDesc>()) {
                Some(b) => b,
                None => return MAPI_E_INSUFFICIENT_MEMORY,
            };
            if budget.reserve(array_bytes).is_err()
                || mapi_recips.try_reserve_exact(n_recips).is_err()
                || recip_indices.try_reserve_exact(n_recips).is_err()
            {
                return MAPI_E_INSUFFICIENT_MEMORY;
            }
            for i in 0..n_recips {
                let elem_addr = (sa.data as usize) + i * size_of::<VbRecip>();
                let vr = ptr::read_unaligned((elem_addr as *const u8).cast::<VbRecip>());
                record_retained(
                    &mut retained_inputs,
                    elem_addr + offset_of!(VbRecip, name),
                    vr.name,
                );
                record_retained(
                    &mut retained_inputs,
                    elem_addr + offset_of!(VbRecip, address),
                    vr.address,
                );
                record_retained(
                    &mut retained_inputs,
                    elem_addr + offset_of!(VbRecip, eid),
                    vr.eid,
                );
                let name_idx = match read_bstr_wide_to_ansi(vr.name, &mut budget) {
                    Ok(Some(s)) => {
                        owned_strings.push(s);
                        Some(owned_strings.len() - 1)
                    }
                    Ok(None) => None,
                    Err(e) => return map_recip_bstr_err(e),
                };
                let addr_idx = match read_bstr_wide_to_ansi(vr.address, &mut budget) {
                    Ok(Some(s)) => {
                        owned_strings.push(s);
                        Some(owned_strings.len() - 1)
                    }
                    Ok(None) => None,
                    Err(e) => return map_recip_bstr_err(e),
                };
                let eid_idx = if vr.ul_eid_size > 0 {
                    if vr.eid.is_null() {
                        return MAPI_E_INVALID_RECIPS;
                    }
                    let encoded = match read_bstr_wide_to_ansi(vr.eid, &mut budget) {
                        Ok(Some(s)) => s,
                        Ok(None) => Vec::new(),
                        Err(e) => return map_recip_bstr_err(e),
                    };
                    if encoded.is_empty() {
                        None
                    } else {
                        let decoded = match decode_ascii_to_eid(&encoded, &mut budget) {
                            Ok(b) => b,
                            Err(e) => return e,
                        };
                        if decoded.is_empty() {
                            None
                        } else {
                            owned_eids.push(decoded);
                            Some(owned_eids.len() - 1)
                        }
                    }
                } else {
                    None
                };
                recip_indices.push((name_idx, addr_idx, eid_idx));
                mapi_recips.push(MapiRecipDesc {
                    ulReserved: vr.ul_reserved,
                    ulRecipClass: vr.ul_recip_class,
                    lpszName: ptr::null_mut(),
                    lpszAddress: ptr::null_mut(),
                    ulEIDSize: 0,
                    _pad: 0,
                    lpEntryID: ptr::null_mut(),
                });
            }
        }
    }

    // Record top-level VB_Message BSTRs for alias preservation, then read them.
    record_retained(
        &mut retained_inputs,
        msg_addr + offset_of!(VbMessage, subject),
        vm.subject,
    );
    record_retained(
        &mut retained_inputs,
        msg_addr + offset_of!(VbMessage, note_text),
        vm.note_text,
    );
    record_retained(
        &mut retained_inputs,
        msg_addr + offset_of!(VbMessage, message_type),
        vm.message_type,
    );
    record_retained(
        &mut retained_inputs,
        msg_addr + offset_of!(VbMessage, date_received),
        vm.date_received,
    );
    record_retained(
        &mut retained_inputs,
        msg_addr + offset_of!(VbMessage, conversation_id),
        vm.conversation_id,
    );

    let subject = match read_bstr_ansi(vm.subject, &mut budget) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let note_text = match read_bstr_ansi(vm.note_text, &mut budget) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let msg_type = match read_bstr_ansi(vm.message_type, &mut budget) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let date_received = match read_bstr_ansi(vm.date_received, &mut budget) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let conv_id = match read_bstr_ansi(vm.conversation_id, &mut budget) {
        Ok(v) => v,
        Err(e) => return e,
    };

    // Materialize stable raw pointers after all backing Vecs stop growing.
    for (file_desc, &(path_idx, name_idx, type_idx)) in mapi_files.iter_mut().zip(&file_indices) {
        if let Some(idx) = path_idx {
            file_desc.path_name = owned_strings[idx].as_mut_ptr();
        }
        if let Some(idx) = name_idx {
            file_desc.file_name = owned_strings[idx].as_mut_ptr();
        }
        if let Some(idx) = type_idx {
            file_desc.file_type = owned_strings[idx].as_mut_ptr().cast();
        }
    }
    for (recip, &(name_idx, addr_idx, eid_idx)) in mapi_recips.iter_mut().zip(&recip_indices) {
        if let Some(idx) = name_idx {
            recip.lpszName = owned_strings[idx].as_mut_ptr();
        }
        if let Some(idx) = addr_idx {
            recip.lpszAddress = owned_strings[idx].as_mut_ptr();
        }
        if let Some(idx) = eid_idx {
            recip.ulEIDSize = owned_eids[idx].len() as ULONG;
            recip.lpEntryID = owned_eids[idx].as_mut_ptr().cast();
        }
    }

    // Enforce aggregate store byte budget before committing to mailbox state
    // (preserving `MAPI_E_NOT_SUPPORTED` / `MAPI_E_INVALID_MESSAGE` /
    // `MAPI_E_INVALID_RECIPS` precedence from `mailbox::StoredSimpleMail::capture`).
    if mapi_files.is_empty() {
        if vm.ul_reserved != 0 {
            return MAPI_E_INVALID_MESSAGE;
        }
        for r in &mapi_recips {
            if r.ulReserved != 0 || !(1..=3).contains(&r.ulRecipClass) {
                return MAPI_E_INVALID_RECIPS;
            }
        }
        let incoming_bytes = size_of::<MapiMessage>().saturating_add(budget.used);
        if let Err(e) = check_store_budget(session, &id_buf[..existing_id_len], incoming_bytes) {
            return e;
        }
    }

    // For an in-place update, pre-allocate the output ID BSTR before mutating
    // the mailbox so the post-save commit cannot fail.
    let mut id_out_budget = ByteBudget::new(MAX_MSG_ID_LEN + 16);
    let prealloc_id = if existing_id_len > 0 && mapi_files.is_empty() {
        match alloc_bstr_a(id_buf.as_ptr(), &mut id_out_budget) {
            Ok(b) => Some(b),
            Err(_) => return MAPI_E_INSUFFICIENT_MEMORY,
        }
    } else {
        None
    };

    let opt_ptr = |opt: &mut Option<Vec<u8>>| -> LPSTR {
        opt.as_mut().map_or(ptr::null_mut(), |v| v.as_mut_ptr())
    };
    let mut subject = subject;
    let mut note_text = note_text;
    let mut msg_type = msg_type;
    let mut date_received = date_received;
    let mut conv_id = conv_id;

    let mut mapi_msg = MapiMessage {
        ulReserved: vm.ul_reserved,
        _pad0: 0,
        lpszSubject: opt_ptr(&mut subject),
        lpszNoteText: opt_ptr(&mut note_text),
        lpszMessageType: opt_ptr(&mut msg_type),
        lpszDateReceived: opt_ptr(&mut date_received),
        lpszConversationID: opt_ptr(&mut conv_id),
        flFlags: vm.fl_flags,
        _pad1: 0,
        lpOriginator: ptr::null_mut(),
        nRecipCount: mapi_recips.len() as ULONG,
        _pad2: 0,
        lpRecips: if mapi_recips.is_empty() {
            ptr::null_mut()
        } else {
            mapi_recips.as_mut_ptr()
        },
        nFileCount: mapi_files.len() as ULONG,
        _pad3: 0,
        lpFiles: if mapi_files.is_empty() {
            ptr::null_mut()
        } else {
            mapi_files.as_mut_ptr().cast()
        },
    };

    let rc = MAPISaveMail(
        session,
        ui_param as ULONG_PTR,
        &mut mapi_msg,
        flags,
        reserved,
        id_buf.as_mut_ptr(),
    );
    if rc != SUCCESS_SUCCESS {
        return rc;
    }

    let new_id_bstr = match prealloc_id {
        Some(b) => b,
        None => match alloc_bstr_a(id_buf.as_ptr(), &mut id_out_budget) {
            Ok(b) => b,
            Err(_) => {
                // Roll back newly inserted draft so failure leaves the mailbox unchanged.
                let _ = MAPIDeleteMail(session, 0, id_buf.as_mut_ptr(), 0, 0);
                return MAPI_E_INSUFFICIENT_MEMORY;
            }
        },
    };

    let mut old_bstrs = OldBstrSet::new();
    old_bstrs.record(old_id_bstr, &protected_spans);
    if retained_inputs.contains(&(old_id_bstr as usize)) {
        old_bstrs.exclude(old_id_bstr);
    }

    ptr::write_unaligned(pbstr_msg_id, new_id_bstr.into_raw());
    old_bstrs.free_all();
    SUCCESS_SUCCESS
}

/// `BMAPIReadMail` (ord 222): reads a message from the local session store via
/// `MAPIReadMail`, returns recipient/file counts, and publishes an opaque
/// 32-bit handle token (zero-extended into `*lpl_message`) to be consumed and
/// freed by `BMAPIGetReadMail`.
pub(crate) unsafe extern "win64" fn BMAPIReadMail(
    lpl_message: *mut ULONG_PTR,
    lpn_recipients: *mut ULONG,
    lpn_files: *mut ULONG,
    session: LHANDLE,
    ui_param: ULONG,
    pbstr_msg_id: *mut BSTR,
    flags: ULONG,
    reserved: ULONG,
) -> ULONG {
    if lpl_message.is_null() || !span_rw(lpl_message as usize, size_of::<ULONG_PTR>()) {
        return MAPI_E_FAILURE;
    }
    if !pbstr_msg_id.is_null()
        && ranges_overlap(
            lpl_message as usize,
            size_of::<ULONG_PTR>(),
            pbstr_msg_id as usize,
            size_of::<BSTR>(),
        )
    {
        return MAPI_E_FAILURE;
    }
    ptr::write_unaligned(lpl_message, 0);
    if lpn_recipients.is_null()
        || !span_rw(lpn_recipients as usize, size_of::<ULONG>())
        || lpn_files.is_null()
        || !span_rw(lpn_files as usize, size_of::<ULONG>())
        || ranges_overlap(
            lpl_message as usize,
            size_of::<ULONG_PTR>(),
            lpn_recipients as usize,
            size_of::<ULONG>(),
        )
        || ranges_overlap(
            lpl_message as usize,
            size_of::<ULONG_PTR>(),
            lpn_files as usize,
            size_of::<ULONG>(),
        )
        || ranges_overlap(
            lpn_recipients as usize,
            size_of::<ULONG>(),
            lpn_files as usize,
            size_of::<ULONG>(),
        )
    {
        return MAPI_E_FAILURE;
    }
    if pbstr_msg_id.is_null() || !span_readable(pbstr_msg_id as usize, size_of::<BSTR>()) {
        return MAPI_E_INVALID_MESSAGE;
    }
    let mut id_budget = ByteBudget::new(MAX_BSTR_BYTES + 1);
    let mut msg_id = match read_bstr_ansi(ptr::read_unaligned(pbstr_msg_id), &mut id_budget) {
        Ok(v) => v,
        Err(_) => return MAPI_E_INVALID_MESSAGE,
    };
    if (flags & MAPI_BODY_AS_FILE) != 0 {
        return MAPI_E_NOT_SUPPORTED;
    }
    let id_ptr = msg_id
        .as_mut()
        .map_or(ptr::null_mut(), |v| v.as_mut_ptr());

    // Read with `MAPI_PEEK` first so a handle-table or retained-byte limit
    // failure rolls back cleanly without prematurely clearing `MAPI_UNREAD`.
    let mut raw_msg: *mut MapiMessage = ptr::null_mut();
    let rc = MAPIReadMail(
        session,
        ui_param as ULONG_PTR,
        id_ptr,
        flags | MAPI_PEEK,
        reserved,
        &mut raw_msg,
    );
    if rc != SUCCESS_SUCCESS {
        return rc;
    }
    if raw_msg.is_null() {
        return MAPI_E_FAILURE;
    }
    let owned = OwnedMapiBuffer(raw_msg.cast());
    let retained_bytes = retained_mapi_buffer_bytes(owned.0);
    let msg = ptr::read_unaligned(raw_msg);
    let token = match insert_read_handle(owned, retained_bytes) {
        Ok(t) => t,
        Err(e) => return e,
    };

    if (flags & MAPI_PEEK) == 0 {
        let id_slice: &[u8] = match &msg_id {
            Some(v) => {
                let text_len = v.iter().position(|&b| b == 0).unwrap_or(v.len());
                &v[..text_len]
            }
            None => &[],
        };
        let mut st = simple_mapi_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(msgs) = st.sessions.get_mut(&session) {
            if let Some(stored) = msgs.iter_mut().find(|m| m.id == id_slice) {
                stored.flags &= !mailbox::UNREAD;
            }
        }
    }

    ptr::write_unaligned(lpn_files, msg.nFileCount);
    ptr::write_unaligned(lpn_recipients, msg.nRecipCount);
    ptr::write_unaligned(lpl_message, token as ULONG_PTR);
    SUCCESS_SUCCESS
}

/// `BMAPIGetReadMail` (ord 223): consumes and frees the message handle returned
/// by `BMAPIReadMail`, unpacking the `VbMessage`, recipient `SAFEARRAY`,
/// file `SAFEARRAY`, and optional originator `VbRecip`. All output buffers are
/// validated and all replacement BSTRs are staged before any caller memory is
/// mutated, preventing partial copyout, duplicate frees, or arbitrary frees.
pub(crate) unsafe extern "win64" fn BMAPIGetReadMail(
    l_message: ULONG,
    vb_msg: *mut VbMessage,
    pp_recips: *mut *mut u8,
    pp_files: *mut *mut u8,
    vb_originator: *mut VbRecip,
) -> ULONG {
    if l_message == 0 {
        return MAPI_E_INSUFFICIENT_MEMORY;
    }
    let Some(owned) = take_read_handle(l_message) else {
        return MAPI_E_INVALID_MESSAGE;
    };
    let msg = ptr::read_unaligned(owned.0.cast::<MapiMessage>());

    let file_count = if !msg.lpFiles.is_null() {
        msg.nFileCount as usize
    } else {
        0
    };
    let recip_count = if !msg.lpRecips.is_null() {
        msg.nRecipCount as usize
    } else {
        0
    };
    if file_count > MAX_FILES || recip_count > MAX_RECIPIENTS {
        return MAPI_E_INSUFFICIENT_MEMORY;
    }

    // Stage 1: Validate and lock ALL output targets before staging or writing.
    let files_sa = if file_count > 0 {
        if !span_readable(msg.lpFiles as usize, file_count * size_of::<MapiFileDesc>()) {
            return MAPI_E_FAILURE;
        }
        match SafeArrayAccess::open(
            pp_files,
            file_count,
            size_of::<VbFile>(),
            true,
            MAPI_E_FAILURE,
        ) {
            Ok(Some(sa)) => Some(sa),
            Ok(None) => return MAPI_E_FAILURE,
            Err(e) => return e,
        }
    } else {
        None
    };

    let recips_sa = if recip_count > 0 {
        if !span_readable(
            msg.lpRecips as usize,
            recip_count * size_of::<MapiRecipDesc>(),
        ) {
            return MAPI_E_INVALID_RECIPS;
        }
        match SafeArrayAccess::open(
            pp_recips,
            recip_count,
            size_of::<VbRecip>(),
            true,
            MAPI_E_INVALID_RECIPS,
        ) {
            Ok(Some(sa)) => Some(sa),
            Ok(None) => return MAPI_E_INVALID_RECIPS,
            Err(e) => return e,
        }
    } else {
        None
    };

    let has_orig = !msg.lpOriginator.is_null();
    if has_orig {
        if !span_readable(msg.lpOriginator as usize, size_of::<MapiRecipDesc>())
            || vb_originator.is_null()
            || !span_rw(vb_originator as usize, size_of::<VbRecip>())
        {
            return MAPI_E_FAILURE;
        }
    }

    if vb_msg.is_null() || !span_rw(vb_msg as usize, size_of::<VbMessage>()) {
        return MAPI_E_FAILURE;
    }

    // Reject overlapping output spans or descriptor aliasing before any writes.
    if let (Some(ref fsa), Some(ref rsa)) = (&files_sa, &recips_sa) {
        if fsa.psa == rsa.psa {
            return MAPI_E_FAILURE;
        }
    }
    let mut write_spans: Vec<(usize, usize)> = Vec::with_capacity(4);
    write_spans.push((vb_msg as usize, size_of::<VbMessage>()));
    if has_orig {
        write_spans.push((vb_originator as usize, size_of::<VbRecip>()));
    }
    if let Some(ref sa) = files_sa {
        write_spans.push(sa.active_data_span(file_count));
    }
    if let Some(ref sa) = recips_sa {
        write_spans.push(sa.active_data_span(recip_count));
    }
    for i in 0..write_spans.len() {
        for j in (i + 1)..write_spans.len() {
            if ranges_overlap(
                write_spans[i].0,
                write_spans[i].1,
                write_spans[j].0,
                write_spans[j].1,
            ) {
                return MAPI_E_FAILURE;
            }
        }
    }
    let mut desc_spans: Vec<(usize, usize)> = Vec::with_capacity(2);
    if let Some(ref sa) = files_sa {
        desc_spans.push(sa.descriptor_span());
    }
    if let Some(ref sa) = recips_sa {
        desc_spans.push(sa.descriptor_span());
    }
    for &(ws, wl) in &write_spans {
        for &(ds, dl) in &desc_spans {
            if ranges_overlap(ws, wl, ds, dl) {
                return MAPI_E_FAILURE;
            }
        }
    }

    // Stage 2: Allocate all replacement BSTRs into owned guards under budget.
    let mut budget = ByteBudget::new(MAX_UNPACK_BSTR_BYTES);

    let mut staged_files: Vec<StagedVbFile> = Vec::new();
    if file_count > 0 {
        if staged_files.try_reserve_exact(file_count).is_err() {
            return MAPI_E_INSUFFICIENT_MEMORY;
        }
        let src_files = msg.lpFiles.cast::<MapiFileDesc>();
        for i in 0..file_count {
            let sf = ptr::read_unaligned(src_files.add(i));
            let path_name = match alloc_bstr_w(sf.path_name, &mut budget) {
                Ok(b) => b,
                Err(MAPI_E_INSUFFICIENT_MEMORY) => return MAPI_E_INSUFFICIENT_MEMORY,
                Err(_) => return MAPI_E_ATTACHMENT_NOT_FOUND,
            };
            let file_name = match alloc_bstr_w(sf.file_name, &mut budget) {
                Ok(b) => b,
                Err(MAPI_E_INSUFFICIENT_MEMORY) => return MAPI_E_INSUFFICIENT_MEMORY,
                Err(_) => return MAPI_E_ATTACHMENT_NOT_FOUND,
            };
            let file_type = match alloc_bstr_w(b"\0".as_ptr(), &mut budget) {
                Ok(b) => b,
                Err(MAPI_E_INSUFFICIENT_MEMORY) => return MAPI_E_INSUFFICIENT_MEMORY,
                Err(_) => return MAPI_E_ATTACHMENT_NOT_FOUND,
            };
            staged_files.push(StagedVbFile {
                ul_reserved: sf.ul_reserved,
                fl_flags: sf.fl_flags,
                n_position: sf.n_position,
                path_name,
                file_name,
                file_type,
            });
        }
    }

    let mut staged_recips: Vec<StagedVbRecip> = Vec::new();
    if recip_count > 0 {
        if staged_recips.try_reserve_exact(recip_count).is_err() {
            return MAPI_E_INSUFFICIENT_MEMORY;
        }
        for i in 0..recip_count {
            let sr = ptr::read_unaligned(msg.lpRecips.add(i));
            match stage_mapi_recip_to_vb(&sr, true, false, &mut budget) {
                Ok(r) => staged_recips.push(r),
                Err(e) => return e,
            }
        }
    }

    let staged_orig = if has_orig {
        let orig = ptr::read_unaligned(msg.lpOriginator);
        match stage_mapi_recip_to_vb(&orig, false, true, &mut budget) {
            Ok(r) => Some(r),
            Err(MAPI_E_INSUFFICIENT_MEMORY) => return MAPI_E_INSUFFICIENT_MEMORY,
            Err(_) => return MAPI_E_FAILURE,
        }
    } else {
        None
    };

    let staged_msg = StagedVbMessage {
        ul_reserved: msg.ulReserved,
        fl_flags: msg.flFlags,
        n_recip_count: msg.nRecipCount,
        n_file_count: msg.nFileCount,
        subject: match alloc_opt_bstr_a(msg.lpszSubject, &mut budget) {
            Ok(b) => b,
            Err(e) => return e,
        },
        note_text: match alloc_opt_bstr_a(msg.lpszNoteText, &mut budget) {
            Ok(b) => b,
            Err(e) => return e,
        },
        message_type: match alloc_opt_bstr_a(msg.lpszMessageType, &mut budget) {
            Ok(b) => b,
            Err(e) => return e,
        },
        date_received: match alloc_opt_bstr_a(msg.lpszDateReceived, &mut budget) {
            Ok(b) => b,
            Err(e) => return e,
        },
        conversation_id: match alloc_opt_bstr_a(msg.lpszConversationID, &mut budget) {
            Ok(b) => b,
            Err(e) => return e,
        },
    };

    // Stage 3: Snapshot unique freeable old BSTRs across all overwritten slots,
    // excluding anything overlapping active spans or still held by untouched slots.
    let mut protected_spans = Vec::with_capacity(write_spans.len() + desc_spans.len());
    protected_spans.extend_from_slice(&write_spans);
    protected_spans.extend_from_slice(&desc_spans);

    let mut old_bstrs = OldBstrSet::new();
    if let Some(ref sa) = files_sa {
        for i in 0..file_count {
            let vf = ptr::read_unaligned(sa.data.add(i * size_of::<VbFile>()).cast::<VbFile>());
            old_bstrs.record(vf.path_name, &protected_spans);
            old_bstrs.record(vf.file_name, &protected_spans);
            old_bstrs.record(vf.file_type, &protected_spans);
        }
    }
    if let Some(ref sa) = recips_sa {
        for i in 0..recip_count {
            let vr = ptr::read_unaligned(sa.data.add(i * size_of::<VbRecip>()).cast::<VbRecip>());
            old_bstrs.record(vr.name, &protected_spans);
            old_bstrs.record(vr.address, &protected_spans);
            old_bstrs.record(vr.eid, &protected_spans);
        }
    }
    if staged_orig.is_some() {
        let old_o = ptr::read_unaligned(vb_originator);
        old_bstrs.record(old_o.name, &protected_spans);
        old_bstrs.record(old_o.address, &protected_spans);
        old_bstrs.record(old_o.eid, &protected_spans);
    }
    {
        let old_m = ptr::read_unaligned(vb_msg);
        old_bstrs.record(old_m.subject, &protected_spans);
        old_bstrs.record(old_m.note_text, &protected_spans);
        old_bstrs.record(old_m.message_type, &protected_spans);
        old_bstrs.record(old_m.date_received, &protected_spans);
        old_bstrs.record(old_m.conversation_id, &protected_spans);
    }

    if !old_bstrs.is_empty() {
        if staged_orig.is_none()
            && !vb_originator.is_null()
            && span_readable(vb_originator as usize, size_of::<VbRecip>())
        {
            let untouched = ptr::read_unaligned(vb_originator);
            old_bstrs.exclude(untouched.name);
            old_bstrs.exclude(untouched.address);
            old_bstrs.exclude(untouched.eid);
        }
        if let Some(ref sa) = files_sa {
            let extra = sa.c_elements.saturating_sub(file_count).min(MAX_FILES);
            if extra > 0 {
                let tail_addr = (sa.data as usize).saturating_add(file_count * size_of::<VbFile>());
                let tail_bytes = extra * size_of::<VbFile>();
                if span_readable(tail_addr, tail_bytes) {
                    for i in file_count..(file_count + extra) {
                        let vf = ptr::read_unaligned(
                            sa.data.add(i * size_of::<VbFile>()).cast::<VbFile>(),
                        );
                        old_bstrs.exclude(vf.path_name);
                        old_bstrs.exclude(vf.file_name);
                        old_bstrs.exclude(vf.file_type);
                    }
                }
            }
        }
        if let Some(ref sa) = recips_sa {
            let extra = sa
                .c_elements
                .saturating_sub(recip_count)
                .min(MAX_RECIPIENTS);
            if extra > 0 {
                let tail_addr =
                    (sa.data as usize).saturating_add(recip_count * size_of::<VbRecip>());
                let tail_bytes = extra * size_of::<VbRecip>();
                if span_readable(tail_addr, tail_bytes) {
                    for i in recip_count..(recip_count + extra) {
                        let vr = ptr::read_unaligned(
                            sa.data.add(i * size_of::<VbRecip>()).cast::<VbRecip>(),
                        );
                        old_bstrs.exclude(vr.name);
                        old_bstrs.exclude(vr.address);
                        old_bstrs.exclude(vr.eid);
                    }
                }
            }
        }
    }

    // Stage 4: Infallible commit to caller buffers while SAFEARRAYs remain locked.
    if let Some(ref sa) = files_sa {
        for (i, sf) in staged_files.into_iter().enumerate() {
            commit_vb_file(sf, sa.data.add(i * size_of::<VbFile>()).cast::<VbFile>());
        }
    }
    if let Some(ref sa) = recips_sa {
        for (i, sr) in staged_recips.into_iter().enumerate() {
            commit_vb_recip(sr, sa.data.add(i * size_of::<VbRecip>()).cast::<VbRecip>());
        }
    }
    if let Some(orig) = staged_orig {
        commit_vb_recip(orig, vb_originator);
    }
    commit_vb_msg(staged_msg, vb_msg);

    // Stage 5: Unlock SAFEARRAY descriptors, then release unique old BSTRs once.
    drop(files_sa);
    drop(recips_sa);
    old_bstrs.free_all();
    SUCCESS_SUCCESS
}

/// `BMAPIFindNext` (ord 224): enumerates message IDs in the local session store
/// via `MAPIFindNext`, converting ANSI BSTR inputs (`*pbstr_msg_type`,
/// `*pbstr_seed_id`) and writing the next message ID as an ANSI BSTR to
/// `*pbstr_msg_id`.
pub(crate) unsafe extern "win64" fn BMAPIFindNext(
    session: LHANDLE,
    ui_param: ULONG,
    pbstr_msg_type: *mut BSTR,
    pbstr_seed_id: *mut BSTR,
    flags: ULONG,
    reserved: ULONG,
    pbstr_msg_id: *mut BSTR,
) -> ULONG {
    if pbstr_msg_id.is_null() || !span_rw(pbstr_msg_id as usize, size_of::<BSTR>()) {
        return MAPI_E_FAILURE;
    }
    let out_addr = pbstr_msg_id as usize;
    if !pbstr_msg_type.is_null()
        && pbstr_msg_type != pbstr_msg_id
        && ranges_overlap(
            pbstr_msg_type as usize,
            size_of::<BSTR>(),
            out_addr,
            size_of::<BSTR>(),
        )
    {
        return MAPI_E_FAILURE;
    }
    if !pbstr_seed_id.is_null()
        && pbstr_seed_id != pbstr_msg_id
        && ranges_overlap(
            pbstr_seed_id as usize,
            size_of::<BSTR>(),
            out_addr,
            size_of::<BSTR>(),
        )
    {
        return MAPI_E_FAILURE;
    }

    let mut budget = ByteBudget::new(MAX_MESSAGE_BYTES);
    let (raw_type_bstr, mut msg_type) = if pbstr_msg_type.is_null() {
        (ptr::null_mut(), None)
    } else {
        if !span_readable(pbstr_msg_type as usize, size_of::<BSTR>()) {
            return MAPI_E_INVALID_MESSAGE;
        }
        let raw = ptr::read_unaligned(pbstr_msg_type);
        match read_bstr_ansi(raw, &mut budget) {
            Ok(v) => (raw, v),
            Err(_) => return MAPI_E_INVALID_MESSAGE,
        }
    };
    let (raw_seed_bstr, mut seed_id) = if pbstr_seed_id.is_null() {
        (ptr::null_mut(), None)
    } else {
        if !span_readable(pbstr_seed_id as usize, size_of::<BSTR>()) {
            return MAPI_E_INVALID_MESSAGE;
        }
        let raw = ptr::read_unaligned(pbstr_seed_id);
        match read_bstr_ansi(raw, &mut budget) {
            Ok(v) => (raw, v),
            Err(_) => return MAPI_E_INVALID_MESSAGE,
        }
    };

    let type_ptr = msg_type
        .as_mut()
        .map_or(ptr::null_mut(), |v| v.as_mut_ptr());
    let seed_ptr = seed_id
        .as_mut()
        .map_or(ptr::null_mut(), |v| v.as_mut_ptr());

    let mut out_buf = [0u8; MAX_MSG_ID_LEN + 1];
    let rc = MAPIFindNext(
        session,
        ui_param as ULONG_PTR,
        type_ptr,
        seed_ptr,
        flags,
        reserved,
        out_buf.as_mut_ptr(),
    );
    if rc != SUCCESS_SUCCESS {
        return rc;
    }

    let mut out_budget = ByteBudget::new(MAX_MSG_ID_LEN + 16);
    let new_bstr = match alloc_bstr_a(out_buf.as_ptr(), &mut out_budget) {
        Ok(b) => b,
        Err(_) => return MAPI_E_INSUFFICIENT_MEMORY,
    };

    let old_bstr = ptr::read_unaligned(pbstr_msg_id);
    let mut protected = Vec::with_capacity(5);
    protected.push((out_addr, size_of::<BSTR>()));
    if !pbstr_msg_type.is_null() {
        protected.push((pbstr_msg_type as usize, size_of::<BSTR>()));
        if pbstr_msg_type != pbstr_msg_id && !raw_type_bstr.is_null() {
            let in_base = (raw_type_bstr as usize).saturating_sub(4);
            let in_len = msg_type
                .as_ref()
                .map_or(6usize, |v| 4usize.saturating_add(v.len()).max(6));
            protected.push((in_base, in_len));
        }
    }
    if !pbstr_seed_id.is_null() {
        protected.push((pbstr_seed_id as usize, size_of::<BSTR>()));
        if pbstr_seed_id != pbstr_msg_id && !raw_seed_bstr.is_null() {
            let in_base = (raw_seed_bstr as usize).saturating_sub(4);
            let in_len = seed_id
                .as_ref()
                .map_or(6usize, |v| 4usize.saturating_add(v.len()).max(6));
            protected.push((in_base, in_len));
        }
    }
    let mut old_bstrs = OldBstrSet::new();
    old_bstrs.record(old_bstr, &protected);
    if !pbstr_msg_type.is_null() && pbstr_msg_type != pbstr_msg_id {
        old_bstrs.exclude(raw_type_bstr);
    }
    if !pbstr_seed_id.is_null() && pbstr_seed_id != pbstr_msg_id {
        old_bstrs.exclude(raw_seed_bstr);
    }

    ptr::write_unaligned(pbstr_msg_id, new_bstr.into_raw());
    old_bstrs.free_all();
    SUCCESS_SUCCESS
}

/// `BMAPIResolveName` (ord 228): resolves a direct ANSI BSTR recipient name via
/// `MAPIResolveName` and unpacks the resulting recipient into `*vb_recip` using
/// ANSI byte-BSTRs.
pub(crate) unsafe extern "win64" fn BMAPIResolveName(
    session: LHANDLE,
    ui_param: ULONG,
    bstr_name: BSTR,
    flags: ULONG,
    reserved: ULONG,
    vb_recip: *mut VbRecip,
) -> ULONG {
    if vb_recip.is_null() || !span_rw(vb_recip as usize, size_of::<VbRecip>()) {
        return MAPI_E_FAILURE;
    }
    let mut in_budget = ByteBudget::new(MAX_BSTR_BYTES + 1);
    let mut name_bytes = match read_bstr_ansi(bstr_name, &mut in_budget) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let name_ptr = name_bytes
        .as_mut()
        .map_or(ptr::null_mut(), |v| v.as_mut_ptr());

    let mut raw_recip: *mut MapiRecipDesc = ptr::null_mut();
    let rc = MAPIResolveName(
        session,
        ui_param as ULONG_PTR,
        name_ptr,
        flags,
        reserved,
        &mut raw_recip,
    );
    if rc != SUCCESS_SUCCESS {
        return rc;
    }
    if raw_recip.is_null() {
        return MAPI_E_FAILURE;
    }
    let owned = OwnedMapiBuffer(raw_recip.cast());
    let rec = ptr::read_unaligned(owned.0.cast::<MapiRecipDesc>());

    let mut out_budget = ByteBudget::new(MAX_UNPACK_BSTR_BYTES);
    let staged = match stage_mapi_recip_to_vb(&rec, false, false, &mut out_budget) {
        Ok(s) => s,
        Err(e) => return e,
    };

    let in_name_span = if bstr_name.is_null() {
        (0usize, 0usize)
    } else {
        let in_base = (bstr_name as usize).saturating_sub(4);
        let in_len = name_bytes
            .as_ref()
            .map_or(6usize, |v| 4usize.saturating_add(v.len()).max(6));
        (in_base, in_len)
    };
    let protected = [(vb_recip as usize, size_of::<VbRecip>()), in_name_span];
    let old_rec = ptr::read_unaligned(vb_recip);
    let mut old_bstrs = OldBstrSet::new();
    old_bstrs.record(old_rec.name, &protected);
    old_bstrs.record(old_rec.address, &protected);
    old_bstrs.record(old_rec.eid, &protected);
    // `bstr_name` is an [in] parameter still owned by the caller.
    old_bstrs.exclude(bstr_name);

    commit_vb_recip(staged, vb_recip);
    old_bstrs.free_all();
    SUCCESS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{HeapCreate, HeapDestroy, HeapSize};
    use crate::misc::oleaut32::{
        SafeArrayAllocData, SafeArrayAllocDescriptor, SafeArrayDestroy, SafeArrayDestroyData,
        SafeArrayDestroyDescriptor, SysAllocString, SysStringLen,
    };

    unsafe fn bstr_a(bytes: &[u8]) -> BSTR {
        SysAllocStringByteLen(
            if bytes.is_empty() {
                ptr::null()
            } else {
                bytes.as_ptr()
            },
            bytes.len() as u32,
        )
    }

    unsafe fn bstr_w(text: &str) -> BSTR {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        wide.push(0);
        SysAllocString(wide.as_ptr())
    }

    unsafe fn read_bstr_a_bytes(b: BSTR) -> Vec<u8> {
        assert!(!b.is_null());
        let n = SysStringByteLen(b) as usize;
        let mut out = vec![0u8; n];
        ptr::copy_nonoverlapping(b.cast::<u8>(), out.as_mut_ptr(), n);
        out
    }

    unsafe fn read_bstr_w_string(b: BSTR) -> String {
        assert!(!b.is_null());
        let n = SysStringLen(b) as usize;
        let mut units = Vec::with_capacity(n);
        for i in 0..n {
            units.push(ptr::read_unaligned(b.cast::<u8>().add(i * 2).cast::<u16>()));
        }
        String::from_utf16(&units).unwrap()
    }

    unsafe fn bstr_is_live(b: BSTR) -> bool {
        freeable_bstr_span(b).is_some()
    }

    unsafe fn free_test_bstr(b: BSTR) {
        if bstr_is_live(b) {
            SysFreeString(b);
        }
    }

    unsafe fn make_record_safearray(elem_size: u32, count: u32) -> *mut u8 {
        let mut psa: *mut u8 = ptr::null_mut();
        assert_eq!(SafeArrayAllocDescriptor(1, &mut psa), S_OK);
        assert!(!psa.is_null());
        ptr::write_unaligned(psa.add(4).cast::<u32>(), elem_size);
        ptr::write_unaligned(psa.add(24).cast::<u32>(), count);
        ptr::write_unaligned(psa.add(28).cast::<i32>(), 0);
        assert_eq!(SafeArrayAllocData(psa), S_OK);
        psa
    }

    unsafe fn free_vb_msg_fields(m: &mut VbMessage) {
        free_test_bstr(m.subject);
        free_test_bstr(m.note_text);
        free_test_bstr(m.message_type);
        free_test_bstr(m.date_received);
        free_test_bstr(m.conversation_id);
        *m = std::mem::zeroed();
    }

    unsafe fn free_vb_recip_fields(r: &mut VbRecip) {
        free_test_bstr(r.name);
        free_test_bstr(r.address);
        free_test_bstr(r.eid);
        *r = std::mem::zeroed();
    }

    #[test]
    fn bmapi_save_find_read_get_roundtrip_with_eid_and_flags() {
        unsafe {
            let mut session: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut session),
                SUCCESS_SUCCESS
            );
            assert_ne!(session, 0);

            // Build recipient SAFEARRAY with 2 recipients, including binary EID encoded via EncodeID.
            let raw_eid: [u8; 6] = [0x01, 0x00, 0xAB, 0xCD, 0xEF, 0x42];
            let mut eid_ascii = vec![0u8; CchOfEncoding(raw_eid.len() as u32) as usize];
            EncodeID(raw_eid.as_ptr(), raw_eid.len() as u32, eid_ascii.as_mut_ptr());
            let eid_str = std::str::from_utf8(&eid_ascii[..cstr_len(eid_ascii.as_ptr())]).unwrap();

            let mut psa_recips = make_record_safearray(size_of::<VbRecip>() as u32, 2);
            let mut rdata: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(psa_recips, &mut rdata), S_OK);
            let recips = rdata.cast::<VbRecip>();
            ptr::write_unaligned(
                recips.add(0),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1, // MAPI_TO
                    name: bstr_w("Alice Local"),
                    address: bstr_w("SMTP:alice@example.invalid"),
                    ul_eid_size: ((eid_str.len() + 1) * 2) as u32,
                    _pad: 0,
                    eid: bstr_w(eid_str),
                },
            );
            ptr::write_unaligned(
                recips.add(1),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 2, // MAPI_CC
                    name: bstr_w("Bob Local"),
                    address: bstr_w("SMTP:bob@example.invalid"),
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            assert_eq!(SafeArrayUnaccessData(psa_recips), S_OK);

            let mut psa_files: *mut u8 = ptr::null_mut();
            let mut msg_in = VbMessage {
                ul_reserved: 0,
                _pad0: 0,
                subject: bstr_a(b"Draft Subject"),
                note_text: bstr_a(b"Body line 1\r\nBody line 2"),
                message_type: bstr_a(b"IPM.Note.Custom"),
                date_received: bstr_a(b"2026/12/14 02:00"),
                conversation_id: bstr_a(b"conv-001"),
                fl_flags: 1, // MAPI_UNREAD
                n_recip_count: 2,
                n_file_count: 0,
                _pad1: 0,
            };
            let mut msg_id: BSTR = ptr::null_mut();
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg_in,
                    &mut psa_recips,
                    &mut psa_files,
                    0,
                    0,
                    &mut msg_id
                ),
                SUCCESS_SUCCESS
            );
            let saved_id = read_bstr_a_bytes(msg_id);
            assert!(saved_id.starts_with(b"MAPI-"));

            // Save a second read message with default type IPM.Note.
            let mut msg2 = VbMessage {
                ul_reserved: 0,
                _pad0: 0,
                subject: bstr_a(b"Second"),
                note_text: bstr_a(b"Read body"),
                message_type: ptr::null_mut(),
                date_received: ptr::null_mut(),
                conversation_id: ptr::null_mut(),
                fl_flags: 0,
                n_recip_count: 0,
                n_file_count: 0,
                _pad1: 0,
            };
            let mut msg_id2: BSTR = bstr_a(b"");
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg2,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id2
                ),
                SUCCESS_SUCCESS
            );
            let saved_id2 = read_bstr_a_bytes(msg_id2);
            assert_ne!(saved_id, saved_id2);

            // BMAPIFindNext: unread filter returns first message only.
            let mut empty_type: BSTR = bstr_a(b"");
            let mut seed: BSTR = ptr::null_mut();
            let mut found: BSTR = ptr::null_mut();
            assert_eq!(
                BMAPIFindNext(session, 0, &mut empty_type, &mut seed, 0x20, 0, &mut found),
                SUCCESS_SUCCESS
            );
            assert_eq!(read_bstr_a_bytes(found), saved_id);
            assert_eq!(
                BMAPIFindNext(session, 0, &mut empty_type, &mut found, 0x20, 0, &mut found),
                MAPI_E_NO_MESSAGES
            );

            // BMAPIFindNext: type filter finds default IPM.Note second message.
            let mut note_type: BSTR = bstr_a(b"ipm.note");
            let mut found2: BSTR = ptr::null_mut();
            assert_eq!(
                BMAPIFindNext(session, 0, &mut note_type, &mut seed, 0, 0, &mut found2),
                SUCCESS_SUCCESS
            );
            assert_eq!(read_bstr_a_bytes(found2), saved_id2);

            // BMAPIReadMail with MAPI_PEEK | MAPI_ENVELOPE_ONLY preserves UNREAD and omits body.
            let mut handle: ULONG_PTR = 0xDEAD_BEEF_CAFE_BABEu64 as ULONG_PTR;
            let mut n_recips: ULONG = 99;
            let mut n_files: ULONG = 99;
            assert_eq!(
                BMAPIReadMail(
                    &mut handle,
                    &mut n_recips,
                    &mut n_files,
                    session,
                    0,
                    &mut msg_id,
                    0x40 | 0x80,
                    0
                ),
                SUCCESS_SUCCESS
            );
            assert!(handle != 0 && handle <= u32::MAX as usize);
            assert_eq!(n_recips, 2);
            assert_eq!(n_files, 0);

            let mut out_recips_sa = make_record_safearray(size_of::<VbRecip>() as u32, 2);
            let mut out_msg: VbMessage = std::mem::zeroed();
            let mut out_orig: VbRecip = std::mem::zeroed();
            assert_eq!(
                BMAPIGetReadMail(
                    handle as u32,
                    &mut out_msg,
                    &mut out_recips_sa,
                    ptr::null_mut(),
                    &mut out_orig
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(read_bstr_a_bytes(out_msg.subject), b"Draft Subject");
            assert!(out_msg.note_text.is_null());
            assert_eq!(read_bstr_a_bytes(out_msg.message_type), b"IPM.Note.Custom");
            assert_eq!(read_bstr_a_bytes(out_msg.date_received), b"2026/12/14 02:00");
            assert_eq!(read_bstr_a_bytes(out_msg.conversation_id), b"conv-001");
            assert_eq!(out_msg.fl_flags, 1);
            assert_eq!(out_msg.n_recip_count, 2);

            // Verify recipient SAFEARRAY round-trip including decoded EntryID.
            let mut out_rdata: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(out_recips_sa, &mut out_rdata), S_OK);
            let r0 = ptr::read_unaligned(out_rdata.cast::<VbRecip>().add(0));
            let r1 = ptr::read_unaligned(out_rdata.cast::<VbRecip>().add(1));
            assert_eq!(r0.ul_recip_class, 1);
            assert_eq!(read_bstr_w_string(r0.name), "Alice Local");
            assert_eq!(read_bstr_w_string(r0.address), "SMTP:alice@example.invalid");
            assert_eq!(read_bstr_w_string(r0.eid), eid_str);
            assert_eq!(r0.ul_eid_size, ((eid_str.len() + 1) * 2) as u32);
            assert_eq!(r1.ul_recip_class, 2);
            assert_eq!(read_bstr_w_string(r1.name), "Bob Local");
            assert_eq!(read_bstr_w_string(r1.address), "SMTP:bob@example.invalid");
            assert_eq!(r1.ul_eid_size, 0);
            assert!(r1.eid.is_null());
            let mut r0_mut = r0;
            let mut r1_mut = r1;
            free_vb_recip_fields(&mut r0_mut);
            free_vb_recip_fields(&mut r1_mut);
            assert_eq!(SafeArrayUnaccessData(out_recips_sa), S_OK);
            assert_eq!(SafeArrayDestroy(out_recips_sa), S_OK);
            free_vb_msg_fields(&mut out_msg);

            // Second BMAPIGetReadMail on already-consumed handle fails cleanly.
            assert_eq!(
                BMAPIGetReadMail(
                    handle as u32,
                    &mut out_msg,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                MAPI_E_INVALID_MESSAGE
            );

            // Normal BMAPIReadMail (no PEEK) clears UNREAD and returns full body.
            let mut handle2: ULONG_PTR = 0;
            assert_eq!(
                BMAPIReadMail(
                    &mut handle2,
                    &mut n_recips,
                    &mut n_files,
                    session,
                    0,
                    &mut msg_id,
                    0,
                    0
                ),
                SUCCESS_SUCCESS
            );
            let mut out_recips_sa2 = make_record_safearray(size_of::<VbRecip>() as u32, 2);
            assert_eq!(
                BMAPIGetReadMail(
                    handle2 as u32,
                    &mut out_msg,
                    &mut out_recips_sa2,
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(
                read_bstr_a_bytes(out_msg.note_text),
                b"Body line 1\r\nBody line 2"
            );
            assert_eq!(
                BMAPIFindNext(session, 0, &mut empty_type, &mut seed, 0x20, 0, &mut found),
                MAPI_E_NO_MESSAGES
            );

            // In-place update via BMAPISaveMail preserves message ID.
            let mut updated = VbMessage {
                ul_reserved: 0,
                _pad0: 0,
                subject: bstr_a(b"Updated Subject"),
                note_text: bstr_a(b"Updated Body"),
                message_type: bstr_a(b"IPM.Note"),
                date_received: ptr::null_mut(),
                conversation_id: ptr::null_mut(),
                fl_flags: 0,
                n_recip_count: 0,
                n_file_count: 0,
                _pad1: 0,
            };
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut updated,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(read_bstr_a_bytes(msg_id), saved_id);

            // Cleanup.
            assert_eq!(SafeArrayAccessData(psa_recips, &mut rdata), S_OK);
            for i in 0..2 {
                let mut r = ptr::read_unaligned(rdata.cast::<VbRecip>().add(i));
                free_vb_recip_fields(&mut r);
            }
            assert_eq!(SafeArrayUnaccessData(psa_recips), S_OK);
            assert_eq!(SafeArrayDestroy(psa_recips), S_OK);
            assert_eq!(SafeArrayAccessData(out_recips_sa2, &mut out_rdata), S_OK);
            for i in 0..2 {
                let mut r = ptr::read_unaligned(out_rdata.cast::<VbRecip>().add(i));
                free_vb_recip_fields(&mut r);
            }
            assert_eq!(SafeArrayUnaccessData(out_recips_sa2), S_OK);
            assert_eq!(SafeArrayDestroy(out_recips_sa2), S_OK);
            free_vb_msg_fields(&mut msg_in);
            free_vb_msg_fields(&mut msg2);
            free_vb_msg_fields(&mut updated);
            free_vb_msg_fields(&mut out_msg);
            free_test_bstr(msg_id);
            free_test_bstr(msg_id2);
            free_test_bstr(empty_type);
            free_test_bstr(note_type);
            free_test_bstr(found);
            free_test_bstr(found2);
            assert_eq!(MAPILogoff(session, 0, 0, 0), SUCCESS_SUCCESS);
        }
    }

    #[test]
    fn bmapi_get_read_mail_unpacks_originator_with_eid_and_unaligned_structs() {
        unsafe {
            let mut session: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut session),
                SUCCESS_SUCCESS
            );
            let mut orig_name = b"Sender Name\0".to_vec();
            let mut orig_addr = b"SMTP:sender@example.invalid\0".to_vec();
            let mut orig_eid = [0xDEu8, 0xAD, 0xBE, 0xEF];
            let mut orig = MapiRecipDesc {
                ulReserved: 0,
                ulRecipClass: 0, // MAPI_ORIG
                lpszName: orig_name.as_mut_ptr(),
                lpszAddress: orig_addr.as_mut_ptr(),
                ulEIDSize: orig_eid.len() as u32,
                _pad: 0,
                lpEntryID: orig_eid.as_mut_ptr().cast(),
            };
            let mut subj = b"Orig Test\0".to_vec();
            let mut body = b"Originator body\0".to_vec();
            let mut m = MapiMessage {
                ulReserved: 0,
                _pad0: 0,
                lpszSubject: subj.as_mut_ptr(),
                lpszNoteText: body.as_mut_ptr(),
                lpszMessageType: ptr::null_mut(),
                lpszDateReceived: ptr::null_mut(),
                lpszConversationID: ptr::null_mut(),
                flFlags: 0,
                _pad1: 0,
                lpOriginator: &mut orig,
                nRecipCount: 0,
                _pad2: 0,
                lpRecips: ptr::null_mut(),
                nFileCount: 0,
                _pad3: 0,
                lpFiles: ptr::null_mut(),
            };
            let mut raw_id = [0u8; 64];
            assert_eq!(
                MAPISaveMail(session, 0, &mut m, 0, 0, raw_id.as_mut_ptr()),
                SUCCESS_SUCCESS
            );

            let mut bstr_id = bstr_a(&raw_id[..cstr_len(raw_id.as_ptr())]);
            // Use intentionally misaligned (+1 byte) out-buffers.
            let mut unaligned_handle = [0u8; size_of::<ULONG_PTR>() + 1];
            let mut unaligned_nrec = [0u8; size_of::<ULONG>() + 1];
            let mut unaligned_nfil = [0u8; size_of::<ULONG>() + 1];
            assert_eq!(
                BMAPIReadMail(
                    unaligned_handle.as_mut_ptr().add(1).cast(),
                    unaligned_nrec.as_mut_ptr().add(1).cast(),
                    unaligned_nfil.as_mut_ptr().add(1).cast(),
                    session,
                    0,
                    &mut bstr_id,
                    0,
                    0
                ),
                SUCCESS_SUCCESS
            );
            let tok = ptr::read_unaligned(unaligned_handle.as_ptr().add(1).cast::<ULONG_PTR>());
            assert_ne!(tok, 0);

            let mut unaligned_msg = [0u8; size_of::<VbMessage>() + 1];
            let mut unaligned_orig = [0u8; size_of::<VbRecip>() + 1];
            assert_eq!(
                BMAPIGetReadMail(
                    tok as u32,
                    unaligned_msg.as_mut_ptr().add(1).cast(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    unaligned_orig.as_mut_ptr().add(1).cast()
                ),
                SUCCESS_SUCCESS
            );
            let mut got_msg = ptr::read_unaligned(unaligned_msg.as_ptr().add(1).cast::<VbMessage>());
            let mut got_orig = ptr::read_unaligned(unaligned_orig.as_ptr().add(1).cast::<VbRecip>());
            assert_eq!(read_bstr_a_bytes(got_msg.subject), b"Orig Test");
            assert_eq!(read_bstr_a_bytes(got_msg.note_text), b"Originator body");
            assert_eq!(got_orig.ul_recip_class, 0);
            assert_eq!(read_bstr_a_bytes(got_orig.name), b"Sender Name");
            assert_eq!(
                read_bstr_a_bytes(got_orig.address),
                b"SMTP:sender@example.invalid"
            );
            // Originator EID is ANSI byte-BSTR encoded with EncodeID.
            let mut enc_eid = read_bstr_a_bytes(got_orig.eid);
            enc_eid.push(0);
            let mut dec_buf = [0u8; 16];
            let mut dec_len: ULONG = 0;
            assert_ne!(
                FDecodeID(enc_eid.as_ptr(), dec_buf.as_mut_ptr(), &mut dec_len),
                FALSE
            );
            assert_eq!(&dec_buf[..dec_len as usize], &orig_eid);
            assert_eq!(got_orig.ul_eid_size, (enc_eid.len() * 2) as u32);

            free_vb_msg_fields(&mut got_msg);
            free_vb_recip_fields(&mut got_orig);
            free_test_bstr(bstr_id);
            assert_eq!(MAPILogoff(session, 0, 0, 0), SUCCESS_SUCCESS);
        }
    }

    #[test]
    fn bmapi_resolve_name_positive_and_negative() {
        unsafe {
            let b_addr = bstr_a(b"user@example.invalid");
            let mut recip: VbRecip = std::mem::zeroed();
            assert_eq!(
                BMAPIResolveName(0, 0, b_addr, 0, 0, &mut recip),
                SUCCESS_SUCCESS
            );
            assert_eq!(recip.ul_recip_class, 1);
            assert_eq!(read_bstr_a_bytes(recip.name), b"user@example.invalid");
            assert_eq!(
                read_bstr_a_bytes(recip.address),
                b"SMTP:user@example.invalid"
            );
            assert_eq!(recip.ul_eid_size, 0);

            // Reusing the same VbRecip replaces and frees prior BSTRs cleanly.
            let b_prefixed = bstr_a(b"SMTP:second@example.invalid");
            assert_eq!(
                BMAPIResolveName(0, 0, b_prefixed, 0, 0, &mut recip),
                SUCCESS_SUCCESS
            );
            assert_eq!(
                read_bstr_a_bytes(recip.address),
                b"SMTP:second@example.invalid"
            );

            // Non-SMTP / empty / null names return MAPI_E_UNKNOWN_RECIPIENT
            // and leave existing VbRecip fields untouched.
            let prev_name = recip.name;
            let prev_addr = recip.address;
            let b_unknown = bstr_a(b"no-at-sign");
            assert_eq!(
                BMAPIResolveName(0, 0, b_unknown, 0, 0, &mut recip),
                MAPI_E_UNKNOWN_RECIPIENT
            );
            assert_eq!(recip.name, prev_name);
            assert_eq!(recip.address, prev_addr);
            assert!(bstr_is_live(prev_name) && bstr_is_live(prev_addr));
            assert_eq!(
                BMAPIResolveName(0, 0, ptr::null_mut(), 0, 0, &mut recip),
                MAPI_E_UNKNOWN_RECIPIENT
            );
            assert_eq!(
                BMAPIResolveName(0, 0, b_addr, 0, 0, ptr::null_mut()),
                MAPI_E_FAILURE
            );

            free_vb_recip_fields(&mut recip);
            free_test_bstr(b_addr);
            free_test_bstr(b_prefixed);
            free_test_bstr(b_unknown);
        }
    }

    #[test]
    fn bmapi_negative_validation_and_bounds() {
        unsafe {
            let mut session: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut session),
                SUCCESS_SUCCESS
            );

            // Null / invalid pointers.
            let mut msg_id: BSTR = ptr::null_mut();
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_FAILURE
            );
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    ptr::null_mut()
                ),
                MAPI_E_INVALID_MESSAGE
            );

            // Too many recipients rejected before allocation.
            let mut huge_msg: VbMessage = std::mem::zeroed();
            huge_msg.n_recip_count = (MAX_RECIPIENTS as u32) + 1;
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut huge_msg,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_TOO_MANY_RECIPIENTS
            );

            // Undersized recipient SAFEARRAY returns MAPI_E_INVALID_RECIPS.
            let mut small_sa = make_record_safearray(size_of::<VbRecip>() as u32, 1);
            let mut two_recips: VbMessage = std::mem::zeroed();
            two_recips.n_recip_count = 2;
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut two_recips,
                    &mut small_sa,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_INVALID_RECIPS
            );
            assert_eq!(SafeArrayDestroy(small_sa), S_OK);

            // Attachments are rejected cleanly with MAPI_E_NOT_SUPPORTED (valid SA) or
            // MAPI_E_ATTACHMENT_NOT_FOUND (undersized SA).
            let mut file_sa_small = make_record_safearray(size_of::<VbFile>() as u32, 0);
            let mut with_file: VbMessage = std::mem::zeroed();
            with_file.n_file_count = 1;
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut with_file,
                    ptr::null_mut(),
                    &mut file_sa_small,
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_ATTACHMENT_NOT_FOUND
            );
            assert_eq!(SafeArrayDestroy(file_sa_small), S_OK);

            let mut file_sa_ok = make_record_safearray(size_of::<VbFile>() as u32, 1);
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut with_file,
                    ptr::null_mut(),
                    &mut file_sa_ok,
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_NOT_SUPPORTED
            );
            assert_eq!(SafeArrayDestroy(file_sa_ok), S_OK);

            // BMAPIGetReadMail(0, ...) returns MAPI_E_INSUFFICIENT_MEMORY.
            let mut out_msg: VbMessage = std::mem::zeroed();
            assert_eq!(
                BMAPIGetReadMail(
                    0,
                    &mut out_msg,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                MAPI_E_INSUFFICIENT_MEMORY
            );
            // Forged handle returns MAPI_E_INVALID_MESSAGE.
            assert_eq!(
                BMAPIGetReadMail(
                    0x7FFF_0001,
                    &mut out_msg,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                MAPI_E_INVALID_MESSAGE
            );

            // Invalid session on BMAPIFindNext and BMAPIReadMail.
            let mut out_id: BSTR = ptr::null_mut();
            assert_eq!(
                BMAPIFindNext(0, 0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut out_id),
                MAPI_E_INVALID_SESSION
            );
            let mut bad_handle: ULONG_PTR = 0x1234;
            let mut nr: ULONG = 0;
            let mut nf: ULONG = 0;
            let mut missing_id = bstr_a(b"MAPI-99999999");
            assert_eq!(
                BMAPIReadMail(
                    &mut bad_handle,
                    &mut nr,
                    &mut nf,
                    session,
                    0,
                    &mut missing_id,
                    0,
                    0
                ),
                MAPI_E_INVALID_MESSAGE
            );
            assert_eq!(bad_handle, 0);
            assert_eq!(
                BMAPIReadMail(
                    &mut bad_handle,
                    &mut nr,
                    &mut nf,
                    session,
                    0,
                    &mut missing_id,
                    0x200,
                    0
                ),
                MAPI_E_NOT_SUPPORTED
            );
            // Invalid FDecodeID EID string in VB_Recip returns MAPI_E_INVALID_RECIPS.
            let mut bad_eid_sa = make_record_safearray(size_of::<VbRecip>() as u32, 1);
            let mut raw_ptr: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(bad_eid_sa, &mut raw_ptr), S_OK);
            let bad_eid_bstr = bstr_w("\x7fINVALID");
            ptr::write_unaligned(
                raw_ptr.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1,
                    name: ptr::null_mut(),
                    address: ptr::null_mut(),
                    ul_eid_size: 16,
                    _pad: 0,
                    eid: bad_eid_bstr,
                },
            );
            assert_eq!(SafeArrayUnaccessData(bad_eid_sa), S_OK);
            let mut one_recip: VbMessage = std::mem::zeroed();
            one_recip.n_recip_count = 1;
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut one_recip,
                    &mut bad_eid_sa,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_INVALID_RECIPS
            );
            free_test_bstr(bad_eid_bstr);
            assert_eq!(SafeArrayDestroy(bad_eid_sa), S_OK);

            // BMAPIGetReadMail still consumes & frees handle on failure (undersized SAFEARRAY).
            let mut ok_recip_sa = make_record_safearray(size_of::<VbRecip>() as u32, 1);
            assert_eq!(SafeArrayAccessData(ok_recip_sa, &mut raw_ptr), S_OK);
            let ok_name = bstr_w("One");
            let ok_addr = bstr_w("SMTP:one@example.invalid");
            ptr::write_unaligned(
                raw_ptr.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1,
                    name: ok_name,
                    address: ok_addr,
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            assert_eq!(SafeArrayUnaccessData(ok_recip_sa), S_OK);
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut one_recip,
                    &mut ok_recip_sa,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                SUCCESS_SUCCESS
            );
            let mut tok: ULONG_PTR = 0;
            let mut nr2: ULONG = 0;
            let mut nf2: ULONG = 0;
            assert_eq!(
                BMAPIReadMail(&mut tok, &mut nr2, &mut nf2, session, 0, &mut msg_id, 0, 0),
                SUCCESS_SUCCESS
            );
            assert_eq!(nr2, 1);
            let mut empty_sa = make_record_safearray(size_of::<VbRecip>() as u32, 0);
            assert_eq!(
                BMAPIGetReadMail(
                    tok as u32,
                    &mut out_msg,
                    &mut empty_sa,
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                MAPI_E_INVALID_RECIPS
            );
            // Handle was consumed and freed even on error.
            assert_eq!(
                BMAPIGetReadMail(
                    tok as u32,
                    &mut out_msg,
                    &mut ok_recip_sa,
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                MAPI_E_INVALID_MESSAGE
            );
            free_test_bstr(ok_name);
            free_test_bstr(ok_addr);
            free_test_bstr(msg_id);
            assert_eq!(SafeArrayDestroy(empty_sa), S_OK);
            assert_eq!(SafeArrayDestroy(ok_recip_sa), S_OK);

            free_test_bstr(missing_id);
            assert_eq!(MAPILogoff(session, 0, 0, 0), SUCCESS_SUCCESS);
        }
    }

    #[test]
    fn bmapi_bstr_ownership_no_arbitrary_free_duplicates_and_aliases() {
        unsafe {
            // 1. No arbitrary frees: stack buffer, private heap block, and
            //    mismatched-size process heap block must NEVER be freed.
            let mut stack_fake = [0u8; 16];
            stack_fake[0..4].copy_from_slice(&4u32.to_le_bytes());
            stack_fake[4..8].copy_from_slice(b"STAK");
            let fake_stack_bstr = stack_fake.as_mut_ptr().add(4).cast::<u16>();

            let priv_heap = HeapCreate(0, 0, 0);
            assert!(!priv_heap.is_null());
            let priv_block = HeapAlloc(priv_heap, 0, 10).cast::<u8>();
            assert!(!priv_block.is_null());
            ptr::write_bytes(priv_block, 0, 10);
            ptr::write_unaligned(priv_block.cast::<u32>(), 4);
            ptr::copy_nonoverlapping(b"PRIV".as_ptr(), priv_block.add(4), 4);
            let fake_priv_bstr = priv_block.add(4).cast::<u16>();

            let proc_block = HeapAlloc(process_heap(), 0, 64).cast::<u8>();
            assert!(!proc_block.is_null());
            ptr::write_bytes(proc_block, 0, 64);
            ptr::write_unaligned(proc_block.cast::<u32>(), 4);
            ptr::copy_nonoverlapping(b"PROC".as_ptr(), proc_block.add(4), 4);
            let fake_proc_bstr = proc_block.add(4).cast::<u16>();

            let in_name = bstr_a(b"owner@example.invalid");
            let mut rec = VbRecip {
                ul_reserved: 0,
                ul_recip_class: 0,
                name: fake_stack_bstr,
                address: fake_priv_bstr,
                eid: fake_proc_bstr,
                ul_eid_size: 0,
                _pad: 0,
            };
            assert_eq!(
                BMAPIResolveName(0, 0, in_name, 0, 0, &mut rec),
                SUCCESS_SUCCESS
            );
            assert_eq!(&stack_fake[4..8], b"STAK");
            assert_eq!(HeapSize(priv_heap, 0, priv_block.cast()), 10);
            assert_eq!(crate::heap::size(proc_block.cast()), Some(64));
            assert_eq!(read_bstr_a_bytes(rec.name), b"owner@example.invalid");
            assert_eq!(
                read_bstr_a_bytes(rec.address),
                b"SMTP:owner@example.invalid"
            );
            assert!(rec.eid.is_null());
            free_vb_recip_fields(&mut rec);
            assert_ne!(HeapFree(priv_heap, 0, priv_block.cast()), FALSE);
            assert_ne!(HeapDestroy(priv_heap), FALSE);
            assert_ne!(HeapFree(process_heap(), 0, proc_block.cast()), FALSE);

            // 2. Duplicate old BSTR pointers in the same struct are freed once,
            //    after all new BSTRs are allocated (no double-free / UAF).
            let dup = bstr_a(b"duplicate-slot");
            rec.name = dup;
            rec.address = dup;
            rec.eid = dup;
            assert_eq!(
                BMAPIResolveName(0, 0, in_name, 0, 0, &mut rec),
                SUCCESS_SUCCESS
            );
            assert!(bstr_is_live(rec.name) && bstr_is_live(rec.address));
            assert_ne!(rec.name, rec.address);
            assert_eq!(read_bstr_a_bytes(rec.name), b"owner@example.invalid");
            assert_eq!(
                read_bstr_a_bytes(rec.address),
                b"SMTP:owner@example.invalid"
            );
            assert!(!bstr_is_live(dup));
            free_vb_recip_fields(&mut rec);

            // 3. Alias: `bstr_name` also stored in `rec.name` must NOT be freed.
            rec.name = in_name;
            rec.address = in_name;
            assert_eq!(
                BMAPIResolveName(0, 0, in_name, 0, 0, &mut rec),
                SUCCESS_SUCCESS
            );
            assert!(bstr_is_live(in_name));
            assert_eq!(read_bstr_a_bytes(in_name), b"owner@example.invalid");
            assert_ne!(rec.name, in_name);
            assert_ne!(rec.address, in_name);
            free_vb_recip_fields(&mut rec);
            free_test_bstr(in_name);

            // 4. Cross-slot aliases in BMAPISaveMail, BMAPIFindNext, BMAPIGetReadMail.
            let mut session: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut session),
                SUCCESS_SUCCESS
            );
            let shared_empty = bstr_a(b"");
            let mut msg = VbMessage {
                ul_reserved: 0,
                _pad0: 0,
                subject: shared_empty,
                note_text: bstr_a(b"Alias body"),
                message_type: bstr_a(b"IPM.Note"),
                date_received: ptr::null_mut(),
                conversation_id: ptr::null_mut(),
                fl_flags: 0,
                n_recip_count: 1,
                n_file_count: 0,
                _pad1: 0,
            };
            let mut sa_in = make_record_safearray(size_of::<VbRecip>() as u32, 1);
            let mut rdata: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(sa_in, &mut rdata), S_OK);
            let in_rname = bstr_w("Alias Recip");
            let in_raddr = bstr_w("SMTP:alias@example.invalid");
            ptr::write_unaligned(
                rdata.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1,
                    name: in_rname,
                    address: in_raddr,
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            assert_eq!(SafeArrayUnaccessData(sa_in), S_OK);

            // *pbstr_msg_id aliases msg.subject -> must NOT free shared_empty.
            let mut saved_id: BSTR = shared_empty;
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg,
                    &mut sa_in,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut saved_id
                ),
                SUCCESS_SUCCESS
            );
            assert!(bstr_is_live(shared_empty));
            assert_ne!(saved_id, shared_empty);

            // BMAPIFindNext: distinct output slot aliasing filter must NOT free filter.
            let mut filter = bstr_a(b"IPM.Note");
            let mut out_id: BSTR = filter;
            assert_eq!(
                BMAPIFindNext(
                    session,
                    0,
                    &mut filter,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut out_id
                ),
                SUCCESS_SUCCESS
            );
            assert!(bstr_is_live(filter));
            assert_eq!(read_bstr_a_bytes(filter), b"IPM.Note");
            assert_ne!(out_id, filter);

            // BMAPIGetReadMail: untouched originator slot & untouched trailing
            // SAFEARRAY element aliasing overwritten slots must NOT be freed;
            // duplicate pointers strictly inside overwritten slots ARE freed once.
            let mut tok: ULONG_PTR = 0;
            let mut nr: ULONG = 0;
            let mut nf: ULONG = 0;
            assert_eq!(
                BMAPIReadMail(&mut tok, &mut nr, &mut nf, session, 0, &mut saved_id, 0, 0),
                SUCCESS_SUCCESS
            );
            let keep_orig = bstr_a(b"keep-orig");
            let keep_tail = bstr_w("keep-tail");
            let dup_overwritten = bstr_a(b"dup-overwritten");
            let mut out_msg: VbMessage = std::mem::zeroed();
            out_msg.subject = keep_orig;
            out_msg.note_text = dup_overwritten;
            out_msg.message_type = dup_overwritten;
            let mut out_orig: VbRecip = std::mem::zeroed();
            out_orig.name = keep_orig;

            let mut sa_out = make_record_safearray(size_of::<VbRecip>() as u32, 2);
            let mut out_ptr: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(sa_out, &mut out_ptr), S_OK);
            let out_arr = out_ptr.cast::<VbRecip>();
            ptr::write_unaligned(
                out_arr.add(0),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 0,
                    name: keep_tail,
                    address: dup_overwritten,
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            ptr::write_unaligned(
                out_arr.add(1),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 9,
                    name: keep_tail,
                    address: ptr::null_mut(),
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            assert_eq!(SafeArrayUnaccessData(sa_out), S_OK);

            assert_eq!(
                BMAPIGetReadMail(
                    tok as u32,
                    &mut out_msg,
                    &mut sa_out,
                    ptr::null_mut(),
                    &mut out_orig
                ),
                SUCCESS_SUCCESS
            );
            assert!(bstr_is_live(keep_orig));
            assert_eq!(read_bstr_a_bytes(keep_orig), b"keep-orig");
            assert!(bstr_is_live(keep_tail));
            assert_eq!(read_bstr_w_string(keep_tail), "keep-tail");
            assert!(!bstr_is_live(dup_overwritten));
            assert_eq!(read_bstr_a_bytes(out_msg.note_text), b"Alias body");

            assert_eq!(SafeArrayAccessData(sa_out, &mut out_ptr), S_OK);
            let mut r0 = ptr::read_unaligned(out_ptr.cast::<VbRecip>().add(0));
            let r1 = ptr::read_unaligned(out_ptr.cast::<VbRecip>().add(1));
            assert_eq!(read_bstr_w_string(r0.name), "Alias Recip");
            assert_eq!(r1.name, keep_tail);
            free_vb_recip_fields(&mut r0);
            assert_eq!(SafeArrayUnaccessData(sa_out), S_OK);
            assert_eq!(SafeArrayDestroy(sa_out), S_OK);

            free_test_bstr(keep_orig);
            free_test_bstr(keep_tail);
            free_vb_msg_fields(&mut out_msg);
            free_vb_msg_fields(&mut msg);
            free_test_bstr(in_rname);
            free_test_bstr(in_raddr);
            free_test_bstr(saved_id);
            free_test_bstr(filter);
            free_test_bstr(out_id);
            assert_eq!(SafeArrayDestroy(sa_in), S_OK);
            assert_eq!(MAPILogoff(session, 0, 0, 0), SUCCESS_SUCCESS);
        }
    }

    #[test]
    fn bmapi_safearray_validation_descriptor_lifetime_and_unaligned() {
        unsafe {
            let mut session: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut session),
                SUCCESS_SUCCESS
            );

            let mut msg_one: VbMessage = std::mem::zeroed();
            msg_one.n_recip_count = 1;
            let mut msg_id: BSTR = ptr::null_mut();

            // 1. Destroyed data (FADF_DATADELETED) rejected.
            let mut sa_del_data = make_record_safearray(size_of::<VbRecip>() as u32, 1);
            assert_eq!(SafeArrayDestroyData(sa_del_data), S_OK);
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg_one,
                    &mut sa_del_data,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_FAILURE
            );
            assert_eq!(SafeArrayDestroyDescriptor(sa_del_data), S_OK);

            // 2. Destroyed descriptor alone (dangling descriptor, data still allocated) rejected.
            let mut sa_del_desc = make_record_safearray(size_of::<VbRecip>() as u32, 1);
            let leaked_data = ptr::read_unaligned(sa_del_desc.add(16).cast::<LPVOID>());
            assert_eq!(SafeArrayDestroyDescriptor(sa_del_desc), S_OK);
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg_one,
                    &mut sa_del_desc,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_FAILURE
            );
            assert!(crate::heap::free(leaked_data));

            // 3. Tampered cElements larger than backing heap allocation rejected.
            let mut sa_tamper = make_record_safearray(size_of::<VbRecip>() as u32, 1);
            ptr::write_unaligned(sa_tamper.add(24).cast::<u32>(), 2);
            let mut msg_two: VbMessage = std::mem::zeroed();
            msg_two.n_recip_count = 2;
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg_two,
                    &mut sa_tamper,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_FAILURE
            );
            ptr::write_unaligned(sa_tamper.add(24).cast::<u32>(), 1);

            // 4. Incompatible feature flags (FADF_BSTR / FADF_VARIANT) rejected.
            ptr::write_unaligned(sa_tamper.add(2).cast::<u16>(), FADF_BSTR);
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg_one,
                    &mut sa_tamper,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_FAILURE
            );
            ptr::write_unaligned(sa_tamper.add(2).cast::<u16>(), 0);

            // 5. Saturated cLocks rejected without mutating cLocks.
            ptr::write_unaligned(sa_tamper.add(8).cast::<u32>(), u16::MAX as u32);
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg_one,
                    &mut sa_tamper,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_FAILURE
            );
            assert_eq!(
                ptr::read_unaligned(sa_tamper.add(8).cast::<u32>()),
                u16::MAX as u32
            );
            ptr::write_unaligned(sa_tamper.add(8).cast::<u32>(), 0);
            assert_eq!(SafeArrayDestroy(sa_tamper), S_OK);

            // 6. Self-overlapping FADF_AUTO descriptor (pv_data points into header) rejected.
            let mut self_sa = SafeArrayHeader {
                c_dims: 1,
                f_features: FADF_AUTO,
                cb_elements: size_of::<VbRecip>() as u32,
                c_locks: 0,
                _pad: 0,
                pv_data: ptr::null_mut(),
                bound0: SafeArrayBound {
                    c_elements: 1,
                    l_lbound: 0,
                },
            };
            self_sa.pv_data = (&mut self_sa as *mut SafeArrayHeader).cast();
            let mut self_psa = (&mut self_sa as *mut SafeArrayHeader).cast::<u8>();
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg_one,
                    &mut self_psa,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                MAPI_E_FAILURE
            );

            // 7. Unaligned (+1 byte) FADF_AUTO stack SAFEARRAY, pv_data, ppsa,
            //    VbMessage, and BSTR* full round-trip with lock count verified.
            let mut unaligned_recips = [0u8; size_of::<VbRecip>() + 1];
            let u_rname = bstr_w("Unaligned Recip");
            let u_raddr = bstr_w("SMTP:unaligned@example.invalid");
            ptr::write_unaligned(
                unaligned_recips.as_mut_ptr().add(1).cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1,
                    name: u_rname,
                    address: u_raddr,
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            let mut unaligned_sa_buf = [0u8; size_of::<SafeArrayHeader>() + 1];
            let u_psa_ptr = unaligned_sa_buf.as_mut_ptr().add(1);
            ptr::write_unaligned(
                u_psa_ptr.cast::<SafeArrayHeader>(),
                SafeArrayHeader {
                    c_dims: 1,
                    f_features: FADF_AUTO,
                    cb_elements: size_of::<VbRecip>() as u32,
                    c_locks: 0,
                    _pad: 0,
                    pv_data: unaligned_recips.as_mut_ptr().add(1).cast(),
                    bound0: SafeArrayBound {
                        c_elements: 1,
                        l_lbound: 0,
                    },
                },
            );
            let mut unaligned_ppsa = [0u8; size_of::<*mut u8>() + 1];
            ptr::write_unaligned(
                unaligned_ppsa.as_mut_ptr().add(1).cast::<*mut u8>(),
                u_psa_ptr,
            );

            let u_subj = bstr_a(b"Unaligned Subject");
            let u_body = bstr_a(b"Unaligned Body");
            let mut unaligned_msg = [0u8; size_of::<VbMessage>() + 1];
            ptr::write_unaligned(
                unaligned_msg.as_mut_ptr().add(1).cast::<VbMessage>(),
                VbMessage {
                    ul_reserved: 0,
                    _pad0: 0,
                    subject: u_subj,
                    note_text: u_body,
                    message_type: ptr::null_mut(),
                    date_received: ptr::null_mut(),
                    conversation_id: ptr::null_mut(),
                    fl_flags: 0,
                    n_recip_count: 1,
                    n_file_count: 0,
                    _pad1: 0,
                },
            );
            let mut unaligned_id = [0u8; size_of::<BSTR>() + 1];
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    unaligned_msg.as_mut_ptr().add(1).cast(),
                    unaligned_ppsa.as_mut_ptr().add(1).cast(),
                    ptr::null_mut(),
                    0,
                    0,
                    unaligned_id.as_mut_ptr().add(1).cast()
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(ptr::read_unaligned(u_psa_ptr.add(8).cast::<u32>()), 0);

            let mut tok: ULONG_PTR = 0;
            let mut nr: ULONG = 0;
            let mut nf: ULONG = 0;
            assert_eq!(
                BMAPIReadMail(
                    &mut tok,
                    &mut nr,
                    &mut nf,
                    session,
                    0,
                    unaligned_id.as_mut_ptr().add(1).cast(),
                    0,
                    0
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(nr, 1);

            let mut out_unaligned_recips = [0u8; size_of::<VbRecip>() + 1];
            let mut out_unaligned_sa_buf = [0u8; size_of::<SafeArrayHeader>() + 1];
            let out_u_psa = out_unaligned_sa_buf.as_mut_ptr().add(1);
            ptr::write_unaligned(
                out_u_psa.cast::<SafeArrayHeader>(),
                SafeArrayHeader {
                    c_dims: 1,
                    f_features: FADF_AUTO,
                    cb_elements: size_of::<VbRecip>() as u32,
                    c_locks: 0,
                    _pad: 0,
                    pv_data: out_unaligned_recips.as_mut_ptr().add(1).cast(),
                    bound0: SafeArrayBound {
                        c_elements: 1,
                        l_lbound: 0,
                    },
                },
            );
            let mut out_unaligned_ppsa = [0u8; size_of::<*mut u8>() + 1];
            ptr::write_unaligned(
                out_unaligned_ppsa.as_mut_ptr().add(1).cast::<*mut u8>(),
                out_u_psa,
            );
            let mut out_unaligned_msg = [0u8; size_of::<VbMessage>() + 1];
            assert_eq!(
                BMAPIGetReadMail(
                    tok as u32,
                    out_unaligned_msg.as_mut_ptr().add(1).cast(),
                    out_unaligned_ppsa.as_mut_ptr().add(1).cast(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(ptr::read_unaligned(out_u_psa.add(8).cast::<u32>()), 0);
            let mut got_m =
                ptr::read_unaligned(out_unaligned_msg.as_ptr().add(1).cast::<VbMessage>());
            let mut got_r =
                ptr::read_unaligned(out_unaligned_recips.as_ptr().add(1).cast::<VbRecip>());
            assert_eq!(read_bstr_a_bytes(got_m.subject), b"Unaligned Subject");
            assert_eq!(read_bstr_w_string(got_r.name), "Unaligned Recip");
            assert_eq!(
                read_bstr_w_string(got_r.address),
                "SMTP:unaligned@example.invalid"
            );

            free_vb_msg_fields(&mut got_m);
            free_vb_recip_fields(&mut got_r);
            free_test_bstr(u_rname);
            free_test_bstr(u_raddr);
            free_test_bstr(u_subj);
            free_test_bstr(u_body);
            free_test_bstr(ptr::read_unaligned(
                unaligned_id.as_ptr().add(1).cast::<BSTR>(),
            ));
            assert_eq!(MAPILogoff(session, 0, 0, 0), SUCCESS_SUCCESS);
        }
    }

    #[test]
    fn bmapi_error_rollback_and_no_partial_copyout() {
        unsafe {
            let mut session: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut session),
                SUCCESS_SUCCESS
            );

            let mut sa_in = make_record_safearray(size_of::<VbRecip>() as u32, 1);
            let mut rdata: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(sa_in, &mut rdata), S_OK);
            let rname = bstr_w("Rollback Target");
            let raddr = bstr_w("SMTP:rollback@example.invalid");
            ptr::write_unaligned(
                rdata.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1,
                    name: rname,
                    address: raddr,
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            assert_eq!(SafeArrayUnaccessData(sa_in), S_OK);

            let mut msg_in = VbMessage {
                ul_reserved: 0,
                _pad0: 0,
                subject: bstr_a(b"Rollback Subj"),
                note_text: bstr_a(b"Rollback Body"),
                message_type: ptr::null_mut(),
                date_received: ptr::null_mut(),
                conversation_id: ptr::null_mut(),
                fl_flags: 0,
                n_recip_count: 1,
                n_file_count: 0,
                _pad1: 0,
            };
            let mut msg_id: BSTR = ptr::null_mut();
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg_in,
                    &mut sa_in,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut msg_id
                ),
                SUCCESS_SUCCESS
            );

            let mut tok: ULONG_PTR = 0;
            let mut nr: ULONG = 0;
            let mut nf: ULONG = 0;
            assert_eq!(
                BMAPIReadMail(&mut tok, &mut nr, &mut nf, session, 0, &mut msg_id, 0, 0),
                SUCCESS_SUCCESS
            );

            // Pre-populate recipient SAFEARRAY with sentinel values and pass NULL vb_msg.
            // BMAPIGetReadMail must fail WITHOUT mutating sa_out or freeing sentinels.
            let mut sa_out = make_record_safearray(size_of::<VbRecip>() as u32, 1);
            let mut out_ptr: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(sa_out, &mut out_ptr), S_OK);
            let sent_name = bstr_w("Sentinel Name");
            let sent_addr = bstr_w("Sentinel Addr");
            ptr::write_unaligned(
                out_ptr.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0x55,
                    ul_recip_class: 3,
                    name: sent_name,
                    address: sent_addr,
                    ul_eid_size: 77,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            assert_eq!(SafeArrayUnaccessData(sa_out), S_OK);

            assert_eq!(
                BMAPIGetReadMail(
                    tok as u32,
                    ptr::null_mut(),
                    &mut sa_out,
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                MAPI_E_FAILURE
            );
            // SAFEARRAY unlocked and completely untouched.
            assert_eq!(ptr::read_unaligned(sa_out.add(8).cast::<u32>()), 0);
            assert_eq!(SafeArrayAccessData(sa_out, &mut out_ptr), S_OK);
            let after = ptr::read_unaligned(out_ptr.cast::<VbRecip>());
            assert_eq!(after.ul_reserved, 0x55);
            assert_eq!(after.ul_recip_class, 3);
            assert_eq!(after.name, sent_name);
            assert_eq!(after.address, sent_addr);
            assert_eq!(after.ul_eid_size, 77);
            assert!(bstr_is_live(sent_name) && bstr_is_live(sent_addr));
            assert_eq!(SafeArrayUnaccessData(sa_out), S_OK);

            // Handle was consumed despite error.
            let mut out_msg: VbMessage = std::mem::zeroed();
            assert_eq!(
                BMAPIGetReadMail(
                    tok as u32,
                    &mut out_msg,
                    &mut sa_out,
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                MAPI_E_INVALID_MESSAGE
            );

            // Overlapping output buffers (vb_msg overlaps sa_out data) rejected with no partial write.
            assert_eq!(
                BMAPIReadMail(&mut tok, &mut nr, &mut nf, session, 0, &mut msg_id, 0, 0),
                SUCCESS_SUCCESS
            );
            let mut overlap_buf = [0u8; size_of::<VbMessage>() + size_of::<VbRecip>()];
            let mut overlap_sa = SafeArrayHeader {
                c_dims: 1,
                f_features: FADF_AUTO,
                cb_elements: size_of::<VbRecip>() as u32,
                c_locks: 0,
                _pad: 0,
                pv_data: overlap_buf.as_mut_ptr().add(16).cast(),
                bound0: SafeArrayBound {
                    c_elements: 1,
                    l_lbound: 0,
                },
            };
            let mut overlap_psa = (&mut overlap_sa as *mut SafeArrayHeader).cast::<u8>();
            assert_eq!(
                BMAPIGetReadMail(
                    tok as u32,
                    overlap_buf.as_mut_ptr().cast(),
                    &mut overlap_psa,
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                MAPI_E_FAILURE
            );
            assert_eq!(overlap_sa.c_locks, 0);
            assert!(overlap_buf.iter().all(|&b| b == 0));

            free_test_bstr(sent_name);
            free_test_bstr(sent_addr);
            assert_eq!(SafeArrayDestroy(sa_out), S_OK);
            free_test_bstr(rname);
            free_test_bstr(raddr);
            assert_eq!(SafeArrayDestroy(sa_in), S_OK);
            free_vb_msg_fields(&mut msg_in);
            free_test_bstr(msg_id);
            assert_eq!(MAPILogoff(session, 0, 0, 0), SUCCESS_SUCCESS);
        }
    }

    #[test]
    fn bmapi_aggregate_allocation_limits_and_retained_handle_rollback() {
        unsafe {
            let mut session: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut session),
                SUCCESS_SUCCESS
            );

            // 1. Per-message aggregate limit: 18 recipients all aliasing one
            //    1 MiB wide BSTR exceed MAX_MESSAGE_BYTES (16 MiB) cleanly.
            let one_mb_wide = vec![b'A' as u16; 1024 * 1024];
            let big_name = SysAllocStringLen(one_mb_wide.as_ptr(), one_mb_wide.len() as u32);
            assert!(!big_name.is_null());
            let mut sa_amp = make_record_safearray(size_of::<VbRecip>() as u32, 18);
            let mut rdata: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(sa_amp, &mut rdata), S_OK);
            for i in 0..18usize {
                ptr::write_unaligned(
                    rdata.cast::<VbRecip>().add(i),
                    VbRecip {
                        ul_reserved: 0,
                        ul_recip_class: 1,
                        name: big_name,
                        address: ptr::null_mut(),
                        ul_eid_size: 0,
                        _pad: 0,
                        eid: ptr::null_mut(),
                    },
                );
            }
            assert_eq!(SafeArrayUnaccessData(sa_amp), S_OK);

            let mut amp_msg: VbMessage = std::mem::zeroed();
            amp_msg.n_recip_count = 18;
            let mut keep_id = bstr_a(b"KEEP-ID");
            let keep_id_ptr = keep_id;
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut amp_msg,
                    &mut sa_amp,
                    ptr::null_mut(),
                    0,
                    0,
                    &mut keep_id
                ),
                MAPI_E_INSUFFICIENT_MEMORY
            );
            assert_eq!(keep_id, keep_id_ptr);
            assert!(bstr_is_live(keep_id));
            free_test_bstr(keep_id);
            free_test_bstr(big_name);
            assert_eq!(SafeArrayDestroy(sa_amp), S_OK);

            // 2. Retained-handle aggregate byte limit + MAPI_UNREAD rollback.
            let big_body_bytes = vec![b'B'; 4 * 1024 * 1024];
            let mut big_msg = VbMessage {
                ul_reserved: 0,
                _pad0: 0,
                subject: bstr_a(b"Retained Limit"),
                note_text: bstr_a(&big_body_bytes),
                message_type: ptr::null_mut(),
                date_received: ptr::null_mut(),
                conversation_id: ptr::null_mut(),
                fl_flags: mailbox::UNREAD,
                n_recip_count: 0,
                n_file_count: 0,
                _pad1: 0,
            };
            let mut big_id: BSTR = ptr::null_mut();
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut big_msg,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    &mut big_id
                ),
                SUCCESS_SUCCESS
            );

            let mut retained: Vec<u32> = Vec::new();
            let mut hit_limit = false;
            for _ in 0..16 {
                let mut h: ULONG_PTR = 0;
                let mut nr: ULONG = 0;
                let mut nf: ULONG = 0;
                let rc = BMAPIReadMail(
                    &mut h,
                    &mut nr,
                    &mut nf,
                    session,
                    0,
                    &mut big_id,
                    MAPI_PEEK,
                    0,
                );
                if rc == MAPI_E_INSUFFICIENT_MEMORY {
                    assert_eq!(h, 0);
                    hit_limit = true;
                    break;
                }
                assert_eq!(rc, SUCCESS_SUCCESS);
                retained.push(h as u32);
            }
            assert!(hit_limit, "expected retained handle byte cap to trigger");
            assert!(!retained.is_empty());

            // Non-PEEK read while at retained-byte cap must fail AND preserve MAPI_UNREAD.
            let mut fail_h: ULONG_PTR = 0x1111;
            let mut nr: ULONG = 99;
            let mut nf: ULONG = 99;
            assert_eq!(
                BMAPIReadMail(&mut fail_h, &mut nr, &mut nf, session, 0, &mut big_id, 0, 0),
                MAPI_E_INSUFFICIENT_MEMORY
            );
            assert_eq!(fail_h, 0);
            assert_eq!(nr, 99);
            assert_eq!(nf, 99);

            let mut unread_found: BSTR = ptr::null_mut();
            assert_eq!(
                BMAPIFindNext(
                    session,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0x20, // MAPI_UNREAD_ONLY
                    0,
                    &mut unread_found
                ),
                SUCCESS_SUCCESS
            );
            assert_eq!(read_bstr_a_bytes(unread_found), read_bstr_a_bytes(big_id));
            free_test_bstr(unread_found);

            // Consuming one retained handle frees budget so another read succeeds.
            let first = retained.pop().unwrap();
            let mut unpacked: VbMessage = std::mem::zeroed();
            assert_eq!(
                BMAPIGetReadMail(
                    first,
                    &mut unpacked,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                SUCCESS_SUCCESS
            );
            free_vb_msg_fields(&mut unpacked);

            let mut retry_h: ULONG_PTR = 0;
            assert_eq!(
                BMAPIReadMail(
                    &mut retry_h,
                    &mut nr,
                    &mut nf,
                    session,
                    0,
                    &mut big_id,
                    MAPI_PEEK,
                    0
                ),
                SUCCESS_SUCCESS
            );
            retained.push(retry_h as u32);

            // Drain all retained handles so global table returns to 0 bytes.
            for h in retained {
                assert_eq!(
                    BMAPIGetReadMail(
                        h,
                        &mut unpacked,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut()
                    ),
                    SUCCESS_SUCCESS
                );
                free_vb_msg_fields(&mut unpacked);
            }
            free_vb_msg_fields(&mut big_msg);
            free_test_bstr(big_id);
            assert_eq!(MAPILogoff(session, 0, 0, 0), SUCCESS_SUCCESS);
        }
    }

    #[test]
    fn bmapi_non_readable_bstr_page_boundary_and_rollback() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };

        unsafe {
            // Allocate two 16 KiB host pages: first RW (prefix bytes), second PAGE_NOACCESS.
            let region = VirtualAlloc(
                ptr::null_mut(),
                32768,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!region.is_null());
            let mut old_prot: u32 = 0;
            assert_ne!(
                VirtualProtect(region.add(16384).cast(), 16384, PAGE_NOACCESS, &mut old_prot),
                FALSE
            );

            let boundary_bstr = region.add(16384).cast::<u16>();
            let interior_bstr = region.add(16388).cast::<u16>();
            let straddle_bstr = region.add(16382).cast::<u16>();

            // Pre-populate VbRecip so we also prove rollback preserves live BSTRs.
            let b_valid = bstr_a(b"boundary.keep@example.invalid");
            let mut rec: VbRecip = std::mem::zeroed();
            assert_eq!(
                BMAPIResolveName(0, 0, b_valid, 0, 0, &mut rec),
                SUCCESS_SUCCESS
            );
            let keep_name = rec.name;
            let keep_addr = rec.address;

            // Prefix in readable preceding page with 0, 1, 8, and u32::MAX must all
            // fail with MAPI_E_FAILURE (never MAPI_E_UNKNOWN_RECIPIENT or OOM).
            for prefix_len in [0u32, 1u32, 8u32, u32::MAX] {
                ptr::write_unaligned(region.add(16380).cast::<u32>(), prefix_len);
                assert_eq!(
                    BMAPIResolveName(0, 0, boundary_bstr, 0, 0, &mut rec),
                    MAPI_E_FAILURE
                );
                assert_eq!(rec.name, keep_name);
                assert_eq!(rec.address, keep_addr);
                assert!(bstr_is_live(keep_name) && bstr_is_live(keep_addr));
            }
            assert_eq!(
                BMAPIResolveName(0, 0, interior_bstr, 0, 0, &mut rec),
                MAPI_E_FAILURE
            );
            for straddle_len in [8u32, u32::MAX] {
                ptr::write_unaligned(region.add(16378).cast::<u32>(), straddle_len);
                assert_eq!(
                    BMAPIResolveName(0, 0, straddle_bstr, 0, 0, &mut rec),
                    MAPI_E_FAILURE
                );
            }
            assert_eq!(rec.name, keep_name);
            assert_eq!(rec.address, keep_addr);

            // Same boundary BSTR with zero prefix across BMAPISaveMail, BMAPIFindNext, BMAPIReadMail.
            ptr::write_unaligned(region.add(16380).cast::<u32>(), 0u32);
            let mut session: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut session),
                SUCCESS_SUCCESS
            );

            let mut msg: VbMessage = std::mem::zeroed();
            let mut bad_id: BSTR = boundary_bstr;
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    &mut bad_id
                ),
                MAPI_E_FAILURE
            );
            assert_eq!(bad_id, boundary_bstr);

            let mut keep_id = bstr_a(b"");
            let keep_id_ptr = keep_id;
            msg.subject = boundary_bstr;
            assert_eq!(
                BMAPISaveMail(
                    session,
                    0,
                    &mut msg,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    &mut keep_id
                ),
                MAPI_E_FAILURE
            );
            assert_eq!(keep_id, keep_id_ptr);

            // Wide SAFEARRAY element pointing to boundary_bstr with 0 or 1 prefix fails & unlocks.
            let mut sa_bad = make_record_safearray(size_of::<VbRecip>() as u32, 1);
            let mut raw_ptr: LPVOID = ptr::null_mut();
            assert_eq!(SafeArrayAccessData(sa_bad, &mut raw_ptr), S_OK);
            ptr::write_unaligned(
                raw_ptr.cast::<VbRecip>(),
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: 1,
                    name: boundary_bstr,
                    address: ptr::null_mut(),
                    ul_eid_size: 0,
                    _pad: 0,
                    eid: ptr::null_mut(),
                },
            );
            assert_eq!(SafeArrayUnaccessData(sa_bad), S_OK);
            msg.subject = ptr::null_mut();
            msg.n_recip_count = 1;
            for prefix_len in [0u32, 1u32, u32::MAX] {
                ptr::write_unaligned(region.add(16380).cast::<u32>(), prefix_len);
                assert_eq!(
                    BMAPISaveMail(
                        session,
                        0,
                        &mut msg,
                        &mut sa_bad,
                        ptr::null_mut(),
                        0,
                        0,
                        &mut keep_id
                    ),
                    MAPI_E_INVALID_RECIPS
                );
                assert_eq!(ptr::read_unaligned(sa_bad.add(8).cast::<u32>()), 0);
            }
            assert_eq!(SafeArrayDestroy(sa_bad), S_OK);

            // BMAPIFindNext & BMAPIReadMail reject zero-prefixed boundary_bstr.
            ptr::write_unaligned(region.add(16380).cast::<u32>(), 0u32);
            let mut out_id: BSTR = ptr::null_mut();
            assert_eq!(
                BMAPIFindNext(session, 0, &mut bad_id, ptr::null_mut(), 0, 0, &mut out_id),
                MAPI_E_INVALID_MESSAGE
            );
            assert_eq!(
                BMAPIFindNext(session, 0, ptr::null_mut(), &mut bad_id, 0, 0, &mut out_id),
                MAPI_E_INVALID_MESSAGE
            );
            let mut h: ULONG_PTR = 0x1234;
            let mut nr: ULONG = 0;
            let mut nf: ULONG = 0;
            assert_eq!(
                BMAPIReadMail(&mut h, &mut nr, &mut nf, session, 0, &mut bad_id, 0, 0),
                MAPI_E_INVALID_MESSAGE
            );
            assert_eq!(h, 0);

            free_test_bstr(keep_id);
            free_vb_recip_fields(&mut rec);
            free_test_bstr(b_valid);
            assert_eq!(MAPILogoff(session, 0, 0, 0), SUCCESS_SUCCESS);
            assert_ne!(VirtualFree(region.cast(), 0, MEM_RELEASE), FALSE);
        }
    }
}
