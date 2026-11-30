// Ported from Wine 11.23 dlls/wimgapi/ (LGPL-2.1-or-later)
//! `wimgapi.dll`: Windows Imaging Format (WIM) API.
//!
//! Implements `WIMCreateFile`, `WIMCloseHandle`, `WIMGetImageCount`, `WIMGetImageInformation`,
//! `WIMLoadImage`, `WIMSetTemporaryPath`, `WIMGetAttributes`, `WIMRegisterMessageCallback`,
//! `WIMUnregisterMessageCallback`, `WIMGetMessageCallbackCount`, `WIMGetMountedImages`,
//! and full `MSWIM\0\0\0` v1 header + embedded UTF-16LE XML metadata parsing.

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::Guid;
use crate::strings::{le_u16, le_u32, le_u64, read_wide_z_opt, write_wide_z};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (wimgapi.h)
// ---------------------------------------------------------------------------

pub const WIM_CREATE_NEW: u32 = 1;
pub const WIM_CREATE_ALWAYS: u32 = 2;
pub const WIM_OPEN_EXISTING: u32 = 3;
pub const WIM_OPEN_ALWAYS: u32 = 4;

pub const WIM_CREATED_NEW: u32 = 0;
pub const WIM_OPENED_EXISTING: u32 = 1;

pub const WIM_COMPRESS_NONE: u32 = 0;
pub const WIM_COMPRESS_XPRESS: u32 = 1;
pub const WIM_COMPRESS_LZX: u32 = 2;
pub const WIM_COMPRESS_LZMS: u32 = 3;

pub const INVALID_CALLBACK_VALUE: u32 = 0xFFFF_FFFF;

const WIM_HEADER_SIZE: usize = 208;
const WIM_HEADER_VERSION: u32 = 0x0001_0D00;
const WIM_MAGIC: &[u8; 8] = b"MSWIM\0\0\0";

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WIM_INFO {
    pub WimPath: [u16; 260],
    pub Guid: Guid,
    pub ImageCount: u32,
    pub CompressionType: u32,
    pub PartNumber: u16,
    pub TotalParts: u16,
    pub BootIndex: u32,
    pub WimAttributes: u32,
    pub WimFlagsAndAttr: u32,
}
const _: () = assert!(std::mem::size_of::<WIM_INFO>() == 560);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WIM_MOUNT_LIST {
    pub WimPath: [u16; 260],
    pub MountPath: [u16; 260],
    pub ImageIndex: u32,
    pub MountedForRW: BOOL,
}
const _: () = assert!(std::mem::size_of::<WIM_MOUNT_LIST>() == 1048);

// ---------------------------------------------------------------------------
// Internal WIM & Image Handle State
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct WimFileState {
    win_path: String,
    temp_path: Option<String>,
    guid: Guid,
    image_count: u32,
    compression_type: u32,
    part_number: u16,
    total_parts: u16,
    boot_index: u32,
    attributes: u32,
    flags: u32,
    xml_utf16: Vec<u16>,
    callbacks: Vec<(usize, usize)>,
}

#[derive(Clone)]
enum WimHandleEntry {
    File(WimFileState),
    Image {
        xml_utf16: Vec<u16>,
    },
}

struct WimGlobalState {
    handles: HashMap<usize, WimHandleEntry>,
    global_callbacks: Vec<(usize, usize)>,
}

impl Default for WimGlobalState {
    fn default() -> Self {
        Self {
            handles: HashMap::new(),
            global_callbacks: Vec::new(),
        }
    }
}

fn wim_state() -> &'static Mutex<WimGlobalState> {
    static S: OnceLock<Mutex<WimGlobalState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(WimGlobalState::default()))
}

static NEXT_WIM_HANDLE: AtomicUsize = AtomicUsize::new(0x5749_4D00);

fn encode_utf16_bom(xml: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(xml.len() + 2);
    out.push(0xFEFF);
    out.extend(xml.encode_utf16());
    out.push(0);
    out
}

fn decode_utf16_bytes(bytes: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(bytes.len() / 2 + 1);
    let mut i = 0;
    while i + 1 < bytes.len() {
        out.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
        i += 2;
    }
    if out.last() != Some(&0) {
        out.push(0);
    }
    out
}

fn build_empty_wim_bytes(guid: &Guid, compression: u32, xml_utf16: &[u16]) -> Vec<u8> {
    let mut xml_bytes = Vec::with_capacity(xml_utf16.len() * 2);
    for &u in xml_utf16 {
        if u == 0 {
            break;
        }
        xml_bytes.extend_from_slice(&u.to_le_bytes());
    }
    let mut hdr = [0u8; WIM_HEADER_SIZE];
    hdr[0..8].copy_from_slice(WIM_MAGIC);
    hdr[8..12].copy_from_slice(&(WIM_HEADER_SIZE as u32).to_le_bytes());
    hdr[12..16].copy_from_slice(&WIM_HEADER_VERSION.to_le_bytes());
    let flags: u32 = match compression {
        WIM_COMPRESS_XPRESS => 0x0002_0002,
        WIM_COMPRESS_LZX => 0x0004_0002,
        WIM_COMPRESS_LZMS => 0x0008_0002,
        _ => 0,
    };
    hdr[16..20].copy_from_slice(&flags.to_le_bytes());
    hdr[20..24].copy_from_slice(&32768u32.to_le_bytes());
    hdr[24..40].copy_from_slice(&guid.to_bytes());
    hdr[40..42].copy_from_slice(&1u16.to_le_bytes());
    hdr[42..44].copy_from_slice(&1u16.to_le_bytes());
    hdr[44..48].copy_from_slice(&0u32.to_le_bytes()); // dwImageCount = 0

    // rhXmlData at offset 72..96: 7-byte size + 1-byte flags + 8-byte offset + 8-byte original size
    let xml_len = xml_bytes.len() as u64;
    let len_le = xml_len.to_le_bytes();
    hdr[72..79].copy_from_slice(&len_le[0..7]);
    hdr[79] = 0x02; // RESHDR_FLAG_METADATA
    hdr[80..88].copy_from_slice(&(WIM_HEADER_SIZE as u64).to_le_bytes());
    hdr[88..96].copy_from_slice(&xml_len.to_le_bytes());

    let mut out = Vec::with_capacity(WIM_HEADER_SIZE + xml_bytes.len());
    out.extend_from_slice(&hdr);
    out.extend_from_slice(&xml_bytes);
    out
}

fn parse_wim_file(host_path: &PathBuf, win_path: String, req_flags: u32) -> Result<WimFileState, u32> {
    let mut f = std::fs::File::open(host_path).map_err(|_| ERROR_FILE_NOT_FOUND)?;
    let mut hdr = [0u8; WIM_HEADER_SIZE];
    if f.read_exact(&mut hdr).is_err() {
        return Err(ERROR_INVALID_DATA);
    }
    if &hdr[0..8] != WIM_MAGIC {
        return Err(ERROR_INVALID_DATA);
    }
    let flags = le_u32(&hdr, 16).unwrap_or(0);
    let mut gbytes = [0u8; 16];
    gbytes.copy_from_slice(&hdr[24..40]);
    let wim_guid = Guid::from_bytes(gbytes);
    let part_number = le_u16(&hdr, 40).unwrap_or(1);
    let total_parts = le_u16(&hdr, 42).unwrap_or(1);
    let image_count = le_u32(&hdr, 44).unwrap_or(0);
    let boot_index = le_u32(&hdr, 120).unwrap_or(0);

    let compression_type = if (flags & 0x0008_0000) != 0 {
        WIM_COMPRESS_LZMS
    } else if (flags & 0x0004_0000) != 0 {
        WIM_COMPRESS_LZX
    } else if (flags & 0x0002_0000) != 0 {
        WIM_COMPRESS_XPRESS
    } else {
        WIM_COMPRESS_NONE
    };

    // Read embedded UTF-16LE XML resource from rhXmlData (offset 72..96)
    let mut sz_bytes = [0u8; 8];
    sz_bytes[0..7].copy_from_slice(&hdr[72..79]);
    let xml_sz = u64::from_le_bytes(sz_bytes) as usize;
    let xml_off = le_u64(&hdr, 80).unwrap_or(0);
    let xml_utf16 = if xml_sz > 0 && xml_sz <= 16 * 1024 * 1024 && f.seek(SeekFrom::Start(xml_off)).is_ok() {
        let mut buf = vec![0u8; xml_sz];
        if f.read_exact(&mut buf).is_ok() {
            decode_utf16_bytes(&buf)
        } else {
            encode_utf16_bom("<WIM></WIM>")
        }
    } else {
        encode_utf16_bom("<WIM></WIM>")
    };

    Ok(WimFileState {
        win_path,
        temp_path: None,
        guid: wim_guid,
        image_count,
        compression_type,
        part_number,
        total_parts,
        boot_index,
        attributes: flags,
        flags: req_flags,
        xml_utf16,
        callbacks: Vec::new(),
    })
}

fn extract_image_xml(full_xml_utf16: &[u16], index: u32) -> Vec<u16> {
    let trimmed = full_xml_utf16
        .strip_prefix(&[0xFEFF])
        .unwrap_or(full_xml_utf16);
    let end = trimmed.iter().position(|&u| u == 0).unwrap_or(trimmed.len());
    let text = String::from_utf16_lossy(&trimmed[..end]);
    let marker = format!("INDEX=\"{index}\"");
    if let Some(mpos) = text.find(&marker) {
        if let Some(start) = text[..mpos].rfind("<IMAGE") {
            if let Some(close_rel) = text[start..].find("</IMAGE>") {
                let slice = &text[start..start + close_rel + "</IMAGE>".len()];
                return encode_utf16_bom(slice);
            }
        }
    }
    encode_utf16_bom(&format!("<IMAGE INDEX=\"{index}\"></IMAGE>"))
}

// ---------------------------------------------------------------------------
// Exported WIM APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WIMCreateFile(
    wim_path: LPCWSTR,
    _desired_access: u32,
    creation_disposition: u32,
    flags_and_attributes: u32,
    compression_type: u32,
    creation_result: *mut u32,
) -> HANDLE {
    let Some(win_path) = read_wide_z_opt(wim_path, 4096) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    if win_path.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let host_path =
        crate::path::to_host(&win_path).unwrap_or_else(|| PathBuf::from(&win_path));
    let exists = host_path.is_file();

    let (state, result_code) = match creation_disposition {
        WIM_OPEN_EXISTING => {
            if !exists {
                set_last_error(ERROR_FILE_NOT_FOUND);
                return std::ptr::null_mut();
            }
            match parse_wim_file(&host_path, win_path, flags_and_attributes) {
                Ok(st) => (st, WIM_OPENED_EXISTING),
                Err(e) => {
                    set_last_error(e);
                    return std::ptr::null_mut();
                }
            }
        }
        WIM_CREATE_NEW => {
            if exists {
                set_last_error(ERROR_FILE_EXISTS);
                return std::ptr::null_mut();
            }
            let g = Guid::from_bytes(crate::misc::new_guid());
            let xml = encode_utf16_bom("<WIM></WIM>");
            let bytes = build_empty_wim_bytes(&g, compression_type, &xml);
            let Ok(mut f) = OpenOptions::new().write(true).create_new(true).open(&host_path) else {
                set_last_error(ERROR_ACCESS_DENIED);
                return std::ptr::null_mut();
            };
            if f.write_all(&bytes).is_err() {
                set_last_error(ERROR_GEN_FAILURE);
                return std::ptr::null_mut();
            }
            (
                WimFileState {
                    win_path,
                    temp_path: None,
                    guid: g,
                    image_count: 0,
                    compression_type,
                    part_number: 1,
                    total_parts: 1,
                    boot_index: 0,
                    attributes: 0,
                    flags: flags_and_attributes,
                    xml_utf16: xml,
                    callbacks: Vec::new(),
                },
                WIM_CREATED_NEW,
            )
        }
        WIM_CREATE_ALWAYS => {
            let g = Guid::from_bytes(crate::misc::new_guid());
            let xml = encode_utf16_bom("<WIM></WIM>");
            let bytes = build_empty_wim_bytes(&g, compression_type, &xml);
            let Ok(mut f) = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&host_path)
            else {
                set_last_error(ERROR_ACCESS_DENIED);
                return std::ptr::null_mut();
            };
            if f.write_all(&bytes).is_err() {
                set_last_error(ERROR_GEN_FAILURE);
                return std::ptr::null_mut();
            }
            (
                WimFileState {
                    win_path,
                    temp_path: None,
                    guid: g,
                    image_count: 0,
                    compression_type,
                    part_number: 1,
                    total_parts: 1,
                    boot_index: 0,
                    attributes: 0,
                    flags: flags_and_attributes,
                    xml_utf16: xml,
                    callbacks: Vec::new(),
                },
                if exists {
                    WIM_OPENED_EXISTING
                } else {
                    WIM_CREATED_NEW
                },
            )
        }
        WIM_OPEN_ALWAYS => {
            if exists {
                match parse_wim_file(&host_path, win_path, flags_and_attributes) {
                    Ok(st) => (st, WIM_OPENED_EXISTING),
                    Err(e) => {
                        set_last_error(e);
                        return std::ptr::null_mut();
                    }
                }
            } else {
                let g = Guid::from_bytes(crate::misc::new_guid());
                let xml = encode_utf16_bom("<WIM></WIM>");
                let bytes = build_empty_wim_bytes(&g, compression_type, &xml);
                let Ok(mut f) = OpenOptions::new().write(true).create(true).open(&host_path) else {
                    set_last_error(ERROR_ACCESS_DENIED);
                    return std::ptr::null_mut();
                };
                if f.write_all(&bytes).is_err() {
                    set_last_error(ERROR_GEN_FAILURE);
                    return std::ptr::null_mut();
                }
                (
                    WimFileState {
                        win_path,
                        temp_path: None,
                        guid: g,
                        image_count: 0,
                        compression_type,
                        part_number: 1,
                        total_parts: 1,
                        boot_index: 0,
                        attributes: 0,
                        flags: flags_and_attributes,
                        xml_utf16: xml,
                        callbacks: Vec::new(),
                    },
                    WIM_CREATED_NEW,
                )
            }
        }
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return std::ptr::null_mut();
        }
    };

    if !creation_result.is_null() {
        std::ptr::write_unaligned(creation_result, result_code);
    }
    let h = NEXT_WIM_HANDLE.fetch_add(4, Ordering::Relaxed);
    wim_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handles
        .insert(h, WimHandleEntry::File(state));
    set_last_error(ERROR_SUCCESS);
    h as HANDLE
}

pub unsafe extern "win64" fn WIMCloseHandle(h_object: HANDLE) -> BOOL {
    if h_object.is_null() || h_object == INVALID_HANDLE_VALUE {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let removed = wim_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handles
        .remove(&(h_object as usize))
        .is_some();
    if removed {
        set_last_error(ERROR_SUCCESS);
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn WIMGetImageCount(h_wim: HANDLE) -> u32 {
    if h_wim.is_null() || h_wim == INVALID_HANDLE_VALUE {
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    let st = wim_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&(h_wim as usize)) {
        Some(WimHandleEntry::File(f)) => {
            set_last_error(ERROR_SUCCESS);
            f.image_count
        }
        _ => {
            set_last_error(ERROR_INVALID_HANDLE);
            0
        }
    }
}

pub unsafe extern "win64" fn WIMGetImageInformation(
    h_image: HANDLE,
    ppv_image_info: *mut *mut c_void,
    pcb_image_info: *mut u32,
) -> BOOL {
    if ppv_image_info.is_null() || pcb_image_info.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(ppv_image_info, std::ptr::null_mut());
    std::ptr::write_unaligned(pcb_image_info, 0);
    if h_image.is_null() || h_image == INVALID_HANDLE_VALUE {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let xml = {
        let st = wim_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&(h_image as usize)) {
            Some(WimHandleEntry::File(f)) => f.xml_utf16.clone(),
            Some(WimHandleEntry::Image { xml_utf16, .. }) => xml_utf16.clone(),
            None => {
                set_last_error(ERROR_INVALID_HANDLE);
                return FALSE;
            }
        }
    };
    let byte_len = xml.len() * 2;
    let mem = crate::heap::alloc(byte_len, false) as *mut u8;
    if mem.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(xml.as_ptr() as *const u8, mem, byte_len);
    std::ptr::write_unaligned(ppv_image_info, mem as *mut c_void);
    std::ptr::write_unaligned(pcb_image_info, byte_len as u32);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WIMSetImageInformation(
    h_image: HANDLE,
    pv_image_info: *const c_void,
    cb_image_info: u32,
) -> BOOL {
    if h_image.is_null() || pv_image_info.is_null() || cb_image_info < 2 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let bytes = std::slice::from_raw_parts(pv_image_info as *const u8, cb_image_info as usize);
    let units = decode_utf16_bytes(bytes);
    let mut st = wim_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&(h_image as usize)) {
        Some(WimHandleEntry::File(f)) => {
            f.xml_utf16 = units;
            TRUE
        }
        Some(WimHandleEntry::Image { xml_utf16, .. }) => {
            *xml_utf16 = units;
            TRUE
        }
        None => {
            set_last_error(ERROR_INVALID_HANDLE);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn WIMLoadImage(h_wim: HANDLE, dw_image_index: u32) -> HANDLE {
    if h_wim.is_null() || h_wim == INVALID_HANDLE_VALUE || dw_image_index == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut st = wim_state().lock().unwrap_or_else(|e| e.into_inner());
    let img_xml = match st.handles.get(&(h_wim as usize)) {
        Some(WimHandleEntry::File(f)) => {
            if dw_image_index > f.image_count {
                set_last_error(ERROR_INVALID_PARAMETER);
                return std::ptr::null_mut();
            }
            extract_image_xml(&f.xml_utf16, dw_image_index)
        }
        _ => {
            set_last_error(ERROR_INVALID_HANDLE);
            return std::ptr::null_mut();
        }
    };
    let h = NEXT_WIM_HANDLE.fetch_add(4, Ordering::Relaxed);
    st.handles.insert(
        h,
        WimHandleEntry::Image {
            xml_utf16: img_xml,
        },
    );
    set_last_error(ERROR_SUCCESS);
    h as HANDLE
}

pub unsafe extern "win64" fn WIMSetTemporaryPath(h_wim: HANDLE, psz_path: LPCWSTR) -> BOOL {
    if h_wim.is_null() || h_wim == INVALID_HANDLE_VALUE {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(path) = read_wide_z_opt(psz_path, 4096) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut st = wim_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&(h_wim as usize)) {
        Some(WimHandleEntry::File(f)) => {
            f.temp_path = Some(path);
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        _ => {
            set_last_error(ERROR_INVALID_HANDLE);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn WIMSetTemporaryFile(h_wim: HANDLE, psz_path: LPCWSTR) -> BOOL {
    WIMSetTemporaryPath(h_wim, psz_path)
}

pub unsafe extern "win64" fn WIMSetFileIOCallbackTemporaryPath(psz_path: LPCWSTR) -> BOOL {
    if psz_path.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn WIMGetAttributes(
    h_wim: HANDLE,
    wim_info: *mut WIM_INFO,
    cb_wim_info: u32,
) -> BOOL {
    if h_wim.is_null() || wim_info.is_null() || (cb_wim_info as usize) < std::mem::size_of::<WIM_INFO>() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = wim_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(WimHandleEntry::File(f)) = st.handles.get(&(h_wim as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let mut out = WIM_INFO {
        WimPath: [0u16; 260],
        Guid: f.guid,
        ImageCount: f.image_count,
        CompressionType: f.compression_type,
        PartNumber: f.part_number,
        TotalParts: f.total_parts,
        BootIndex: f.boot_index,
        WimAttributes: f.attributes,
        WimFlagsAndAttr: f.flags,
    };
    write_wide_z(out.WimPath.as_mut_ptr(), 260, &f.win_path);
    std::ptr::write_unaligned(wim_info, out);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WIMRegisterMessageCallback(
    h_wim: HANDLE,
    callback: *const c_void,
    user_data: *mut c_void,
) -> u32 {
    if callback.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_CALLBACK_VALUE;
    }
    let pair = (callback as usize, user_data as usize);
    let mut st = wim_state().lock().unwrap_or_else(|e| e.into_inner());
    if h_wim.is_null() {
        st.global_callbacks.push(pair);
        (st.global_callbacks.len() - 1) as u32
    } else if let Some(WimHandleEntry::File(f)) = st.handles.get_mut(&(h_wim as usize)) {
        f.callbacks.push(pair);
        (f.callbacks.len() - 1) as u32
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        INVALID_CALLBACK_VALUE
    }
}

pub unsafe extern "win64" fn WIMUnregisterMessageCallback(
    h_wim: HANDLE,
    callback: *const c_void,
) -> BOOL {
    let mut st = wim_state().lock().unwrap_or_else(|e| e.into_inner());
    let list = if h_wim.is_null() {
        &mut st.global_callbacks
    } else if let Some(WimHandleEntry::File(f)) = st.handles.get_mut(&(h_wim as usize)) {
        &mut f.callbacks
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if callback.is_null() {
        list.clear();
        return TRUE;
    }
    let before = list.len();
    list.retain(|&(cb, _)| cb != callback as usize);
    if list.len() < before {
        TRUE
    } else {
        set_last_error(ERROR_NOT_FOUND);
        FALSE
    }
}

pub unsafe extern "win64" fn WIMGetMessageCallbackCount(h_wim: HANDLE) -> u32 {
    let st = wim_state().lock().unwrap_or_else(|e| e.into_inner());
    if h_wim.is_null() {
        st.global_callbacks.len() as u32
    } else if let Some(WimHandleEntry::File(f)) = st.handles.get(&(h_wim as usize)) {
        f.callbacks.len() as u32
    } else {
        0
    }
}

pub unsafe extern "win64" fn WIMGetMountedImages(
    _list: *mut WIM_MOUNT_LIST,
    length: *mut u32,
) -> BOOL {
    if length.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(length, 0);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WIMGetMountedImageInfo(
    _info_level: u32,
    image_count: *mut u32,
    _info_buf: *mut c_void,
    _buf_len: u32,
    return_len: *mut u32,
) -> BOOL {
    if !image_count.is_null() {
        std::ptr::write_unaligned(image_count, 0);
    }
    if !return_len.is_null() {
        std::ptr::write_unaligned(return_len, 0);
    }
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WIMGetMountedImageInfoFromFile(
    _path: LPCWSTR,
    _info_level: u32,
    _info_buf: *mut c_void,
    _buf_len: u32,
    return_len: *mut u32,
) -> BOOL {
    if !return_len.is_null() {
        std::ptr::write_unaligned(return_len, 0);
    }
    set_last_error(ERROR_NOT_FOUND);
    FALSE
}

pub unsafe extern "win64" fn WIMGetMountedImageHandle(
    _mount_path: LPCWSTR,
    _flags: u32,
    ph_wim: *mut HANDLE,
    ph_image: *mut HANDLE,
) -> BOOL {
    if !ph_wim.is_null() {
        std::ptr::write_unaligned(ph_wim, std::ptr::null_mut());
    }
    if !ph_image.is_null() {
        std::ptr::write_unaligned(ph_image, std::ptr::null_mut());
    }
    set_last_error(ERROR_NOT_FOUND);
    FALSE
}

pub unsafe extern "win64" fn WIMSetBootImage(h_wim: HANDLE, dw_image_index: u32) -> BOOL {
    let mut st = wim_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(WimHandleEntry::File(f)) = st.handles.get_mut(&(h_wim as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if dw_image_index > f.image_count {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    f.boot_index = dw_image_index;
    TRUE
}

pub unsafe extern "win64" fn WIMRegisterLogFile(_log_file: LPCWSTR, _flags: u32) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WIMUnregisterLogFile(_log_file: LPCWSTR) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WIMApplyImage(_h_img: HANDLE, _path: LPCWSTR, _flags: u32) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMCaptureImage(
    _h_wim: HANDLE,
    _path: LPCWSTR,
    _flags: u32,
) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}
pub unsafe extern "win64" fn WIMCommitImageHandle(
    _h_img: HANDLE,
    _flags: u32,
    _ph_new: *mut HANDLE,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMCopyFile(
    _existing: LPCWSTR,
    _new: LPCWSTR,
    _progress: *const c_void,
    _data: *mut c_void,
    _cancel: *mut BOOL,
    _flags: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMCreateImageFile(
    _h_wim: HANDLE,
    _file: LPCWSTR,
    _access: u32,
    _disp: u32,
    _flags: u32,
) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}
pub unsafe extern "win64" fn WIMDeleteImage(_h_wim: HANDLE, _idx: u32) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMDeleteImageMounts(_flags: u32) -> BOOL {
    TRUE
}
pub unsafe extern "win64" fn WIMEnumImageFiles(
    _h_img: HANDLE,
    _h_enum: HANDLE,
    _path: LPCWSTR,
    _cb: *const c_void,
    _data: *mut c_void,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMExportImage(
    _h_img: HANDLE,
    _h_wim: HANDLE,
    _flags: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMExtractImagePath(
    _h_img: HANDLE,
    _img_path: LPCWSTR,
    _dest: LPCWSTR,
    _flags: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMFindFirstImageFile(
    _h_img: HANDLE,
    _file: LPCWSTR,
    _find_data: *mut c_void,
) -> HANDLE {
    set_last_error(ERROR_FILE_NOT_FOUND);
    std::ptr::null_mut()
}
pub unsafe extern "win64" fn WIMFindNextImageFile(
    _h_find: HANDLE,
    _find_data: *mut c_void,
) -> BOOL {
    set_last_error(ERROR_NO_MORE_FILES);
    FALSE
}
pub unsafe extern "win64" fn WIMInitFileIOCallbacks(_callbacks: *const c_void) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMMountImage(
    _mount_path: LPCWSTR,
    _wim_file: LPCWSTR,
    _idx: u32,
    _temp_path: LPCWSTR,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMMountImageHandle(
    _h_img: HANDLE,
    _mount_path: LPCWSTR,
    _flags: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMReadImageFile(
    _h_file: HANDLE,
    _buf: *mut u8,
    _to_read: u32,
    _read: *mut u32,
    _ov: *mut c_void,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMRemountImage(_mount_path: LPCWSTR, _flags: u32) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMSetReferenceFile(
    _h_wim: HANDLE,
    _path: LPCWSTR,
    _flags: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMSplitFile(
    _h_wim: HANDLE,
    _part_path: LPCWSTR,
    _part_size: *mut i64,
    _flags: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMUmountImage(
    _mount_path: LPCWSTR,
    _wim_file: LPCWSTR,
    _idx: u32,
    _temp_path: LPCWSTR,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}
pub unsafe extern "win64" fn WIMUmountImageHandle(
    _h_img: HANDLE,
    _flags: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;
    use crate::strings::{read_wide_z, to_wide_z};

    #[test]
    fn create_open_inspect_and_load_wim_image() {
        let tmp = std::env::temp_dir().join(format!("wimgapi_test_{}.wim", std::process::id()));
        let g = guid("abcdef01-2345-6789-abcd-ef0123456789");
        let xml = encode_utf16_bom(
            "<WIM><IMAGE INDEX=\"1\"><NAME>WinTest</NAME></IMAGE><IMAGE INDEX=\"2\"><NAME>Second</NAME></IMAGE></WIM>",
        );
        let mut raw = build_empty_wim_bytes(&g, WIM_COMPRESS_LZX, &xml);
        // Set dwImageCount = 2 in header offset 44..48
        raw[44..48].copy_from_slice(&2u32.to_le_bytes());
        std::fs::write(&tmp, &raw).unwrap();

        let wpath = to_wide_z(tmp.to_str().unwrap());
        unsafe {
            let mut res = 99u32;
            let hwim = WIMCreateFile(wpath.as_ptr(), 0, WIM_OPEN_EXISTING, 0, 0, &mut res);
            assert!(!hwim.is_null());
            assert_eq!(res, WIM_OPENED_EXISTING);
            assert_eq!(WIMGetImageCount(hwim), 2);

            let tmpdir = to_wide_z("C:\\Windows\\Temp");
            assert_eq!(WIMSetTemporaryPath(hwim, tmpdir.as_ptr()), TRUE);

            let mut info = std::mem::zeroed::<WIM_INFO>();
            assert_eq!(
                WIMGetAttributes(hwim, &mut info, std::mem::size_of::<WIM_INFO>() as u32),
                TRUE
            );
            assert_eq!(info.Guid, g);
            assert_eq!(info.ImageCount, 2);
            assert_eq!(info.CompressionType, WIM_COMPRESS_LZX);

            // Load image 1 and verify XML slice
            let himg = WIMLoadImage(hwim, 1);
            assert!(!himg.is_null());
            let mut xml_ptr: *mut c_void = std::ptr::null_mut();
            let mut xml_sz = 0u32;
            assert_eq!(WIMGetImageInformation(himg, &mut xml_ptr, &mut xml_sz), TRUE);
            assert!(!xml_ptr.is_null());
            let xml_str = read_wide_z(xml_ptr as *const u16, (xml_sz / 2) as usize);
            assert!(xml_str.contains("WinTest"));
            crate::heap::free(xml_ptr);

            // Out-of-range image index fails cleanly
            assert!(WIMLoadImage(hwim, 3).is_null());

            // Callback registration
            let dummy_cb = 0x1000usize as *const c_void;
            assert_eq!(WIMRegisterMessageCallback(hwim, dummy_cb, std::ptr::null_mut()), 0);
            assert_eq!(WIMGetMessageCallbackCount(hwim), 1);
            assert_eq!(WIMUnregisterMessageCallback(hwim, dummy_cb), TRUE);
            assert_eq!(WIMGetMessageCallbackCount(hwim), 0);

            assert_eq!(WIMCloseHandle(himg), TRUE);
            assert_eq!(WIMCloseHandle(hwim), TRUE);
            assert_eq!(WIMCloseHandle(hwim), FALSE);
        }

        let _ = std::fs::remove_file(&tmp);
    }
}
