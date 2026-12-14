//! Guest-local MountPointManager (`\\.\MountPointManager`) KObject, volume
//! mount point notification consumers, `IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH[S]`,
//! and `kernelbase.dll!NotifyMountMgr`.
//!
//! Verified Win11 x64 `kernelbase.dll` (`6BAD3CA639f000`, ord #1123, RVA
//! `0x109800`, PDB `9C34960198865A83EA45CF820FF6F7AD1`) contract:
//! `VOID WINAPI NotifyMountMgr(LPCWSTR dir, LPCWSTR vol, BOOL adding)` packs
//! `MOUNTMGR_VOLUME_MOUNT_POINT` and sends
//! `IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED` (`0x6dc018`) or
//! `IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_DELETED` (`0x6dc01c`).
//!
//! Notifications never create or remove actual links in [`super::dos`], never
//! touch host OS mounts or symlinks, and store only validated guest-local
//! entries inside bounded storage.

use super::{
    complete_overlapped, configured_drives, dos, volume, FILE_READ_DATA, FILE_WRITE_DATA,
    GENERIC_ALL, GENERIC_READ, GENERIC_WRITE, OPEN_EXISTING, OVERLAPPED, STATUS_SUCCESS,
};
use crate::handles::{self, KObject};
use crate::kernel32::guest;
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use crate::path;
use crate::thread::defer_lock;
use crate::types::{err, BOOL, HANDLE, LPCWSTR, TRUE};
use std::any::Any;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

const fn ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
    (device_type << 16) | (access << 14) | (function << 2) | method
}

const MOUNTMGRCONTROLTYPE: u32 = b'm' as u32;
const METHOD_BUFFERED: u32 = 0;
const FILE_ANY_ACCESS: u32 = 0;
const FILE_READ_ACCESS: u32 = 1;
const FILE_WRITE_ACCESS: u32 = 2;

pub const IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED: u32 = ctl_code(
    MOUNTMGRCONTROLTYPE,
    6,
    METHOD_BUFFERED,
    FILE_READ_ACCESS | FILE_WRITE_ACCESS,
);
pub const IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_DELETED: u32 = ctl_code(
    MOUNTMGRCONTROLTYPE,
    7,
    METHOD_BUFFERED,
    FILE_READ_ACCESS | FILE_WRITE_ACCESS,
);
pub const IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH: u32 =
    ctl_code(MOUNTMGRCONTROLTYPE, 12, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS: u32 =
    ctl_code(MOUNTMGRCONTROLTYPE, 13, METHOD_BUFFERED, FILE_ANY_ACCESS);

const _: () = assert!(IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED == 0x006d_c018);
const _: () = assert!(IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_DELETED == 0x006d_c01c);
const _: () = assert!(IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH == 0x006d_0030);
const _: () = assert!(IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS == 0x006d_0034);

const STATUS_BUFFER_OVERFLOW: usize = 0x8000_0005;

const MAX_MOUNT_POINTS: usize = 256;
const MAX_NAME_CHARS: usize = 1024;
const MAX_NAME_BYTES: usize = MAX_NAME_CHARS * 2;
const MAX_IOCTL_INPUT: usize = 16384;

const CANONICAL_VOLUME_BODY: &str = "Volume{00000000-0000-0000-0000-000000000001}";
const CANONICAL_VOLUME_KEY: &str = "VOLUME{00000000-0000-0000-0000-000000000001}";
const _: () = assert!(volume::ROOT.len() == 4 + CANONICAL_VOLUME_BODY.len() + 1);

// Verified WDK `mountmgr.h` header layouts (all guest accesses use checked byte
// copies and explicit LE decoding to remain unaligned-safe).
#[allow(dead_code)]
#[repr(C)]
struct MountMgrVolumeMountPointHeader {
    source_volume_name_offset: u16,
    source_volume_name_length: u16,
    target_volume_name_offset: u16,
    target_volume_name_length: u16,
}

#[allow(dead_code)]
#[repr(C)]
struct MountMgrTargetNameLayout {
    device_name_length: u16,
    device_name: [u16; 1],
}

#[allow(dead_code)]
#[repr(C)]
struct MountMgrVolumePathsLayout {
    multi_sz_length: u32,
    multi_sz: [u16; 1],
}

const MOUNT_POINT_HEADER_SIZE: usize = std::mem::size_of::<MountMgrVolumeMountPointHeader>();
const TARGET_NAME_MIN_SIZE: usize = std::mem::size_of::<MountMgrTargetNameLayout>();
const TARGET_NAME_STRING_OFFSET: usize = std::mem::offset_of!(MountMgrTargetNameLayout, device_name);
const VOLUME_PATHS_HEADER_SIZE: usize = std::mem::offset_of!(MountMgrVolumePathsLayout, multi_sz);

const _: () = assert!(MOUNT_POINT_HEADER_SIZE == 8);
const _: () = assert!(std::mem::offset_of!(MountMgrVolumeMountPointHeader, source_volume_name_offset) == 0);
const _: () = assert!(std::mem::offset_of!(MountMgrVolumeMountPointHeader, source_volume_name_length) == 2);
const _: () = assert!(std::mem::offset_of!(MountMgrVolumeMountPointHeader, target_volume_name_offset) == 4);
const _: () = assert!(std::mem::offset_of!(MountMgrVolumeMountPointHeader, target_volume_name_length) == 6);
const _: () = assert!(TARGET_NAME_MIN_SIZE == 4);
const _: () = assert!(TARGET_NAME_STRING_OFFSET == 2);
const _: () = assert!(VOLUME_PATHS_HEADER_SIZE == 4);
const _: () = assert!(std::mem::size_of::<MountMgrVolumePathsLayout>() == 8);

struct MountEntry {
    path: String,
    target_volume: &'static str,
}

impl MountEntry {
    fn drive(&self) -> Option<char> {
        drive_letter(&self.path)
    }
}

static MOUNT_POINTS: Mutex<BTreeMap<String, MountEntry>> = Mutex::new(BTreeMap::new());

pub(super) struct MountMgrHandle {
    pub(super) access: u32,
}

impl MountMgrHandle {
    fn has_read_write(&self) -> bool {
        let has_read = self.access & (GENERIC_READ | GENERIC_ALL | FILE_READ_DATA) != 0;
        let has_write = self.access & (GENERIC_WRITE | GENERIC_ALL | FILE_WRITE_DATA) != 0;
        has_read && has_write
    }
}

impl KObject for MountMgrHandle {
    fn type_name(&self) -> &'static str {
        "MountPointManager"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn drive_letter(s: &str) -> Option<char> {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some(bytes[0].to_ascii_uppercase() as char)
    } else {
        None
    }
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

fn parse_mountmgr_device(name: &str) -> Option<Result<(), u32>> {
    if !name.starts_with(['\\', '/']) {
        return None;
    }
    let normalized = if name.contains('/') {
        Cow::Owned(name.replace('/', "\\"))
    } else {
        Cow::Borrowed(name)
    };
    let tail = strip_prefix_ci(&normalized, r"\\.\")
        .or_else(|| strip_prefix_ci(&normalized, r"\\?\"))
        .or_else(|| strip_prefix_ci(&normalized, r"\??\"))
        .or_else(|| strip_prefix_ci(&normalized, r"\Device\"))
        .or_else(|| strip_prefix_ci(&normalized, r"\DosDevices\"))?;
    const DEVICE: &str = "MountPointManager";
    let rest = strip_prefix_ci(tail, DEVICE)?;
    if rest.is_empty() {
        Some(Ok(()))
    } else if rest.starts_with('\\') {
        Some(Err(err::ERROR_INVALID_NAME))
    } else {
        None
    }
}

/// Open a guest-local `MountPointManager` device handle when `name` addresses
/// `\Device\MountPointManager` / `\\.\MountPointManager`. Returns `None` for
/// unrelated paths so `CreateFile` proceeds normally.
pub(super) fn open(
    name: &str,
    access: u32,
    _share: u32,
    disposition: u32,
    _flags: u32,
    handle_flags: u32,
) -> Option<Result<HANDLE, u32>> {
    match parse_mountmgr_device(name)? {
        Ok(()) => {}
        Err(e) => return Some(Err(e)),
    }
    if disposition != OPEN_EXISTING {
        return Some(Err(err::ERROR_ACCESS_DENIED));
    }
    let obj = Arc::new(MountMgrHandle { access });
    Some(Ok(handles::insert_with_flags(obj, handle_flags)))
}

fn live_volume_drives(links: &[dos::LinkSnapshot]) -> Vec<char> {
    let mut mask = configured_drives();
    for link in links {
        if !link.volume || link.name.len() != 2 || link.nt.is_empty() {
            continue;
        }
        let Some(d) = drive_letter(&link.name) else {
            continue;
        };
        if path::nt_device_path_to_win32(&link.nt).is_some() {
            mask |= 1u32 << (d as u8 - b'A');
        }
    }
    let mut drives = Vec::new();
    for i in 0..26u8 {
        if mask & (1u32 << i) != 0 {
            drives.push((b'A' + i) as char);
        }
    }
    drives
}

fn is_valid_volume_guid_body(body: &str) -> bool {
    let bytes = body.as_bytes();
    bytes.len() == CANONICAL_VOLUME_BODY.len()
        && bytes[..7].eq_ignore_ascii_case(b"Volume{")
        && bytes[43] == b'}'
        && bytes[7..43].iter().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn parse_target_volume(raw: &str, live_drives: &[char]) -> Result<&'static str, u32> {
    if raw.is_empty() || raw.contains('/') || raw.contains('\0') {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if let Some(rest) = strip_prefix_ci(raw, r"\??\")
        .or_else(|| strip_prefix_ci(raw, r"\\?\"))
        .or_else(|| strip_prefix_ci(raw, r"\\.\"))
        .or_else(|| strip_prefix_ci(raw, r"\DosDevices\"))
    {
        let trimmed = rest.strip_suffix('\\').unwrap_or(rest);
        if trimmed.ends_with('\\') {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if trimmed.eq_ignore_ascii_case(CANONICAL_VOLUME_BODY) {
            return Ok(CANONICAL_VOLUME_KEY);
        }
        return Err(if is_valid_volume_guid_body(trimmed) {
            err::ERROR_FILE_NOT_FOUND
        } else {
            err::ERROR_INVALID_PARAMETER
        });
    }
    if let Some(digits) = strip_prefix_ci(raw, r"\Device\HarddiskVolume") {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let Some(win) = path::nt_device_path_to_win32(raw) else {
            return Err(err::ERROR_FILE_NOT_FOUND);
        };
        let Some(d) = drive_letter(&win).filter(|_| win.len() == 3) else {
            return Err(err::ERROR_INVALID_PARAMETER);
        };
        if live_drives.contains(&d) {
            return Ok(CANONICAL_VOLUME_KEY);
        }
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

struct ParsedFolder {
    drive: char,
    display: String,
    key: String,
}

fn parse_dos_folder_body(body: &str) -> Result<ParsedFolder, u32> {
    if body.contains('/') || body.contains('\0') {
        return Err(err::ERROR_INVALID_NAME);
    }
    let bytes = body.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return Err(err::ERROR_INVALID_NAME);
    }
    let trimmed = body.strip_suffix('\\').unwrap_or(body);
    if trimmed.ends_with('\\') || trimmed.len() <= 3 {
        return Err(err::ERROR_INVALID_NAME);
    }
    let sub = &trimmed[3..];
    if sub.is_empty() {
        return Err(err::ERROR_INVALID_NAME);
    }
    for comp in sub.split('\\') {
        if comp.is_empty()
            || matches!(comp, "." | "..")
            || comp
                .chars()
                .any(|c| c < ' ' || matches!(c, ':' | '*' | '?' | '%' | '<' | '>' | '"' | '|'))
        {
            return Err(err::ERROR_INVALID_NAME);
        }
    }
    let drive = bytes[0].to_ascii_uppercase() as char;
    let display = format!("{drive}:\\{sub}");
    let key = display.to_ascii_uppercase();
    Ok(ParsedFolder {
        drive,
        display,
        key,
    })
}

fn parse_nt_dos_folder(raw: &str) -> Result<ParsedFolder, u32> {
    if raw.is_empty() || raw.contains('/') || raw.contains('\0') {
        return Err(err::ERROR_INVALID_NAME);
    }
    if let Some(body) = strip_prefix_ci(raw, r"\??\")
        .or_else(|| strip_prefix_ci(raw, r"\DosDevices\"))
        .or_else(|| strip_prefix_ci(raw, r"\\?\"))
        .or_else(|| strip_prefix_ci(raw, r"\\.\"))
    {
        return parse_dos_folder_body(body);
    }
    if strip_prefix_ci(raw, r"\Device\HarddiskVolume").is_some() {
        let win = path::nt_device_path_to_win32(raw).ok_or(err::ERROR_PATH_NOT_FOUND)?;
        return parse_dos_folder_body(&win);
    }
    Err(err::ERROR_INVALID_NAME)
}

fn validate_existing_folder(folder: &ParsedFolder, links: &[dos::LinkSnapshot]) -> Result<(), u32> {
    let host = path::to_host(&folder.display).ok_or(err::ERROR_PATH_NOT_FOUND)?;
    let is_registered_folder = links
        .iter()
        .any(|link| link.volume && link.name.len() > 2 && link.name.eq_ignore_ascii_case(&folder.key));
    if !is_registered_folder && path::is_protected_host_alias_target(&host) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let info = std::fs::symlink_metadata(&host).map_err(|_| err::ERROR_PATH_NOT_FOUND)?;
    if info.file_type().is_symlink() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if !info.is_dir() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn decode_utf16_no_nul(bytes: &[u8]) -> Result<String, u32> {
    if bytes.is_empty() || bytes.len() % 2 != 0 || bytes.len() > MAX_NAME_BYTES {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        units.push(u);
    }
    String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_PARAMETER)
}

fn parse_volume_mount_point(buf: &[u8]) -> Result<(String, String), u32> {
    if buf.len() < MOUNT_POINT_HEADER_SIZE {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let src_off = u16::from_le_bytes([buf[0], buf[1]]) as usize;
    let src_len = u16::from_le_bytes([buf[2], buf[3]]) as usize;
    let tgt_off = u16::from_le_bytes([buf[4], buf[5]]) as usize;
    let tgt_len = u16::from_le_bytes([buf[6], buf[7]]) as usize;
    if src_off < MOUNT_POINT_HEADER_SIZE
        || tgt_off < MOUNT_POINT_HEADER_SIZE
        || src_len < 2
        || tgt_len < 2
        || src_len % 2 != 0
        || tgt_len % 2 != 0
        || src_len > MAX_NAME_BYTES
        || tgt_len > MAX_NAME_BYTES
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let src_end = src_off
        .checked_add(src_len)
        .filter(|&end| end <= buf.len())
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    let tgt_end = tgt_off
        .checked_add(tgt_len)
        .filter(|&end| end <= buf.len())
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    let src = decode_utf16_no_nul(&buf[src_off..src_end])?;
    let tgt = decode_utf16_no_nul(&buf[tgt_off..tgt_end])?;
    Ok((src, tgt))
}

fn parse_target_name(buf: &[u8]) -> Result<String, u32> {
    if buf.len() < TARGET_NAME_MIN_SIZE {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let dev_len = u16::from_le_bytes([buf[0], buf[1]]) as usize;
    if dev_len < 2 || dev_len % 2 != 0 || dev_len > MAX_NAME_BYTES {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let end = TARGET_NAME_STRING_OFFSET
        .checked_add(dev_len)
        .filter(|&end| end <= buf.len())
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    decode_utf16_no_nul(&buf[TARGET_NAME_STRING_OFFSET..end])
}

fn pack_volume_mount_point(src_nt: &str, tgt_nt: &str) -> Result<Vec<u8>, u32> {
    let src_bytes: Vec<u8> = src_nt
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let tgt_bytes: Vec<u8> = tgt_nt
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    if src_bytes.is_empty()
        || tgt_bytes.is_empty()
        || src_bytes.len() > MAX_NAME_BYTES
        || tgt_bytes.len() > MAX_NAME_BYTES
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let src_off = u16::try_from(MOUNT_POINT_HEADER_SIZE).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    let src_len = u16::try_from(src_bytes.len()).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    let tgt_off = u16::try_from(MOUNT_POINT_HEADER_SIZE + src_bytes.len())
        .map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    let tgt_len = u16::try_from(tgt_bytes.len()).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    let mut out = Vec::with_capacity(MOUNT_POINT_HEADER_SIZE + src_bytes.len() + tgt_bytes.len());
    out.extend_from_slice(&src_off.to_le_bytes());
    out.extend_from_slice(&src_len.to_le_bytes());
    out.extend_from_slice(&tgt_off.to_le_bytes());
    out.extend_from_slice(&tgt_len.to_le_bytes());
    out.extend_from_slice(&src_bytes);
    out.extend_from_slice(&tgt_bytes);
    Ok(out)
}

fn apply_mount_point_created(buf: &[u8]) -> Result<(), u32> {
    let (raw_src, raw_tgt) = parse_volume_mount_point(buf)?;
    let links = dos::snapshot_links();
    let live_drives = live_volume_drives(&links);
    let target_volume = parse_target_volume(&raw_tgt, &live_drives)?;
    let folder = parse_nt_dos_folder(&raw_src)?;
    if !live_drives.contains(&folder.drive) {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    validate_existing_folder(&folder, &links)?;
    let mut table = defer_lock(&MOUNT_POINTS);
    if !table.contains_key(&folder.key) && table.len() >= MAX_MOUNT_POINTS {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    table.insert(
        folder.key,
        MountEntry {
            path: folder.display,
            target_volume,
        },
    );
    Ok(())
}

fn apply_mount_point_deleted(buf: &[u8]) -> Result<(), u32> {
    let (raw_src, raw_tgt) = parse_volume_mount_point(buf)?;
    let links = dos::snapshot_links();
    let live_drives = live_volume_drives(&links);
    let target_volume = parse_target_volume(&raw_tgt, &live_drives)?;
    let folder = parse_nt_dos_folder(&raw_src)?;
    let mut table = defer_lock(&MOUNT_POINTS);
    if table
        .get(&folder.key)
        .is_some_and(|entry| entry.target_volume == target_volume)
    {
        table.remove(&folder.key);
        Ok(())
    } else {
        Err(err::ERROR_FILE_NOT_FOUND)
    }
}

fn query_dos_volume_paths(buf: &[u8], single: bool) -> Result<Vec<u8>, u32> {
    let raw_target = parse_target_name(buf)?;
    let links = dos::snapshot_links();
    let live_drives = live_volume_drives(&links);
    let target_volume = parse_target_volume(&raw_target, &live_drives)?;

    let mut paths = Vec::new();
    for &drive in &live_drives {
        paths.push(format!("{drive}:"));
    }
    if single {
        paths.truncate(1);
    } else {
        let table = defer_lock(&MOUNT_POINTS);
        for entry in table.values() {
            if entry.target_volume == target_volume
                && entry.drive().is_some_and(|d| live_drives.contains(&d))
            {
                paths.push(entry.path.clone());
            }
        }
    }

    let mut multi_sz = Vec::new();
    for entry in &paths {
        for unit in entry.encode_utf16() {
            multi_sz.extend_from_slice(&unit.to_le_bytes());
        }
        multi_sz.extend_from_slice(&0u16.to_le_bytes());
    }
    if paths.is_empty() {
        multi_sz.extend_from_slice(&0u16.to_le_bytes());
    }
    multi_sz.extend_from_slice(&0u16.to_le_bytes());
    Ok(multi_sz)
}

unsafe fn guest_read_vec(src: *const u8, len: usize) -> Result<Vec<u8>, u32> {
    if len > MAX_IOCTL_INPUT {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    if src.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut buf = vec![0u8; len];
    if !guest_io_accessible(src as usize, len, false) || read_guest_io_bytes(src, &mut buf).is_err()
    {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(buf)
}

/// Handle `DeviceIoControl` on a [`MountMgrHandle`]. Returns `None` when `h` is
/// not a MountPointManager handle so `DeviceIoControl` continues to `FileObj`.
pub(super) unsafe fn device_io_control(
    h: HANDLE,
    code: u32,
    inp: *const c_void,
    in_len: u32,
    out: *mut c_void,
    out_len: u32,
    ret: *mut u32,
    ov: *mut OVERLAPPED,
) -> Option<BOOL> {
    let mgr = handles::get_as::<MountMgrHandle>(h)?;

    if ret.is_null() && ov.is_null() {
        return Some(guest::fail(err::ERROR_INVALID_PARAMETER));
    }
    if !ret.is_null() {
        if let Err(e) = guest::write(ret.cast::<u8>(), &0u32.to_le_bytes()) {
            return Some(guest::fail(e));
        }
    }
    if !ov.is_null() && !guest::writable(ov, std::mem::size_of::<OVERLAPPED>()) {
        return Some(guest::fail(err::ERROR_NOACCESS));
    }

    match code {
        IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED | IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_DELETED => {
            if !mgr.has_read_write() {
                return Some(guest::fail(err::ERROR_ACCESS_DENIED));
            }
            let input = match guest_read_vec(inp.cast(), in_len as usize) {
                Ok(v) => v,
                Err(e) => return Some(guest::fail(e)),
            };
            let res = if code == IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED {
                apply_mount_point_created(&input)
            } else {
                apply_mount_point_deleted(&input)
            };
            match res {
                Ok(()) => {
                    if !ov.is_null() {
                        complete_overlapped(ov, STATUS_SUCCESS, 0);
                    }
                    Some(TRUE)
                }
                Err(e) => Some(guest::fail(e)),
            }
        }
        IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH | IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS => {
            let input = match guest_read_vec(inp.cast(), in_len as usize) {
                Ok(v) => v,
                Err(e) => return Some(guest::fail(e)),
            };
            let multi_sz = match query_dos_volume_paths(
                &input,
                code == IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH,
            ) {
                Ok(v) => v,
                Err(e) => return Some(guest::fail(e)),
            };
            if out.is_null() || (out_len as usize) < VOLUME_PATHS_HEADER_SIZE {
                return Some(guest::fail(err::ERROR_INVALID_PARAMETER));
            }
            let Ok(multi_sz_len) = u32::try_from(multi_sz.len()) else {
                return Some(guest::fail(err::ERROR_NOT_ENOUGH_MEMORY));
            };
            let Some(total) = VOLUME_PATHS_HEADER_SIZE.checked_add(multi_sz.len()) else {
                return Some(guest::fail(err::ERROR_NOT_ENOUGH_MEMORY));
            };
            if (out_len as usize) < total {
                if let Err(e) = guest::write(out.cast::<u8>(), &multi_sz_len.to_le_bytes()) {
                    return Some(guest::fail(e));
                }
                if !ret.is_null() {
                    if let Err(e) =
                        guest::write(ret.cast::<u8>(), &(VOLUME_PATHS_HEADER_SIZE as u32).to_le_bytes())
                    {
                        return Some(guest::fail(e));
                    }
                }
                if !ov.is_null() {
                    complete_overlapped(ov, STATUS_BUFFER_OVERFLOW, VOLUME_PATHS_HEADER_SIZE);
                }
                return Some(guest::fail(err::ERROR_MORE_DATA));
            }
            let mut payload = Vec::with_capacity(total);
            payload.extend_from_slice(&multi_sz_len.to_le_bytes());
            payload.extend_from_slice(&multi_sz);
            if let Err(e) = guest::write(out.cast::<u8>(), &payload) {
                return Some(guest::fail(e));
            }
            if !ret.is_null() {
                if let Err(e) = guest::write(ret.cast::<u8>(), &(total as u32).to_le_bytes()) {
                    return Some(guest::fail(e));
                }
            }
            if !ov.is_null() {
                complete_overlapped(ov, STATUS_SUCCESS, total);
            }
            Some(TRUE)
        }
        _ => Some(guest::fail(err::ERROR_INVALID_FUNCTION)),
    }
}

fn format_notify_source(dir: &str) -> Result<String, u32> {
    if dir.is_empty() || dir.contains('/') || dir.contains('\0') {
        return Err(err::ERROR_INVALID_NAME);
    }
    if strip_prefix_ci(dir, r"\??\").is_some()
        || strip_prefix_ci(dir, r"\DosDevices\").is_some()
        || strip_prefix_ci(dir, r"\Device\HarddiskVolume").is_some()
    {
        let parsed = parse_nt_dos_folder(dir)?;
        return Ok(format!(r"\??\{}", parsed.display));
    }
    let body = strip_prefix_ci(dir, r"\\?\")
        .or_else(|| strip_prefix_ci(dir, r"\\.\"))
        .unwrap_or(dir);
    let parsed = parse_dos_folder_body(body)?;
    Ok(format!(r"\??\{}", parsed.display))
}

fn format_notify_target(vol: &str) -> Result<String, u32> {
    if vol.is_empty() || vol.contains('/') || vol.contains('\0') {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if let Some(rest) = strip_prefix_ci(vol, r"\\?\")
        .or_else(|| strip_prefix_ci(vol, r"\\.\"))
        .or_else(|| strip_prefix_ci(vol, r"\??\"))
        .or_else(|| strip_prefix_ci(vol, r"\DosDevices\"))
    {
        let trimmed = rest.strip_suffix('\\').unwrap_or(rest);
        if trimmed.ends_with('\\') || trimmed.is_empty() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        return Ok(format!(r"\??\{trimmed}"));
    }
    if strip_prefix_ci(vol, r"\Device\HarddiskVolume").is_some() {
        return Ok(vol.to_owned());
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

/// Internal notification bridge called by `dos.rs` after successful actual
/// folder mount insertion/removal (always outside `dos::LINKS` lock) and by
/// `kernelbase.dll!NotifyMountMgr`.
pub(super) fn notify_folder_mount(dir: &str, vol: &str, adding: bool) {
    let Ok(src_nt) = format_notify_source(dir) else {
        return;
    };
    let Ok(tgt_nt) = format_notify_target(vol) else {
        return;
    };
    let Ok(packed) = pack_volume_mount_point(&src_nt, &tgt_nt) else {
        return;
    };
    let _ = if adding {
        apply_mount_point_created(&packed)
    } else {
        apply_mount_point_deleted(&packed)
    };
}

/// `kernelbase.dll!NotifyMountMgr` (Win11 x64 ord #1123, RVA `0x109800`).
///
/// Packs `MOUNTMGR_VOLUME_MOUNT_POINT` and dispatches
/// `IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED` (`0x6dc018`) or
/// `IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_DELETED` (`0x6dc01c`). Never creates or
/// deletes actual mount links in `dos.rs`.
pub unsafe extern "win64" fn NotifyMountMgr(dir: LPCWSTR, vol: LPCWSTR, adding: BOOL) {
    let Ok(dir_units) = guest::wide(dir, MAX_NAME_CHARS + 1) else {
        return;
    };
    let Ok(vol_units) = guest::wide(vol, MAX_NAME_CHARS + 1) else {
        return;
    };
    let Ok(dir_str) = String::from_utf16(&dir_units) else {
        return;
    };
    let Ok(vol_str) = String::from_utf16(&vol_units) else {
        return;
    };
    notify_folder_mount(&dir_str, &vol_str, adding != 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{
        CreateFileW, DefineDosDeviceW, DeleteVolumeMountPointW, DeviceIoControl,
        FindFirstVolumeMountPointW, GetLogicalDrives, GetVolumeNameForVolumeMountPointW,
        SetVolumeMountPointW, CREATE_ALWAYS,
    };
    use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
    use crate::strings::to_wide_z;
    use crate::types::{FALSE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
    use std::ptr::{null, null_mut};

    const FILE_SHARE_RW: u32 = 3;
    const DDD_REMOVE_DEFINITION: u32 = 2;
    const ERROR_NOT_A_REPARSE_POINT: u32 = 4390;

    struct MountMgrFixture {
        root: std::path::PathBuf,
        subst_drive: String,
        vol_drive: String,
    }

    impl MountMgrFixture {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "win32-mountmgr-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            for dir in ["mm-plain", "mm-real", "mm-sub"] {
                std::fs::create_dir(root.join(dir)).unwrap();
            }
            std::fs::write(root.join("mm-file"), b"data").unwrap();
            let _ = std::os::unix::fs::symlink(root.join("mm-plain"), root.join("mm-link"));

            let mask = unsafe { GetLogicalDrives() };
            let mut free = (b'D'..=b'Y').filter(|d| mask & (1u32 << (d - b'A')) == 0);
            let d1 = free.next().unwrap();
            let d2 = free.next().unwrap();
            Self {
                root,
                subst_drive: format!("{}:", d1 as char),
                vol_drive: format!("{}:", d2 as char),
            }
        }
    }

    impl Drop for MountMgrFixture {
        fn drop(&mut self) {
            unsafe {
                let _ = DeleteVolumeMountPointW(to_wide_z(r"C:\mm-real\").as_ptr());
                let _ = DeleteVolumeMountPointW(to_wide_z(&format!("{}\\", self.vol_drive)).as_ptr());
                let _ = DefineDosDeviceW(
                    DDD_REMOVE_DEFINITION,
                    to_wide_z(&self.subst_drive).as_ptr(),
                    null(),
                );
            }
            let mut table = defer_lock(&MOUNT_POINTS);
            table.retain(|k, _| {
                !k.starts_with(r"C:\MM-") && !k.starts_with(r"C:\CAP-")
            });
            drop(table);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn make_target_name_bytes(name: &str) -> Vec<u8> {
        let wide: Vec<u8> = name.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let mut buf = Vec::with_capacity(2 + wide.len() + 2);
        buf.extend_from_slice(&(wide.len() as u16).to_le_bytes());
        buf.extend_from_slice(&wide);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf
    }

    fn parse_multi_sz(buf: &[u8]) -> Vec<String> {
        let units: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert!(units.len() >= 2 && units[units.len() - 1] == 0 && units[units.len() - 2] == 0);
        let mut out = Vec::new();
        let mut cur = Vec::new();
        for &u in &units[..units.len() - 1] {
            if u == 0 {
                out.push(String::from_utf16(&cur).unwrap());
                cur.clear();
            } else {
                cur.push(u);
            }
        }
        out
    }

    unsafe fn query_paths_odd(handle: HANDLE, target: &str, code: u32) -> Result<Vec<String>, u32> {
        let raw_in = make_target_name_bytes(target);
        let mut odd_in = vec![0x5au8; raw_in.len() + 2];
        odd_in[1..1 + raw_in.len()].copy_from_slice(&raw_in);

        let mut probe_buf = [0xabu8; 10];
        let mut ret_buf = [0xccu8; 6];
        let probe_out = probe_buf.as_mut_ptr().add(1).cast::<c_void>();
        let ret_ptr = ret_buf.as_mut_ptr().add(1).cast::<u32>();

        let ok = DeviceIoControl(
            handle,
            code,
            odd_in.as_ptr().add(1).cast(),
            raw_in.len() as u32,
            probe_out,
            8,
            ret_ptr,
            null_mut(),
        );
        if ok == TRUE {
            let n = ret_ptr.read_unaligned() as usize;
            let len = u32::from_le_bytes([probe_buf[1], probe_buf[2], probe_buf[3], probe_buf[4]])
                as usize;
            assert_eq!(n, 4 + len);
            assert_eq!((probe_buf[0], probe_buf[9]), (0xab, 0xab));
            assert_eq!((ret_buf[0], ret_buf[5]), (0xcc, 0xcc));
            return Ok(parse_multi_sz(&probe_buf[5..5 + len]));
        }
        let e = crate::teb::last_error();
        if e != err::ERROR_MORE_DATA {
            return Err(e);
        }
        assert_eq!(ret_ptr.read_unaligned(), 4);
        let needed_multi =
            u32::from_le_bytes([probe_buf[1], probe_buf[2], probe_buf[3], probe_buf[4]]) as usize;
        assert_eq!((probe_buf[0], probe_buf[5], probe_buf[9]), (0xab, 0xab, 0xab));
        assert_eq!((ret_buf[0], ret_buf[5]), (0xcc, 0xcc));

        let total = 4 + needed_multi;
        let mut full_buf = vec![0xddu8; total + 2];
        let full_out = full_buf.as_mut_ptr().add(1).cast::<c_void>();
        let ok2 = DeviceIoControl(
            handle,
            code,
            odd_in.as_ptr().add(1).cast(),
            raw_in.len() as u32,
            full_out,
            total as u32,
            ret_ptr,
            null_mut(),
        );
        assert_eq!(ok2, TRUE);
        assert_eq!(ret_ptr.read_unaligned() as usize, total);
        assert_eq!((full_buf[0], full_buf[total + 1]), (0xdd, 0xdd));
        assert_eq!((ret_buf[0], ret_buf[5]), (0xcc, 0xcc));
        let len = u32::from_le_bytes([full_buf[1], full_buf[2], full_buf[3], full_buf[4]]) as usize;
        assert_eq!(len, needed_multi);
        Ok(parse_multi_sz(&full_buf[5..5 + len]))
    }

    #[test]
    fn mountmgr_export_open_access_and_overlapped_query() {
        let func: unsafe extern "win64" fn(LPCWSTR, LPCWSTR, BOOL) = NotifyMountMgr;
        assert_eq!(
            crate::lookup("kernelbase.dll", "NotifyMountMgr"),
            Some(func as *const ())
        );
        assert!(crate::lookup("kernel32.dll", "NotifyMountMgr").is_none());

        unsafe {
            // Invalid disposition and subpath rejected.
            let mgr_name = to_wide_z(r"\\.\MountPointManager");
            assert_eq!(
                CreateFileW(
                    mgr_name.as_ptr(),
                    0,
                    FILE_SHARE_RW,
                    null_mut(),
                    CREATE_ALWAYS,
                    0,
                    null_mut(),
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

            let bad_sub = to_wide_z(r"\\.\MountPointManager\extra");
            assert_eq!(
                CreateFileW(
                    bad_sub.as_ptr(),
                    0,
                    FILE_SHARE_RW,
                    null_mut(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_NAME);

            // Open with zero access for FILE_ANY_ACCESS query IOCTLs.
            let h_query = CreateFileW(
                mgr_name.as_ptr(),
                0,
                FILE_SHARE_RW,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h_query, INVALID_HANDLE_VALUE);
            let paths = query_paths_odd(
                h_query,
                r"\Device\HarddiskVolume1",
                IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
            )
            .unwrap();
            assert!(paths.contains(&"C:".to_owned()));

            let single = query_paths_odd(
                h_query,
                r"\??\Volume{00000000-0000-0000-0000-000000000001}",
                IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATH,
            )
            .unwrap();
            assert_eq!(single.len(), 1);

            // Access check: CREATED/DELETED require read+write.
            let packed = pack_volume_mount_point(
                r"\??\C:\mm-plain",
                r"\??\Volume{00000000-0000-0000-0000-000000000001}",
            )
            .unwrap();
            let mut got = 0u32;
            assert_eq!(
                DeviceIoControl(
                    h_query,
                    IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED,
                    packed.as_ptr().cast(),
                    packed.len() as u32,
                    null_mut(),
                    0,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

            // Unknown IOCTL rejected with ERROR_INVALID_FUNCTION.
            assert_eq!(
                DeviceIoControl(
                    h_query,
                    0x006d_00fc,
                    null(),
                    0,
                    null_mut(),
                    0,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FUNCTION);

            // Both ret and ov NULL rejected.
            let target_in = make_target_name_bytes(r"\Device\HarddiskVolume1");
            let mut out_small = [0u8; 64];
            assert_eq!(
                DeviceIoControl(
                    h_query,
                    IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
                    target_in.as_ptr().cast(),
                    target_in.len() as u32,
                    out_small.as_mut_ptr().cast(),
                    out_small.len() as u32,
                    null_mut(),
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Overlapped completion signals event and fills InternalHigh.
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            let mut ov = OVERLAPPED {
                internal: 0x103,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: ev,
            };
            assert_eq!(
                DeviceIoControl(
                    h_query,
                    IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
                    target_in.as_ptr().cast(),
                    target_in.len() as u32,
                    out_small.as_mut_ptr().cast(),
                    out_small.len() as u32,
                    null_mut(),
                    &mut ov,
                ),
                TRUE
            );
            assert_eq!(ov.internal, STATUS_SUCCESS);
            assert!(ov.internal_high >= 12);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(CloseHandle(ev), TRUE);

            // Closing invalidates the MountPointManager handle.
            assert_eq!(CloseHandle(h_query), TRUE);
            assert_eq!(
                DeviceIoControl(
                    h_query,
                    IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
                    target_in.as_ptr().cast(),
                    target_in.len() as u32,
                    out_small.as_mut_ptr().cast(),
                    out_small.len() as u32,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Non-MountMgr handle must not service MountMgr IOCTLs.
            let nul = CreateFileW(
                to_wide_z("NUL").as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_RW,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(nul, INVALID_HANDLE_VALUE);
            assert_eq!(
                DeviceIoControl(
                    nul,
                    IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
                    target_in.as_ptr().cast(),
                    target_in.len() as u32,
                    out_small.as_mut_ptr().cast(),
                    out_small.len() as u32,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FUNCTION);
            assert_eq!(CloseHandle(nul), TRUE);
        }
    }

    #[test]
    fn notifications_do_not_create_links_and_respect_dos_volume_mounts() {
        let f = MountMgrFixture::new("flow");
        let _c = path::tests::scoped_mount_for_test(r"C:\", &f.root);
        let mgr_name = to_wide_z(r"\\.\MountPointManager");
        let vol_root = to_wide_z(volume::ROOT);
        let plain_w = to_wide_z(r"C:\mm-plain\");
        let plain_lower_w = to_wide_z(r"c:\mm-plain");
        let real_w = to_wide_z(r"C:\mm-real\");

        unsafe {
            let h_rw = CreateFileW(
                mgr_name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_RW,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h_rw, INVALID_HANDLE_VALUE);

            // Odd-aligned NotifyMountMgr adds to MountMgr without creating a link in dos.rs.
            let plain_bytes: Vec<u8> = plain_w.iter().flat_map(|u| u.to_le_bytes()).collect();
            let mut odd_dir = vec![0x77u8; plain_bytes.len() + 2];
            odd_dir[1..1 + plain_bytes.len()].copy_from_slice(&plain_bytes);
            crate::teb::set_last_error(0x1357_2468);
            NotifyMountMgr(odd_dir.as_ptr().add(1).cast(), vol_root.as_ptr(), TRUE);
            assert_eq!(crate::teb::last_error(), 0x1357_2468);

            let paths = query_paths_odd(
                h_rw,
                r"\Device\HarddiskVolume1",
                IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
            )
            .unwrap();
            assert!(paths.iter().any(|p| p == r"C:\mm-plain"));

            // No actual mount link created in dos.rs.
            let mut vol_out = [0u16; 64];
            assert_eq!(
                GetVolumeNameForVolumeMountPointW(plain_w.as_ptr(), vol_out.as_mut_ptr(), 64),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_A_REPARSE_POINT);
            assert_eq!(
                FindFirstVolumeMountPointW(vol_root.as_ptr(), vol_out.as_mut_ptr(), 64),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(
                path::to_host(r"C:\mm-plain\item"),
                Some(f.root.join("mm-plain/item"))
            );

            // Case-insensitive delete removes notification.
            NotifyMountMgr(plain_lower_w.as_ptr(), vol_root.as_ptr(), FALSE);
            let paths = query_paths_odd(
                h_rw,
                r"\Device\HarddiskVolume1",
                IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
            )
            .unwrap();
            assert!(!paths.iter().any(|p| p.eq_ignore_ascii_case(r"C:\mm-plain")));

            // SetVolumeMountPointW notifies MountMgr outside dos::LINKS lock.
            assert_eq!(SetVolumeMountPointW(real_w.as_ptr(), vol_root.as_ptr()), TRUE);
            let paths = query_paths_odd(
                h_rw,
                r"\Device\HarddiskVolume1",
                IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
            )
            .unwrap();
            assert!(paths.iter().any(|p| p == r"C:\mm-real"));

            // Deleting notification does NOT remove the actual dos.rs mount link.
            NotifyMountMgr(real_w.as_ptr(), vol_root.as_ptr(), FALSE);
            let paths = query_paths_odd(
                h_rw,
                r"\Device\HarddiskVolume1",
                IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
            )
            .unwrap();
            assert!(!paths.iter().any(|p| p.eq_ignore_ascii_case(r"C:\mm-real")));
            assert_eq!(
                GetVolumeNameForVolumeMountPointW(real_w.as_ptr(), vol_out.as_mut_ptr(), 64),
                TRUE
            );

            // Re-add via raw IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED with odd buffer.
            let packed = pack_volume_mount_point(
                r"\??\C:\mm-real",
                r"\??\Volume{00000000-0000-0000-0000-000000000001}",
            )
            .unwrap();
            let mut odd_packed = vec![0x33u8; packed.len() + 2];
            odd_packed[1..1 + packed.len()].copy_from_slice(&packed);
            let mut got = 99u32;
            assert_eq!(
                DeviceIoControl(
                    h_rw,
                    IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED,
                    odd_packed.as_ptr().add(1).cast(),
                    packed.len() as u32,
                    null_mut(),
                    0,
                    &mut got,
                    null_mut(),
                ),
                TRUE
            );
            assert_eq!(got, 0);
            let paths = query_paths_odd(
                h_rw,
                r"\Device\HarddiskVolume1",
                IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
            )
            .unwrap();
            assert!(paths.iter().any(|p| p == r"C:\mm-real"));

            // DeleteVolumeMountPointW removes both link and MountMgr notification.
            assert_eq!(DeleteVolumeMountPointW(real_w.as_ptr()), TRUE);
            let paths = query_paths_odd(
                h_rw,
                r"\Device\HarddiskVolume1",
                IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
            )
            .unwrap();
            assert!(!paths.iter().any(|p| p.eq_ignore_ascii_case(r"C:\mm-real")));

            // Deleting absent notification fails with ERROR_FILE_NOT_FOUND.
            assert_eq!(
                DeviceIoControl(
                    h_rw,
                    IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_DELETED,
                    odd_packed.as_ptr().add(1).cast(),
                    packed.len() as u32,
                    null_mut(),
                    0,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            // DefineDosDevice (volume=false) is excluded; SetVolumeMountPoint drive (volume=true) is included.
            assert_eq!(
                DefineDosDeviceW(
                    0,
                    to_wide_z(&f.subst_drive).as_ptr(),
                    to_wide_z(r"C:\mm-plain").as_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                SetVolumeMountPointW(
                    to_wide_z(&format!("{}\\", f.vol_drive)).as_ptr(),
                    vol_root.as_ptr(),
                ),
                TRUE
            );
            let paths = query_paths_odd(
                h_rw,
                r"\Device\HarddiskVolume1",
                IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
            )
            .unwrap();
            assert!(!paths.contains(&f.subst_drive));
            assert!(paths.contains(&f.vol_drive));

            let subst_dev = path::dos_device_target(f.subst_drive.as_bytes()[0] as char);
            let vol_dev = path::dos_device_target(f.vol_drive.as_bytes()[0] as char);
            assert_eq!(
                query_paths_odd(h_rw, &subst_dev, IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS),
                Err(err::ERROR_FILE_NOT_FOUND)
            );
            assert!(
                query_paths_odd(h_rw, &vol_dev, IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS)
                    .unwrap()
                    .contains(&f.vol_drive)
            );

            // Reject invalid folder/volume pairs and malformed IOCTLs.
            for (src, tgt, expected_err) in [
                (
                    r"\??\C:\mm-missing",
                    r"\??\Volume{00000000-0000-0000-0000-000000000001}",
                    err::ERROR_PATH_NOT_FOUND,
                ),
                (
                    r"\??\C:\mm-file",
                    r"\??\Volume{00000000-0000-0000-0000-000000000001}",
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    r"\??\C:\mm-link",
                    r"\??\Volume{00000000-0000-0000-0000-000000000001}",
                    err::ERROR_ACCESS_DENIED,
                ),
                (
                    r"\??\C:\",
                    r"\??\Volume{00000000-0000-0000-0000-000000000001}",
                    err::ERROR_INVALID_NAME,
                ),
                (
                    r"\??\C:\mm-plain",
                    r"\??\Volume{00000000-0000-0000-0000-000000000000}",
                    err::ERROR_FILE_NOT_FOUND,
                ),
                (
                    &format!(r"\??\{}\mm-sub", f.subst_drive),
                    r"\??\Volume{00000000-0000-0000-0000-000000000001}",
                    err::ERROR_PATH_NOT_FOUND,
                ),
            ] {
                let bad = pack_volume_mount_point(src, tgt).unwrap();
                assert_eq!(
                    DeviceIoControl(
                        h_rw,
                        IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED,
                        bad.as_ptr().cast(),
                        bad.len() as u32,
                        null_mut(),
                        0,
                        &mut got,
                        null_mut(),
                    ),
                    FALSE,
                    "src={src} tgt={tgt}"
                );
                assert_eq!(crate::teb::last_error(), expected_err, "src={src} tgt={tgt}");
            }

            // Null / unmapped pointers to NotifyMountMgr are safe no-ops.
            NotifyMountMgr(null(), vol_root.as_ptr(), TRUE);
            NotifyMountMgr(plain_w.as_ptr(), null(), TRUE);
            NotifyMountMgr(usize::MAX as LPCWSTR, vol_root.as_ptr(), TRUE);

            // Malformed MOUNTMGR_VOLUME_MOUNT_POINT & MOUNTMGR_TARGET_NAME buffers.
            let short_hdr = [8u8, 0, 2, 0, 10, 0];
            assert_eq!(
                DeviceIoControl(
                    h_rw,
                    IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED,
                    short_hdr.as_ptr().cast(),
                    short_hdr.len() as u32,
                    null_mut(),
                    0,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let bad_offset: [u8; 12] = [4, 0, 2, 0, 8, 0, 2, 0, b'A', 0, b'B', 0];
            assert_eq!(
                DeviceIoControl(
                    h_rw,
                    IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED,
                    bad_offset.as_ptr().cast(),
                    bad_offset.len() as u32,
                    null_mut(),
                    0,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let odd_len: [u8; 12] = [8, 0, 3, 0, 10, 0, 2, 0, b'A', 0, b'B', 0];
            assert_eq!(
                DeviceIoControl(
                    h_rw,
                    IOCTL_MOUNTMGR_VOLUME_MOUNT_POINT_CREATED,
                    odd_len.as_ptr().cast(),
                    odd_len.len() as u32,
                    null_mut(),
                    0,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let target_in = make_target_name_bytes(r"\Device\HarddiskVolume1");
            let mut tiny = [0xeeu8; 3];
            assert_eq!(
                DeviceIoControl(
                    h_rw,
                    IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
                    target_in.as_ptr().cast(),
                    target_in.len() as u32,
                    tiny.as_mut_ptr().cast(),
                    3,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(tiny, [0xee; 3]);

            // Checked unmapped guest pointers return ERROR_NOACCESS.
            assert_eq!(
                DeviceIoControl(
                    h_rw,
                    IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
                    usize::MAX as *const c_void,
                    16,
                    tiny.as_mut_ptr().cast(),
                    3,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(
                DeviceIoControl(
                    h_rw,
                    IOCTL_MOUNTMGR_QUERY_DOS_VOLUME_PATHS,
                    target_in.as_ptr().cast(),
                    target_in.len() as u32,
                    usize::MAX as *mut c_void,
                    64,
                    &mut got,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(CloseHandle(h_rw), TRUE);
        }
    }

    #[test]
    fn mount_point_storage_is_bounded() {
        let f = MountMgrFixture::new("cap");
        let _c = path::tests::scoped_mount_for_test(r"C:\", &f.root);
        let plain = pack_volume_mount_point(
            r"\??\C:\mm-plain",
            r"\??\Volume{00000000-0000-0000-0000-000000000001}",
        )
        .unwrap();
        let sub = pack_volume_mount_point(
            r"\??\C:\mm-sub",
            r"\??\Volume{00000000-0000-0000-0000-000000000001}",
        )
        .unwrap();
        assert_eq!(apply_mount_point_created(&plain), Ok(()));

        let mut table = defer_lock(&MOUNT_POINTS);
        let mut idx = 0usize;
        while table.len() < MAX_MOUNT_POINTS {
            let key = format!(r"C:\CAP-{idx}");
            idx += 1;
            table.insert(
                key.clone(),
                MountEntry {
                    path: key,
                    target_volume: CANONICAL_VOLUME_KEY,
                },
            );
        }
        assert_eq!(table.len(), MAX_MOUNT_POINTS);
        drop(table);

        // Idempotent update of an existing entry succeeds at capacity.
        assert_eq!(apply_mount_point_created(&plain), Ok(()));
        // New distinct entry at capacity fails with ERROR_NOT_ENOUGH_MEMORY.
        assert_eq!(
            apply_mount_point_created(&sub),
            Err(err::ERROR_NOT_ENOUGH_MEMORY)
        );
        // Deleting an existing entry frees a slot for the new entry.
        assert_eq!(apply_mount_point_deleted(&plain), Ok(()));
        assert_eq!(apply_mount_point_created(&sub), Ok(()));
        assert_eq!(apply_mount_point_deleted(&sub), Ok(()));
    }
}
