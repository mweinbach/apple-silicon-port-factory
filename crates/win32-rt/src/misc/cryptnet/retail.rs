//! Verified guest-local retail exports for `cryptnet.dll`.
//!
//! Static ABI evidence: SHA256-verified Microsoft `cryptnet.dll` 10.0.26100.712 x64
//! (`5e3efe877b903f3a1b39926d455bdd55f12119de5c03b026ecdfa73ac8f969e2`):
//! - `I_CryptNetGetHostNameFromUrl` (RVA `0x1e9f0..0x1ea74`, 132 B):
//!   `BOOL WINAPI(LPCWSTR pwszUrl, DWORD cchHostName, LPWSTR pwszHostName)`.
//!   Rejects `cchHostName < 1` with `ERROR_INVALID_PARAMETER` (`0x57`), initializes
//!   `pwszHostName[0] = 0`, skips leading ASCII spaces (`0x0020`), and calls
//!   `UrlGetPartW(trimmed, pwszHostName, &(cchHostName - 1), URL_PART_HOSTNAME /* 2 */, 0)`.
//!   On non-zero `HRESULT`, sets `SetLastError(hr)` and returns `FALSE`; on `S_OK`,
//!   preserves `LastError` and returns `TRUE`.
//! - `I_CryptNetEnumUrlCacheEntry` (RVA `0x9aa0..0x9b45`, 165 B; helper `0xab70..0xb24c`,
//!   metadata parser `0x97e0..0x9a8f`):
//!   `BOOL WINAPI(DWORD dwFlags, PCRYPTNET_URL_CACHE_ENUM_PARA pEnumPara, LPVOID pvArg,
//!   PFN_CRYPTNET_ENUM_URL_CACHE_ENTRY_CALLBACK pfnEnum)`.
//!   Reads optional `pEnumPara` (`+0x00 cbSize`, `+0x08 pwszCacheDir` when `cbSize > 8`,
//!   `+0x10 pwszHashPrefix` when `cbSize > 16`, prefix capped at `0x21` UTF-16 code units).
//!   Enumerates `<cacheDir>\MetaData\<prefix>*` on-disk cache entries (headers `0x70`,
//!   `0x48`, `0x18`) or the process-local in-memory URL cache when no directory is supplied.
//!   Supports `dwFlags` bits `0x1` (count-only `pfnEnum(NULL, 0, NULL, pvArg)`), `0x2`
//!   (`WIN32_FIND_DATAW` pre-filter + pass-through), and `0x4` (system cache dir selector).
//!   Invokes `pfnEnum(pEntry, 0, pFindData, pvArg)` with `pvArg` in `r9` without holding
//!   internal locks so callbacks are reentrant.
//!
//! Withheld Wine 12 exceptions (remain stubs — no host network, identity, or policy access):
//! - `I_CryptNetGetUserDsStoreUrl` (RVA `0x1f450..0x1f679`, 553 B): dynamically loads
//!   `sspicli.dll!GetUserNameExW(NameFullyQualifiedDN /* 1 */, ...)` to construct an Active
//!   Directory `ldap:///<userDN>?<attr>` URL; no AD/domain user identity exists here.
//! - `I_CryptNetIsConnected`: absent from `cryptnet.dll` 10.0.26100.712 x64 (superseded by
//!   `I_CryptNetGetConnectivity`) and probes host network connectivity.

use crate::kernel32::file;
use crate::misc::wintrust::guest::Guest;
use crate::teb::{last_error, set_last_error};
use crate::types::INVALID_HANDLE_VALUE;
use crate::types::{err, BOOL, E_INVALIDARG, FALSE, LPCWSTR, LPWSTR, S_OK, TRUE};
use std::ffi::c_void;

const URL_PART_HOSTNAME: u32 = 2;
const MAX_GUEST_WIDE_CHARS: usize = 65_536;

const CRYPTNET_URL_CACHE_ENUM_COUNT_ONLY_FLAG: u32 = 0x0000_0001;
const CRYPTNET_URL_CACHE_ENUM_FIND_DATA_FLAG: u32 = 0x0000_0002;
const CRYPTNET_URL_CACHE_ENUM_SYSTEM_DIR_FLAG: u32 = 0x0000_0004;

const MAX_HASH_PREFIX_CHARS: usize = 0x21;
const MAX_CACHE_FILENAME_CHARS: usize = 0x42;
const HASH_BASE_CHARS: usize = 0x20;
const MAX_META_FILE_BYTES: usize = 0x00ff_ffff;
const MAX_ENTRIES: usize = 4096;

#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy)]
struct CryptnetUrlCachePreFetchInfo {
    cb_size: u32,
    dw_object_type: u32,
    dw_error: u32,
    dw_reserved: u32,
    this_update_time: u64,
    next_update_time: u64,
    publish_time: u64,
}
const _: () = assert!(std::mem::size_of::<CryptnetUrlCachePreFetchInfo>() == 0x28);

#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy)]
struct CryptnetUrlCacheFlushInfo {
    cb_size: u32,
    dw_exempt_seconds: u32,
    expire_time: u64,
}
const _: () = assert!(std::mem::size_of::<CryptnetUrlCacheFlushInfo>() == 0x10);

#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy)]
struct CryptnetUrlCacheResponseInfo {
    cb_size: u32,
    w_response_type: u16,
    w_response_flags: u16,
    last_modified_time: u64,
    dw_max_age: u32,
    _pad0: u32,
    pwsz_etag: LPCWSTR,
    dw_proxy_id: u32,
    _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<CryptnetUrlCacheResponseInfo>() == 0x28);

#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy)]
struct CryptnetUrlCacheEntry {
    cb_size: u32,
    dw_magic: u32,
    last_sync_time: u64,
    c_blob: u32,
    _pad0: u32,
    pcb_blob: *const u32,
    pwsz_url: LPCWSTR,
    pwsz_meta_data_file_name: LPCWSTR,
    pwsz_content_file_name: LPCWSTR,
    p_pre_fetch_info: *const CryptnetUrlCachePreFetchInfo,
    p_flush_info: *const CryptnetUrlCacheFlushInfo,
    p_response_info: *const CryptnetUrlCacheResponseInfo,
    pwsz_url_hash: LPCWSTR,
}
const _: () = assert!(std::mem::size_of::<CryptnetUrlCacheEntry>() == 0x58);

#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy)]
struct Win32FindDataW {
    dw_file_attributes: u32,
    ft_creation_time: [u32; 2],
    ft_last_access_time: [u32; 2],
    ft_last_write_time: [u32; 2],
    n_file_size_high: u32,
    n_file_size_low: u32,
    dw_reserved0: u32,
    dw_reserved1: u32,
    c_file_name: [u16; 260],
    c_alternate_file_name: [u16; 14],
}
const _: () = assert!(std::mem::size_of::<Win32FindDataW>() == 0x250);

struct EnumPara {
    cache_dir: Option<String>,
    hash_prefix: Option<String>,
}

struct ResponseFields {
    w_response_type: u16,
    w_response_flags: u16,
    last_modified_time: u64,
    dw_max_age: u32,
    dw_proxy_id: u32,
    etag_w: Option<Vec<u16>>,
}

struct ParsedMetaData {
    dw_magic: u32,
    last_sync_time: u64,
    blob_sizes: Vec<u32>,
    url_w: Vec<u16>,
    pre_fetch: Option<CryptnetUrlCachePreFetchInfo>,
    flush: Option<CryptnetUrlCacheFlushInfo>,
    response: Option<ResponseFields>,
}

struct EnumItem {
    find_data: Win32FindDataW,
    meta_path_w: Vec<u16>,
    content_path_w: Vec<u16>,
    suffix_w: Option<Vec<u16>>,
    source: EnumItemSource,
}

enum EnumItemSource {
    Disk,
    Memory(ParsedMetaData),
}

unsafe fn read_guest_wide_units(ptr: LPCWSTR) -> Result<Vec<u16>, u32> {
    if ptr.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let guest = Guest::new(ptr);
    let heap_limit = crate::heap::size(guest.ptr());
    let mut units = Vec::new();
    for i in 0..MAX_GUEST_WIDE_CHARS {
        let offset = i.checked_mul(2).ok_or(err::ERROR_INVALID_PARAMETER)?;
        let end = offset.checked_add(2).ok_or(err::ERROR_INVALID_PARAMETER)?;
        if heap_limit.is_some_and(|limit| end > limit) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let pair = guest.add(offset)?.read::<2>(0)?;
        let ch = u16::from_le_bytes(pair);
        if ch == 0 {
            return Ok(units);
        }
        units.push(ch);
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

unsafe fn write_guest_wide_units(dst: LPWSTR, units_z: &[u16]) -> Result<(), u32> {
    let mut bytes = Vec::with_capacity(units_z.len().saturating_mul(2));
    for &u in units_z {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    Guest::new(dst).write(0, &bytes)
}

fn rd_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn rd_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    let hb = haystack.as_bytes();
    let pb = prefix.as_bytes();
    hb.len() >= pb.len() && hb[..pb.len()].eq_ignore_ascii_case(pb)
}

fn parse_metadata_file(bytes: &[u8]) -> Option<ParsedMetaData> {
    if bytes.len() < 4 || bytes.len() > MAX_META_FILE_BYTES {
        return None;
    }
    let raw_hdr_sz = rd_u32(bytes, 0) as usize;
    if !matches!(raw_hdr_sz, 0x70 | 0x48 | 0x18) || raw_hdr_sz > bytes.len() {
        return None;
    }

    let mut hdr = [0u8; 0x70];
    hdr[..raw_hdr_sz].copy_from_slice(&bytes[..raw_hdr_sz]);
    hdr[0..4].copy_from_slice(&0x70u32.to_le_bytes());

    if raw_hdr_sz <= 0x50 {
        hdr[0x18..0x1c].copy_from_slice(&0x28u32.to_le_bytes());
        hdr[0x40..0x44].copy_from_slice(&0x10u32.to_le_bytes());
        hdr[0x50..0x54].copy_from_slice(&0x20u32.to_le_bytes());
    } else if rd_u32(&hdr, 0x18) != 0x28 || rd_u32(&hdr, 0x40) != 0x10 || rd_u32(&hdr, 0x50) != 0x20
    {
        return None;
    }

    let tail = &bytes[raw_hdr_sz..];
    let dw_magic = rd_u32(&hdr, 0x04);
    let c_blob = rd_u32(&hdr, 0x08) as usize;
    let cb_url = rd_u32(&hdr, 0x0c) as usize;
    let last_sync_time = rd_u64(&hdr, 0x10);

    if c_blob > tail.len() / 4 {
        return None;
    }
    let blobs_bytes = c_blob * 4;
    let mut blob_sizes = Vec::with_capacity(c_blob);
    for i in 0..c_blob {
        blob_sizes.push(rd_u32(tail, i * 4));
    }

    let rem_after_blobs = tail.len() - blobs_bytes;
    if (cb_url & 1) != 0 || cb_url == 0 || cb_url > rem_after_blobs {
        return None;
    }
    let url_slice = &tail[blobs_bytes..blobs_bytes + cb_url];
    let mut url_w: Vec<u16> = url_slice
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if let Some(last) = url_w.last_mut() {
        *last = 0;
    }

    let cb_etag = rd_u32(&hdr, 0x64) as usize;
    let rem_after_url = rem_after_blobs - cb_url;
    if (cb_etag & 1) != 0 || cb_etag > rem_after_url {
        return None;
    }
    let etag_w = if cb_etag > 0 {
        let etag_slice = &tail[blobs_bytes + cb_url..blobs_bytes + cb_url + cb_etag];
        let mut units: Vec<u16> = etag_slice
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        if let Some(last) = units.last_mut() {
            *last = 0;
        }
        Some(units)
    } else {
        None
    };

    let dw_object_type = rd_u32(&hdr, 0x1c);
    let pre_fetch = (dw_object_type != 0).then(|| CryptnetUrlCachePreFetchInfo {
        cb_size: 0x28,
        dw_object_type,
        dw_error: rd_u32(&hdr, 0x20),
        dw_reserved: rd_u32(&hdr, 0x24),
        this_update_time: rd_u64(&hdr, 0x28),
        next_update_time: rd_u64(&hdr, 0x30),
        publish_time: rd_u64(&hdr, 0x38),
    });

    let dw_exempt_seconds = rd_u32(&hdr, 0x44);
    let expire_time = rd_u64(&hdr, 0x48);
    let flush = (dw_exempt_seconds != 0 || expire_time != 0).then(|| CryptnetUrlCacheFlushInfo {
        cb_size: 0x10,
        dw_exempt_seconds,
        expire_time,
    });

    let w_response_type = rd_u16(&hdr, 0x54);
    let response = (w_response_type != 0).then(|| ResponseFields {
        w_response_type,
        w_response_flags: rd_u16(&hdr, 0x56),
        last_modified_time: rd_u64(&hdr, 0x58),
        dw_max_age: rd_u32(&hdr, 0x60),
        dw_proxy_id: rd_u32(&hdr, 0x68),
        etag_w,
    });

    Some(ParsedMetaData {
        dw_magic,
        last_sync_time,
        blob_sizes,
        url_w,
        pre_fetch,
        flush,
        response,
    })
}

unsafe fn parse_enum_para(p_enum_para: *const c_void) -> Result<EnumPara, u32> {
    if p_enum_para.is_null() {
        return Ok(EnumPara {
            cache_dir: None,
            hash_prefix: None,
        });
    }
    let guest = Guest::new(p_enum_para);
    let cb_size = guest.u32(0)?;
    let mut cache_dir = None;
    let mut hash_prefix = None;

    if cb_size > 8 {
        if cb_size < 16 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let dir_ptr = guest.pointer(8)?;
        if dir_ptr.0 != 0 {
            let units = read_guest_wide_units(dir_ptr.0 as LPCWSTR)?;
            if !units.is_empty() {
                cache_dir = Some(String::from_utf16_lossy(&units));
            }
        }
    }

    if cb_size > 16 {
        if cb_size < 24 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let prefix_ptr = guest.pointer(16)?;
        if prefix_ptr.0 != 0 {
            let units = read_guest_wide_units(prefix_ptr.0 as LPCWSTR)?;
            if !units.is_empty() {
                let capped = &units[..units.len().min(MAX_HASH_PREFIX_CHARS)];
                hash_prefix = Some(String::from_utf16_lossy(capped));
            }
        }
    }

    Ok(EnumPara {
        cache_dir,
        hash_prefix,
    })
}

unsafe fn read_metadata(name: &[u16]) -> Option<ParsedMetaData> {
    let h = file::CreateFileW(
        name.as_ptr(),
        0x80000000,
        1,
        std::ptr::null_mut(),
        3,
        0x80,
        std::ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut size = 0;
    let data = if file::GetFileSizeEx(h, &mut size) != FALSE
        && (4..=MAX_META_FILE_BYTES as i64).contains(&size)
    {
        let mut bytes = vec![0u8; size as usize];
        let mut read = 0;
        let ok = file::ReadFile(
            h,
            bytes.as_mut_ptr().cast(),
            size as u32,
            &mut read,
            std::ptr::null_mut(),
        );
        (ok != FALSE && read == size as u32).then_some(bytes)
    } else {
        None
    };
    crate::kernel32::threads::CloseHandle(h);
    parse_metadata_file(&data?)
}

unsafe fn collect_disk_items(
    cache_dir_win: &str,
    hash_prefix: Option<&str>,
) -> Result<Vec<EnumItem>, u32> {
    let base_win = cache_dir_win.trim_end_matches(['\\', '/']);
    if base_win.is_empty() || base_win.len() > 2048 || base_win.contains(['*', '?']) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let pattern = crate::strings::to_wide_z(&format!(r"{base_win}\MetaData\*"));
    let mut data: Win32FindDataW = std::mem::zeroed();
    let h = file::FindFirstFileW(pattern.as_ptr(), (&raw mut data).cast());
    if h == INVALID_HANDLE_VALUE {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    let mut named = Vec::new();
    loop {
        let n = data.c_file_name.iter().position(|&c| c == 0).unwrap_or(260);
        if data.dw_file_attributes & 0x410 == 0
            && data.n_file_size_high == 0
            && data.n_file_size_low != 0
            && (1..MAX_CACHE_FILENAME_CHARS).contains(&n)
        {
            if let Ok(name) = String::from_utf16(&data.c_file_name[..n]) {
                if !name.contains(['/', '\\', ':'])
                    && hash_prefix.is_none_or(|p| starts_with_ignore_ascii_case(&name, p))
                {
                    if named.len() == MAX_ENTRIES {
                        file::FindClose(h);
                        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
                    }
                    named.push((name, data));
                }
            }
        }
        if file::FindNextFileW(h, (&raw mut data).cast()) == FALSE {
            break;
        }
    }
    file::FindClose(h);
    if named.is_empty() {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    named.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::with_capacity(named.len());
    for (file_name, find_data) in named {
        let name_u16: Vec<u16> = file_name.encode_utf16().collect();
        let meta_path_w = crate::strings::to_wide_z(&format!(r"{base_win}\MetaData\{file_name}"));
        let content_path_w = crate::strings::to_wide_z(&format!(r"{base_win}\Content\{file_name}"));
        let suffix_w = if name_u16.len() > HASH_BASE_CHARS {
            let mut s = name_u16[HASH_BASE_CHARS..].to_vec();
            s.push(0);
            Some(s)
        } else {
            None
        };
        out.push(EnumItem {
            find_data,
            meta_path_w,
            content_path_w,
            suffix_w,
            source: EnumItemSource::Disk,
        });
    }
    Ok(out)
}

fn collect_memory_items(dw_flags: u32, hash_prefix: Option<&str>) -> Result<Vec<EnumItem>, u32> {
    if (dw_flags & CRYPTNET_URL_CACHE_ENUM_SYSTEM_DIR_FLAG) != 0 {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }

    // Memory entries have no guest file or file hash. Do not manufacture
    // a disk path, timestamps or find-data for a URL fetched in memory.
    if hash_prefix.is_some() || dw_flags & CRYPTNET_URL_CACHE_ENUM_FIND_DATA_FLAG != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let st = super::NET_STATE.lock().unwrap();
    if st.url_cache.is_empty() {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    if st.url_cache.len() > MAX_ENTRIES {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut out = Vec::with_capacity(st.url_cache.len());
    let mut budget = 16usize << 20;
    for (url, obj) in &st.url_cache {
        budget = budget
            .checked_sub(url.len())
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        let blob_len = u32::try_from(obj.bytes.len()).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        let flush = (obj.expires_filetime != 0).then_some(CryptnetUrlCacheFlushInfo {
            cb_size: 0x10,
            dw_exempt_seconds: 0,
            expire_time: obj.expires_filetime,
        });
        let parsed = ParsedMetaData {
            dw_magic: 0,
            last_sync_time: obj.sync_time,
            blob_sizes: vec![blob_len],
            url_w: crate::strings::to_wide_z(&url),
            pre_fetch: None,
            flush,
            response: None,
        };
        out.push(EnumItem {
            find_data: unsafe { std::mem::zeroed() },
            meta_path_w: Vec::new(),
            content_path_w: Vec::new(),
            suffix_w: None,
            source: EnumItemSource::Memory(parsed),
        });
    }
    Ok(out)
}

unsafe fn invoke_enum_callback(
    pfn_enum: usize,
    entry: *const CryptnetUrlCacheEntry,
    find_data: *const Win32FindDataW,
    pv_arg: *mut c_void,
) -> bool {
    if !crate::kernel32::threadpool::valid_callback(pfn_enum) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return false;
    }
    let r = crate::call_guest8(
        pfn_enum,
        entry as u64,
        0,
        find_data as u64,
        pv_arg as u64,
        0,
        0,
        0,
        0,
    );
    (r as i32) != 0
}

// ---------------------------------------------------------------------------
// Exported Win64 retail cryptnet.dll functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn I_CryptNetGetHostNameFromUrl(
    pwsz_url: LPCWSTR,
    cch_host_name: u32,
    pwsz_host_name: LPWSTR,
) -> BOOL {
    if cch_host_name < 1 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if pwsz_host_name.is_null() || write_guest_wide_units(pwsz_host_name, &[0]).is_err() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Ok(url_units) = read_guest_wide_units(pwsz_url) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    let skip = url_units
        .iter()
        .position(|&c| c != 0x0020)
        .unwrap_or(url_units.len());
    let mut trimmed_z = Vec::with_capacity(url_units.len() - skip + 1);
    trimmed_z.extend_from_slice(&url_units[skip..]);
    trimmed_z.push(0);

    let cch_out_req = cch_host_name - 1;
    if cch_out_req == 0 {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }

    let stage_cap = (cch_out_req as usize).min(trimmed_z.len().saturating_add(1));
    let mut stage = vec![0u16; stage_cap];
    let mut stage_len = stage_cap as u32;
    let hr = crate::misc::shlwapi::UrlGetPartW(
        trimmed_z.as_ptr(),
        stage.as_mut_ptr(),
        &mut stage_len,
        URL_PART_HOSTNAME,
        0,
    );
    if hr != S_OK {
        set_last_error(hr as u32);
        return FALSE;
    }

    let out_len = (stage_len as usize).min(stage.len().saturating_sub(1));
    stage[out_len] = 0;
    if write_guest_wide_units(pwsz_host_name, &stage[..=out_len]).is_err() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn I_CryptNetEnumUrlCacheEntry(
    dw_flags: u32,
    p_enum_para: *const c_void,
    pv_arg: *mut c_void,
    pfn_enum: *const c_void,
) -> BOOL {
    if !crate::kernel32::threadpool::valid_callback(pfn_enum as usize) || dw_flags & !7 != 0 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let para = match parse_enum_para(p_enum_para) {
        Ok(p) => p,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };

    let items = if let Some(ref cache_dir_win) = para.cache_dir {
        match collect_disk_items(cache_dir_win, para.hash_prefix.as_deref()) {
            Ok(v) => v,
            Err(e) => {
                set_last_error(e);
                return FALSE;
            }
        }
    } else {
        match collect_memory_items(dw_flags, para.hash_prefix.as_deref()) {
            Ok(v) => v,
            Err(e) => {
                set_last_error(e);
                return FALSE;
            }
        }
    };

    let pfn = pfn_enum as usize;
    let count_only = (dw_flags & CRYPTNET_URL_CACHE_ENUM_COUNT_ONLY_FLAG) != 0;
    let want_find_data = (dw_flags & CRYPTNET_URL_CACHE_ENUM_FIND_DATA_FLAG) != 0;

    for item in items {
        if count_only {
            if !invoke_enum_callback(pfn, std::ptr::null(), std::ptr::null(), pv_arg) {
                let err_code = last_error();
                set_last_error(err_code);
                return FALSE;
            }
            continue;
        }

        if want_find_data && !invoke_enum_callback(pfn, std::ptr::null(), &item.find_data, pv_arg) {
            continue;
        }

        let parsed = match item.source {
            EnumItemSource::Disk => {
                let Some(meta) = read_metadata(&item.meta_path_w) else {
                    continue;
                };
                meta
            }
            EnumItemSource::Memory(meta) => meta,
        };

        let response_info = parsed
            .response
            .as_ref()
            .map(|r| CryptnetUrlCacheResponseInfo {
                cb_size: 0x28,
                w_response_type: r.w_response_type,
                w_response_flags: r.w_response_flags,
                last_modified_time: r.last_modified_time,
                dw_max_age: r.dw_max_age,
                _pad0: 0,
                pwsz_etag: r.etag_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                dw_proxy_id: r.dw_proxy_id,
                _pad1: 0,
            });

        let entry = CryptnetUrlCacheEntry {
            cb_size: 0x58,
            dw_magic: parsed.dw_magic,
            last_sync_time: parsed.last_sync_time,
            c_blob: parsed.blob_sizes.len() as u32,
            _pad0: 0,
            pcb_blob: if parsed.blob_sizes.is_empty() {
                std::ptr::null()
            } else {
                parsed.blob_sizes.as_ptr()
            },
            pwsz_url: parsed.url_w.as_ptr(),
            pwsz_meta_data_file_name: item
                .meta_path_w
                .first()
                .map_or(std::ptr::null(), std::ptr::from_ref),
            pwsz_content_file_name: item
                .content_path_w
                .first()
                .map_or(std::ptr::null(), std::ptr::from_ref),
            p_pre_fetch_info: parsed
                .pre_fetch
                .as_ref()
                .map_or(std::ptr::null(), |p| p as *const _),
            p_flush_info: parsed
                .flush
                .as_ref()
                .map_or(std::ptr::null(), |f| f as *const _),
            p_response_info: response_info
                .as_ref()
                .map_or(std::ptr::null(), |r| r as *const _),
            pwsz_url_hash: item
                .suffix_w
                .as_ref()
                .map_or(std::ptr::null(), |s| s.as_ptr()),
        };

        let find_ptr = if want_find_data {
            &item.find_data as *const Win32FindDataW
        } else {
            std::ptr::null()
        };

        if !invoke_enum_callback(pfn, &entry, find_ptr, pv_arg) {
            let err_code = last_error();
            set_last_error(err_code);
            return FALSE;
        }
    }

    set_last_error(err::ERROR_NO_MORE_FILES);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{E_FAIL, E_POINTER};

    fn build_meta_blob(
        hdr_size: u32,
        dw_magic: u32,
        last_sync_time: u64,
        blob_sizes: &[u32],
        url: &str,
        pre_fetch_obj_type: u32,
        flush_exempt_secs: u32,
        flush_expire: u64,
        resp_type: u16,
        resp_flags: u16,
        resp_last_mod: u64,
        resp_max_age: u32,
        resp_proxy_id: u32,
        etag: Option<&str>,
    ) -> Vec<u8> {
        let url_w = crate::strings::to_wide_z(url);
        let etag_w = etag.map(crate::strings::to_wide_z);
        let mut buf = vec![0u8; hdr_size as usize];
        buf[0x00..0x04].copy_from_slice(&hdr_size.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&dw_magic.to_le_bytes());
        buf[0x08..0x0c].copy_from_slice(&(blob_sizes.len() as u32).to_le_bytes());
        buf[0x0c..0x10].copy_from_slice(&((url_w.len() * 2) as u32).to_le_bytes());
        buf[0x10..0x18].copy_from_slice(&last_sync_time.to_le_bytes());
        if hdr_size >= 0x48 {
            buf[0x18..0x1c].copy_from_slice(&0x28u32.to_le_bytes());
            buf[0x1c..0x20].copy_from_slice(&pre_fetch_obj_type.to_le_bytes());
            buf[0x40..0x44].copy_from_slice(&0x10u32.to_le_bytes());
            buf[0x44..0x48].copy_from_slice(&flush_exempt_secs.to_le_bytes());
        }
        if hdr_size >= 0x70 {
            buf[0x48..0x50].copy_from_slice(&flush_expire.to_le_bytes());
            buf[0x50..0x54].copy_from_slice(&0x20u32.to_le_bytes());
            buf[0x54..0x56].copy_from_slice(&resp_type.to_le_bytes());
            buf[0x56..0x58].copy_from_slice(&resp_flags.to_le_bytes());
            buf[0x58..0x60].copy_from_slice(&resp_last_mod.to_le_bytes());
            buf[0x60..0x64].copy_from_slice(&resp_max_age.to_le_bytes());
            let cb_etag = etag_w.as_ref().map_or(0u32, |v| (v.len() * 2) as u32);
            buf[0x64..0x68].copy_from_slice(&cb_etag.to_le_bytes());
            buf[0x68..0x6c].copy_from_slice(&resp_proxy_id.to_le_bytes());
        }
        for &sz in blob_sizes {
            buf.extend_from_slice(&sz.to_le_bytes());
        }
        for &u in &url_w {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        if let Some(ew) = etag_w {
            for &u in &ew {
                buf.extend_from_slice(&u.to_le_bytes());
            }
        }
        buf
    }

    #[test]
    fn retail_cryptnet_exports_registered_and_withheld_stay_stubs() {
        for (name, expected) in [
            (
                "I_CryptNetGetHostNameFromUrl",
                I_CryptNetGetHostNameFromUrl as *const (),
            ),
            (
                "I_CryptNetEnumUrlCacheEntry",
                I_CryptNetEnumUrlCacheEntry as *const (),
            ),
        ] {
            let ptr = crate::lookup("cryptnet.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        for withheld in ["I_CryptNetGetUserDsStoreUrl", "I_CryptNetIsConnected"] {
            let ptr = crate::lookup("cryptnet.dll", withheld).expect(withheld);
            assert!(crate::is_wine_stub(ptr), "{withheld} must remain wine stub");
        }
    }

    #[test]
    fn get_host_name_from_url_positive_bounds_and_unaligned() {
        unsafe {
            let mut out = [0xBEEFu16; 64];

            // Standard HTTPS URL with port and query, preserving LastError on TRUE.
            let url = crate::strings::to_wide_z("https://pki.example.com:8443/crl/root.crl?v=1");
            set_last_error(0x1357);
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(url.as_ptr(), out.len() as u32, out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(last_error(), 0x1357);
            assert_eq!(crate::strings::from_wide(out.as_ptr()), "pki.example.com");

            // Leading ASCII spaces skipped and userinfo stripped.
            let spaced = crate::strings::to_wide_z("   HTTP://user:pass@crl.example.org/a.crl");
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(spaced.as_ptr(), out.len() as u32, out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(out.as_ptr()), "crl.example.org");

            // file:// server host vs local drive path (empty host).
            let file_srv = crate::strings::to_wide_z("file://filesrv/share/ca.crl");
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(file_srv.as_ptr(), out.len() as u32, out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(out.as_ptr()), "filesrv");

            let file_local = crate::strings::to_wide_z("file:///C:/ca.crl");
            out[0] = 0x1234;
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(file_local.as_ptr(), 2, out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(out[0], 0);

            // Exact capacity boundary: cchHostName = host.len() + 2 succeeds; +1 fails E_POINTER.
            let short_url = crate::strings::to_wide_z("http://ab.cd/x");
            out.fill(0x5555);
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(short_url.as_ptr(), 6, out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(last_error(), E_POINTER as u32);
            assert_eq!(out[0], 0);

            assert_eq!(
                I_CryptNetGetHostNameFromUrl(short_url.as_ptr(), 7, out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(out.as_ptr()), "ab.cd");

            // cchHostName == 1 -> E_INVALIDARG (cchOut == 0) with out[0] zeroed.
            out[0] = 0x7777;
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(short_url.as_ptr(), 1, out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);
            assert_eq!(out[0], 0);

            // cchHostName == 0 -> ERROR_INVALID_PARAMETER without touching output buffer.
            out[0] = 0x8888;
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(short_url.as_ptr(), 0, out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(out[0], 0x8888);

            // Missing/unsupported scheme -> E_FAIL.
            let bad_url = crate::strings::to_wide_z("mailto:admin@example.com");
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(bad_url.as_ptr(), 32, out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(last_error(), E_FAIL as u32);

            // NULL and unmapped pointers rejected cleanly.
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(std::ptr::null(), 16, out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(short_url.as_ptr(), 16, std::ptr::null_mut()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(0x1000usize as LPCWSTR, 16, out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // Unaligned input and output buffers at odd byte offset +1.
            let raw_in_units = crate::strings::to_wide_z("  https://odd.example.io/path");
            let mut raw_in = vec![0xAAu8; 1 + raw_in_units.len() * 2];
            for (i, &u) in raw_in_units.iter().enumerate() {
                raw_in[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let mut raw_out = [0xCCu8; 64];
            assert_eq!(
                I_CryptNetGetHostNameFromUrl(
                    raw_in.as_ptr().add(1) as LPCWSTR,
                    24,
                    raw_out.as_mut_ptr().add(1) as LPWSTR,
                ),
                TRUE
            );
            let mut got = Vec::new();
            for i in 0..24 {
                let u = u16::from_le_bytes([raw_out[1 + i * 2], raw_out[1 + i * 2 + 1]]);
                if u == 0 {
                    break;
                }
                got.push(u);
            }
            assert_eq!(String::from_utf16_lossy(&got), "odd.example.io");
        }
    }

    struct NativeEnumCtx {
        urls: Vec<String>,
        hashes: Vec<Option<String>>,
        etags: Vec<Option<String>>,
        find_names: Vec<String>,
        count_calls: u32,
        reenter_dir_w: Vec<u16>,
        nested_count: u32,
        stop_after: Option<u32>,
        skip_name: Option<String>,
        clear_mem_on_first: bool,
    }

    unsafe extern "win64" fn native_enum_cb(
        p_entry: *const CryptnetUrlCacheEntry,
        dw_reserved: u32,
        p_find_data: *const Win32FindDataW,
        pv_arg: *mut c_void,
    ) -> BOOL {
        assert_eq!(dw_reserved, 0);
        let ctx = &mut *(pv_arg as *mut NativeEnumCtx);

        if p_entry.is_null() {
            if !p_find_data.is_null() {
                let fd = std::ptr::read_unaligned(p_find_data);
                let name = crate::strings::from_wide(fd.c_file_name.as_ptr());
                ctx.find_names.push(name.clone());
                if ctx.skip_name.as_deref() == Some(name.as_str()) {
                    return FALSE;
                }
                return TRUE;
            }
            ctx.count_calls += 1;
            if ctx.stop_after == Some(ctx.count_calls) {
                set_last_error(0x4321);
                return FALSE;
            }
            return TRUE;
        }

        let e = std::ptr::read_unaligned(p_entry);
        assert_eq!(e.cb_size, 0x58);
        let url = crate::strings::from_wide(e.pwsz_url);
        ctx.urls.push(url);
        let hash = if e.pwsz_url_hash.is_null() {
            None
        } else {
            Some(crate::strings::from_wide(e.pwsz_url_hash))
        };
        ctx.hashes.push(hash);
        let etag = if e.p_response_info.is_null() {
            None
        } else {
            let r = std::ptr::read_unaligned(e.p_response_info);
            assert_eq!(r.cb_size, 0x28);
            if r.pwsz_etag.is_null() {
                None
            } else {
                Some(crate::strings::from_wide(r.pwsz_etag))
            }
        };
        ctx.etags.push(etag);

        if !ctx.reenter_dir_w.is_empty() && ctx.nested_count == 0 {
            let mut inner_para = [0u8; 24];
            inner_para[0..4].copy_from_slice(&24u32.to_le_bytes());
            inner_para[8..16].copy_from_slice(&(ctx.reenter_dir_w.as_ptr() as usize).to_le_bytes());
            let pref = crate::strings::to_wide_z("0123");
            inner_para[16..24].copy_from_slice(&(pref.as_ptr() as usize).to_le_bytes());
            let mut nested_hits = 0u32;
            unsafe extern "win64" fn inner_cb(
                p_e: *const CryptnetUrlCacheEntry,
                _r: u32,
                _f: *const Win32FindDataW,
                arg: *mut c_void,
            ) -> BOOL {
                assert!(p_e.is_null());
                *(arg as *mut u32) += 1;
                TRUE
            }
            assert_eq!(
                I_CryptNetEnumUrlCacheEntry(
                    CRYPTNET_URL_CACHE_ENUM_COUNT_ONLY_FLAG,
                    inner_para.as_ptr() as *const c_void,
                    &mut nested_hits as *mut u32 as *mut c_void,
                    inner_cb as *const c_void,
                ),
                TRUE
            );
            ctx.nested_count = nested_hits;
        }

        if ctx.clear_mem_on_first {
            ctx.clear_mem_on_first = false;
            let mut wlx = [0u8; 56];
            wlx[0..4].copy_from_slice(&56u32.to_le_bytes());
            super::super::CryptnetWlxLogoffEvent(wlx.as_ptr() as *const c_void);
        }

        if ctx.stop_after == Some(ctx.urls.len() as u32) {
            set_last_error(0x2468);
            return FALSE;
        }
        TRUE
    }

    #[test]
    fn enum_url_cache_disk_flags_prefix_reentrancy_and_memory_cache() {
        unsafe {
            // Invalid arguments rejected cleanly.
            assert_eq!(
                I_CryptNetEnumUrlCacheEntry(
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null()
                ),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                I_CryptNetEnumUrlCacheEntry(
                    0,
                    0x1000usize as *const c_void,
                    std::ptr::null_mut(),
                    native_enum_cb as *const c_void,
                ),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // Build a guest-local VFS cache directory under C:\Temp.
            let win_root = format!(r"C:\Temp\cryptnet_retail_enum_{}", std::process::id());
            let mount = crate::path::tests::temp_mount(&win_root);
            let host_root = &mount.root;
            std::fs::create_dir_all(host_root.join("MetaData")).unwrap();
            std::fs::create_dir_all(host_root.join("Content")).unwrap();
            std::fs::create_dir_all(host_root.join("MetaData").join("SUBDIR")).unwrap();

            let f1 = "0123456789ABCDEF0123456789ABCDEF";
            let f2 = "AAAABBBBCCCCDDDDEEEEFFFF00001111_suf";
            let f3 = "BBBB1111222233334444555566667777";
            std::fs::write(
                host_root.join("MetaData").join(f1),
                build_meta_blob(
                    0x70,
                    0x1122_3344,
                    133_000_000_000_000_000,
                    &[512, 128],
                    "https://pki.example.test/ca.crt",
                    1,
                    3600,
                    133_000_036_000_000_000,
                    1,
                    2,
                    132_999_000_000_000_000,
                    600,
                    7,
                    Some("\"etag-1\""),
                ),
            )
            .unwrap();
            std::fs::write(
                host_root.join("MetaData").join(f2),
                build_meta_blob(
                    0x48,
                    0x5566_7788,
                    133_000_000_000_000_001,
                    &[256],
                    "http://crl.example.test/r.crl",
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    None,
                ),
            )
            .unwrap();
            std::fs::write(
                host_root.join("MetaData").join(f3),
                build_meta_blob(
                    0x18,
                    0x99AA_BBCC,
                    133_000_000_000_000_002,
                    &[64],
                    "http://ocsp.example.test/q",
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    None,
                ),
            )
            .unwrap();
            std::fs::write(host_root.join("MetaData").join("CORRUPT_META"), b"bad").unwrap();
            std::fs::write(host_root.join("MetaData").join("EMPTY_META"), b"").unwrap();

            let dir_w = crate::strings::to_wide_z(&win_root);

            // Unaligned pEnumPara at odd byte offset +1 + nested reentrant enum inside callback.
            let mut raw_para = [0xEEu8; 32];
            raw_para[1..5].copy_from_slice(&16u32.to_le_bytes());
            raw_para[9..17].copy_from_slice(&(dir_w.as_ptr() as usize).to_le_bytes());

            let mut ctx = NativeEnumCtx {
                urls: Vec::new(),
                hashes: Vec::new(),
                etags: Vec::new(),
                find_names: Vec::new(),
                count_calls: 0,
                reenter_dir_w: dir_w.clone(),
                nested_count: 0,
                stop_after: None,
                skip_name: None,
                clear_mem_on_first: false,
            };
            assert_eq!(
                I_CryptNetEnumUrlCacheEntry(
                    0,
                    raw_para.as_ptr().add(1) as *const c_void,
                    &mut ctx as *mut NativeEnumCtx as *mut c_void,
                    native_enum_cb as *const c_void,
                ),
                TRUE
            );
            assert_eq!(last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(
                ctx.urls,
                vec![
                    "https://pki.example.test/ca.crt",
                    "http://crl.example.test/r.crl",
                    "http://ocsp.example.test/q",
                ]
            );
            assert_eq!(ctx.hashes, vec![None, Some("_suf".to_string()), None]);
            assert_eq!(ctx.etags, vec![Some("\"etag-1\"".to_string()), None, None]);
            assert_eq!(ctx.nested_count, 1);

            // dwFlags = 0x2 (WIN32_FIND_DATAW pre-filter skipping f2).
            ctx.urls.clear();
            ctx.find_names.clear();
            ctx.reenter_dir_w.clear();
            ctx.skip_name = Some(f2.to_string());
            assert_eq!(
                I_CryptNetEnumUrlCacheEntry(
                    CRYPTNET_URL_CACHE_ENUM_FIND_DATA_FLAG,
                    raw_para.as_ptr().add(1) as *const c_void,
                    &mut ctx as *mut NativeEnumCtx as *mut c_void,
                    native_enum_cb as *const c_void,
                ),
                TRUE
            );
            assert_eq!(last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(
                ctx.urls,
                vec![
                    "https://pki.example.test/ca.crt",
                    "http://ocsp.example.test/q"
                ]
            );
            assert_eq!(ctx.find_names.len(), 4);

            // dwFlags = 0x1 (count-only, includes CORRUPT_META because metadata is not parsed).
            ctx.count_calls = 0;
            ctx.skip_name = None;
            assert_eq!(
                I_CryptNetEnumUrlCacheEntry(
                    CRYPTNET_URL_CACHE_ENUM_COUNT_ONLY_FLAG,
                    raw_para.as_ptr().add(1) as *const c_void,
                    &mut ctx as *mut NativeEnumCtx as *mut c_void,
                    native_enum_cb as *const c_void,
                ),
                TRUE
            );
            assert_eq!(ctx.count_calls, 4);

            // Early stop preserves callback LastError.
            ctx.urls.clear();
            ctx.stop_after = Some(1);
            assert_eq!(
                I_CryptNetEnumUrlCacheEntry(
                    0,
                    raw_para.as_ptr().add(1) as *const c_void,
                    &mut ctx as *mut NativeEnumCtx as *mut c_void,
                    native_enum_cb as *const c_void,
                ),
                FALSE
            );
            assert_eq!(last_error(), 0x2468);
            assert_eq!(ctx.urls.len(), 1);

            // Process-local in-memory URL cache enumeration + reentrant CryptnetWlxLogoffEvent.
            {
                let mut st = super::super::NET_STATE.lock().unwrap();
                st.url_cache.clear();
                st.url_cache.insert(
                    "https://mem1.example.test/a.crl".to_string(),
                    super::super::CachedUrlObject {
                        bytes: vec![1, 2, 3, 4],
                        sync_time: 133_000_000_000_000_100,
                        expires_filetime: 133_000_099_000_000_100,
                    },
                );
                st.url_cache.insert(
                    "https://mem2.example.test/b.crl".to_string(),
                    super::super::CachedUrlObject {
                        bytes: vec![5, 6],
                        sync_time: 133_000_000_000_000_200,
                        expires_filetime: 0,
                    },
                );
            }

            ctx.urls.clear();
            ctx.stop_after = None;
            ctx.clear_mem_on_first = true;
            assert_eq!(
                I_CryptNetEnumUrlCacheEntry(
                    0,
                    std::ptr::null(),
                    &mut ctx as *mut NativeEnumCtx as *mut c_void,
                    native_enum_cb as *const c_void,
                ),
                TRUE
            );
            assert_eq!(last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(ctx.urls.len(), 2);

            // After callback cleared the memory cache via CryptnetWlxLogoffEvent, cache is empty.
            assert_eq!(
                I_CryptNetEnumUrlCacheEntry(
                    0,
                    std::ptr::null(),
                    &mut ctx as *mut NativeEnumCtx as *mut c_void,
                    native_enum_cb as *const c_void,
                ),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_FILE_NOT_FOUND);

            // System cache flag (0x4) with no explicit dir fails cleanly without touching host.
            assert_eq!(
                I_CryptNetEnumUrlCacheEntry(
                    CRYPTNET_URL_CACHE_ENUM_SYSTEM_DIR_FLAG,
                    std::ptr::null(),
                    &mut ctx as *mut NativeEnumCtx as *mut c_void,
                    native_enum_cb as *const c_void,
                ),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_FILE_NOT_FOUND);
        }
    }
}
