//! Verified Win64 Basic MAPI `BMAPIDetails` (ordinal 227) implementation for
//! `mapi32.dll` and `mapistub.dll`.
//!
//! Corroborated static Win64 ABI & behavioral evidence (see `mapi132.rs`):
//! - Retail Windows 10/11 x64 `mapi32.dll` (`1.0.2536.0`, ord 227, RVA `0xc980`):
//!   `ULONG WINAPI BMAPIDetails(LHANDLE lhSession, ULONG ulUIParam, lpVB_Recip lpRecip, FLAGS flFlags, ULONG ulReserved)`
//!   passing `lhSession` (`rcx`, 64-bit `LHANDLE`), `ulUIParam` (`edx`, 32-bit
//!   `ULONG` zero-extended to `HWND`), `lpRecip` (`r8`, pointer to standalone
//!   `0x28`-byte `VB_Recip`), `flFlags` (`r9d`), and `ulReserved` (`[rsp+0x28]`).
//! - Retail Windows 10 x64 `msoe.dll` (`10.0.14393.2273`):
//!   Standalone top-level `VB_Recip` (`0x28` bytes: `ulReserved`, `ulRecipClass`,
//!   ANSI byte-BSTR `name`, ANSI byte-BSTR `address`, `ulEIDSize`, ANSI byte-BSTR
//!   `eid` encoded with `EncodeID`/`FDecodeID`).
//! - Resolves recipient identities strictly from the guest session's local
//!   Simple MAPI mailbox (`simple_mapi_state()`) or an explicit well-formed SMTP
//!   recipient (matching `MAPIResolveName`/`BMAPIResolveName`), never fabricating
//!   entries or reading host contacts/credentials.
//! - Presents a genuine modal Win32 dialog via
//!   `crate::misc::windows_storage::present_modal_dialog`:
//!   - Refuses headless execution without an active guest UI hook driver with
//!     `MAPI_E_NOT_SUPPORTED` (`LastError = ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION`).
//!   - Returns `SUCCESS_SUCCESS` (`0`) on `IDOK` (after post-dialog session
//!     revalidation) and `MAPI_USER_ABORT` (`1`) on `IDCANCEL` / `WM_CLOSE`.
//!   - Never mutates or frees caller `VB_Recip` memory or BSTR fields.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::Cell;
use std::mem::size_of;

use super::mailbox::{Recipient, StoredSimpleMail};
use super::mapi132::{VbRecip, BSTR};
use super::unk98::FDecodeID;
use super::validation::readable;
use super::*;
use crate::misc::windows_storage::present_modal_dialog;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::{err, HWND};
use crate::user32::window;

const MAPI_USER_ABORT: ULONG = 1;
const MAPI_E_AMBIGUOUS_RECIPIENT: ULONG = 21;
const MAPI_E_INVALID_RECIPS: ULONG = 25;

const MAPI_LOGON_UI: ULONG = 0x0000_0001;
const MAPI_NEW_SESSION: ULONG = 0x0000_0002;
const MAPI_DIALOG: ULONG = 0x0000_0008;
const MAPI_AB_NOMODIFY: ULONG = 0x0000_0400;
const SUPPORTED_FLAGS: ULONG = MAPI_LOGON_UI | MAPI_NEW_SESSION | MAPI_DIALOG | MAPI_AB_NOMODIFY;

const MAPI_ORIG: ULONG = 0;
const MAPI_TO: ULONG = 1;
const MAPI_CC: ULONG = 2;
const MAPI_BCC: ULONG = 3;

const MB_OKCANCEL: u32 = 0x0000_0001;
const MB_ICONINFORMATION: u32 = 0x0000_0040;
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;

const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const MAX_BSTR_BYTES: usize = 16 * 1024 * 1024;
const MAX_RECIP_BYTES: usize = 16 * 1024 * 1024;
const MAX_EID_BYTES: usize = 1024 * 1024;
const MAX_DISPLAY_FIELD_BYTES: usize = 512;
const MAX_DISPLAY_EID_BYTES: usize = 64;

thread_local! {
    static IN_DETAILS: Cell<bool> = const { Cell::new(false) };
}

struct DetailsGuard;

impl Drop for DetailsGuard {
    fn drop(&mut self) {
        IN_DETAILS.set(false);
    }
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

fn map_recip_bstr_err(code: ULONG) -> ULONG {
    if code == MAPI_E_INSUFFICIENT_MEMORY {
        MAPI_E_INSUFFICIENT_MEMORY
    } else {
        MAPI_E_INVALID_RECIPS
    }
}

/// Reads an ANSI byte-BSTR (`SysAllocStringByteLen`), returning `Ok(None)` for
/// NULL or zero-length BSTRs, or a NUL-terminated byte vector. Matches
/// `mapi132.rs::read_bstr_ansi` and `msoe.dll` `LpstrFromBstrA`.
unsafe fn read_bstr_ansi(bstr: BSTR, budget: &mut ByteBudget) -> Result<Option<Vec<u8>>, ULONG> {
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

unsafe fn decode_ascii_to_eid(ascii_nul: &[u8], budget: &mut ByteBudget) -> Result<Vec<u8>, ULONG> {
    let text_len = ascii_nul.iter().position(|&b| b == 0).unwrap_or(ascii_nul.len());
    if text_len == 0 {
        return Err(MAPI_E_INVALID_RECIPS);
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
        || decoded == 0
        || (decoded as usize) > out.len()
    {
        return Err(MAPI_E_INVALID_RECIPS);
    }
    out.truncate(decoded as usize);
    budget.reserve(out.len())?;
    Ok(out)
}

fn cstr_bytes(v: &[u8]) -> &[u8] {
    let end = v.iter().position(|&b| b == 0).unwrap_or(v.len());
    &v[..end]
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes[start..]
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| start + i + 1);
    &bytes[start..end]
}

fn strip_smtp_prefix(bytes: &[u8]) -> &[u8] {
    let trimmed = trim_ascii(bytes);
    if trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"SMTP:"))
    {
        &trimmed[5..]
    } else {
        trimmed
    }
}

fn normalize_smtp(raw: &[u8]) -> Option<Vec<u8>> {
    let addr = strip_smtp_prefix(raw);
    if addr.is_empty()
        || addr
            .iter()
            .any(|&b| b.is_ascii_whitespace() || b < 0x20 || b == 0x7F)
    {
        return None;
    }
    let mut parts = addr.split(|&b| b == b'@');
    let local = parts.next()?;
    let domain = parts.next()?;
    if local.is_empty() || domain.is_empty() || parts.next().is_some() {
        return None;
    }
    let mut out = Vec::with_capacity(5 + addr.len());
    out.extend_from_slice(b"SMTP:");
    out.extend_from_slice(addr);
    Some(out)
}

fn addr_eq_ci(a: &[u8], b: &[u8]) -> bool {
    let a = strip_smtp_prefix(a);
    let b = strip_smtp_prefix(b);
    !a.is_empty() && a.eq_ignore_ascii_case(b)
}

#[derive(Clone)]
struct MailboxIdentity {
    name: Vec<u8>,
    address: Vec<u8>,
    entry_id: Vec<u8>,
}

fn collect_identities(msgs: &[StoredSimpleMail]) -> Vec<MailboxIdentity> {
    let mut out: Vec<MailboxIdentity> = Vec::new();
    for rec in msgs
        .iter()
        .flat_map(|m| m.originator.iter().chain(&m.recipients))
    {
        merge_identity(&mut out, rec);
    }
    out
}

fn merge_identity(list: &mut Vec<MailboxIdentity>, rec: &Recipient) {
    let name = trim_ascii(&rec.name);
    let address = trim_ascii(&rec.address);
    let entry_id = rec.entry_id.as_slice();
    if name.is_empty() && address.is_empty() && entry_id.is_empty() {
        return;
    }
    for existing in list.iter_mut() {
        let same = if !entry_id.is_empty() && !existing.entry_id.is_empty() {
            existing.entry_id == entry_id
        } else if !address.is_empty() && !existing.address.is_empty() {
            addr_eq_ci(&existing.address, address)
                && (entry_id.is_empty() || existing.entry_id.is_empty())
        } else if entry_id.is_empty()
            && existing.entry_id.is_empty()
            && address.is_empty()
            && existing.address.is_empty()
        {
            !name.is_empty() && trim_ascii(&existing.name).eq_ignore_ascii_case(name)
        } else {
            false
        };
        if same {
            if existing.name.is_empty() && !name.is_empty() {
                existing.name = name.to_vec();
            }
            if existing.address.is_empty() && !address.is_empty() {
                existing.address = address.to_vec();
            }
            if existing.entry_id.is_empty() && !entry_id.is_empty() {
                existing.entry_id = entry_id.to_vec();
            }
            return;
        }
    }
    list.push(MailboxIdentity {
        name: name.to_vec(),
        address: address.to_vec(),
        entry_id: entry_id.to_vec(),
    });
}

struct ResolvedDetails {
    recip_class: ULONG,
    name: Vec<u8>,
    address: Vec<u8>,
    entry_id: Vec<u8>,
}

fn non_empty_or(primary: &[u8], fallback: &[u8]) -> Vec<u8> {
    if !primary.is_empty() {
        primary.to_vec()
    } else {
        fallback.to_vec()
    }
}

fn resolve_recipient(
    session: LHANDLE,
    recip_class: ULONG,
    in_name: &[u8],
    in_address: &[u8],
    in_eid: &[u8],
) -> Result<ResolvedDetails, ULONG> {
    let identities = if session != 0 {
        let st = simple_mapi_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(msgs) = st.sessions.get(&session) else {
            return Err(MAPI_E_INVALID_SESSION);
        };
        collect_identities(msgs)
    } else {
        Vec::new()
    };

    let name_trimmed = trim_ascii(in_name);
    let addr_trimmed = trim_ascii(in_address);

    // Priority 1: Exact binary EntryID match inside the guest session mailbox.
    if !in_eid.is_empty() {
        let matches: Vec<&MailboxIdentity> = identities
            .iter()
            .filter(|id| id.entry_id == in_eid)
            .collect();
        return match matches.as_slice() {
            [only] => Ok(ResolvedDetails {
                recip_class,
                name: non_empty_or(&only.name, name_trimmed),
                address: non_empty_or(&only.address, addr_trimmed),
                entry_id: only.entry_id.clone(),
            }),
            [] => Err(MAPI_E_UNKNOWN_RECIPIENT),
            _ => Err(MAPI_E_AMBIGUOUS_RECIPIENT),
        };
    }

    // Priority 2: Explicit address match in session mailbox, else well-formed SMTP.
    if !addr_trimmed.is_empty() {
        let matches: Vec<&MailboxIdentity> = identities
            .iter()
            .filter(|id| !id.address.is_empty() && addr_eq_ci(&id.address, addr_trimmed))
            .collect();
        return match matches.as_slice() {
            [only] => Ok(ResolvedDetails {
                recip_class,
                name: non_empty_or(&only.name, name_trimmed),
                address: only.address.clone(),
                entry_id: only.entry_id.clone(),
            }),
            [] => {
                let Some(smtp) = normalize_smtp(addr_trimmed) else {
                    return Err(MAPI_E_UNKNOWN_RECIPIENT);
                };
                let display = if !name_trimmed.is_empty() {
                    name_trimmed.to_vec()
                } else {
                    strip_smtp_prefix(&smtp).to_vec()
                };
                Ok(ResolvedDetails {
                    recip_class,
                    name: display,
                    address: smtp,
                    entry_id: Vec::new(),
                })
            }
            _ => Err(MAPI_E_AMBIGUOUS_RECIPIENT),
        };
    }

    // Priority 3: Display name (or address string) match in session mailbox, else SMTP.
    if !name_trimmed.is_empty() {
        let matches: Vec<&MailboxIdentity> = identities
            .iter()
            .filter(|id| {
                trim_ascii(&id.name).eq_ignore_ascii_case(name_trimmed)
                    || (!id.address.is_empty() && addr_eq_ci(&id.address, name_trimmed))
            })
            .collect();
        return match matches.as_slice() {
            [only] => Ok(ResolvedDetails {
                recip_class,
                name: non_empty_or(&only.name, name_trimmed),
                address: only.address.clone(),
                entry_id: only.entry_id.clone(),
            }),
            [] => {
                let Some(smtp) = normalize_smtp(name_trimmed) else {
                    return Err(MAPI_E_UNKNOWN_RECIPIENT);
                };
                Ok(ResolvedDetails {
                    recip_class,
                    name: name_trimmed.to_vec(),
                    address: smtp,
                    entry_id: Vec::new(),
                })
            }
            _ => Err(MAPI_E_AMBIGUOUS_RECIPIENT),
        };
    }

    Err(MAPI_E_UNKNOWN_RECIPIENT)
}

unsafe fn validate_owner(owner: HWND) -> Result<(), u32> {
    if owner.is_null() {
        return Ok(());
    }
    let Some(w) = window::get(owner as usize) else {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.tid != thread_id() {
        return Err(ERROR_WINDOW_OF_OTHER_THREAD);
    }
    Ok(())
}

unsafe fn ansi_to_display(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "(none)".to_string();
    }
    let truncated = bytes.len() > MAX_DISPLAY_FIELD_BYTES;
    let slice = if truncated {
        &bytes[..MAX_DISPLAY_FIELD_BYTES]
    } else {
        bytes
    };
    let needed = MultiByteToWideChar(
        0, // CP_ACP
        0,
        slice.as_ptr(),
        slice.len() as i32,
        ptr::null_mut(),
        0,
    );
    let raw = if needed > 0 {
        let mut wide = vec![0u16; needed as usize];
        let written = MultiByteToWideChar(
            0,
            0,
            slice.as_ptr(),
            slice.len() as i32,
            wide.as_mut_ptr(),
            needed,
        );
        if written > 0 {
            String::from_utf16_lossy(&wide[..(written as usize).min(wide.len())])
        } else {
            String::from_utf8_lossy(slice).into_owned()
        }
    } else {
        String::from_utf8_lossy(slice).into_owned()
    };
    let mut sanitized: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if truncated {
        sanitized.push_str("...");
    }
    sanitized
}

fn format_eid_hex(eid: &[u8]) -> String {
    if eid.is_empty() {
        return "(none)".to_string();
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let show = eid.len().min(MAX_DISPLAY_EID_BYTES);
    let mut out = String::with_capacity(show * 2 + 24);
    for &b in &eid[..show] {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    if eid.len() > show {
        out.push_str(&format!("... ({} bytes)", eid.len()));
    }
    out
}

fn recip_class_label(recip_class: ULONG) -> &'static str {
    match recip_class {
        MAPI_ORIG => "Originator",
        MAPI_TO => "To",
        MAPI_CC => "Cc",
        MAPI_BCC => "Bcc",
        _ => "Unknown",
    }
}

unsafe fn format_details_dialog(resolved: &ResolvedDetails, read_only: bool) -> (&'static str, String) {
    let caption = if read_only {
        "Recipient Details (Read-Only)"
    } else {
        "Recipient Details"
    };
    let access = if read_only { "Read-only" } else { "Standard" };
    let body = format!(
        "Name: {}\nAddress: {}\nClass: {}\nEntry ID: {}\nAccess: {}",
        ansi_to_display(&resolved.name),
        ansi_to_display(&resolved.address),
        recip_class_label(resolved.recip_class),
        format_eid_hex(&resolved.entry_id),
        access,
    );
    (caption, body)
}

/// `BMAPIDetails` (ord 227 in `mapi32.dll` and `mapistub.dll`):
/// Displays a modal dialog showing details for a Visual Basic MAPI recipient
/// (`VbRecip`) resolved against the guest session's local mailbox or an
/// explicit SMTP recipient.
pub(crate) unsafe extern "win64" fn BMAPIDetails(
    session: LHANDLE,
    ui_param: ULONG,
    vb_recip: *mut VbRecip,
    flags: ULONG,
    reserved: ULONG,
) -> ULONG {
    if IN_DETAILS.replace(true) {
        return MAPI_E_FAILURE;
    }
    let _guard = DetailsGuard;

    if reserved != 0 {
        return MAPI_E_FAILURE;
    }
    if (flags & !SUPPORTED_FLAGS) != 0 {
        return MAPI_E_NOT_SUPPORTED;
    }
    if vb_recip.is_null() || !span_readable(vb_recip as usize, size_of::<VbRecip>()) {
        return MAPI_E_FAILURE;
    }

    let vr = ptr::read_unaligned(vb_recip);
    if vr.ul_reserved != 0 || vr.ul_recip_class > MAPI_BCC {
        return MAPI_E_INVALID_RECIPS;
    }

    let mut budget = ByteBudget::new(MAX_RECIP_BYTES);
    let in_name_vec = match read_bstr_ansi(vr.name, &mut budget) {
        Ok(Some(v)) => v,
        Ok(None) => Vec::new(),
        Err(e) => return map_recip_bstr_err(e),
    };
    let in_addr_vec = match read_bstr_ansi(vr.address, &mut budget) {
        Ok(Some(v)) => v,
        Ok(None) => Vec::new(),
        Err(e) => return map_recip_bstr_err(e),
    };
    let in_eid = if vr.ul_eid_size > 0 {
        if vr.eid.is_null() {
            return MAPI_E_INVALID_RECIPS;
        }
        let encoded = match read_bstr_ansi(vr.eid, &mut budget) {
            Ok(Some(v)) => v,
            Ok(None) => return MAPI_E_INVALID_RECIPS,
            Err(e) => return map_recip_bstr_err(e),
        };
        match decode_ascii_to_eid(&encoded, &mut budget) {
            Ok(bytes) => bytes,
            Err(e) => return e,
        }
    } else {
        Vec::new()
    };

    let owner = ui_param as usize as HWND;
    if let Err(code) = validate_owner(owner) {
        set_last_error(code);
        return MAPI_E_FAILURE;
    }

    let resolved = match resolve_recipient(
        session,
        vr.ul_recip_class,
        cstr_bytes(&in_name_vec),
        cstr_bytes(&in_addr_vec),
        &in_eid,
    ) {
        Ok(r) => r,
        Err(e) => return e,
    };

    let (caption, body) = format_details_dialog(&resolved, (flags & MAPI_AB_NOMODIFY) != 0);

    set_last_error(0);
    let choice = present_modal_dialog(owner, caption, &body, MB_OKCANCEL | MB_ICONINFORMATION);
    match choice {
        IDOK => {
            if session != 0 {
                let st = simple_mapi_state()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if !st.sessions.contains_key(&session) {
                    return MAPI_E_INVALID_SESSION;
                }
            }
            SUCCESS_SUCCESS
        }
        IDCANCEL => MAPI_USER_ABORT,
        0 => match last_error() {
            ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION | err::ERROR_NOT_SUPPORTED => {
                MAPI_E_NOT_SUPPORTED
            }
            _ => MAPI_E_FAILURE,
        },
        _ => MAPI_E_FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::mapi132::BMAPIResolveName;
    use super::super::unk98::{CchOfEncoding, EncodeID};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::misc::oleaut32::{SysAllocStringByteLen, SysFreeString};
    use crate::strings::to_wide_z;
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};
    use crate::user32::{dialog, input, message, misc, wm, ws, LPARAM, LRESULT, WPARAM};
    use std::cell::RefCell;

    const PAGE_STRIDE: usize = 0x4000;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const IDICON: i32 = 20;
    const IDTEXT: i32 = 0xFFFF;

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

    unsafe fn encode_eid_bstr(raw: &[u8]) -> (ULONG, BSTR) {
        let mut buf = vec![0u8; CchOfEncoding(raw.len() as u32) as usize];
        EncodeID(raw.as_ptr(), raw.len() as u32, buf.as_mut_ptr());
        let len = cstr_len(buf.as_ptr());
        let b = bstr_a(&buf[..len]);
        (((len + 1) * 2) as ULONG, b)
    }

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let len = window::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..(n as usize).min(len as usize)])
    }

    unsafe fn read_dlg_item_text(hdlg: HWND, id: i32) -> String {
        let item = dialog::GetDlgItem(hdlg, id);
        if item.is_null() {
            return String::new();
        }
        read_window_text(item)
    }

    enum HookAction {
        ClickButton(i32),
        Close,
        ReentrantCall,
        LogoffSession(LHANDLE),
    }

    struct HookState {
        action: HookAction,
        owner: HWND,
        fired: bool,
        caption: String,
        body: String,
        has_icon: bool,
        focus_id: i32,
        owner_disabled: bool,
        reentrant_rc: ULONG,
    }

    impl HookState {
        fn new(action: HookAction, owner: HWND) -> Self {
            Self {
                action,
                owner,
                fired: false,
                caption: String::new(),
                body: String::new(),
                has_icon: false,
                focus_id: 0,
                owner_disabled: false,
                reentrant_rc: u32::MAX,
            }
        }
    }

    thread_local! {
        static TEST_HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_hook_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = ptr::read_unaligned(lparam as *const CWPSTRUCT);
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                if !dialog::GetDlgItem(hdlg, IDTEXT).is_null() {
                    let trigger = TEST_HOOK.with(|cell| {
                        cell.borrow_mut().as_mut().is_some_and(|st| {
                            if st.fired {
                                false
                            } else {
                                st.fired = true;
                                true
                            }
                        })
                    });
                    if trigger {
                        let caption = read_window_text(hdlg);
                        let body = read_dlg_item_text(hdlg, IDTEXT);
                        let has_icon = !dialog::GetDlgItem(hdlg, IDICON).is_null();
                        let focus_hwnd = input::GetFocus();
                        let focus_id = if focus_hwnd.is_null() {
                            0
                        } else {
                            dialog::GetDlgCtrlID(focus_hwnd)
                        };
                        let owner = TEST_HOOK.with(|cell| {
                            cell.borrow().as_ref().map_or(ptr::null_mut(), |s| s.owner)
                        });
                        let owner_disabled =
                            !owner.is_null() && window::IsWindowEnabled(owner) == FALSE;

                        let kind = TEST_HOOK.with(|cell| {
                            let mut b = cell.borrow_mut();
                            let st = b.as_mut().unwrap();
                            st.caption = caption;
                            st.body = body;
                            st.has_icon = has_icon;
                            st.focus_id = focus_id;
                            st.owner_disabled = owner_disabled;
                            match st.action {
                                HookAction::ClickButton(id) => (0, id as usize),
                                HookAction::Close => (1, 0),
                                HookAction::ReentrantCall => (2, 0),
                                HookAction::LogoffSession(sess) => (3, sess),
                            }
                        });

                        match kind {
                            (0, id) => {
                                let btn = dialog::GetDlgItem(hdlg, id as i32);
                                assert!(!btn.is_null());
                                message::PostMessageW(btn, wm::BM_CLICK, 0, 0);
                            }
                            (1, _) => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                            }
                            (2, _) => {
                                let rc = BMAPIDetails(0, 0, ptr::null_mut(), 0, 0);
                                TEST_HOOK.with(|cell| {
                                    if let Some(st) = cell.borrow_mut().as_mut() {
                                        st.reentrant_rc = rc;
                                    }
                                });
                                let btn = dialog::GetDlgItem(hdlg, IDOK);
                                assert!(!btn.is_null());
                                message::PostMessageW(btn, wm::BM_CLICK, 0, 0);
                            }
                            (3, sess) => {
                                assert_eq!(MAPILogoff(sess, 0, 0, 0), SUCCESS_SUCCESS);
                                let btn = dialog::GetDlgItem(hdlg, IDOK);
                                assert!(!btn.is_null());
                                message::PostMessageW(btn, wm::BM_CLICK, 0, 0);
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    unsafe fn with_hook<F: FnOnce()>(state: HookState, f: F) -> HookState {
        TEST_HOOK.with(|cell| *cell.borrow_mut() = Some(state));
        let hook_ptr = test_hook_proc as *const () as usize;
        crate::register_native_va(hook_ptr as u64, hook_ptr);
        let hhk = SetWindowsHookExW(
            misc::WH_CALLWNDPROC,
            hook_ptr,
            ptr::null_mut(),
            GetCurrentThreadId(),
        );
        assert_ne!(hhk, 0);
        f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        TEST_HOOK.with(|cell| cell.borrow_mut().take().unwrap())
    }

    unsafe fn make_owner(title: &str) -> HWND {
        let cls = to_wide_z("Static");
        let text = to_wide_z(title);
        let h = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            text.as_ptr(),
            ws::POPUP,
            0,
            0,
            100,
            40,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        assert!(!h.is_null());
        h
    }

    unsafe fn save_session_message(
        session: LHANDLE,
        originator: Option<(&[u8], &[u8], &[u8])>,
        recipients: &[(ULONG, &[u8], &[u8], &[u8])],
    ) -> [u8; 64] {
        let mut orig_name = originator.map(|(n, _, _)| [n, b"\0".as_slice()].concat());
        let mut orig_addr = originator.map(|(_, a, _)| [a, b"\0".as_slice()].concat());
        let mut orig_eid = originator.map(|(_, _, e)| e.to_vec());
        let mut orig_desc = originator.map(|_| MapiRecipDesc {
            ulReserved: 0,
            ulRecipClass: MAPI_ORIG,
            lpszName: orig_name.as_mut().unwrap().as_mut_ptr(),
            lpszAddress: orig_addr.as_mut().unwrap().as_mut_ptr(),
            ulEIDSize: orig_eid.as_ref().unwrap().len() as ULONG,
            _pad: 0,
            lpEntryID: if orig_eid.as_ref().unwrap().is_empty() {
                ptr::null_mut()
            } else {
                orig_eid.as_mut().unwrap().as_mut_ptr().cast()
            },
        });

        let mut names: Vec<Vec<u8>> = recipients
            .iter()
            .map(|(_, n, _, _)| [*n, b"\0".as_slice()].concat())
            .collect();
        let mut addrs: Vec<Vec<u8>> = recipients
            .iter()
            .map(|(_, _, a, _)| [*a, b"\0".as_slice()].concat())
            .collect();
        let mut eids: Vec<Vec<u8>> = recipients.iter().map(|(_, _, _, e)| e.to_vec()).collect();
        let mut descs: Vec<MapiRecipDesc> = Vec::with_capacity(recipients.len());
        for i in 0..recipients.len() {
            descs.push(MapiRecipDesc {
                ulReserved: 0,
                ulRecipClass: recipients[i].0,
                lpszName: names[i].as_mut_ptr(),
                lpszAddress: addrs[i].as_mut_ptr(),
                ulEIDSize: eids[i].len() as ULONG,
                _pad: 0,
                lpEntryID: if eids[i].is_empty() {
                    ptr::null_mut()
                } else {
                    eids[i].as_mut_ptr().cast()
                },
            });
        }

        let mut subject = b"Details Subject\0".to_vec();
        let mut note = b"Details Body\0".to_vec();
        let mut msg = MapiMessage {
            ulReserved: 0,
            _pad0: 0,
            lpszSubject: subject.as_mut_ptr(),
            lpszNoteText: note.as_mut_ptr(),
            lpszMessageType: ptr::null_mut(),
            lpszDateReceived: ptr::null_mut(),
            lpszConversationID: ptr::null_mut(),
            flFlags: 0,
            _pad1: 0,
            lpOriginator: orig_desc.as_mut().map_or(ptr::null_mut(), |d| d),
            nRecipCount: descs.len() as ULONG,
            _pad2: 0,
            lpRecips: if descs.is_empty() {
                ptr::null_mut()
            } else {
                descs.as_mut_ptr()
            },
            nFileCount: 0,
            _pad3: 0,
            lpFiles: ptr::null_mut(),
        };
        let mut id_buf = [0u8; 64];
        assert_eq!(
            MAPISaveMail(session, 0, &mut msg, 0, 0, id_buf.as_mut_ptr()),
            SUCCESS_SUCCESS
        );
        id_buf
    }

    #[test]
    fn export_registered_in_mapi32_and_mapistub_ordinal_227() {
        let _: unsafe extern "win64" fn(LHANDLE, ULONG, *mut VbRecip, ULONG, ULONG) -> ULONG =
            BMAPIDetails;
        let ptr = crate::lookup("mapi32.dll", "BMAPIDetails").expect("mapi32.dll!BMAPIDetails");
        assert_eq!(ptr, BMAPIDetails as *const ());
        assert!(!crate::is_wine_stub(ptr));
        assert_eq!(crate::lookup_ordinal("mapi32.dll", 227), Some(ptr));
        assert_eq!(crate::lookup("mapistub.dll", "BMAPIDetails"), Some(ptr));
        assert_eq!(crate::lookup_ordinal("mapistub.dll", 227), Some(ptr));
    }

    #[test]
    fn negative_validation_guard_and_headless_refusal() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut session: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut session),
                SUCCESS_SUCCESS
            );

            let b_addr = bstr_a(b"SMTP:alice@example.invalid");
            let b_name = bstr_a(b"Alice Local");
            let mut rec = VbRecip {
                ul_reserved: 0,
                ul_recip_class: MAPI_TO,
                name: b_name,
                address: b_addr,
                ul_eid_size: 0,
                _pad: 0,
                eid: ptr::null_mut(),
            };

            // Reserved, flags, null/invalid pointers, bad fields.
            assert_eq!(BMAPIDetails(0, 0, &mut rec, 0, 1), MAPI_E_FAILURE);
            assert_eq!(BMAPIDetails(0, 0, &mut rec, 0x8000_0000, 0), MAPI_E_NOT_SUPPORTED);
            assert_eq!(BMAPIDetails(0, 0, ptr::null_mut(), 0, 0), MAPI_E_FAILURE);

            rec.ul_reserved = 1;
            assert_eq!(BMAPIDetails(0, 0, &mut rec, 0, 0), MAPI_E_INVALID_RECIPS);
            rec.ul_reserved = 0;

            rec.ul_recip_class = 4;
            assert_eq!(BMAPIDetails(0, 0, &mut rec, 0, 0), MAPI_E_INVALID_RECIPS);
            rec.ul_recip_class = MAPI_TO;

            rec.ul_eid_size = 8;
            assert_eq!(BMAPIDetails(0, 0, &mut rec, 0, 0), MAPI_E_INVALID_RECIPS);
            let b_bad_eid = bstr_a(b"!!!not-uuencoded!!!");
            rec.eid = b_bad_eid;
            assert_eq!(BMAPIDetails(0, 0, &mut rec, 0, 0), MAPI_E_INVALID_RECIPS);
            SysFreeString(b_bad_eid);
            rec.ul_eid_size = 0;
            rec.eid = ptr::null_mut();

            // Invalid session & invalid owner HWND.
            assert_eq!(BMAPIDetails(0xDEAD, 0, &mut rec, 0, 0), MAPI_E_INVALID_SESSION);
            assert_eq!(BMAPIDetails(0, 0xDEAD_BEEF, &mut rec, 0, 0), MAPI_E_FAILURE);
            assert_eq!(last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // Empty & unknown recipient.
            let mut empty = VbRecip {
                ul_reserved: 0,
                ul_recip_class: MAPI_TO,
                name: ptr::null_mut(),
                address: ptr::null_mut(),
                ul_eid_size: 0,
                _pad: 0,
                eid: ptr::null_mut(),
            };
            assert_eq!(BMAPIDetails(session, 0, &mut empty, 0, 0), MAPI_E_UNKNOWN_RECIPIENT);

            let b_unknown = bstr_a(b"Nobody Known");
            empty.name = b_unknown;
            assert_eq!(BMAPIDetails(session, 0, &mut empty, 0, 0), MAPI_E_UNKNOWN_RECIPIENT);
            SysFreeString(b_unknown);

            // Guard-page protection on VbRecip and BSTR boundary.
            let base = VirtualAlloc(
                ptr::null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!base.is_null());
            let guard = base.add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            assert_eq!(BMAPIDetails(0, 0, guard.cast::<VbRecip>(), 0, 0), MAPI_E_FAILURE);
            assert_eq!(
                BMAPIDetails(0, 0, guard.sub(8).cast::<VbRecip>(), 0, 0),
                MAPI_E_FAILURE
            );
            ptr::write_unaligned(guard.sub(4).cast::<u32>(), 0u32);
            let mut bad_bstr_rec = VbRecip {
                ul_reserved: 0,
                ul_recip_class: MAPI_TO,
                name: guard.cast::<u16>(),
                address: ptr::null_mut(),
                ul_eid_size: 0,
                _pad: 0,
                eid: ptr::null_mut(),
            };
            assert_eq!(BMAPIDetails(0, 0, &mut bad_bstr_rec, 0, 0), MAPI_E_INVALID_RECIPS);
            assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);

            // Headless without hook MUST refuse with MAPI_E_NOT_SUPPORTED + 1459.
            assert_eq!(BMAPIDetails(0, 0, &mut rec, 0, 0), MAPI_E_NOT_SUPPORTED);
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            SysFreeString(b_addr);
            SysFreeString(b_name);
            assert_eq!(MAPILogoff(session, 0, 0, 0), SUCCESS_SUCCESS);
        }
    }

    #[test]
    fn interactive_modal_details_mailbox_identities_and_guards() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut session: LHANDLE = 0;
            let mut other_session: LHANDLE = 0;
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut session),
                SUCCESS_SUCCESS
            );
            assert_eq!(
                MAPILogon(0, ptr::null_mut(), ptr::null_mut(), 0, 0, &mut other_session),
                SUCCESS_SUCCESS
            );

            let alice_eid: [u8; 6] = [0x01, 0x00, 0xAB, 0xCD, 0xEF, 0x42];
            let msg1_id = save_session_message(
                session,
                Some((b"Alice Originator", b"SMTP:alice@example.invalid", &alice_eid)),
                &[
                    (MAPI_TO, b"Shared Name", b"SMTP:shared1@example.invalid", &[]),
                    (MAPI_CC, b"Shared Name", b"SMTP:shared2@example.invalid", &[]),
                    (MAPI_BCC, b"Bob Custom", b"EX:/o=Local/cn=Bob", &[]),
                ],
            );

            // Ambiguous display name rejected before UI, while explicit address disambiguates.
            let b_shared = bstr_a(b"Shared Name");
            let mut ambig = VbRecip {
                ul_reserved: 0,
                ul_recip_class: MAPI_TO,
                name: b_shared,
                address: ptr::null_mut(),
                ul_eid_size: 0,
                _pad: 0,
                eid: ptr::null_mut(),
            };
            assert_eq!(
                BMAPIDetails(session, 0, &mut ambig, 0, 0),
                MAPI_E_AMBIGUOUS_RECIPIENT
            );
            let b_shared2 = bstr_a(b"SMTP:shared2@example.invalid");
            ambig.address = b_shared2;
            let mut rc_disambig = u32::MAX;
            let st_disambig = with_hook(
                HookState::new(HookAction::ClickButton(IDOK), ptr::null_mut()),
                || {
                    rc_disambig = BMAPIDetails(session, 0, &mut ambig, 0, 0);
                },
            );
            assert_eq!(rc_disambig, SUCCESS_SUCCESS);
            assert!(st_disambig.body.contains("Name: Shared Name"));
            assert!(st_disambig.body.contains("Address: SMTP:shared2@example.invalid"));
            SysFreeString(b_shared2);
            SysFreeString(b_shared);

            // Second message mentioning the same Bob Custom identity must deduplicate,
            // not become ambiguous.
            let msg2_id = save_session_message(
                session,
                None,
                &[(MAPI_TO, b"Bob Custom", b"EX:/o=Local/cn=Bob", &[])],
            );

            let owner = make_owner("Details Owner");
            let owner_u32 = owner as usize as ULONG;

            // 1. BMAPIResolveName -> BMAPIDetails OK + owner modal disable/re-enable.
            let b_query = bstr_a(b"carol@example.invalid");
            let mut resolved_rec: VbRecip = std::mem::zeroed();
            assert_eq!(
                BMAPIResolveName(0, 0, b_query, 0, 0, &mut resolved_rec),
                SUCCESS_SUCCESS
            );
            let mut rc = u32::MAX;
            let st = with_hook(HookState::new(HookAction::ClickButton(IDOK), owner), || {
                rc = BMAPIDetails(0, owner_u32, &mut resolved_rec, 0, 0);
            });
            assert_eq!(rc, SUCCESS_SUCCESS);
            assert!(st.fired && st.has_icon && st.owner_disabled);
            assert_eq!(st.focus_id, IDOK);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            assert_eq!(st.caption, "Recipient Details");
            assert!(st.body.contains("Name: carol@example.invalid"));
            assert!(st.body.contains("Address: SMTP:carol@example.invalid"));
            assert!(st.body.contains("Class: To"));
            assert!(st.body.contains("Entry ID: (none)"));
            assert!(st.body.contains("Access: Standard"));

            // 2. Cancel & WM_CLOSE -> MAPI_USER_ABORT.
            let st_cancel = with_hook(
                HookState::new(HookAction::ClickButton(IDCANCEL), owner),
                || {
                    rc = BMAPIDetails(0, owner_u32, &mut resolved_rec, 0, 0);
                },
            );
            assert_eq!(rc, MAPI_USER_ABORT);
            assert!(st_cancel.fired);

            let st_close = with_hook(HookState::new(HookAction::Close, ptr::null_mut()), || {
                rc = BMAPIDetails(0, 0, &mut resolved_rec, MAPI_AB_NOMODIFY, 0);
            });
            assert_eq!(rc, MAPI_USER_ABORT);
            assert_eq!(st_close.caption, "Recipient Details (Read-Only)");
            assert!(st_close.body.contains("Access: Read-only"));

            SysFreeString(b_query);
            SysFreeString(resolved_rec.name);
            SysFreeString(resolved_rec.address);

            // 3. EntryID lookup in session mailbox + PAGE_READONLY unaligned (+1) VbRecip.
            let (eid_sz, b_eid) = encode_eid_bstr(&alice_eid);
            let page = VirtualAlloc(
                ptr::null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!page.is_null());
            let odd_rec = page.add(1).cast::<VbRecip>();
            ptr::write_unaligned(
                odd_rec,
                VbRecip {
                    ul_reserved: 0,
                    ul_recip_class: MAPI_ORIG,
                    name: ptr::null_mut(),
                    address: ptr::null_mut(),
                    ul_eid_size: eid_sz,
                    _pad: 0,
                    eid: b_eid,
                },
            );
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            let st_eid = with_hook(
                HookState::new(HookAction::ClickButton(IDOK), ptr::null_mut()),
                || {
                    rc = BMAPIDetails(session, 0, odd_rec, MAPI_AB_NOMODIFY, 0);
                },
            );
            assert_eq!(rc, SUCCESS_SUCCESS);
            assert!(st_eid.body.contains("Name: Alice Originator"));
            assert!(st_eid.body.contains("Address: SMTP:alice@example.invalid"));
            assert!(st_eid.body.contains("Class: Originator"));
            assert!(st_eid.body.contains("Entry ID: 0100ABCDEF42"));
            assert!(st_eid.body.contains("Access: Read-only"));

            // Other session must NOT see session's private mailbox EntryID.
            assert_eq!(
                BMAPIDetails(other_session, 0, odd_rec, 0, 0),
                MAPI_E_UNKNOWN_RECIPIENT
            );
            assert_eq!(VirtualFree(page.cast(), 0, MEM_RELEASE), TRUE);
            SysFreeString(b_eid);

            // 4. Display-name lookup for non-SMTP custom mailbox identity.
            let b_bob = bstr_a(b"Bob Custom");
            let mut bob_rec = VbRecip {
                ul_reserved: 0,
                ul_recip_class: MAPI_BCC,
                name: b_bob,
                address: ptr::null_mut(),
                ul_eid_size: 0,
                _pad: 0,
                eid: ptr::null_mut(),
            };
            let st_bob = with_hook(
                HookState::new(HookAction::ClickButton(IDOK), ptr::null_mut()),
                || {
                    rc = BMAPIDetails(session, 0, &mut bob_rec, 0, 0);
                },
            );
            assert_eq!(rc, SUCCESS_SUCCESS);
            assert!(st_bob.body.contains("Name: Bob Custom"));
            assert!(st_bob.body.contains("Address: EX:/o=Local/cn=Bob"));
            assert!(st_bob.body.contains("Class: Bcc"));

            // 5. Reentrant BMAPIDetails inside hook returns MAPI_E_FAILURE cleanly.
            let st_reent = with_hook(
                HookState::new(HookAction::ReentrantCall, ptr::null_mut()),
                || {
                    rc = BMAPIDetails(session, 0, &mut bob_rec, 0, 0);
                },
            );
            assert_eq!(rc, SUCCESS_SUCCESS);
            assert_eq!(st_reent.reentrant_rc, MAPI_E_FAILURE);

            // 6. Deleting both messages removes identity from session mailbox.
            assert_eq!(
                MAPIDeleteMail(session, 0, msg1_id.as_ptr() as LPSTR, 0, 0),
                SUCCESS_SUCCESS
            );
            assert_eq!(
                MAPIDeleteMail(session, 0, msg2_id.as_ptr() as LPSTR, 0, 0),
                SUCCESS_SUCCESS
            );
            assert_eq!(
                BMAPIDetails(session, 0, &mut bob_rec, 0, 0),
                MAPI_E_UNKNOWN_RECIPIENT
            );
            SysFreeString(b_bob);

            // 7. Logging off session during modal hook causes post-dialog MAPI_E_INVALID_SESSION.
            let b_smtp = bstr_a(b"SMTP:logoff@example.invalid");
            let mut logoff_rec = VbRecip {
                ul_reserved: 0,
                ul_recip_class: MAPI_TO,
                name: ptr::null_mut(),
                address: b_smtp,
                ul_eid_size: 0,
                _pad: 0,
                eid: ptr::null_mut(),
            };
            let st_logoff = with_hook(
                HookState::new(HookAction::LogoffSession(session), ptr::null_mut()),
                || {
                    rc = BMAPIDetails(session, 0, &mut logoff_rec, 0, 0);
                },
            );
            assert!(st_logoff.fired);
            assert_eq!(rc, MAPI_E_INVALID_SESSION);
            SysFreeString(b_smtp);

            assert_eq!(window::DestroyWindow(owner), TRUE);
            assert_eq!(MAPILogoff(other_session, 0, 0, 0), SUCCESS_SUCCESS);
        }
    }
}
