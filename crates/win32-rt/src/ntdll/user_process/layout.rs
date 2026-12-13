//! Win64 ABI structures, unaligned guest probes, NT image path normalization,
//! and read-only PE32+ header inspection for `NtCreateUserProcess` / `RtlCreateUserProcess`.
//!
//! Layouts verified against Wine 12.0-rc2 `include/winternl.h`,
//! `dlls/ntdll/unix/{process,virtual}.c`, and `server/mapping.c`.
//! Copyright 1996-1998 Marcus Meissner, 1996, 1998, 2002 Alexandre Julliard,
//! and Wine contributors. SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::{
    registry::{read, writable, write},
    OBJ_INHERIT, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_FILE_IS_A_DIRECTORY,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_OBJECT_NAME_INVALID,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND, UNICODE_STRING,
};
use crate::kernel32::memory;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::{HANDLE, NTSTATUS};
use pe_image::consts::{
    IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE, IMAGE_FILE_DLL, IMAGE_FILE_MACHINE_AMD64,
    IMAGE_NT_OPTIONAL_HDR64_MAGIC,
};
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub(super) const STATUS_OBJECT_PATH_SYNTAX_BAD: NTSTATUS = 0xC000_003Bu32 as i32;
pub(super) const STATUS_INVALID_IMAGE_FORMAT: NTSTATUS = 0xC000_007Bu32 as i32;
pub(super) const STATUS_INVALID_IMAGE_NOT_MZ: NTSTATUS = 0xC000_012Fu32 as i32;

pub(super) const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;
const OBJ_PERMANENT: u32 = 0x0000_0010;
const OBJ_EXCLUSIVE: u32 = 0x0000_0020;
const OBJ_OPENIF: u32 = 0x0000_0080;

pub(super) const PS_CREATE_INFO_SIZE: usize = 0x58; // 88
pub(super) const PS_ATTRIBUTE_SIZE: usize = 0x20; // 32
pub(super) const RTL_USER_PROCESS_INFORMATION_SIZE: usize = 0x68; // 104
pub(super) const SECTION_IMAGE_INFORMATION_SIZE: usize = 0x40; // 64
pub(super) const CLIENT_ID_SIZE: usize = 0x10; // 16
const OBJECT_ATTRIBUTES_SIZE: usize = 0x30; // 48

pub(super) const PS_CREATE_INITIAL_STATE: u32 = 0;
pub(super) const PS_CREATE_SUCCESS: u32 = 6;

const PROCESS_PARAMS_MIN_LEN: usize = 0xF0;
const PROCESS_PARAMS_FLAGS_OFF: usize = 0x08;
const PROCESS_PARAMS_STDIN_OFF: usize = 0x20;
const PROCESS_PARAMS_STDOUT_OFF: usize = 0x28;
const PROCESS_PARAMS_STDERR_OFF: usize = 0x30;
const PROCESS_PARAMS_CURDIR_OFF: usize = 0x38;
const PROCESS_PARAMS_IMAGE_OFF: usize = 0x60;
const PROCESS_PARAMS_CMDLINE_OFF: usize = 0x70;
const PROCESS_PARAMS_ENV_OFF: usize = 0x80;
const PROCESS_PARAMS_DWFLAGS_OFF: usize = 0xA4;
const PROCESS_PARAMS_FLAG_NORMALIZED: u32 = 1;
const STARTF_USESTDHANDLES: u32 = 0x0000_0100;

const RTL_IMAGE_MAX_DOS_HEADER: u64 = 256 * 1024 * 1024;
const IMAGE_FLAGS_DYNAMICALLY_RELOCATED: u8 = 0x04;

// Compile-time layout sanity checks against Win64 winternl.h.
const _: () = {
    assert!(std::mem::size_of::<UNICODE_STRING>() == 16);
    assert!(std::mem::size_of::<HANDLE>() == 8);
    assert!(PS_CREATE_INFO_SIZE == 88);
    assert!(PS_ATTRIBUTE_SIZE == 32);
    assert!(SECTION_IMAGE_INFORMATION_SIZE == 64);
    assert!(RTL_USER_PROCESS_INFORMATION_SIZE == 0x28 + SECTION_IMAGE_INFORMATION_SIZE);
    assert!(CLIENT_ID_SIZE == 16);
    assert!(OBJECT_ATTRIBUTES_SIZE == 48);
};

#[derive(Clone, Copy)]
pub(super) struct ParsedObjectAttributes {
    pub handle_flags: u32,
}

/// Parse an optional Win64 `OBJECT_ATTRIBUTES` for process/thread creation.
/// Rejects names, root directories, security descriptors, QoS, and unsupported flags.
pub(super) unsafe fn parse_object_attributes(
    ptr: *const c_void,
) -> Result<ParsedObjectAttributes, NTSTATUS> {
    if ptr.is_null() {
        return Ok(ParsedObjectAttributes { handle_flags: 0 });
    }
    let bytes = read::<OBJECT_ATTRIBUTES_SIZE>(ptr.cast())?;
    let len = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    if len != OBJECT_ATTRIBUTES_SIZE {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let root = usize::from_le_bytes(bytes[8..16].try_into().unwrap());
    let name = usize::from_le_bytes(bytes[16..24].try_into().unwrap());
    let attrs = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let sec_desc = usize::from_le_bytes(bytes[32..40].try_into().unwrap());
    let sec_qos = usize::from_le_bytes(bytes[40..48].try_into().unwrap());

    if attrs & (OBJ_PERMANENT | OBJ_EXCLUSIVE | OBJ_OPENIF) != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    if attrs & !(OBJ_INHERIT | OBJ_CASE_INSENSITIVE) != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if root != 0 && name == 0 {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    if root != 0 || name != 0 || sec_desc != 0 || sec_qos != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let handle_flags = if attrs & OBJ_INHERIT != 0 {
        crate::handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    Ok(ParsedObjectAttributes { handle_flags })
}

pub(super) unsafe fn decode_utf16_guest(
    addr: usize,
    byte_len: usize,
    allow_trailing_nul: bool,
) -> Result<String, NTSTATUS> {
    if byte_len == 0 {
        return Ok(String::new());
    }
    if byte_len & 1 != 0 || byte_len > 65534 {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    if addr == 0 {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut raw = vec![0u8; byte_len];
    if !memory::guest_io_accessible(addr, byte_len, false)
        || memory::read_guest_io_bytes(addr as *const u8, &mut raw).is_err()
    {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let units = raw
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]));
    let mut text = char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .map_err(|_| STATUS_OBJECT_NAME_INVALID)?;
    if allow_trailing_nul && text.ends_with('\0') {
        text.pop();
    }
    if text.contains('\0') {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    Ok(text)
}

/// Read a guest `UNICODE_STRING` descriptor.
pub(super) unsafe fn read_unicode_string(
    ptr: *const UNICODE_STRING,
    allow_empty: bool,
) -> Result<String, NTSTATUS> {
    if ptr.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let desc = read::<16>(ptr.cast())?;
    let len = u16::from_le_bytes(desc[0..2].try_into().unwrap()) as usize;
    let max = u16::from_le_bytes(desc[2..4].try_into().unwrap()) as usize;
    let buf = usize::from_le_bytes(desc[8..16].try_into().unwrap());
    if len > max || (len != 0 && buf == 0) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if len == 0 {
        return if allow_empty {
            Ok(String::new())
        } else {
            Err(STATUS_OBJECT_NAME_INVALID)
        };
    }
    decode_utf16_guest(buf, len, false)
}

unsafe fn read_param_unicode_string(
    params_base: usize,
    params_raw: &[u8],
    offset: usize,
    normalized: bool,
) -> Result<Option<String>, NTSTATUS> {
    let len = u16::from_le_bytes(params_raw[offset..offset + 2].try_into().unwrap()) as usize;
    let max = u16::from_le_bytes(params_raw[offset + 2..offset + 4].try_into().unwrap()) as usize;
    let raw_buf = usize::from_le_bytes(params_raw[offset + 8..offset + 16].try_into().unwrap());
    if len > max {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if len == 0 {
        return Ok(None);
    }
    if raw_buf == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let addr = if normalized {
        raw_buf
    } else {
        params_base.wrapping_add(raw_buf)
    };
    let s = decode_utf16_guest(addr, len, true)?;
    Ok((!s.is_empty()).then_some(s))
}

unsafe fn parse_unicode_env_block(env: usize) -> Result<Vec<(String, String)>, NTSTATUS> {
    let mut units = Vec::new();
    let mut index = 0usize;
    let mut after_nul = true;
    while index < DEFAULT_MAX_STR_LEN {
        let addr = env.wrapping_add(index * 2);
        let page_left = 0x1000 - (addr & 0xFFF);
        let chunk = (page_left / 2).max(1).min(DEFAULT_MAX_STR_LEN - index);
        let byte_len = chunk * 2;
        let mut raw = vec![0u8; byte_len];
        if !memory::guest_io_accessible(addr, byte_len, false)
            || memory::read_guest_io_bytes(addr as *const u8, &mut raw).is_err()
        {
            return Err(STATUS_ACCESS_VIOLATION);
        }
        for i in 0..chunk {
            let unit = u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
            units.push(unit);
            let zero = unit == 0;
            if after_nul && zero {
                let mut vars = Vec::new();
                for row in units.split(|&u| u == 0) {
                    if row.is_empty() {
                        break;
                    }
                    let text = String::from_utf16_lossy(row);
                    if let Some(eq) = text.find('=') {
                        if eq > 0 {
                            vars.push((text[..eq].to_string(), text[eq + 1..].to_string()));
                        }
                    }
                }
                return Ok(vars);
            }
            after_nul = zero;
        }
        index += chunk;
    }
    Err(STATUS_INVALID_PARAMETER)
}

pub(super) struct ParsedProcessParameters {
    pub cwd: Option<String>,
    pub image_path: Option<String>,
    pub command_line: Option<String>,
    pub env_vars: Option<Vec<(String, String)>>,
    pub use_std_handles: bool,
    pub h_stdin: HANDLE,
    pub h_stdout: HANDLE,
    pub h_stderr: HANDLE,
}

/// Safely inspect a guest `RTL_USER_PROCESS_PARAMETERS` block (normalized or denormalized).
pub(super) unsafe fn parse_process_parameters(
    params: *const u8,
) -> Result<ParsedProcessParameters, NTSTATUS> {
    if params.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let raw = read::<PROCESS_PARAMS_MIN_LEN>(params)?;
    let flags = u32::from_le_bytes(
        raw[PROCESS_PARAMS_FLAGS_OFF..PROCESS_PARAMS_FLAGS_OFF + 4]
            .try_into()
            .unwrap(),
    );
    let normalized = flags & PROCESS_PARAMS_FLAG_NORMALIZED != 0;
    let base = params as usize;

    let cwd = read_param_unicode_string(base, &raw, PROCESS_PARAMS_CURDIR_OFF, normalized)?;
    let image_path = read_param_unicode_string(base, &raw, PROCESS_PARAMS_IMAGE_OFF, normalized)?;
    let command_line =
        read_param_unicode_string(base, &raw, PROCESS_PARAMS_CMDLINE_OFF, normalized)?;

    let env_ptr = usize::from_le_bytes(
        raw[PROCESS_PARAMS_ENV_OFF..PROCESS_PARAMS_ENV_OFF + 8]
            .try_into()
            .unwrap(),
    );
    let env_vars = if env_ptr == 0 {
        None
    } else {
        Some(parse_unicode_env_block(env_ptr)?)
    };

    let dw_flags = u32::from_le_bytes(
        raw[PROCESS_PARAMS_DWFLAGS_OFF..PROCESS_PARAMS_DWFLAGS_OFF + 4]
            .try_into()
            .unwrap(),
    );
    let h_stdin = usize::from_le_bytes(
        raw[PROCESS_PARAMS_STDIN_OFF..PROCESS_PARAMS_STDIN_OFF + 8]
            .try_into()
            .unwrap(),
    ) as HANDLE;
    let h_stdout = usize::from_le_bytes(
        raw[PROCESS_PARAMS_STDOUT_OFF..PROCESS_PARAMS_STDOUT_OFF + 8]
            .try_into()
            .unwrap(),
    ) as HANDLE;
    let h_stderr = usize::from_le_bytes(
        raw[PROCESS_PARAMS_STDERR_OFF..PROCESS_PARAMS_STDERR_OFF + 8]
            .try_into()
            .unwrap(),
    ) as HANDLE;
    let use_std_handles = (dw_flags & STARTF_USESTDHANDLES) != 0
        || !h_stdin.is_null()
        || !h_stdout.is_null()
        || !h_stderr.is_null();

    Ok(ParsedProcessParameters {
        cwd,
        image_path,
        command_line,
        env_vars,
        use_std_handles,
        h_stdin,
        h_stdout,
        h_stderr,
    })
}

/// Convert an NT image path (`\??\C:\...`, `\DosDevices\C:\...`, `\Device\HarddiskVolume...`)
/// into a Win32 path. Rejects non-NT relative/DOS paths and unknown NT namespaces.
pub(super) fn nt_image_path_to_win32(nt: &str) -> Result<String, NTSTATUS> {
    if !nt.starts_with('\\') {
        return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
    }
    if let Some(win) = crate::path::nt_device_path_to_win32(nt) {
        return Ok(win);
    }
    let stripped = if let Some(rest) = nt.strip_prefix("\\??\\") {
        rest
    } else if let Some(rest) = nt.strip_prefix("\\\\?\\") {
        rest
    } else if nt.len() >= 12 && nt[..12].eq_ignore_ascii_case("\\DosDevices\\") {
        &nt[12..]
    } else {
        return Err(STATUS_OBJECT_PATH_NOT_FOUND);
    };
    if stripped.is_empty() {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    if let Some(win) = crate::path::nt_device_path_to_win32(stripped) {
        return Ok(win);
    }
    if stripped.len() >= 4 && stripped[..4].eq_ignore_ascii_case("UNC\\") {
        return Ok(format!("\\\\{}", &stripped[4..]));
    }
    let bytes = stripped.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Ok(stripped.to_string());
    }
    Err(STATUS_OBJECT_PATH_NOT_FOUND)
}

#[derive(Clone, Debug)]
pub(super) struct SectionImageInfo {
    pub machine: u16,
    pub bytes: [u8; SECTION_IMAGE_INFORMATION_SIZE],
}

/// Read-only PE32+ header inspection for guest executable images.
/// Rejects non-MZ, non-PE, DLL, non-AMD64, and prohibited-characteristics images.
pub(super) fn inspect_pe_image(
    host_path: &Path,
    prohibited_characteristics: u16,
) -> Result<SectionImageInfo, NTSTATUS> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(host_path)
        .map_err(|e| match e.raw_os_error() {
            Some(libc::ENOENT) => {
                if host_path.parent().is_some_and(|p| p.exists()) {
                    STATUS_OBJECT_NAME_NOT_FOUND
                } else {
                    STATUS_OBJECT_PATH_NOT_FOUND
                }
            }
            Some(libc::ENOTDIR) => STATUS_OBJECT_PATH_NOT_FOUND,
            Some(libc::EACCES | libc::EPERM) => STATUS_ACCESS_DENIED,
            Some(libc::EISDIR) => STATUS_FILE_IS_A_DIRECTORY,
            _ => STATUS_OBJECT_NAME_NOT_FOUND,
        })?;
    let meta = file.metadata().map_err(|_| STATUS_ACCESS_DENIED)?;
    if meta.is_dir() {
        return Err(STATUS_FILE_IS_A_DIRECTORY);
    }
    if !meta.is_file() {
        return Err(STATUS_INVALID_IMAGE_FORMAT);
    }
    let file_size = meta.len();
    if file_size < 64 {
        return Err(STATUS_INVALID_IMAGE_NOT_MZ);
    }
    let mut dos = [0u8; 64];
    file.read_exact(&mut dos)
        .map_err(|_| STATUS_INVALID_IMAGE_NOT_MZ)?;
    if &dos[..2] != b"MZ" {
        return Err(STATUS_INVALID_IMAGE_NOT_MZ);
    }
    let lfanew = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as u64;
    if lfanew >= RTL_IMAGE_MAX_DOS_HEADER || file_size.saturating_sub(lfanew) < 24 + 112 {
        return Err(STATUS_INVALID_IMAGE_FORMAT);
    }
    file.seek(SeekFrom::Start(lfanew))
        .map_err(|_| STATUS_INVALID_IMAGE_FORMAT)?;
    let mut hdr = [0u8; 24 + 112];
    file.read_exact(&mut hdr)
        .map_err(|_| STATUS_INVALID_IMAGE_FORMAT)?;
    if &hdr[..4] != b"PE\0\0" {
        return Err(STATUS_INVALID_IMAGE_FORMAT);
    }
    let u16_at = |i: usize| u16::from_le_bytes([hdr[i], hdr[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes(hdr[i..i + 4].try_into().unwrap());
    let u64_at = |i: usize| u64::from_le_bytes(hdr[i..i + 8].try_into().unwrap());

    let machine = u16_at(4);
    let optional_size = u16_at(20) as usize;
    let characteristics = u16_at(22);
    if characteristics & IMAGE_FILE_DLL != 0
        || (characteristics & prohibited_characteristics) != 0
        || optional_size < 112
    {
        return Err(STATUS_INVALID_IMAGE_FORMAT);
    }
    let opt_magic = u16_at(24);
    if machine != IMAGE_FILE_MACHINE_AMD64 || opt_magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
        return Err(STATUS_INVALID_IMAGE_FORMAT);
    }

    // IMAGE_OPTIONAL_HEADER64 offsets relative to hdr[24]:
    let size_of_code = u32_at(24 + 4);
    let entry_rva = u32_at(24 + 16);
    let image_base = u64_at(24 + 24);
    let major_os = u16_at(24 + 40);
    let minor_os = u16_at(24 + 42);
    let major_subsys = u16_at(24 + 48);
    let minor_subsys = u16_at(24 + 50);
    let checksum = u32_at(24 + 64);
    let subsystem = u16_at(24 + 68) as u32;
    let dll_characteristics = u16_at(24 + 70);
    let stack_reserve = u64_at(24 + 72);
    let stack_commit = u64_at(24 + 80);
    let loader_flags = u32_at(24 + 104);

    let transfer = if entry_rva != 0 {
        image_base.wrapping_add(u64::from(entry_rva))
    } else {
        0
    };
    let contains_code = u8::from(size_of_code != 0 || entry_rva != 0);
    let image_flags = if dll_characteristics & IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE != 0 {
        IMAGE_FLAGS_DYNAMICALLY_RELOCATED
    } else {
        0
    };

    let mut out = [0u8; SECTION_IMAGE_INFORMATION_SIZE];
    out[0x00..0x08].copy_from_slice(&transfer.to_le_bytes());
    // 0x08..0x0C ZeroBits = 0, 0x0C..0x10 padding = 0
    out[0x10..0x18].copy_from_slice(&stack_reserve.to_le_bytes());
    out[0x18..0x20].copy_from_slice(&stack_commit.to_le_bytes());
    out[0x20..0x24].copy_from_slice(&subsystem.to_le_bytes());
    out[0x24..0x26].copy_from_slice(&minor_subsys.to_le_bytes());
    out[0x26..0x28].copy_from_slice(&major_subsys.to_le_bytes());
    out[0x28..0x2A].copy_from_slice(&major_os.to_le_bytes());
    out[0x2A..0x2C].copy_from_slice(&minor_os.to_le_bytes());
    out[0x2C..0x2E].copy_from_slice(&characteristics.to_le_bytes());
    out[0x2E..0x30].copy_from_slice(&dll_characteristics.to_le_bytes());
    out[0x30..0x32].copy_from_slice(&machine.to_le_bytes());
    out[0x32] = contains_code;
    out[0x33] = image_flags;
    out[0x34..0x38].copy_from_slice(&loader_flags.to_le_bytes());
    out[0x38..0x3C].copy_from_slice(&(file_size.min(u32::MAX as u64) as u32).to_le_bytes());
    out[0x3C..0x40].copy_from_slice(&checksum.to_le_bytes());
    Ok(SectionImageInfo {
        machine,
        bytes: out,
    })
}

pub(super) unsafe fn write_create_info_success(create_info: *mut u8) -> Result<(), NTSTATUS> {
    let mut out = [0u8; PS_CREATE_INFO_SIZE];
    out[0..8].copy_from_slice(&PS_CREATE_INFO_SIZE.to_le_bytes());
    out[8..12].copy_from_slice(&PS_CREATE_SUCCESS.to_le_bytes());
    write(create_info, &out)
}

pub(super) unsafe fn write_client_id(
    dest: *mut u8,
    ret_len: *mut usize,
    pid: u32,
    tid: u32,
) -> Result<(), NTSTATUS> {
    let mut buf = [0u8; CLIENT_ID_SIZE];
    buf[0..8].copy_from_slice(&(pid as usize).to_le_bytes());
    buf[8..16].copy_from_slice(&(tid as usize).to_le_bytes());
    write(dest, &buf)?;
    if !ret_len.is_null() {
        write(ret_len.cast(), &CLIENT_ID_SIZE.to_le_bytes())?;
    }
    Ok(())
}

pub(super) unsafe fn write_image_info(
    dest: *mut u8,
    ret_len: *mut usize,
    info: &SectionImageInfo,
) -> Result<(), NTSTATUS> {
    write(dest, &info.bytes)?;
    if !ret_len.is_null() {
        write(ret_len.cast(), &SECTION_IMAGE_INFORMATION_SIZE.to_le_bytes())?;
    }
    Ok(())
}

pub(super) unsafe fn write_rtl_process_info(
    dest: *mut u8,
    process: HANDLE,
    thread: HANDLE,
    pid: u32,
    tid: u32,
    image: &SectionImageInfo,
) -> Result<(), NTSTATUS> {
    writable(dest, RTL_USER_PROCESS_INFORMATION_SIZE)?;
    let mut out = [0u8; RTL_USER_PROCESS_INFORMATION_SIZE];
    out[0x00..0x04].copy_from_slice(&(RTL_USER_PROCESS_INFORMATION_SIZE as u32).to_le_bytes());
    out[0x08..0x10].copy_from_slice(&(process as usize).to_le_bytes());
    out[0x10..0x18].copy_from_slice(&(thread as usize).to_le_bytes());
    out[0x18..0x20].copy_from_slice(&(pid as usize).to_le_bytes());
    out[0x20..0x28].copy_from_slice(&(tid as usize).to_le_bytes());
    out[0x28..0x68].copy_from_slice(&image.bytes);
    write(dest, &out)
}
