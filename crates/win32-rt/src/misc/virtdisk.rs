// Ported from Wine 11.23 dlls/virtdisk/ (LGPL-2.1-or-later)
//! `virtdisk.dll`: Windows Virtual Disk (VHD / VHDX / ISO) API.
//!
//! Implements `OpenVirtualDisk`, `CreateVirtualDisk`, `AttachVirtualDisk`, `DetachVirtualDisk`,
//! `GetVirtualDiskInformation`, `GetVirtualDiskPhysicalPath`, `GetAllAttachedVirtualDiskPhysicalPaths`,
//! `GetStorageDependencyInformation`, and VHD/VHDX header parsing & creation.

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{guid, Guid};
use crate::strings::{be_u32, be_u64, read_wide_z_opt, write_wide_z};
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (virtdisk.h)
// ---------------------------------------------------------------------------

pub const VIRTUAL_STORAGE_TYPE_DEVICE_UNKNOWN: u32 = 0;
pub const VIRTUAL_STORAGE_TYPE_DEVICE_ISO: u32 = 1;
pub const VIRTUAL_STORAGE_TYPE_DEVICE_VHD: u32 = 2;
pub const VIRTUAL_STORAGE_TYPE_DEVICE_VHDX: u32 = 3;
pub const VIRTUAL_STORAGE_TYPE_DEVICE_VHDSET: u32 = 4;

pub const VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT: Guid =
    guid("ec984aec-a0f9-47e9-901f-71415a66345b");

pub const VIRTUAL_DISK_ACCESS_NONE: u32 = 0x0000_0000;
pub const VIRTUAL_DISK_ACCESS_ALL: u32 = 0x003f_0000;

pub const OPEN_VIRTUAL_DISK_FLAG_NONE: u32 = 0x00;
pub const OPEN_VIRTUAL_DISK_FLAG_NO_PARENTS: u32 = 0x01;
pub const OPEN_VIRTUAL_DISK_FLAG_BLANK_FILE: u32 = 0x02;
pub const OPEN_VIRTUAL_DISK_FLAG_VALID_MASK: u32 = 0x01FF;

pub const OPEN_VIRTUAL_DISK_VERSION_1: u32 = 1;
pub const OPEN_VIRTUAL_DISK_VERSION_2: u32 = 2;
pub const OPEN_VIRTUAL_DISK_VERSION_3: u32 = 3;

pub const CREATE_VIRTUAL_DISK_VERSION_1: u32 = 1;
pub const CREATE_VIRTUAL_DISK_VERSION_2: u32 = 2;

pub const GET_VIRTUAL_DISK_INFO_SIZE: u32 = 1;
pub const GET_VIRTUAL_DISK_INFO_IDENTIFIER: u32 = 2;
pub const GET_VIRTUAL_DISK_INFO_PROVIDER_SUBTYPE: u32 = 4;
pub const GET_VIRTUAL_DISK_INFO_VIRTUAL_STORAGE_TYPE: u32 = 6;
pub const GET_VIRTUAL_DISK_INFO_IS_4K_ALIGNED: u32 = 8;
pub const GET_VIRTUAL_DISK_INFO_VHD_PHYSICAL_SECTOR_SIZE: u32 = 10;
pub const GET_VIRTUAL_DISK_INFO_SMALLEST_SAFE_VIRTUAL_SIZE: u32 = 11;
pub const GET_VIRTUAL_DISK_INFO_FRAGMENTATION: u32 = 12;
pub const GET_VIRTUAL_DISK_INFO_IS_LOADED: u32 = 13;

const ERROR_DEV_NOT_EXIST: u32 = 55;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VIRTUAL_STORAGE_TYPE {
    pub DeviceId: u32,
    pub VendorId: Guid,
}
const _: () = assert!(std::mem::size_of::<VIRTUAL_STORAGE_TYPE>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct STORAGE_DEPENDENCY_INFO {
    pub Version: u32,
    pub NumberEntries: u32,
}
const _: () = assert!(std::mem::size_of::<STORAGE_DEPENDENCY_INFO>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VIRTUAL_DISK_PROGRESS {
    pub OperationStatus: u32,
    pub CurrentValue: u64,
    pub CompletionValue: u64,
}
const _: () = assert!(std::mem::size_of::<VIRTUAL_DISK_PROGRESS>() == 24);

// ---------------------------------------------------------------------------
// Internal virtual disk registry & VHD/VHDX helpers
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct VirtualDiskEntry {
    storage_type: VIRTUAL_STORAGE_TYPE,
    identifier: Guid,
    virtual_size: u64,
    physical_size: u64,
    block_size: u32,
    sector_size: u32,
    provider_subtype: u32,
    attached_drive: Option<String>,
    metadata: HashMap<Guid, Vec<u8>>,
}

fn vdisk_table() -> &'static Mutex<HashMap<usize, VirtualDiskEntry>> {
    static T: OnceLock<Mutex<HashMap<usize, VirtualDiskEntry>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_VDISK_HANDLE: AtomicUsize = AtomicUsize::new(0x5648_4400);
static NEXT_DRIVE_INDEX: AtomicU32 = AtomicU32::new(1);

fn detect_device_id(path: &str, requested: u32) -> u32 {
    if requested != VIRTUAL_STORAGE_TYPE_DEVICE_UNKNOWN {
        return requested;
    }
    let low = path.to_ascii_lowercase();
    if low.ends_with(".vhdx") {
        VIRTUAL_STORAGE_TYPE_DEVICE_VHDX
    } else if low.ends_with(".vhd") {
        VIRTUAL_STORAGE_TYPE_DEVICE_VHD
    } else if low.ends_with(".iso") {
        VIRTUAL_STORAGE_TYPE_DEVICE_ISO
    } else if low.ends_with(".vhds") {
        VIRTUAL_STORAGE_TYPE_DEVICE_VHDSET
    } else {
        VIRTUAL_STORAGE_TYPE_DEVICE_VHD
    }
}

fn build_fixed_vhd_footer(virtual_size: u64, unique_id: &Guid) -> [u8; 512] {
    let mut f = [0u8; 512];
    f[0..8].copy_from_slice(b"conectix");
    f[8..12].copy_from_slice(&2u32.to_be_bytes()); // Features: reserved bit
    f[12..16].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // File Format Version 1.0
    f[16..24].copy_from_slice(&u64::MAX.to_be_bytes()); // Data Offset = -1 for fixed disk
    f[28..32].copy_from_slice(b"win "); // Creator Application
    f[32..36].copy_from_slice(&0x0006_0001u32.to_be_bytes());
    f[36..40].copy_from_slice(b"Wi2k"); // Creator Host OS
    f[40..48].copy_from_slice(&virtual_size.to_be_bytes()); // Original Size
    f[48..56].copy_from_slice(&virtual_size.to_be_bytes()); // Current Size
    f[60..64].copy_from_slice(&2u32.to_be_bytes()); // Disk Type = 2 (Fixed)
    f[68..84].copy_from_slice(&unique_id.to_bytes());
    // One's-complement checksum over all bytes except checksum field [64..68]
    let sum: u32 = f.iter().map(|&b| b as u32).sum();
    f[64..68].copy_from_slice(&(!sum).to_be_bytes());
    f
}

fn parse_vhd_or_vhdx_file(host_path: &PathBuf, dev_id: u32) -> (u64, u64, u32, u32, Guid) {
    let Ok(mut f) = std::fs::File::open(host_path) else {
        return (0, 0, 0, 512, Guid::ZERO);
    };
    let phys_size = f.metadata().map(|m| m.len()).unwrap_or(0);
    if dev_id == VIRTUAL_STORAGE_TYPE_DEVICE_VHD && phys_size >= 512 {
        let mut footer = [0u8; 512];
        if f.seek(SeekFrom::End(-512)).is_ok() && f.read_exact(&mut footer).is_ok() {
            if &footer[0..8] == b"conectix" {
                let cur_size = be_u64(&footer, 48).unwrap_or(phys_size - 512);
                let disk_type = be_u32(&footer, 60).unwrap_or(2);
                let mut gb = [0u8; 16];
                gb.copy_from_slice(&footer[68..84]);
                return (cur_size, phys_size, disk_type, 512, Guid::from_bytes(gb));
            }
        }
    } else if dev_id == VIRTUAL_STORAGE_TYPE_DEVICE_VHDX && phys_size >= 8 {
        let mut sig = [0u8; 8];
        if f.read_exact(&mut sig).is_ok() && &sig == b"vhdxfile" {
            return (phys_size, phys_size, 3, 4096, Guid::ZERO);
        }
    }
    (phys_size, phys_size, 2, 512, Guid::ZERO)
}

// ---------------------------------------------------------------------------
// Exported Virtual Disk APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetStorageDependencyInformation(
    _obj: HANDLE,
    _flags: u32,
    size: u32,
    info: *mut STORAGE_DEPENDENCY_INFO,
    used: *mut u32,
) -> u32 {
    let min_size = std::mem::size_of::<STORAGE_DEPENDENCY_INFO>() as u32;
    if !used.is_null() {
        std::ptr::write_unaligned(used, min_size);
    }
    if info.is_null() || size == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if size < min_size {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    let mut out = std::ptr::read_unaligned(info);
    out.NumberEntries = 0;
    std::ptr::write_unaligned(info, out);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn OpenVirtualDisk(
    storage_type: *const VIRTUAL_STORAGE_TYPE,
    path: LPCWSTR,
    access_mask: u32,
    flags: u32,
    parameters: *const u8,
    handle: *mut HANDLE,
) -> u32 {
    if !handle.is_null() {
        std::ptr::write_unaligned(handle, INVALID_HANDLE_VALUE);
    }
    if storage_type.is_null()
        || path.is_null()
        || handle.is_null()
        || (access_mask & !VIRTUAL_DISK_ACCESS_ALL) != 0
        || (flags & !OPEN_VIRTUAL_DISK_FLAG_VALID_MASK) != 0
    {
        return ERROR_INVALID_PARAMETER;
    }
    if !parameters.is_null() {
        let ver = std::ptr::read_unaligned(parameters as *const u32);
        if !matches!(
            ver,
            OPEN_VIRTUAL_DISK_VERSION_1 | OPEN_VIRTUAL_DISK_VERSION_2 | OPEN_VIRTUAL_DISK_VERSION_3
        ) {
            return ERROR_INVALID_PARAMETER;
        }
    }
    let Some(win_path) = read_wide_z_opt(path, 4096) else {
        return ERROR_INVALID_PARAMETER;
    };
    if win_path.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let host_path =
        crate::path::to_host(&win_path).unwrap_or_else(|| PathBuf::from(&win_path));
    if !host_path.is_file() {
        return ERROR_FILE_NOT_FOUND;
    }

    let mut st = std::ptr::read_unaligned(storage_type);
    st.DeviceId = detect_device_id(&win_path, st.DeviceId);
    if st.VendorId == Guid::ZERO {
        st.VendorId = VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT;
    }
    let (vsize, psize, subtype, sector_sz, id) = parse_vhd_or_vhdx_file(&host_path, st.DeviceId);

    let h = NEXT_VDISK_HANDLE.fetch_add(4, Ordering::Relaxed);
    vdisk_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            h,
            VirtualDiskEntry {
                storage_type: st,
                identifier: if id == Guid::ZERO {
                    Guid::from_bytes(crate::misc::new_guid())
                } else {
                    id
                },
                virtual_size: vsize,
                physical_size: psize,
                block_size: 2 * 1024 * 1024,
                sector_size: sector_sz,
                provider_subtype: subtype,
                attached_drive: None,
                metadata: HashMap::new(),
            },
        );
    std::ptr::write_unaligned(handle, h as HANDLE);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn CreateVirtualDisk(
    storage_type: *const VIRTUAL_STORAGE_TYPE,
    path: LPCWSTR,
    access_mask: u32,
    _security_descriptor: *const c_void,
    _flags: u32,
    _provider_specific_flags: u32,
    parameters: *const u8,
    _overlapped: *mut c_void,
    handle: *mut HANDLE,
) -> u32 {
    if !handle.is_null() {
        std::ptr::write_unaligned(handle, INVALID_HANDLE_VALUE);
    }
    if storage_type.is_null()
        || path.is_null()
        || parameters.is_null()
        || handle.is_null()
        || (access_mask & !VIRTUAL_DISK_ACCESS_ALL) != 0
    {
        return ERROR_INVALID_PARAMETER;
    }
    let ver = std::ptr::read_unaligned(parameters as *const u32);
    if ver != CREATE_VIRTUAL_DISK_VERSION_1 && ver != CREATE_VIRTUAL_DISK_VERSION_2 {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(win_path) = read_wide_z_opt(path, 4096) else {
        return ERROR_INVALID_PARAMETER;
    };
    if win_path.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }

    // Both Version1 and Version2 begin with: Version(0..4), pad(4..8), UniqueId(8..24), MaximumSize(24..32), BlockSizeInBytes(32..36), SectorSizeInBytes(36..40)
    let mut unique_id = std::ptr::read_unaligned(parameters.add(8) as *const Guid);
    if unique_id == Guid::ZERO {
        unique_id = Guid::from_bytes(crate::misc::new_guid());
    }
    let max_size = std::ptr::read_unaligned(parameters.add(24) as *const u64);
    let block_sz = std::ptr::read_unaligned(parameters.add(32) as *const u32);
    let sector_sz = std::ptr::read_unaligned(parameters.add(36) as *const u32);
    let eff_sector = if sector_sz == 0 { 512 } else { sector_sz };
    let eff_block = if block_sz == 0 { 2 * 1024 * 1024 } else { block_sz };

    let mut st = std::ptr::read_unaligned(storage_type);
    st.DeviceId = detect_device_id(&win_path, st.DeviceId);
    if st.VendorId == Guid::ZERO {
        st.VendorId = VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT;
    }

    let host_path =
        crate::path::to_host(&win_path).unwrap_or_else(|| PathBuf::from(&win_path));
    if host_path.exists() {
        return ERROR_FILE_EXISTS;
    }
    let Ok(mut f) = OpenOptions::new().write(true).create_new(true).open(&host_path) else {
        return ERROR_ACCESS_DENIED;
    };
    let phys_size = if st.DeviceId == VIRTUAL_STORAGE_TYPE_DEVICE_VHDX {
        let mut hdr = [0u8; 4096];
        hdr[0..8].copy_from_slice(b"vhdxfile");
        if f.write_all(&hdr).is_err() {
            return ERROR_GEN_FAILURE;
        }
        4096u64
    } else {
        let footer = build_fixed_vhd_footer(max_size, &unique_id);
        if f.write_all(&footer).is_err() {
            return ERROR_GEN_FAILURE;
        }
        512u64
    };

    let h = NEXT_VDISK_HANDLE.fetch_add(4, Ordering::Relaxed);
    vdisk_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            h,
            VirtualDiskEntry {
                storage_type: st,
                identifier: unique_id,
                virtual_size: max_size,
                physical_size: phys_size,
                block_size: eff_block,
                sector_size: eff_sector,
                provider_subtype: 2,
                attached_drive: None,
                metadata: HashMap::new(),
            },
        );
    std::ptr::write_unaligned(handle, h as HANDLE);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn AttachVirtualDisk(
    handle: HANDLE,
    _security_descriptor: *const c_void,
    _flags: u32,
    _provider_specific_flags: u32,
    _parameters: *const c_void,
    _overlapped: *mut c_void,
) -> u32 {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return ERROR_INVALID_HANDLE;
    }
    let mut tbl = vdisk_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = tbl.get_mut(&(handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    if entry.attached_drive.is_none() {
        let n = NEXT_DRIVE_INDEX.fetch_add(1, Ordering::Relaxed);
        entry.attached_drive = Some(format!("\\\\.\\PhysicalDrive{n}"));
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DetachVirtualDisk(
    handle: HANDLE,
    flags: u32,
    _specific_flags: u32,
) -> u32 {
    if flags != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return ERROR_INVALID_HANDLE;
    }
    let mut tbl = vdisk_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = tbl.get_mut(&(handle as usize)) else {
        return ERROR_INVALID_PARAMETER;
    };
    if entry.attached_drive.take().is_none() {
        return ERROR_DEV_NOT_EXIST;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetVirtualDiskPhysicalPath(
    handle: HANDLE,
    path_size_bytes: *mut u32,
    disk_path: LPWSTR,
) -> u32 {
    if path_size_bytes.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return ERROR_INVALID_HANDLE;
    }
    let drive = {
        let tbl = vdisk_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = tbl.get(&(handle as usize)) else {
            return ERROR_INVALID_HANDLE;
        };
        entry.attached_drive.clone()
    };
    let Some(drive) = drive else {
        return ERROR_DEV_NOT_EXIST;
    };
    let needed_bytes = ((drive.encode_utf16().count() + 1) * 2) as u32;
    let cap = std::ptr::read_unaligned(path_size_bytes);
    std::ptr::write_unaligned(path_size_bytes, needed_bytes);
    if disk_path.is_null() || cap < needed_bytes {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    write_wide_z(disk_path, (cap / 2) as usize, &drive);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetAllAttachedVirtualDiskPhysicalPaths(
    buf_size_bytes: *mut u32,
    buf: LPWSTR,
) -> u32 {
    if buf_size_bytes.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let drives: Vec<String> = vdisk_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter_map(|e| e.attached_drive.clone())
        .collect();

    let mut units: Vec<u16> = Vec::new();
    for d in &drives {
        units.extend(d.encode_utf16());
        units.push(0);
    }
    units.push(0);

    let needed_bytes = (units.len() * 2) as u32;
    let cap = std::ptr::read_unaligned(buf_size_bytes);
    std::ptr::write_unaligned(buf_size_bytes, needed_bytes);
    if buf.is_null() || cap < needed_bytes {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, buf as *mut u8, units.len() * 2);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetVirtualDiskInformation(
    handle: HANDLE,
    info_size: *mut u32,
    info: *mut u8,
    size_used: *mut u32,
) -> u32 {
    if info_size.is_null() || info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return ERROR_INVALID_HANDLE;
    }
    let cap = std::ptr::read_unaligned(info_size);
    if cap < 8 {
        return ERROR_INVALID_PARAMETER;
    }
    let version = std::ptr::read_unaligned(info as *const u32);
    let entry = {
        let tbl = vdisk_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = tbl.get(&(handle as usize)) else {
            return ERROR_INVALID_HANDLE;
        };
        e.clone()
    };

    match version {
        GET_VIRTUAL_DISK_INFO_SIZE => {
            let needed = 32u32;
            std::ptr::write_unaligned(info_size, needed);
            if cap < needed {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            // Version(0..4), pad(4..8), VirtualSize(8..16), PhysicalSize(16..24), BlockSize(24..28), SectorSize(28..32)
            std::ptr::write_unaligned(info.add(8) as *mut u64, entry.virtual_size);
            std::ptr::write_unaligned(info.add(16) as *mut u64, entry.physical_size);
            std::ptr::write_unaligned(info.add(24) as *mut u32, entry.block_size);
            std::ptr::write_unaligned(info.add(28) as *mut u32, entry.sector_size);
            if !size_used.is_null() {
                std::ptr::write_unaligned(size_used, needed);
            }
            ERROR_SUCCESS
        }
        GET_VIRTUAL_DISK_INFO_IDENTIFIER => {
            let needed = 24u32;
            std::ptr::write_unaligned(info_size, needed);
            if cap < needed {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            std::ptr::write_unaligned(info.add(8) as *mut Guid, entry.identifier);
            if !size_used.is_null() {
                std::ptr::write_unaligned(size_used, needed);
            }
            ERROR_SUCCESS
        }
        GET_VIRTUAL_DISK_INFO_PROVIDER_SUBTYPE => {
            let needed = 12u32;
            std::ptr::write_unaligned(info_size, needed);
            if cap < needed {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            std::ptr::write_unaligned(info.add(8) as *mut u32, entry.provider_subtype);
            if !size_used.is_null() {
                std::ptr::write_unaligned(size_used, needed);
            }
            ERROR_SUCCESS
        }
        GET_VIRTUAL_DISK_INFO_VIRTUAL_STORAGE_TYPE => {
            let needed = 28u32;
            std::ptr::write_unaligned(info_size, needed);
            if cap < needed {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            std::ptr::write_unaligned(info.add(8) as *mut VIRTUAL_STORAGE_TYPE, entry.storage_type);
            if !size_used.is_null() {
                std::ptr::write_unaligned(size_used, needed);
            }
            ERROR_SUCCESS
        }
        GET_VIRTUAL_DISK_INFO_IS_4K_ALIGNED | GET_VIRTUAL_DISK_INFO_IS_LOADED => {
            let needed = 12u32;
            std::ptr::write_unaligned(info_size, needed);
            if cap < needed {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            let val = if version == GET_VIRTUAL_DISK_INFO_IS_LOADED {
                BOOL::from(entry.attached_drive.is_some())
            } else {
                TRUE
            };
            std::ptr::write_unaligned(info.add(8) as *mut BOOL, val);
            if !size_used.is_null() {
                std::ptr::write_unaligned(size_used, needed);
            }
            ERROR_SUCCESS
        }
        GET_VIRTUAL_DISK_INFO_VHD_PHYSICAL_SECTOR_SIZE => {
            let needed = 12u32;
            std::ptr::write_unaligned(info_size, needed);
            if cap < needed {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            std::ptr::write_unaligned(info.add(8) as *mut u32, entry.sector_size);
            if !size_used.is_null() {
                std::ptr::write_unaligned(size_used, needed);
            }
            ERROR_SUCCESS
        }
        GET_VIRTUAL_DISK_INFO_SMALLEST_SAFE_VIRTUAL_SIZE => {
            let needed = 16u32;
            std::ptr::write_unaligned(info_size, needed);
            if cap < needed {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            std::ptr::write_unaligned(info.add(8) as *mut u64, entry.virtual_size);
            if !size_used.is_null() {
                std::ptr::write_unaligned(size_used, needed);
            }
            ERROR_SUCCESS
        }
        GET_VIRTUAL_DISK_INFO_FRAGMENTATION => {
            let needed = 12u32;
            std::ptr::write_unaligned(info_size, needed);
            if cap < needed {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            std::ptr::write_unaligned(info.add(8) as *mut u32, 0);
            if !size_used.is_null() {
                std::ptr::write_unaligned(size_used, needed);
            }
            ERROR_SUCCESS
        }
        _ => ERROR_NOT_SUPPORTED,
    }
}

pub unsafe extern "win64" fn GetVirtualDiskOperationProgress(
    handle: HANDLE,
    _overlapped: *mut c_void,
    progress: *mut VIRTUAL_DISK_PROGRESS,
) -> u32 {
    if progress.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return ERROR_INVALID_HANDLE;
    }
    std::ptr::write_unaligned(
        progress,
        VIRTUAL_DISK_PROGRESS {
            OperationStatus: ERROR_SUCCESS,
            CurrentValue: 100,
            CompletionValue: 100,
        },
    );
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SetVirtualDiskMetadata(
    handle: HANDLE,
    item: *const Guid,
    meta_size: u32,
    meta_buffer: *const u8,
) -> u32 {
    let Some(id) = crate::com::read_guid(item) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut tbl = vdisk_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = tbl.get_mut(&(handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    let bytes = if meta_buffer.is_null() || meta_size == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(meta_buffer, meta_size as usize).to_vec()
    };
    entry.metadata.insert(id, bytes);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetVirtualDiskMetadata(
    handle: HANDLE,
    item: *const Guid,
    meta_size: *mut u32,
    meta_buffer: *mut u8,
) -> u32 {
    let Some(id) = crate::com::read_guid(item) else {
        return ERROR_INVALID_PARAMETER;
    };
    if meta_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let tbl = vdisk_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = tbl.get(&(handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    let Some(data) = entry.metadata.get(&id) else {
        return ERROR_NOT_FOUND;
    };
    let cap = std::ptr::read_unaligned(meta_size) as usize;
    std::ptr::write_unaligned(meta_size, data.len() as u32);
    if meta_buffer.is_null() || cap < data.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), meta_buffer, data.len());
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DeleteVirtualDiskMetadata(handle: HANDLE, item: *const Guid) -> u32 {
    let Some(id) = crate::com::read_guid(item) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut tbl = vdisk_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = tbl.get_mut(&(handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    if entry.metadata.remove(&id).is_some() {
        ERROR_SUCCESS
    } else {
        ERROR_NOT_FOUND
    }
}

pub unsafe extern "win64" fn EnumerateVirtualDiskMetadata(
    handle: HANDLE,
    number_of_items: *mut u32,
    items: *mut Guid,
) -> u32 {
    if number_of_items.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let tbl = vdisk_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = tbl.get(&(handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    let keys: Vec<Guid> = entry.metadata.keys().copied().collect();
    let cap = std::ptr::read_unaligned(number_of_items) as usize;
    std::ptr::write_unaligned(number_of_items, keys.len() as u32);
    if items.is_null() || cap < keys.len() {
        return if keys.is_empty() {
            ERROR_SUCCESS
        } else {
            ERROR_MORE_DATA
        };
    }
    for (i, g) in keys.iter().enumerate() {
        std::ptr::write_unaligned(items.add(i), *g);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn AddVirtualDiskParent(_h: HANDLE, _parent: LPCWSTR) -> u32 {
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn BreakMirrorVirtualDisk(_h: HANDLE) -> u32 {
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn CompactVirtualDisk(
    _h: HANDLE,
    _flags: u32,
    _params: *const c_void,
    _ov: *mut c_void,
) -> u32 {
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn ExpandVirtualDisk(
    _h: HANDLE,
    _flags: u32,
    _params: *const c_void,
    _ov: *mut c_void,
) -> u32 {
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MergeVirtualDisk(
    _h: HANDLE,
    _flags: u32,
    _params: *const c_void,
    _ov: *mut c_void,
) -> u32 {
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MirrorVirtualDisk(
    _h: HANDLE,
    _flags: u32,
    _params: *const c_void,
    _ov: *mut c_void,
) -> u32 {
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn ResizeVirtualDisk(
    _h: HANDLE,
    _flags: u32,
    _params: *const c_void,
    _ov: *mut c_void,
) -> u32 {
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn SetVirtualDiskInformation(_h: HANDLE, _info: *const c_void) -> u32 {
    ERROR_NOT_SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{read_wide_z, to_wide_z};

    #[test]
    fn storage_dependency_and_open_validation_match_wine() {
        unsafe {
            let mut info = STORAGE_DEPENDENCY_INFO {
                Version: 1,
                NumberEntries: 99,
            };
            let mut used = 0u32;
            assert_eq!(
                GetStorageDependencyInformation(std::ptr::null_mut(), 2, 0, &mut info, &mut used),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetStorageDependencyInformation(
                    std::ptr::null_mut(),
                    2,
                    8,
                    std::ptr::null_mut(),
                    &mut used
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetStorageDependencyInformation(std::ptr::null_mut(), 2, 8, &mut info, &mut used),
                ERROR_SUCCESS
            );
            assert_eq!(info.NumberEntries, 0);

            let mut h: HANDLE = std::ptr::null_mut();
            let st = VIRTUAL_STORAGE_TYPE::default();
            let missing = to_wide_z("nonexistent_test_disk.vhd");
            let params = [1u32; 8];
            assert_eq!(
                OpenVirtualDisk(
                    &st,
                    missing.as_ptr(),
                    0x00FF_FFFF,
                    0,
                    params.as_ptr() as *const u8,
                    &mut h
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                OpenVirtualDisk(
                    &st,
                    missing.as_ptr(),
                    VIRTUAL_DISK_ACCESS_NONE,
                    OPEN_VIRTUAL_DISK_FLAG_NONE,
                    params.as_ptr() as *const u8,
                    &mut h
                ),
                ERROR_FILE_NOT_FOUND
            );
        }
    }

    #[test]
    fn create_open_attach_query_and_detach_vhd() {
        let tmp = std::env::temp_dir().join(format!("virtdisk_test_{}.vhd", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let wpath = to_wide_z(tmp.to_str().unwrap());

        unsafe {
            let st = VIRTUAL_STORAGE_TYPE {
                DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHD,
                VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
            };
            let mut cparams = [0u8; 64];
            std::ptr::write_unaligned(cparams.as_mut_ptr() as *mut u32, CREATE_VIRTUAL_DISK_VERSION_1);
            std::ptr::write_unaligned(cparams.as_mut_ptr().add(24) as *mut u64, 16 * 1024 * 1024);

            let mut h: HANDLE = INVALID_HANDLE_VALUE;
            assert_eq!(
                CreateVirtualDisk(
                    &st,
                    wpath.as_ptr(),
                    VIRTUAL_DISK_ACCESS_ALL,
                    std::ptr::null(),
                    0,
                    0,
                    cparams.as_ptr(),
                    std::ptr::null_mut(),
                    &mut h
                ),
                ERROR_SUCCESS
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);

            // Re-open the created VHD and check parsed VHD footer size.
            let mut h2: HANDLE = INVALID_HANDLE_VALUE;
            let oparams = [OPEN_VIRTUAL_DISK_VERSION_1, 1];
            assert_eq!(
                OpenVirtualDisk(
                    &st,
                    wpath.as_ptr(),
                    VIRTUAL_DISK_ACCESS_ALL,
                    OPEN_VIRTUAL_DISK_FLAG_NONE,
                    oparams.as_ptr() as *const u8,
                    &mut h2
                ),
                ERROR_SUCCESS
            );

            let mut info_buf = [0u8; 32];
            std::ptr::write_unaligned(info_buf.as_mut_ptr() as *mut u32, GET_VIRTUAL_DISK_INFO_SIZE);
            let mut sz = 32u32;
            let mut used = 0u32;
            assert_eq!(
                GetVirtualDiskInformation(h2, &mut sz, info_buf.as_mut_ptr(), &mut used),
                ERROR_SUCCESS
            );
            assert_eq!(
                std::ptr::read_unaligned(info_buf.as_ptr().add(8) as *const u64),
                16 * 1024 * 1024
            );

            // Attach & read physical path
            assert_eq!(
                AttachVirtualDisk(h2, std::ptr::null(), 0, 0, std::ptr::null(), std::ptr::null_mut()),
                ERROR_SUCCESS
            );
            let mut pbuf = [0u16; 64];
            let mut psz = (pbuf.len() * 2) as u32;
            assert_eq!(GetVirtualDiskPhysicalPath(h2, &mut psz, pbuf.as_mut_ptr()), ERROR_SUCCESS);
            assert!(read_wide_z(pbuf.as_ptr(), 64).starts_with("\\\\.\\PhysicalDrive"));

            assert_eq!(DetachVirtualDisk(h2, 0, 0), ERROR_SUCCESS);
            assert_eq!(
                GetVirtualDiskPhysicalPath(h2, &mut psz, pbuf.as_mut_ptr()),
                ERROR_DEV_NOT_EXIST
            );
        }

        let _ = std::fs::remove_file(&tmp);
    }
}
