//! Verified `windows.storage.dll` Shell link serialization and folder
//! localization exports:
//! - `SerializeLinkToText` (Win11 `#576`, RVA `0x5bc130`)
//! - `DeserializeTextToLink` (Win11 `#174`, RVA `0x19cd80`)
//! - `CreateLocalizationDesktopIni` (Win11 `#160`, RVA `0x4b2e00`)
//!
//! ABI, GUIDs, wire codec, and error semantics were verified statically via
//! `llvm-objdump -p/-d/-s` against the retail x64 `windows.storage.dll`
//! reference and public Windows SDK / MS-SHLLINK documentation.
//!
//! `CPrivateProfileCache_Save` (Win11 `#127`, RVA `0x334830`) is intentionally
//! omitted: disassembly shows a zero-arg `void` Explorer-only routine gated on
//! `Global_WindowsStorage_esServerMode == 3` that serializes an unexported
//! internal `CPrivateProfileCache` table to a private cross-process shared
//! memory COM service (`{1f486a52-3cb1-48fd-8f50-b8dc300d9f9d}` /
//! `{ecf31d61-e474-453c-bee7-de68e441c6d0}`), leaving no guest-local positive
//! route without guessing private interfaces or shipping an inert no-op.

use crate::com::{
    com_call_qi, com_call_release, com_call_slot, guid, register_vtable_once, write_guid,
    write_null_out, Guid, IID_IPersist, IID_IUnknown,
};
use crate::kernel32::{file, memory, profile, threads};
use crate::misc::{combase::interface, shcore, shell32, shlwapi};
use crate::strings::{to_wide_z, write_wide_buf};
use crate::teb::last_error;
use crate::thread::defer_lock;
use crate::types::{
    err, BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER,
    FALSE, HRESULT, INT, INVALID_HANDLE_VALUE, LPCWSTR, LPWSTR, S_FALSE, S_OK, ULONG, WORD,
};
use std::ffi::c_void;
use std::os::unix::fs::MetadataExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

// Verified GUIDs from windows.storage.dll .rdata & public SDK (objidl.h, shobjidl.h).
const CLSID_SHELL_LINK: Guid = guid("00021401-0000-0000-c000-000000000046");
const IID_IPERSIST_STREAM: Guid = guid("00000109-0000-0000-c000-000000000046");
const IID_ISHELL_LINK_W: Guid = guid("000214f9-0000-0000-c000-000000000046");

const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const INTSAFE_E_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as i32;
const STG_E_READFAULT: HRESULT = 0x8003_001Eu32 as i32;
const STG_E_WRITEFAULT: HRESULT = 0x8003_001Du32 as i32;

const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const LPTR: u32 = 0x0040;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_DELETE: u32 = 0x0000_0004;
const CREATE_NEW: u32 = 1;

const MAX_PATH_CHARS: usize = 260;
const MAX_INI_VALUE_CHARS: usize = 32_768;
const MAX_LINK_BYTES: usize = 1024 * 1024;
const MAX_LINK_TEXT_UNITS: usize = 2 * 1024 * 1024;
const MAX_SERIALIZED_STREAM_BYTES: usize = 16 * 1024 * 1024;
const WIN32_FIND_DATAW_SIZE: usize = 592;
const SW_SHOWNORMAL: i32 = 1;

// MS-SHLLINK 2.1 header and LinkFlags constants.
const SHLLINK_HEADER_SIZE: usize = 0x4C;
const SLDF_HAS_ID_LIST: u32 = 0x0000_0001;
const SLDF_HAS_LINK_INFO: u32 = 0x0000_0002;
const SLDF_HAS_NAME: u32 = 0x0000_0004;
const SLDF_HAS_RELPATH: u32 = 0x0000_0008;
const SLDF_HAS_WORKINGDIR: u32 = 0x0000_0010;
const SLDF_HAS_ARGS: u32 = 0x0000_0020;
const SLDF_HAS_ICONLOCATION: u32 = 0x0000_0040;
const SLDF_UNICODE: u32 = 0x0000_0080;

/// Exact 64-character encoding table from `windows.storage.dll` `.rdata` `0x1806c7fc0`.
const LINK_TEXT_TABLE: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const SHELL_CLASS_INFO_SECTION: &str = ".ShellClassInfo";
const LOCALIZED_RESOURCE_NAME_KEY: &str = "LocalizedResourceName";
const CLEARED_SHELL_CLASS_KEYS: &[&str] = &["InfoTip", "IconResource", "IconFile", "IconIndex"];

static DESKTOP_INI_LOCK: Mutex<()> = Mutex::new(());

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

#[inline]
fn last_failure_hr() -> HRESULT {
    match last_error() {
        0 => E_FAIL,
        code => hresult_from_win32(code),
    }
}

/// Owned COM interface pointer that validates slot 2 (`Release`) before adopting
/// and again before releasing, preventing jumps to corrupted or non-executable
/// guest vtable entries on drop.
struct CheckedComPtr(*mut c_void);

impl CheckedComPtr {
    unsafe fn adopt(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_NOINTERFACE);
        }
        interface::method(raw, 2)?;
        Ok(Self(raw))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for CheckedComPtr {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() && interface::method(self.0, 2).is_ok() {
                com_call_release(self.0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Exact LSB-first 6-bit codec (windows.storage.dll 0x1800f0440 & 0x1800ac530)
// ---------------------------------------------------------------------------

/// Compute exact UTF-16 output length (including NUL terminator) for `cb` bytes,
/// matching `windows.storage.dll` `0x1800f048e..0x1800f0500`.
fn encoded_wide_units_with_nul(cb: u32) -> Result<usize, HRESULT> {
    let bits = (cb as u64) << 3;
    if bits > u32::MAX as u64 {
        return Err(INTSAFE_E_ARITHMETIC_OVERFLOW);
    }
    let plus4 = (bits as u32)
        .checked_add(4)
        .ok_or(INTSAFE_E_ARITHMETIC_OVERFLOW)?;
    let chars = (plus4 / 6) as usize;
    chars.checked_add(1).ok_or(INTSAFE_E_ARITHMETIC_OVERFLOW)
}

/// Decode UTF-16LE LSB-first 6-bit text into raw bytes, matching
/// `windows.storage.dll` `0x1800ac530..0x1800ac6b5`.
fn decode_link_text_units(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity((units.len() * 3) / 4);
    let mut cur: u8 = 0;
    let mut bit_pos: u32 = 0;
    for &ch in units {
        let val: u8 = match ch {
            0x0030..=0x0039 => (ch as u8).wrapping_add(4),
            0x0061..=0x007a => (ch as u8).wrapping_sub(0x47),
            0x0041..=0x005a => (ch as u8).wrapping_sub(0x41),
            0x002b => 0x3e,
            0x002f => 0x3f,
            _ => 0xff,
        };
        cur |= if bit_pos == 0 {
            val
        } else {
            val.wrapping_shl(bit_pos)
        };
        bit_pos += 6;
        if bit_pos >= 8 {
            out.push(cur);
            bit_pos -= 8;
            cur = if bit_pos == 0 {
                0
            } else {
                val >> (6 - bit_pos)
            };
        }
    }
    out
}

/// Encode `cb` bytes read from `stream` into a `LocalAlloc(LPTR, ...)` wide
/// string, matching `windows.storage.dll` `0x1800f0440..0x1800f0642`.
unsafe fn encode_stream_to_local_wide(stream: *mut c_void, cb: u32) -> Result<LPWSTR, HRESULT> {
    if cb as usize > MAX_SERIALIZED_STREAM_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    interface::method(stream, 3)?; // IStream::Read
    let cch = encoded_wide_units_with_nul(cb)?;
    let alloc_bytes = cch.checked_mul(2).ok_or(INTSAFE_E_ARITHMETIC_OVERFLOW)?;
    let out = memory::LocalAlloc(LPTR, alloc_bytes) as LPWSTR;
    if out.is_null() {
        return Err(E_OUTOFMEMORY);
    }

    let mut remaining = cb as usize;
    let mut buf = [0u8; 0x200];
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut pos: usize = 0;

    while remaining > 0 {
        let chunk = remaining.min(buf.len());
        let mut read: u32 = 0;
        let hr = com_call_slot(
            stream,
            3,
            buf.as_mut_ptr() as u64,
            chunk as u64,
            (&mut read as *mut u32) as u64,
        );
        if hr < 0 {
            memory::LocalFree(out.cast());
            return Err(hr);
        }
        if read as usize != chunk {
            memory::LocalFree(out.cast());
            return Err(E_FAIL);
        }
        for &byte in &buf[..chunk] {
            acc |= (byte as u32) << bits;
            bits += 2;
            out.add(pos)
                .write_unaligned(LINK_TEXT_TABLE[(acc & 0x3f) as usize] as u16);
            pos += 1;
            acc >>= 6;
            if bits >= 6 {
                out.add(pos)
                    .write_unaligned(LINK_TEXT_TABLE[(acc & 0x3f) as usize] as u16);
                pos += 1;
                acc >>= 6;
                bits -= 6;
            }
        }
        remaining -= chunk;
    }

    if bits != 0 {
        out.add(pos)
            .write_unaligned(LINK_TEXT_TABLE[(acc & 0x3f) as usize] as u16);
        pos += 1;
    }
    out.add(pos).write_unaligned(0u16);
    Ok(out)
}

unsafe fn write_all_to_stream(stream: *mut c_void, data: &[u8]) -> HRESULT {
    if let Err(hr) = interface::method(stream, 4) {
        return hr;
    }
    let mut offset = 0usize;
    while offset < data.len() {
        let chunk = (data.len() - offset).min(0x1000);
        let mut written: u32 = 0;
        let hr = com_call_slot(
            stream,
            4,
            data[offset..].as_ptr() as u64,
            chunk as u64,
            (&mut written as *mut u32) as u64,
        );
        if hr < 0 {
            return hr;
        }
        if written as usize != chunk {
            return STG_E_WRITEFAULT;
        }
        offset += chunk;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Built-in MS-SHLLINK CLSID_ShellLink fallback (used only when unregistered)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ShellLinkState {
    dirty: bool,
    file_attributes: u32,
    times: [u8; 24],
    file_size: u32,
    icon_index: i32,
    show_cmd: i32,
    hotkey: u16,
    idlist: Option<Vec<u8>>,
    link_info: Option<Vec<u8>>,
    description: Option<String>,
    relative_path: Option<String>,
    working_dir: Option<String>,
    arguments: Option<String>,
    icon_location: Option<String>,
    path: Option<String>,
    extra_blocks: Vec<Vec<u8>>,
}

impl Default for ShellLinkState {
    fn default() -> Self {
        Self {
            dirty: false,
            file_attributes: 0,
            times: [0u8; 24],
            file_size: 0,
            icon_index: 0,
            show_cmd: SW_SHOWNORMAL,
            hotkey: 0,
            idlist: None,
            link_info: None,
            description: None,
            relative_path: None,
            working_dir: None,
            arguments: None,
            icon_location: None,
            path: None,
            extra_blocks: Vec::new(),
        }
    }
}

fn read_u16_le(bytes: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(..2)?.try_into().ok()?))
}

fn read_u32_le(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
}

fn validate_idlist_bytes(mut items: &[u8]) -> Option<()> {
    if items.len() < 2 {
        return None;
    }
    while items.len() > 2 {
        let cb = read_u16_le(items)? as usize;
        if cb < 2 || cb > items.len() {
            return None;
        }
        items = &items[cb..];
    }
    (items == [0, 0]).then_some(())
}

fn parse_shllink_string<'a>(data: &'a [u8], wide: bool) -> Option<(String, &'a [u8])> {
    let count = read_u16_le(data)? as usize;
    let byte_len = if wide { count.checked_mul(2)? } else { count };
    let (raw, rest) = data.get(2..)?.split_at_checked(byte_len)?;
    let s = if wide {
        let mut units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        if units.last() == Some(&0) {
            units.pop();
        }
        String::from_utf16(&units).ok()?
    } else {
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
        std::str::from_utf8(trimmed).ok()?.to_owned()
    };
    Some((s, rest))
}

fn parse_ms_shllink(bytes: &[u8]) -> Option<ShellLinkState> {
    if bytes.len() > MAX_LINK_BYTES {
        return None;
    }
    let (hdr, mut rest) = bytes.split_at_checked(SHLLINK_HEADER_SIZE)?;
    if read_u32_le(hdr)? as usize != SHLLINK_HEADER_SIZE
        || hdr[4..20] != CLSID_SHELL_LINK.to_bytes()
    {
        return None;
    }
    let flags = read_u32_le(&hdr[20..24])?;
    let mut state = ShellLinkState {
        dirty: false,
        file_attributes: read_u32_le(&hdr[24..28])?,
        times: hdr[28..52].try_into().ok()?,
        file_size: read_u32_le(&hdr[52..56])?,
        icon_index: read_u32_le(&hdr[56..60])? as i32,
        show_cmd: read_u32_le(&hdr[60..64])? as i32,
        hotkey: read_u16_le(&hdr[64..66])?,
        ..ShellLinkState::default()
    };

    if flags & SLDF_HAS_ID_LIST != 0 {
        let len = read_u16_le(rest)? as usize;
        let (idlist, next) = rest.get(2..)?.split_at_checked(len)?;
        validate_idlist_bytes(idlist)?;
        state.idlist = Some(idlist.to_vec());
        rest = next;
    }

    if flags & SLDF_HAS_LINK_INFO != 0 {
        let len = read_u32_le(rest)? as usize;
        if len < 0x1c {
            return None;
        }
        let (info, next) = rest.split_at_checked(len)?;
        let header_size = read_u32_le(info.get(4..)?)? as usize;
        if header_size > len || (header_size != 0x1c && header_size < 0x24) {
            return None;
        }
        state.link_info = Some(info.to_vec());
        rest = next;
    }

    let wide = flags & SLDF_UNICODE != 0;
    if flags & SLDF_HAS_NAME != 0 {
        let (s, next) = parse_shllink_string(rest, wide)?;
        state.description = Some(s);
        rest = next;
    }
    if flags & SLDF_HAS_RELPATH != 0 {
        let (s, next) = parse_shllink_string(rest, wide)?;
        state.relative_path = Some(s);
        rest = next;
    }
    if flags & SLDF_HAS_WORKINGDIR != 0 {
        let (s, next) = parse_shllink_string(rest, wide)?;
        state.working_dir = Some(s);
        rest = next;
    }
    if flags & SLDF_HAS_ARGS != 0 {
        let (s, next) = parse_shllink_string(rest, wide)?;
        state.arguments = Some(s);
        rest = next;
    }
    if flags & SLDF_HAS_ICONLOCATION != 0 {
        let (s, next) = parse_shllink_string(rest, wide)?;
        state.icon_location = Some(s);
        rest = next;
    }

    while rest.len() >= 4 {
        let block_size = read_u32_le(rest)? as usize;
        if block_size < 4 {
            break;
        }
        let (block, next) = rest.split_at_checked(block_size)?;
        state.extra_blocks.push(block.to_vec());
        rest = next;
    }

    Some(state)
}

fn encode_shllink_string_wide(out: &mut Vec<u8>, s: &str) -> Result<(), HRESULT> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let count = u16::try_from(units.len()).map_err(|_| E_FAIL)?;
    out.extend_from_slice(&count.to_le_bytes());
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    Ok(())
}

fn encode_ms_shllink(state: &ShellLinkState) -> Result<Vec<u8>, HRESULT> {
    let mut flags: u32 = 0;
    if state.idlist.is_some() {
        flags |= SLDF_HAS_ID_LIST;
    }
    if state.link_info.is_some() {
        flags |= SLDF_HAS_LINK_INFO;
    }
    if state.description.is_some() {
        flags |= SLDF_HAS_NAME | SLDF_UNICODE;
    }
    if state.relative_path.is_some() {
        flags |= SLDF_HAS_RELPATH | SLDF_UNICODE;
    }
    if state.working_dir.is_some() {
        flags |= SLDF_HAS_WORKINGDIR | SLDF_UNICODE;
    }
    if state.arguments.is_some() {
        flags |= SLDF_HAS_ARGS | SLDF_UNICODE;
    }
    if state.icon_location.is_some() {
        flags |= SLDF_HAS_ICONLOCATION | SLDF_UNICODE;
    }

    let mut out = vec![0u8; SHLLINK_HEADER_SIZE];
    out[0..4].copy_from_slice(&(SHLLINK_HEADER_SIZE as u32).to_le_bytes());
    out[4..20].copy_from_slice(&CLSID_SHELL_LINK.to_bytes());
    out[20..24].copy_from_slice(&flags.to_le_bytes());
    out[24..28].copy_from_slice(&state.file_attributes.to_le_bytes());
    out[28..52].copy_from_slice(&state.times);
    out[52..56].copy_from_slice(&state.file_size.to_le_bytes());
    out[56..60].copy_from_slice(&(state.icon_index as u32).to_le_bytes());
    out[60..64].copy_from_slice(&(state.show_cmd as u32).to_le_bytes());
    out[64..66].copy_from_slice(&state.hotkey.to_le_bytes());

    if let Some(ref idlist) = state.idlist {
        let len = u16::try_from(idlist.len()).map_err(|_| E_FAIL)?;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(idlist);
    }
    if let Some(ref info) = state.link_info {
        out.extend_from_slice(info);
    }
    if let Some(ref s) = state.description {
        encode_shllink_string_wide(&mut out, s)?;
    }
    if let Some(ref s) = state.relative_path {
        encode_shllink_string_wide(&mut out, s)?;
    }
    if let Some(ref s) = state.working_dir {
        encode_shllink_string_wide(&mut out, s)?;
    }
    if let Some(ref s) = state.arguments {
        encode_shllink_string_wide(&mut out, s)?;
    }
    if let Some(ref s) = state.icon_location {
        encode_shllink_string_wide(&mut out, s)?;
    }
    for block in &state.extra_blocks {
        out.extend_from_slice(block);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    Ok(out)
}

#[repr(C)]
struct ShellLinkObj {
    vtbl_link: *const usize,
    vtbl_persist: *const usize,
    ref_count: AtomicU32,
    state: Mutex<ShellLinkState>,
}

static SHELL_LINK_VTBL: OnceLock<[usize; 21]> = OnceLock::new();
static SHELL_LINK_PERSIST_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

impl ShellLinkObj {
    fn link_vtbl() -> *const usize {
        register_vtable_once(&SHELL_LINK_VTBL, || {
            [
                sl_qi as *const () as usize,
                sl_add_ref as *const () as usize,
                sl_release as *const () as usize,
                sl_get_path as *const () as usize,
                sl_get_id_list as *const () as usize,
                sl_set_id_list as *const () as usize,
                sl_get_description as *const () as usize,
                sl_set_description as *const () as usize,
                sl_get_working_dir as *const () as usize,
                sl_set_working_dir as *const () as usize,
                sl_get_arguments as *const () as usize,
                sl_set_arguments as *const () as usize,
                sl_get_hotkey as *const () as usize,
                sl_set_hotkey as *const () as usize,
                sl_get_show_cmd as *const () as usize,
                sl_set_show_cmd as *const () as usize,
                sl_get_icon_location as *const () as usize,
                sl_set_icon_location as *const () as usize,
                sl_set_relative_path as *const () as usize,
                sl_resolve as *const () as usize,
                sl_set_path as *const () as usize,
            ]
        })
    }

    fn persist_vtbl() -> *const usize {
        register_vtable_once(&SHELL_LINK_PERSIST_VTBL, || {
            [
                slp_qi as *const () as usize,
                slp_add_ref as *const () as usize,
                slp_release as *const () as usize,
                slp_get_class_id as *const () as usize,
                slp_is_dirty as *const () as usize,
                slp_load as *const () as usize,
                slp_save as *const () as usize,
                slp_get_size_max as *const () as usize,
            ]
        })
    }

    fn new_persist_stream() -> *mut c_void {
        let obj = Box::into_raw(Box::new(Self {
            vtbl_link: Self::link_vtbl(),
            vtbl_persist: Self::persist_vtbl(),
            ref_count: AtomicU32::new(1),
            state: Mutex::new(ShellLinkState::default()),
        }));
        unsafe { (&raw mut (*obj).vtbl_persist).cast::<c_void>() }
    }

    unsafe fn from_persist(this: *mut c_void) -> *mut Self {
        this.cast::<u8>()
            .sub(std::mem::offset_of!(ShellLinkObj, vtbl_persist))
            .cast::<Self>()
    }

    unsafe fn qi(obj: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
            return E_POINTER;
        }
        write_null_out(ppv);
        if riid.is_null() || !shell32::accessible(riid.cast::<u8>(), 16, false) {
            return E_POINTER;
        }
        let iid = riid.read_unaligned();
        let target = if iid == IID_IUnknown || iid == IID_ISHELL_LINK_W {
            obj.cast::<c_void>()
        } else if iid == IID_IPersist || iid == IID_IPERSIST_STREAM {
            (&raw mut (*obj).vtbl_persist).cast::<c_void>()
        } else {
            return E_NOINTERFACE;
        };
        (*obj).ref_count.fetch_add(1, Ordering::Relaxed);
        ppv.write_unaligned(target);
        S_OK
    }

    unsafe fn add_ref(obj: *mut Self) -> ULONG {
        (*obj).ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe fn release(obj: *mut Self) -> ULONG {
        let prev = (*obj).ref_count.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(obj));
            0
        } else {
            prev - 1
        }
    }
}

unsafe fn copy_optional_wide_out(value: Option<&str>, buf: LPWSTR, cch: INT) -> HRESULT {
    if buf.is_null() || cch <= 0 {
        return E_INVALIDARG;
    }
    let cap = cch as usize;
    if !shell32::accessible(buf, cap, true) {
        return E_POINTER;
    }
    write_wide_buf(value.unwrap_or(""), buf, cap);
    S_OK
}

unsafe fn read_optional_link_string(ptr: LPCWSTR) -> Result<Option<String>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    let units = shell32::checked_units(ptr, MAX_INI_VALUE_CHARS).map_err(|code| {
        if code == err::ERROR_NOACCESS {
            E_POINTER
        } else {
            E_INVALIDARG
        }
    })?;
    if units.len() == MAX_INI_VALUE_CHARS {
        return Err(E_INVALIDARG);
    }
    let s = String::from_utf16(&units)
        .map_err(|_| hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION))?;
    Ok(Some(s))
}

unsafe extern "win64" fn sl_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ShellLinkObj::qi(this.cast(), riid, ppv)
}

unsafe extern "win64" fn sl_add_ref(this: *mut c_void) -> ULONG {
    ShellLinkObj::add_ref(this.cast())
}

unsafe extern "win64" fn sl_release(this: *mut c_void) -> ULONG {
    ShellLinkObj::release(this.cast())
}

unsafe extern "win64" fn sl_get_path(
    this: *mut c_void,
    psz_file: LPWSTR,
    cch: INT,
    pfd: *mut u8,
    _flags: DWORD,
) -> HRESULT {
    if !pfd.is_null() {
        if !shell32::accessible(pfd, WIN32_FIND_DATAW_SIZE, true) {
            return E_POINTER;
        }
        std::ptr::write_bytes(pfd, 0, WIN32_FIND_DATAW_SIZE);
    }
    if psz_file.is_null() || cch <= 0 {
        return E_INVALIDARG;
    }
    let cap = cch as usize;
    if !shell32::accessible(psz_file, cap, true) {
        return E_POINTER;
    }
    let obj = &*this.cast::<ShellLinkObj>();
    let state = defer_lock(&obj.state);
    if !pfd.is_null() {
        pfd.cast::<u32>().write_unaligned(state.file_attributes);
        std::ptr::copy_nonoverlapping(state.times.as_ptr(), pfd.add(4), 24);
        pfd.add(0x20).cast::<u32>().write_unaligned(state.file_size);
    }
    let resolved = if let Some(ref p) = state.path {
        Some(p.clone())
    } else if let Some(ref idlist) = state.idlist {
        let mut wide = [0u16; MAX_PATH_CHARS];
        if shell32::SHGetPathFromIDListW(idlist.as_ptr(), wide.as_mut_ptr()) != FALSE {
            let len = wide.iter().position(|&u| u == 0).unwrap_or(wide.len());
            String::from_utf16(&wide[..len]).ok()
        } else {
            None
        }
    } else {
        None
    };
    if let Some(path) = resolved {
        write_wide_buf(&path, psz_file, cap);
        S_OK
    } else {
        psz_file.write_unaligned(0);
        S_FALSE
    }
}

unsafe extern "win64" fn sl_get_id_list(this: *mut c_void, ppidl: *mut *mut u8) -> HRESULT {
    if ppidl.is_null() || !shell32::accessible(ppidl, 1, true) {
        return E_POINTER;
    }
    ppidl.write_unaligned(null_mut());
    let obj = &*this.cast::<ShellLinkObj>();
    let state = defer_lock(&obj.state);
    let Some(ref idlist) = state.idlist else {
        return S_FALSE;
    };
    let cloned = shell32::ILClone(idlist.as_ptr());
    if cloned.is_null() {
        return E_OUTOFMEMORY;
    }
    ppidl.write_unaligned(cloned);
    S_OK
}

unsafe extern "win64" fn sl_set_id_list(this: *mut c_void, pidl: *const u8) -> HRESULT {
    let obj = &*this.cast::<ShellLinkObj>();
    if pidl.is_null() {
        let mut state = defer_lock(&obj.state);
        state.idlist = None;
        state.dirty = true;
        return S_OK;
    }
    let mut offset = 0usize;
    let mut bytes = Vec::new();
    loop {
        if offset >= MAX_LINK_BYTES || !shell32::accessible(pidl.add(offset), 2, false) {
            return E_INVALIDARG;
        }
        let lo = pidl.add(offset).read_unaligned();
        let hi = pidl.add(offset + 1).read_unaligned();
        let cb = u16::from_le_bytes([lo, hi]) as usize;
        if cb == 0 {
            bytes.extend_from_slice(&[0, 0]);
            break;
        }
        if cb < 2
            || offset.saturating_add(cb) > MAX_LINK_BYTES
            || !shell32::accessible(pidl.add(offset), cb, false)
        {
            return E_INVALIDARG;
        }
        for i in 0..cb {
            bytes.push(pidl.add(offset + i).read_unaligned());
        }
        offset += cb;
    }
    let mut state = defer_lock(&obj.state);
    state.idlist = Some(bytes);
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn sl_get_description(
    this: *mut c_void,
    psz_name: LPWSTR,
    cch: INT,
) -> HRESULT {
    let obj = &*this.cast::<ShellLinkObj>();
    let state = defer_lock(&obj.state);
    copy_optional_wide_out(state.description.as_deref(), psz_name, cch)
}

unsafe extern "win64" fn sl_set_description(this: *mut c_void, psz_name: LPCWSTR) -> HRESULT {
    let value = match read_optional_link_string(psz_name) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let obj = &*this.cast::<ShellLinkObj>();
    let mut state = defer_lock(&obj.state);
    state.description = value;
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn sl_get_working_dir(
    this: *mut c_void,
    psz_dir: LPWSTR,
    cch: INT,
) -> HRESULT {
    let obj = &*this.cast::<ShellLinkObj>();
    let state = defer_lock(&obj.state);
    copy_optional_wide_out(state.working_dir.as_deref(), psz_dir, cch)
}

unsafe extern "win64" fn sl_set_working_dir(this: *mut c_void, psz_dir: LPCWSTR) -> HRESULT {
    let value = match read_optional_link_string(psz_dir) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let obj = &*this.cast::<ShellLinkObj>();
    let mut state = defer_lock(&obj.state);
    state.working_dir = value;
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn sl_get_arguments(
    this: *mut c_void,
    psz_args: LPWSTR,
    cch: INT,
) -> HRESULT {
    let obj = &*this.cast::<ShellLinkObj>();
    let state = defer_lock(&obj.state);
    copy_optional_wide_out(state.arguments.as_deref(), psz_args, cch)
}

unsafe extern "win64" fn sl_set_arguments(this: *mut c_void, psz_args: LPCWSTR) -> HRESULT {
    let value = match read_optional_link_string(psz_args) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let obj = &*this.cast::<ShellLinkObj>();
    let mut state = defer_lock(&obj.state);
    state.arguments = value;
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn sl_get_hotkey(this: *mut c_void, pw_hotkey: *mut WORD) -> HRESULT {
    if pw_hotkey.is_null() || !shell32::accessible(pw_hotkey, 1, true) {
        return E_POINTER;
    }
    let obj = &*this.cast::<ShellLinkObj>();
    let state = defer_lock(&obj.state);
    pw_hotkey.write_unaligned(state.hotkey);
    S_OK
}

unsafe extern "win64" fn sl_set_hotkey(this: *mut c_void, w_hotkey: WORD) -> HRESULT {
    let obj = &*this.cast::<ShellLinkObj>();
    let mut state = defer_lock(&obj.state);
    state.hotkey = w_hotkey;
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn sl_get_show_cmd(this: *mut c_void, pi_show_cmd: *mut INT) -> HRESULT {
    if pi_show_cmd.is_null() || !shell32::accessible(pi_show_cmd, 1, true) {
        return E_POINTER;
    }
    let obj = &*this.cast::<ShellLinkObj>();
    let state = defer_lock(&obj.state);
    pi_show_cmd.write_unaligned(state.show_cmd);
    S_OK
}

unsafe extern "win64" fn sl_set_show_cmd(this: *mut c_void, i_show_cmd: INT) -> HRESULT {
    let obj = &*this.cast::<ShellLinkObj>();
    let mut state = defer_lock(&obj.state);
    state.show_cmd = i_show_cmd;
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn sl_get_icon_location(
    this: *mut c_void,
    psz_icon_path: LPWSTR,
    cch: INT,
    pi_icon: *mut INT,
) -> HRESULT {
    if !pi_icon.is_null() && !shell32::accessible(pi_icon, 1, true) {
        return E_POINTER;
    }
    let obj = &*this.cast::<ShellLinkObj>();
    let state = defer_lock(&obj.state);
    let hr = copy_optional_wide_out(state.icon_location.as_deref(), psz_icon_path, cch);
    if hr < 0 {
        return hr;
    }
    if !pi_icon.is_null() {
        pi_icon.write_unaligned(state.icon_index);
    }
    S_OK
}

unsafe extern "win64" fn sl_set_icon_location(
    this: *mut c_void,
    psz_icon_path: LPCWSTR,
    i_icon: INT,
) -> HRESULT {
    let value = match read_optional_link_string(psz_icon_path) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let obj = &*this.cast::<ShellLinkObj>();
    let mut state = defer_lock(&obj.state);
    state.icon_location = value;
    state.icon_index = i_icon;
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn sl_set_relative_path(
    this: *mut c_void,
    psz_path_rel: LPCWSTR,
    _reserved: DWORD,
) -> HRESULT {
    let value = match read_optional_link_string(psz_path_rel) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let obj = &*this.cast::<ShellLinkObj>();
    let mut state = defer_lock(&obj.state);
    state.relative_path = value;
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn sl_resolve(
    _this: *mut c_void,
    _hwnd: *mut c_void,
    _flags: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sl_set_path(this: *mut c_void, psz_file: LPCWSTR) -> HRESULT {
    let value = match read_optional_link_string(psz_file) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let idlist = if let Some(ref raw) = value {
        if is_drive_rooted(raw) {
            let wide = to_wide_z(raw);
            let pidl = shell32::SHSimpleIDListFromPath(wide.as_ptr());
            if pidl.is_null() {
                None
            } else {
                let mut len = 0usize;
                let mut copy = Vec::new();
                while len < MAX_LINK_BYTES {
                    let cb = u16::from_le_bytes([*pidl.add(len), *pidl.add(len + 1)]) as usize;
                    if cb == 0 {
                        copy.extend_from_slice(&[0, 0]);
                        break;
                    }
                    if cb < 2 || len + cb > MAX_LINK_BYTES {
                        copy.clear();
                        break;
                    }
                    copy.extend_from_slice(std::slice::from_raw_parts(pidl.add(len), cb));
                    len += cb;
                }
                shell32::ILFree(pidl);
                (!copy.is_empty()).then_some(copy)
            }
        } else {
            None
        }
    } else {
        None
    };
    let obj = &*this.cast::<ShellLinkObj>();
    let mut state = defer_lock(&obj.state);
    state.path = value;
    state.idlist = idlist;
    state.dirty = true;
    S_OK
}

unsafe extern "win64" fn slp_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ShellLinkObj::qi(ShellLinkObj::from_persist(this), riid, ppv)
}

unsafe extern "win64" fn slp_add_ref(this: *mut c_void) -> ULONG {
    ShellLinkObj::add_ref(ShellLinkObj::from_persist(this))
}

unsafe extern "win64" fn slp_release(this: *mut c_void) -> ULONG {
    ShellLinkObj::release(ShellLinkObj::from_persist(this))
}

unsafe extern "win64" fn slp_get_class_id(this: *mut c_void, pclsid: *mut Guid) -> HRESULT {
    let _ = this;
    if pclsid.is_null() || !shell32::accessible(pclsid, 1, true) {
        return E_POINTER;
    }
    write_guid(pclsid, CLSID_SHELL_LINK);
    S_OK
}

unsafe extern "win64" fn slp_is_dirty(this: *mut c_void) -> HRESULT {
    let obj = &*ShellLinkObj::from_persist(this);
    let state = defer_lock(&obj.state);
    if state.dirty {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn slp_load(this: *mut c_void, pstm: *mut c_void) -> HRESULT {
    if let Err(hr) = interface::method(pstm, 3) {
        return hr;
    }
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut read: u32 = 0;
        let hr = com_call_slot(
            pstm,
            3,
            chunk.as_mut_ptr() as u64,
            chunk.len() as u64,
            (&mut read as *mut u32) as u64,
        );
        if hr < 0 {
            return hr;
        }
        if read == 0 {
            break;
        }
        let n = (read as usize).min(chunk.len());
        if data.len().saturating_add(n) > MAX_LINK_BYTES {
            return STG_E_READFAULT;
        }
        data.extend_from_slice(&chunk[..n]);
        if hr == S_FALSE || n < chunk.len() {
            break;
        }
    }
    let Some(parsed) = parse_ms_shllink(&data) else {
        return E_FAIL;
    };
    let obj = &*ShellLinkObj::from_persist(this);
    let mut state = defer_lock(&obj.state);
    *state = parsed;
    S_OK
}

unsafe extern "win64" fn slp_save(
    this: *mut c_void,
    pstm: *mut c_void,
    clear_dirty: BOOL,
) -> HRESULT {
    let obj = &*ShellLinkObj::from_persist(this);
    let encoded = {
        let state = defer_lock(&obj.state);
        match encode_ms_shllink(&state) {
            Ok(bytes) => bytes,
            Err(hr) => return hr,
        }
    };
    let hr = write_all_to_stream(pstm, &encoded);
    if hr < 0 {
        return hr;
    }
    if clear_dirty != FALSE {
        let mut state = defer_lock(&obj.state);
        state.dirty = false;
    }
    S_OK
}

unsafe extern "win64" fn slp_get_size_max(this: *mut c_void, pcb_size: *mut u64) -> HRESULT {
    if pcb_size.is_null() || !shell32::accessible(pcb_size, 1, true) {
        return E_POINTER;
    }
    let obj = &*ShellLinkObj::from_persist(this);
    let state = defer_lock(&obj.state);
    match encode_ms_shllink(&state) {
        Ok(bytes) => {
            pcb_size.write_unaligned(bytes.len() as u64);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// Path validation for CreateLocalizationDesktopIni
// ---------------------------------------------------------------------------

fn is_drive_rooted(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn parse_local_directory_path(raw: &str) -> Result<String, HRESULT> {
    if raw.is_empty() {
        return Err(E_INVALIDARG);
    }
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if is_drive_rooted(rest) {
            rest
        } else {
            return Err(E_INVALIDARG);
        }
    } else if raw.starts_with(r"\\") || raw.starts_with("//") {
        return Err(E_INVALIDARG);
    } else {
        raw
    };
    if !is_drive_rooted(stripped) {
        return Err(E_INVALIDARG);
    }
    for ch in stripped[2..].chars() {
        if (ch as u32) < 0x20 || matches!(ch, '*' | '?' | '"' | '<' | '>' | '|' | ':') {
            return Err(E_INVALIDARG);
        }
    }
    let mut norm = crate::path::normalize(stripped);
    while norm.len() > 3 && norm.ends_with('\\') {
        norm.pop();
    }
    if !is_drive_rooted(&norm) {
        return Err(E_INVALIDARG);
    }
    Ok(norm)
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

/// `windows.storage.dll!SerializeLinkToText` (Win11 `#576`, RVA `0x5bc130`).
///
/// Queries `punk` for `IID_IPersistStream`, saves it into a memory `IStream`
/// (`SHCreateMemStream`), and encodes the serialized bytes into a
/// `LocalAlloc(LPTR, ...)` wide string using Windows Shell's LSB-first 6-bit
/// alphabet (`A-Za-z0-9+/`, no padding).
pub unsafe extern "win64" fn SerializeLinkToText(
    punk: *mut c_void,
    ppsz_text: *mut LPWSTR,
) -> HRESULT {
    if ppsz_text.is_null() || !shell32::accessible(ppsz_text, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppsz_text);

    if let Err(hr) = interface::method(punk, 0) {
        return hr;
    }
    let mut raw_persist: *mut c_void = null_mut();
    let hr = com_call_qi(punk, &IID_IPERSIST_STREAM, &mut raw_persist);
    if hr < 0 {
        return hr;
    }
    let persist = match CheckedComPtr::adopt(raw_persist) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if let Err(hr) = interface::method(persist.as_ptr(), 6) {
        return hr;
    }

    let raw_stream = shlwapi::SHCreateMemStream(null(), 0);
    if raw_stream.is_null() {
        return E_OUTOFMEMORY;
    }
    let stream = match CheckedComPtr::adopt(raw_stream) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let hr = com_call_slot(persist.as_ptr(), 6, stream.as_ptr() as u64, 1, 0);
    if hr < 0 {
        return hr;
    }
    let hr = shcore::IStream_Reset(stream.as_ptr());
    if hr < 0 {
        return hr;
    }
    let mut ul_size: u64 = 0;
    let hr = shcore::IStream_Size(stream.as_ptr(), &mut ul_size);
    if hr < 0 {
        return hr;
    }
    if ul_size > u32::MAX as u64 {
        return INTSAFE_E_ARITHMETIC_OVERFLOW;
    }

    let out = match encode_stream_to_local_wide(stream.as_ptr(), ul_size as u32) {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };

    if !shell32::accessible(ppsz_text, 1, true) {
        memory::LocalFree(out.cast());
        return E_POINTER;
    }
    ppsz_text.write_unaligned(out);
    S_OK
}

/// `windows.storage.dll!DeserializeTextToLink` (Win11 `#174`, RVA `0x19cd80`).
///
/// Decodes a wide LSB-first 6-bit text string produced by `SerializeLinkToText`
/// into a memory `IStream`, activates `CLSID_ShellLink` via
/// `SHCoCreateInstance` (giving guest `CoRegisterClassObject` precedence and
/// falling back to the built-in MS-SHLLINK `ShellLinkObj` on
/// `REGDB_E_CLASSNOTREG`), loads the stream via `IPersistStream::Load`, and
/// queries for `riid`.
pub unsafe extern "win64" fn DeserializeTextToLink(
    psz_text: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !shell32::accessible(ppv, 1, true) {
        return E_POINTER;
    }
    write_null_out(ppv);

    if riid.is_null() {
        return E_INVALIDARG;
    }
    if !shell32::accessible(riid.cast::<u8>(), 16, false) {
        return E_POINTER;
    }
    let iid = riid.read_unaligned();

    if psz_text.is_null() {
        return E_INVALIDARG;
    }
    let units = match shell32::checked_units(psz_text, MAX_LINK_TEXT_UNITS) {
        Ok(u) if u.len() < MAX_LINK_TEXT_UNITS => u,
        Ok(_) => return E_INVALIDARG,
        Err(err::ERROR_NOACCESS) => return E_POINTER,
        Err(_) => return E_INVALIDARG,
    };

    let raw_stream = shlwapi::SHCreateMemStream(null(), 0);
    if raw_stream.is_null() {
        return E_OUTOFMEMORY;
    }
    let stream = match CheckedComPtr::adopt(raw_stream) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let decoded = decode_link_text_units(&units);
    let hr = write_all_to_stream(stream.as_ptr(), &decoded);
    if hr < 0 {
        return hr;
    }
    let hr = shcore::IStream_Reset(stream.as_ptr());
    if hr < 0 {
        return hr;
    }

    let mut raw_persist: *mut c_void = null_mut();
    let clsid_bytes = CLSID_SHELL_LINK.to_bytes();
    let iid_ps_bytes = IID_IPERSIST_STREAM.to_bytes();
    let hr = shell32::SHCoCreateInstance(
        null(),
        clsid_bytes.as_ptr(),
        null_mut(),
        iid_ps_bytes.as_ptr(),
        &mut raw_persist,
    );
    let raw_persist = if hr == REGDB_E_CLASSNOTREG {
        ShellLinkObj::new_persist_stream()
    } else if hr < 0 {
        return hr;
    } else {
        raw_persist
    };
    let persist = match CheckedComPtr::adopt(raw_persist) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    if let Err(hr) = interface::method(persist.as_ptr(), 5) {
        return hr;
    }
    let load_hr = com_call_slot(persist.as_ptr(), 5, stream.as_ptr() as u64, 0, 0);
    if load_hr != S_OK {
        // Matches windows.storage.dll 0x18019ce20..0x18019ce8a: any non-zero
        // success (such as S_FALSE) is normalized to E_FAIL.
        return if load_hr < 0 { load_hr } else { E_FAIL };
    }

    if let Err(hr) = interface::method(persist.as_ptr(), 0) {
        return hr;
    }
    let mut out_iface: *mut c_void = null_mut();
    let qi_hr = com_call_qi(persist.as_ptr(), &iid, &mut out_iface);
    if qi_hr < 0 {
        return qi_hr;
    }
    if out_iface.is_null() {
        return E_NOINTERFACE;
    }
    if let Err(hr) = interface::method(out_iface, 2) {
        return hr;
    }
    if !shell32::accessible(ppv, 1, true) {
        com_call_release(out_iface);
        return E_POINTER;
    }
    ppv.write_unaligned(out_iface);
    qi_hr
}

/// `windows.storage.dll!CreateLocalizationDesktopIni` (Win11 `#160`, RVA `0x4b2e00`).
///
/// Creates or updates `<psz_path>\desktop.ini` (UTF-16LE BOM when newly created,
/// `FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM`) with
/// `[.ShellClassInfo] LocalizedResourceName=<psz_localized_resource_name>` and
/// clears stale `InfoTip`, `IconResource`, `IconFile`, and `IconIndex` entries,
/// matching `0x1804ba4d8` -> `0x180084dc8` -> `0x1802a2718` -> `0x18032b06c`.
pub unsafe extern "win64" fn CreateLocalizationDesktopIni(
    psz_path: LPCWSTR,
    psz_localized_resource_name: LPCWSTR,
) -> HRESULT {
    if psz_path.is_null() {
        return E_INVALIDARG;
    }
    let path_units = match shell32::checked_units(psz_path, MAX_PATH_CHARS) {
        Ok(u) if u.len() < MAX_PATH_CHARS => u,
        Ok(_) => return hresult_from_win32(ERROR_FILENAME_EXCED_RANGE),
        Err(code) => return hresult_from_win32(code),
    };
    let raw_path = match String::from_utf16(&path_units) {
        Ok(s) => s,
        Err(_) => return hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION),
    };
    let norm_dir = match parse_local_directory_path(&raw_path) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let localized_name = if psz_localized_resource_name.is_null() {
        None
    } else {
        let units = match shell32::checked_units(psz_localized_resource_name, MAX_INI_VALUE_CHARS) {
            Ok(u) if u.len() < MAX_INI_VALUE_CHARS => u,
            Ok(_) => return hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER),
            Err(code) => return hresult_from_win32(code),
        };
        let value = match String::from_utf16(&units) {
            Ok(s) => s,
            Err(_) => return hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION),
        };
        if value.contains(['\r', '\n']) {
            return E_INVALIDARG;
        }
        Some(value)
    };

    let dir_host = match shell32::checked_host(&norm_dir, false) {
        Ok(h) => h,
        Err(code) => return hresult_from_win32(code),
    };
    match dir_host.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => return hresult_from_win32(err::ERROR_ACCESS_DENIED),
        Ok(meta) if !meta.is_dir() => return hresult_from_win32(err::ERROR_PATH_NOT_FOUND),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return hresult_from_win32(err::ERROR_PATH_NOT_FOUND);
        }
        Err(_) => return hresult_from_win32(err::ERROR_ACCESS_DENIED),
    }

    let dir_wide = to_wide_z(&norm_dir);
    let dir_attrs = file::GetFileAttributesW(dir_wide.as_ptr());
    if dir_attrs == file::INVALID_FILE_ATTRIBUTES {
        return last_failure_hr();
    }
    if dir_attrs & file::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return hresult_from_win32(err::ERROR_ACCESS_DENIED);
    }
    if dir_attrs & file::FILE_ATTRIBUTE_DIRECTORY == 0 {
        return hresult_from_win32(err::ERROR_PATH_NOT_FOUND);
    }

    // Matches 0x1802a2754..0x1802a2a40 -> 0x18008502a -> 0x1804ba565:
    // NULL localized name skips desktop.ini creation and returns S_OK.
    let Some(localized_name) = localized_name else {
        return S_OK;
    };

    let ini_path = if norm_dir.ends_with('\\') {
        format!("{norm_dir}desktop.ini")
    } else {
        format!(r"{norm_dir}\desktop.ini")
    };
    if ini_path.encode_utf16().count() >= MAX_PATH_CHARS {
        return hresult_from_win32(ERROR_FILENAME_EXCED_RANGE);
    }

    let _guard = defer_lock(&DESKTOP_INI_LOCK);
    let ini_host = match shell32::checked_host(&ini_path, true) {
        Ok(h) => h,
        Err(code) => return hresult_from_win32(code),
    };
    let ini_wide = to_wide_z(&ini_path);

    let ini_existed = match ini_host.symlink_metadata() {
        Ok(meta) => {
            if meta.is_symlink() || !meta.is_file() || meta.nlink() != 1 {
                return hresult_from_win32(err::ERROR_ACCESS_DENIED);
            }
            let attrs = file::GetFileAttributesW(ini_wide.as_ptr());
            if attrs == file::INVALID_FILE_ATTRIBUTES {
                return last_failure_hr();
            }
            if attrs
                & (file::FILE_ATTRIBUTE_DIRECTORY
                    | file::FILE_ATTRIBUTE_REPARSE_POINT
                    | file::FILE_ATTRIBUTE_READONLY)
                != 0
            {
                return hresult_from_win32(err::ERROR_ACCESS_DENIED);
            }
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return hresult_from_win32(err::ERROR_ACCESS_DENIED),
    };

    if !ini_existed {
        let handle = file::CreateFileW(
            ini_wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            null_mut(),
            CREATE_NEW,
            file::FILE_ATTRIBUTE_HIDDEN | file::FILE_ATTRIBUTE_SYSTEM,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return last_failure_hr();
        }
        let bom: [u8; 2] = [0xFF, 0xFE];
        let mut written: u32 = 0;
        let ok = file::WriteFile(
            handle,
            bom.as_ptr().cast(),
            bom.len() as u32,
            &mut written,
            null_mut(),
        );
        let write_err = if ok == FALSE || written != bom.len() as u32 {
            Some(last_failure_hr())
        } else {
            None
        };
        threads::CloseHandle(handle);
        if let Some(hr) = write_err {
            return hr;
        }
    }

    let section_w = to_wide_z(SHELL_CLASS_INFO_SECTION);
    let key_w = to_wide_z(LOCALIZED_RESOURCE_NAME_KEY);
    let val_w = to_wide_z(&localized_name);
    if profile::WritePrivateProfileStringW(
        section_w.as_ptr(),
        key_w.as_ptr(),
        val_w.as_ptr(),
        ini_wide.as_ptr(),
    ) == FALSE
    {
        return last_failure_hr();
    }

    // Matches 0x18032b1f0..0x18032b291: clear stale InfoTip / Icon* keys when
    // absent from the KNOWNFOLDER_DEFINITION built by CreateLocalizationDesktopIni.
    for stale_key in CLEARED_SHELL_CLASS_KEYS {
        let stale_w = to_wide_z(stale_key);
        if profile::WritePrivateProfileStringW(
            section_w.as_ptr(),
            stale_w.as_ptr(),
            null(),
            ini_wide.as_ptr(),
        ) == FALSE
        {
            return last_failure_hr();
        }
    }

    let cur_attrs = file::GetFileAttributesW(ini_wide.as_ptr());
    if cur_attrs == file::INVALID_FILE_ATTRIBUTES {
        return last_failure_hr();
    }
    let desired = (cur_attrs & !file::FILE_ATTRIBUTE_NORMAL)
        | file::FILE_ATTRIBUTE_HIDDEN
        | file::FILE_ATTRIBUTE_SYSTEM;
    if desired != cur_attrs && file::SetFileAttributesW(ini_wide.as_ptr(), desired) == FALSE {
        return last_failure_hr();
    }

    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;
    use crate::misc::ole32::{
        CoInitializeEx, CoRegisterClassObject, CoRevokeClassObject, CoUninitialize,
    };
    use crate::strings::from_wide;
    use std::sync::atomic::AtomicI32;

    const IID_TEST_CUSTOM: Guid = guid("7a41d8a1-9d8c-4c32-9a51-224b4b22f001");

    // -----------------------------------------------------------------------
    // Mock IPersistStream object for SerializeLinkToText & CoRegisterClassObject
    // -----------------------------------------------------------------------

    #[repr(C)]
    struct MockPersistObj {
        vtbl: *const usize,
        ref_count: AtomicU32,
        save_calls: AtomicU32,
        load_calls: AtomicU32,
        save_hr: AtomicI32,
        load_hr: AtomicI32,
        payload: Mutex<Vec<u8>>,
        loaded: Mutex<Vec<u8>>,
        allow_custom_qi: bool,
    }

    static MOCK_PERSIST_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

    unsafe extern "win64" fn mock_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if riid.is_null() {
            return E_POINTER;
        }
        let iid = riid.read_unaligned();
        let obj = &*this.cast::<MockPersistObj>();
        if iid == IID_IUnknown
            || iid == IID_IPersist
            || iid == IID_IPERSIST_STREAM
            || (obj.allow_custom_qi && iid == IID_TEST_CUSTOM)
        {
            obj.ref_count.fetch_add(1, Ordering::Relaxed);
            ppv.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_add_ref(this: *mut c_void) -> ULONG {
        let obj = &*this.cast::<MockPersistObj>();
        obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_release(this: *mut c_void) -> ULONG {
        let obj = &*this.cast::<MockPersistObj>();
        let prev = obj.ref_count.fetch_sub(1, Ordering::AcqRel);
        prev - 1
    }

    unsafe extern "win64" fn mock_get_class_id(_this: *mut c_void, pclsid: *mut Guid) -> HRESULT {
        if pclsid.is_null() {
            return E_POINTER;
        }
        write_guid(pclsid, CLSID_SHELL_LINK);
        S_OK
    }

    unsafe extern "win64" fn mock_is_dirty(_this: *mut c_void) -> HRESULT {
        S_FALSE
    }

    unsafe extern "win64" fn mock_load(this: *mut c_void, pstm: *mut c_void) -> HRESULT {
        let obj = &*this.cast::<MockPersistObj>();
        obj.load_calls.fetch_add(1, Ordering::Relaxed);
        let mut buf = [0u8; 512];
        let mut collected = Vec::new();
        loop {
            let mut read: u32 = 0;
            let hr = com_call_slot(
                pstm,
                3,
                buf.as_mut_ptr() as u64,
                buf.len() as u64,
                (&mut read as *mut u32) as u64,
            );
            if hr < 0 {
                return hr;
            }
            if read == 0 {
                break;
            }
            collected.extend_from_slice(&buf[..read as usize]);
            if (read as usize) < buf.len() {
                break;
            }
        }
        *obj.loaded.lock().unwrap() = collected;
        obj.load_hr.load(Ordering::Relaxed)
    }

    unsafe extern "win64" fn mock_save(
        this: *mut c_void,
        pstm: *mut c_void,
        _clear_dirty: BOOL,
    ) -> HRESULT {
        let obj = &*this.cast::<MockPersistObj>();
        obj.save_calls.fetch_add(1, Ordering::Relaxed);
        let hr = obj.save_hr.load(Ordering::Relaxed);
        if hr < 0 {
            return hr;
        }
        let data = obj.payload.lock().unwrap().clone();
        write_all_to_stream(pstm, &data)
    }

    unsafe extern "win64" fn mock_get_size_max(this: *mut c_void, pcb_size: *mut u64) -> HRESULT {
        if pcb_size.is_null() {
            return E_POINTER;
        }
        let obj = &*this.cast::<MockPersistObj>();
        pcb_size.write_unaligned(obj.payload.lock().unwrap().len() as u64);
        S_OK
    }

    fn new_mock_persist(payload: &[u8]) -> Box<MockPersistObj> {
        let vtbl = register_vtable_once(&MOCK_PERSIST_VTBL, || {
            [
                mock_qi as *const () as usize,
                mock_add_ref as *const () as usize,
                mock_release as *const () as usize,
                mock_get_class_id as *const () as usize,
                mock_is_dirty as *const () as usize,
                mock_load as *const () as usize,
                mock_save as *const () as usize,
                mock_get_size_max as *const () as usize,
            ]
        });
        Box::new(MockPersistObj {
            vtbl,
            ref_count: AtomicU32::new(1),
            save_calls: AtomicU32::new(0),
            load_calls: AtomicU32::new(0),
            save_hr: AtomicI32::new(S_OK),
            load_hr: AtomicI32::new(S_OK),
            payload: Mutex::new(payload.to_vec()),
            loaded: Mutex::new(Vec::new()),
            allow_custom_qi: true,
        })
    }

    #[repr(C)]
    struct MockClassFactory {
        vtbl: *const usize,
        ref_count: AtomicU32,
        target: *mut MockPersistObj,
    }

    static MOCK_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe extern "win64" fn cf_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IClassFactory {
            let cf = &*this.cast::<MockClassFactory>();
            cf.ref_count.fetch_add(1, Ordering::Relaxed);
            ppv.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn cf_add_ref(this: *mut c_void) -> ULONG {
        let cf = &*this.cast::<MockClassFactory>();
        cf.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn cf_release(this: *mut c_void) -> ULONG {
        let cf = &*this.cast::<MockClassFactory>();
        cf.ref_count.fetch_sub(1, Ordering::AcqRel) - 1
    }

    unsafe extern "win64" fn cf_create_instance(
        this: *mut c_void,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !outer.is_null() {
            return 0x8004_0110u32 as i32;
        }
        let cf = &*this.cast::<MockClassFactory>();
        mock_qi(cf.target.cast(), riid, ppv)
    }

    unsafe extern "win64" fn cf_lock_server(_this: *mut c_void, _lock: BOOL) -> HRESULT {
        S_OK
    }

    fn build_sample_ms_shllink() -> Vec<u8> {
        let state = ShellLinkState {
            dirty: false,
            file_attributes: 0x20,
            times: [0u8; 24],
            file_size: 4096,
            icon_index: 3,
            show_cmd: SW_SHOWNORMAL,
            hotkey: 0x0241,
            idlist: None,
            link_info: None,
            description: Some("Guest Link Description".to_owned()),
            relative_path: Some(r".\app.exe".to_owned()),
            working_dir: Some(r"C:\Temp".to_owned()),
            arguments: Some("--mode=test".to_owned()),
            icon_location: Some(r"C:\Windows\System32\shell32.dll".to_owned()),
            path: None,
            extra_blocks: Vec::new(),
        };
        encode_ms_shllink(&state).unwrap()
    }

    #[test]
    fn serialize_codec_matches_windows_lsb_first_vectors_and_unaligned_out() {
        unsafe {
            // Exact verified LSB-first 6-bit vectors from windows.storage.dll 0x1800f0440:
            // [0xAB]             -> "rC" (43='r', 2='C')
            // [0xAB, 0xCD]       -> "r2M" (43='r', 54='2', 12='M')
            // [0x12, 0x34, 0x56] -> "SQjV" (18='S', 16='Q', 35='j', 21='V')
            // []                 -> ""
            for (input, expected) in [
                (&[][..], ""),
                (&[0xABu8][..], "rC"),
                (&[0xABu8, 0xCDu8][..], "r2M"),
                (&[0x12u8, 0x34u8, 0x56u8][..], "SQjV"),
            ] {
                let mut mock = new_mock_persist(input);
                let mut raw_out = [0xA5u8; 10];
                let unaligned_out = raw_out.as_mut_ptr().add(1).cast::<LPWSTR>();
                let hr = SerializeLinkToText((&raw mut *mock).cast(), unaligned_out);
                assert_eq!(hr, S_OK);
                assert_eq!((raw_out[0], raw_out[9]), (0xA5, 0xA5));
                let ptr = unaligned_out.read_unaligned();
                assert!(!ptr.is_null());
                assert_eq!(from_wide(ptr), expected);
                assert_eq!(
                    decode_link_text_units(&to_wide_z(expected)[..expected.len()]),
                    input
                );
                assert!(memory::LocalFree(ptr.cast()).is_null());
                assert_eq!(mock.ref_count.load(Ordering::Relaxed), 1);
                assert_eq!(mock.save_calls.load(Ordering::Relaxed), 1);
            }
        }
    }

    #[test]
    fn serialize_validates_pointers_save_errors_and_executable_slots() {
        unsafe {
            assert_eq!(SerializeLinkToText(null_mut(), null_mut()), E_POINTER);
            let mut out: LPWSTR = 0x1234 as LPWSTR;
            assert_eq!(SerializeLinkToText(null_mut(), &mut out), E_POINTER);
            assert!(out.is_null());

            // Reject non-executable stack data vtable slot before calling.
            let non_exec_code = [0xC3u8; 16];
            let bad_vtbl: [usize; 7] = [non_exec_code.as_ptr() as usize; 7];
            let mut bad_obj: *const usize = bad_vtbl.as_ptr();
            assert_eq!(
                SerializeLinkToText((&raw mut bad_obj).cast(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());

            // Zero vtable slot returns E_NOTIMPL cleanly.
            let zero_vtbl: [usize; 7] = [0; 7];
            let mut zero_obj: *const usize = zero_vtbl.as_ptr();
            assert_eq!(
                SerializeLinkToText((&raw mut zero_obj).cast(), &mut out),
                E_NOTIMPL
            );

            // Propagate IPersistStream::Save failure and keep refcount balanced.
            let mut failing = new_mock_persist(b"ignored");
            failing.save_hr.store(E_FAIL, Ordering::Relaxed);
            assert_eq!(
                SerializeLinkToText((&raw mut *failing).cast(), &mut out),
                E_FAIL
            );
            assert!(out.is_null());
            assert_eq!(failing.ref_count.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn deserialize_builtin_shell_link_roundtrips_and_rejects_corrupt_text() {
        unsafe {
            let link_bytes = build_sample_ms_shllink();
            let mut source = new_mock_persist(&link_bytes);
            let mut text: LPWSTR = null_mut();
            assert_eq!(
                SerializeLinkToText((&raw mut *source).cast(), &mut text),
                S_OK
            );
            assert!(!text.is_null());

            // Unaligned riid, ppv, and wide text input.
            let text_str = from_wide(text);
            let text_units = to_wide_z(&text_str);
            let mut unaligned_text = vec![0x5Au8; text_units.len() * 2 + 2];
            std::ptr::copy_nonoverlapping(
                text_units.as_ptr().cast::<u8>(),
                unaligned_text.as_mut_ptr().add(1),
                text_units.len() * 2,
            );
            let mut riid_buf = [0x33u8; 18];
            riid_buf[1..17].copy_from_slice(&IID_ISHELL_LINK_W.to_bytes());
            let mut ppv_buf = [0x77u8; 10];
            let unaligned_ppv = ppv_buf.as_mut_ptr().add(1).cast::<*mut c_void>();

            assert_eq!(
                DeserializeTextToLink(
                    unaligned_text.as_ptr().add(1).cast(),
                    riid_buf.as_ptr().add(1).cast(),
                    unaligned_ppv,
                ),
                S_OK
            );
            assert_eq!((ppv_buf[0], ppv_buf[9]), (0x77, 0x77));
            let link = unaligned_ppv.read_unaligned();
            assert!(!link.is_null());

            // Verify IShellLinkW properties parsed from the MS-SHLLINK payload.
            let mut desc = [0u16; 64];
            assert_eq!(
                com_call_slot(link, 6, desc.as_mut_ptr() as u64, desc.len() as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(desc.as_ptr()), "Guest Link Description");

            let mut wd = [0u16; 64];
            assert_eq!(
                com_call_slot(link, 8, wd.as_mut_ptr() as u64, wd.len() as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(wd.as_ptr()), r"C:\Temp");

            let mut args = [0u16; 64];
            assert_eq!(
                com_call_slot(link, 10, args.as_mut_ptr() as u64, args.len() as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(args.as_ptr()), "--mode=test");

            let mut hotkey: WORD = 0;
            assert_eq!(
                com_call_slot(link, 12, (&mut hotkey as *mut WORD) as u64, 0, 0),
                S_OK
            );
            assert_eq!(hotkey, 0x0241);

            let mut icon_path = [0u16; 64];
            let mut icon_idx: i32 = -1;
            assert_eq!(
                com_call_slot(
                    link,
                    16,
                    icon_path.as_mut_ptr() as u64,
                    icon_path.len() as u64,
                    (&mut icon_idx as *mut i32) as u64,
                ),
                S_OK
            );
            assert_eq!(
                from_wide(icon_path.as_ptr()),
                r"C:\Windows\System32\shell32.dll"
            );
            assert_eq!(icon_idx, 3);

            // Re-serialize the deserialized ShellLink and verify byte-exact text parity.
            let mut roundtrip: LPWSTR = null_mut();
            assert_eq!(SerializeLinkToText(link, &mut roundtrip), S_OK);
            assert_eq!(from_wide(roundtrip), text_str);
            assert!(memory::LocalFree(roundtrip.cast()).is_null());
            assert!(memory::LocalFree(text.cast()).is_null());
            assert_eq!(com_call_release(link), 0);

            // IPersistStream::Load propagates its short header read. Only
            // nonzero success results (e.g. S_FALSE) normalize to E_FAIL.
            let bad_text = to_wide_z("AAAA");
            let mut bad_out: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(
                DeserializeTextToLink(bad_text.as_ptr(), &IID_ISHELL_LINK_W, &mut bad_out),
                STG_E_READFAULT
            );
            assert!(bad_out.is_null());

            // Null / bad parameter validation.
            assert_eq!(
                DeserializeTextToLink(bad_text.as_ptr(), &IID_ISHELL_LINK_W, null_mut()),
                E_POINTER
            );
            assert_eq!(
                DeserializeTextToLink(null(), &IID_ISHELL_LINK_W, &mut bad_out),
                E_INVALIDARG
            );
            assert_eq!(
                DeserializeTextToLink(bad_text.as_ptr(), null(), &mut bad_out),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn deserialize_honors_co_register_class_object_and_s_false_to_e_fail() {
        unsafe {
            let _ = CoInitializeEx(null_mut(), 2);
            let mut target = new_mock_persist(&[]);
            let cf_vtbl = register_vtable_once(&MOCK_CF_VTBL, || {
                [
                    cf_qi as *const () as usize,
                    cf_add_ref as *const () as usize,
                    cf_release as *const () as usize,
                    cf_create_instance as *const () as usize,
                    cf_lock_server as *const () as usize,
                ]
            });
            let mut factory = Box::new(MockClassFactory {
                vtbl: cf_vtbl,
                ref_count: AtomicU32::new(1),
                target: &raw mut *target,
            });
            let mut cookie: u32 = 0;
            let clsid_bytes = CLSID_SHELL_LINK.to_bytes();
            assert_eq!(
                CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    (&raw mut *factory).cast(),
                    1,
                    1,
                    &mut cookie,
                ),
                S_OK
            );

            // Positive route through registered CLSID_ShellLink factory.
            let encoded = to_wide_z("SQjV"); // [0x12, 0x34, 0x56]
            let mut out: *mut c_void = null_mut();
            assert_eq!(
                DeserializeTextToLink(encoded.as_ptr(), &IID_TEST_CUSTOM, &mut out),
                S_OK
            );
            assert_eq!(out, (&raw mut *target).cast());
            assert_eq!(*target.loaded.lock().unwrap(), vec![0x12, 0x34, 0x56]);
            assert_eq!(target.load_calls.load(Ordering::Relaxed), 1);
            assert_eq!(com_call_release(out), 1);

            // S_FALSE from IPersistStream::Load converts to E_FAIL (0x18019ce80).
            target.load_hr.store(S_FALSE, Ordering::Relaxed);
            out = 0x1 as *mut c_void;
            assert_eq!(
                DeserializeTextToLink(encoded.as_ptr(), &IID_TEST_CUSTOM, &mut out),
                E_FAIL
            );
            assert!(out.is_null());
            assert_eq!(target.ref_count.load(Ordering::Relaxed), 1);

            assert_eq!(CoRevokeClassObject(cookie), S_OK);
            CoUninitialize();
        }
    }

    #[test]
    fn create_localization_desktop_ini_writes_bom_clears_stale_keys_and_interops_with_shell32() {
        let win_dir = format!(r"C:\Temp\ws_links_loc_{}", std::process::id());
        let mount = crate::path::tests::temp_mount(&win_dir);
        let folder_win = format!(r"{win_dir}\LocalizedFolder");
        let folder_host = mount.root.join("LocalizedFolder");
        std::fs::create_dir(&folder_host).unwrap();

        unsafe {
            // Positive route with unaligned UTF-16 path and value buffers.
            let dir_units = to_wide_z(&folder_win);
            let res_units = to_wide_z(r"@%SystemRoot%\system32\shell32.dll,-21770");
            let mut dir_raw = vec![0x42u8; dir_units.len() * 2 + 2];
            let mut res_raw = vec![0x24u8; res_units.len() * 2 + 2];
            std::ptr::copy_nonoverlapping(
                dir_units.as_ptr().cast::<u8>(),
                dir_raw.as_mut_ptr().add(1),
                dir_units.len() * 2,
            );
            std::ptr::copy_nonoverlapping(
                res_units.as_ptr().cast::<u8>(),
                res_raw.as_mut_ptr().add(1),
                res_units.len() * 2,
            );

            assert_eq!(
                CreateLocalizationDesktopIni(
                    dir_raw.as_ptr().add(1).cast(),
                    res_raw.as_ptr().add(1).cast(),
                ),
                S_OK
            );

            let ini_host = folder_host.join("desktop.ini");
            let raw_bytes = std::fs::read(&ini_host).unwrap();
            assert!(
                raw_bytes.starts_with(&[0xFF, 0xFE]),
                "new desktop.ini must start with UTF-16LE BOM"
            );

            let ini_win = format!(r"{folder_win}\desktop.ini");
            let ini_attrs = file::GetFileAttributesW(to_wide_z(&ini_win).as_ptr());
            assert_ne!(ini_attrs, file::INVALID_FILE_ATTRIBUTES);
            assert_eq!(
                ini_attrs & (file::FILE_ATTRIBUTE_HIDDEN | file::FILE_ATTRIBUTE_SYSTEM),
                file::FILE_ATTRIBUTE_HIDDEN | file::FILE_ATTRIBUTE_SYSTEM
            );

            // Verify shell32::SHGetLocalizedName reads the created desktop.ini entry.
            let mut mod_buf = [0u16; 128];
            let mut res_id: i32 = 0;
            assert_eq!(
                shell32::SHGetLocalizedName(
                    dir_units.as_ptr(),
                    mod_buf.as_mut_ptr(),
                    mod_buf.len() as u32,
                    &mut res_id,
                ),
                S_OK
            );
            assert_eq!(
                from_wide(mod_buf.as_ptr()),
                r"%SystemRoot%\system32\shell32.dll"
            );
            assert_eq!(res_id, 21770);

            // Update existing desktop.ini: stale InfoTip / Icon* keys are removed while
            // unrelated keys in [.ShellClassInfo] and other sections are preserved.
            let sec = to_wide_z(SHELL_CLASS_INFO_SECTION);
            assert_ne!(
                profile::WritePrivateProfileStringW(
                    sec.as_ptr(),
                    to_wide_z("InfoTip").as_ptr(),
                    to_wide_z("Stale tip").as_ptr(),
                    to_wide_z(&ini_win).as_ptr(),
                ),
                FALSE
            );
            assert_ne!(
                profile::WritePrivateProfileStringW(
                    sec.as_ptr(),
                    to_wide_z("IconResource").as_ptr(),
                    to_wide_z("shell32.dll,0").as_ptr(),
                    to_wide_z(&ini_win).as_ptr(),
                ),
                FALSE
            );
            assert_ne!(
                profile::WritePrivateProfileStringW(
                    sec.as_ptr(),
                    to_wide_z("KeepMe").as_ptr(),
                    to_wide_z("Preserved").as_ptr(),
                    to_wide_z(&ini_win).as_ptr(),
                ),
                FALSE
            );
            let updated_res = to_wide_z(r"@shell32.dll,-9001");
            assert_eq!(
                CreateLocalizationDesktopIni(dir_units.as_ptr(), updated_res.as_ptr()),
                S_OK
            );

            let mut out = [0u16; 128];
            let def = to_wide_z("MISSING");
            profile::GetPrivateProfileStringW(
                sec.as_ptr(),
                to_wide_z("InfoTip").as_ptr(),
                def.as_ptr(),
                out.as_mut_ptr(),
                out.len() as u32,
                to_wide_z(&ini_win).as_ptr(),
            );
            assert_eq!(from_wide(out.as_ptr()), "MISSING");
            profile::GetPrivateProfileStringW(
                sec.as_ptr(),
                to_wide_z("IconResource").as_ptr(),
                def.as_ptr(),
                out.as_mut_ptr(),
                out.len() as u32,
                to_wide_z(&ini_win).as_ptr(),
            );
            assert_eq!(from_wide(out.as_ptr()), "MISSING");
            profile::GetPrivateProfileStringW(
                sec.as_ptr(),
                to_wide_z("KeepMe").as_ptr(),
                def.as_ptr(),
                out.as_mut_ptr(),
                out.len() as u32,
                to_wide_z(&ini_win).as_ptr(),
            );
            assert_eq!(from_wide(out.as_ptr()), "Preserved");

            // NULL localized resource name is a no-op on a valid directory.
            let empty_host = mount.root.join("NoOpFolder");
            std::fs::create_dir(&empty_host).unwrap();
            let empty_win = to_wide_z(&format!(r"{win_dir}\NoOpFolder"));
            assert_eq!(
                CreateLocalizationDesktopIni(empty_win.as_ptr(), null()),
                S_OK
            );
            assert!(!empty_host.join("desktop.ini").exists());

            // Negative validation: null, relative, UNC, missing dir, regular file, CRLF injection.
            assert_eq!(
                CreateLocalizationDesktopIni(null(), updated_res.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                CreateLocalizationDesktopIni(
                    to_wide_z(r"rel\folder").as_ptr(),
                    updated_res.as_ptr()
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateLocalizationDesktopIni(
                    to_wide_z(r"\\server\share\dir").as_ptr(),
                    updated_res.as_ptr()
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateLocalizationDesktopIni(
                    to_wide_z(&format!(r"{win_dir}\DoesNotExist")).as_ptr(),
                    updated_res.as_ptr()
                ),
                hresult_from_win32(err::ERROR_PATH_NOT_FOUND)
            );
            let file_host = mount.root.join("plain.txt");
            std::fs::write(&file_host, b"hello").unwrap();
            assert_eq!(
                CreateLocalizationDesktopIni(
                    to_wide_z(&format!(r"{win_dir}\plain.txt")).as_ptr(),
                    updated_res.as_ptr()
                ),
                hresult_from_win32(err::ERROR_PATH_NOT_FOUND)
            );
            assert_eq!(
                CreateLocalizationDesktopIni(
                    dir_units.as_ptr(),
                    to_wide_z("@shell32.dll,-1\r\nInjected=1").as_ptr()
                ),
                E_INVALIDARG
            );
        }
    }
}
