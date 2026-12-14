//! Verified local MIME OLE helpers: MHTML URL parsing, RFC 822 address
//! parsing, RFC 1896 text/enriched-to-HTML conversion, MIME extension/file
//! metadata, guest-VFS file streams, related-section traversal, header
//! stripping, and caller-provided certificate store thumbprint lookup.
//!
//! ABI and struct layouts from Wine 12.0-rc2 `include/mimeole.idl`
//! (LGPL-2.1-or-later) and Microsoft Learn MimeOLE references.
//! Strictly local: no network access, host credential access, or shell
//! execution.

use super::table::{stream, writable};
use super::*;
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::file::CreateFileW;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::threads::CloseHandle;
use crate::misc::crypt32::CertFindCertificateInStore;
use crate::misc::ole32::memory_stream;
use crate::misc::shcore::SHCreateStreamOnFileEx;
use crate::types::{INVALID_HANDLE_VALUE, LPCWSTR};
use std::mem::size_of;

const HKEY_CLASSES_ROOT: HANDLE = 0x8000_0000usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;

const IAP_ADRTYPE: DWORD = 0x0000_0004;
const IAP_FRIENDLY: DWORD = 0x0000_0008;
const IAP_EMAIL: DWORD = 0x0000_0020;
const IAP_ENCODING: DWORD = 0x0000_0800;
const IAP_FRIENDLYW: DWORD = 0x0000_2000;

const CERTIFICATE_OK: DWORD = 0;
const CERTIFICATE_NOT_PRESENT: DWORD = 1;
const X509_ASN_ENCODING: u32 = 0x0000_0001;
const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
const CERT_FIND_SHA1_HASH: u32 = 0x0001_0000;

const IBL_ROOT: DWORD = 0;
const IBL_FIRST: DWORD = 2;
const IBL_NEXT: DWORD = 4;

const MAX_STREAM_BYTES: usize = 32 * 1024 * 1024;
const MAX_ADDRESSES: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct THUMBBLOB {
    pub cbSize: ULONG,
    pub pBlobData: *mut u8,
}
const _: () = assert!(size_of::<THUMBBLOB>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ADDRESSPROPS {
    pub dwProps: DWORD,
    pub hAddress: HANDLE,
    pub ietFriendly: DWORD,
    pub hCharset: HCHARSET,
    pub dwAdrType: DWORD,
    pub pszFriendly: LPSTR,
    pub pwszReserved: LPWSTR,
    pub pszEmail: LPSTR,
    pub certstate: DWORD,
    pub tbSigning: THUMBBLOB,
    pub tbEncryption: THUMBBLOB,
    pub dwCookie: DWORD,
    pub dwReserved1: DWORD,
    pub dwReserved2: DWORD,
}
const _: () = assert!(size_of::<ADDRESSPROPS>() == 120);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ADDRESSLIST {
    pub cAdrs: ULONG,
    pub prgAdr: *mut ADDRESSPROPS,
}
const _: () = assert!(size_of::<ADDRESSLIST>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct X509CERTRESULT {
    pub cEntries: DWORD,
    pub rgcs: *mut DWORD,
    pub rgpCert: *mut LPVOID,
}
const _: () = assert!(size_of::<X509CERTRESULT>() == 24);

// ---------------------------------------------------------------------------
// IMimeAllocator cleanup helpers for ADDRESSLIST / ADDRESSPROPS / THUMBBLOB
// ---------------------------------------------------------------------------

pub(super) unsafe extern "win64" fn alloc_free_thumbprint(
    _this: LPVOID,
    p_thumb: *mut THUMBBLOB,
) -> HRESULT {
    if !p_thumb.is_null() && inaccessible(p_thumb as usize, size_of::<THUMBBLOB>(), true).is_none()
    {
        let blob = p_thumb.read_unaligned();
        if !blob.pBlobData.is_null() {
            CoTaskMemFree(blob.pBlobData.cast());
        }
        p_thumb.write_unaligned(THUMBBLOB {
            cbSize: 0,
            pBlobData: ptr::null_mut(),
        });
    }
    S_OK
}

pub(super) unsafe extern "win64" fn alloc_free_address_props(
    _this: LPVOID,
    p_addr: *mut ADDRESSPROPS,
) -> HRESULT {
    if p_addr.is_null() || inaccessible(p_addr as usize, size_of::<ADDRESSPROPS>(), true).is_some()
    {
        return S_OK;
    }
    let mut props = p_addr.read_unaligned();
    if !props.pszFriendly.is_null() {
        CoTaskMemFree(props.pszFriendly.cast());
        props.pszFriendly = ptr::null_mut();
    }
    if !props.pwszReserved.is_null() {
        CoTaskMemFree(props.pwszReserved.cast());
        props.pwszReserved = ptr::null_mut();
    }
    if !props.pszEmail.is_null() {
        CoTaskMemFree(props.pszEmail.cast());
        props.pszEmail = ptr::null_mut();
    }
    if !props.tbSigning.pBlobData.is_null() {
        CoTaskMemFree(props.tbSigning.pBlobData.cast());
        props.tbSigning.pBlobData = ptr::null_mut();
        props.tbSigning.cbSize = 0;
    }
    if !props.tbEncryption.pBlobData.is_null() {
        CoTaskMemFree(props.tbEncryption.pBlobData.cast());
        props.tbEncryption.pBlobData = ptr::null_mut();
        props.tbEncryption.cbSize = 0;
    }
    p_addr.write_unaligned(props);
    S_OK
}

pub(super) unsafe extern "win64" fn alloc_free_address_list(
    this: LPVOID,
    p_list: *mut ADDRESSLIST,
) -> HRESULT {
    if p_list.is_null() || inaccessible(p_list as usize, size_of::<ADDRESSLIST>(), true).is_some() {
        return S_OK;
    }
    let list = p_list.read_unaligned();
    if !list.prgAdr.is_null() {
        for i in 0..(list.cAdrs as usize) {
            alloc_free_address_props(this, list.prgAdr.add(i));
        }
        CoTaskMemFree(list.prgAdr.cast());
    }
    p_list.write_unaligned(ADDRESSLIST {
        cAdrs: 0,
        prgAdr: ptr::null_mut(),
    });
    S_OK
}

// ---------------------------------------------------------------------------
// Allocation & string helpers
// ---------------------------------------------------------------------------

unsafe fn alloc_ansi(text: &str) -> Result<LPSTR, HRESULT> {
    let bytes = text.as_bytes();
    let ptr = CoTaskMemAlloc(bytes.len() + 1).cast::<u8>();
    if ptr.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !bytes.is_empty() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    }
    ptr.add(bytes.len()).write_unaligned(0);
    Ok(ptr)
}

unsafe fn alloc_wide(text: &str) -> Result<LPWSTR, HRESULT> {
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = units.len().checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    let ptr = CoTaskMemAlloc(byte_len).cast::<u16>();
    if ptr.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (i, u) in units.iter().enumerate() {
        ptr.add(i).write_unaligned(*u);
    }
    Ok(ptr)
}

unsafe fn read_ansi_str(p: LPCSTR) -> Result<String, HRESULT> {
    if p.is_null() {
        return Err(E_INVALIDARG);
    }
    let raw = read_terminated_bytes::<1>(p as usize, strings::DEFAULT_MAX_STR_LEN)
        .map_err(|_| E_INVALIDARG)?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

unsafe fn read_wide_str(p: LPCWSTR) -> Result<String, HRESULT> {
    if p.is_null() {
        return Err(E_INVALIDARG);
    }
    let raw = read_terminated_bytes::<2>(p as usize, strings::DEFAULT_MAX_STR_LEN * 2)
        .map_err(|_| E_INVALIDARG)?;
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok(String::from_utf16_lossy(&units))
}

unsafe fn reg_query_hkcr_string(subkey: &str, value_name: &str) -> Option<String> {
    let sub_w = strings::to_wide_z(subkey);
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(HKEY_CLASSES_ROOT, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return None;
    }
    let val_w = strings::to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut len: u32 = 0;
    let q1 = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        ptr::null_mut(),
        &mut len,
    );
    if q1 != 0 || ty != REG_SZ || len < 2 || len > 8192 {
        RegCloseKey(hkey);
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    let q2 = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    RegCloseKey(hkey);
    if q2 != 0 || ty != REG_SZ {
        return None;
    }
    let units: Vec<u16> = buf[..(len as usize).min(buf.len())]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    let s = String::from_utf16_lossy(&units);
    (!s.is_empty()).then_some(s)
}

// ---------------------------------------------------------------------------
// 1. GetDllMajorVersion
// ---------------------------------------------------------------------------

/// OE6 / Windows Mail `inetcomm.dll` major version (`OEDLL_VERSION_6`).
pub unsafe extern "win64" fn GetDllMajorVersion() -> DWORD {
    6
}

// ---------------------------------------------------------------------------
// 2. MimeOleParseMhtmlUrl
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MimeOleParseMhtmlUrl(
    psz_url: LPSTR,
    ppsz_root_url: *mut LPSTR,
    ppsz_body_url: *mut LPSTR,
) -> HRESULT {
    if !ppsz_root_url.is_null() {
        if !writable(ppsz_root_url) {
            return E_INVALIDARG;
        }
        ppsz_root_url.write_unaligned(ptr::null_mut());
    }
    if !ppsz_body_url.is_null() {
        if !writable(ppsz_body_url) {
            return E_INVALIDARG;
        }
        ppsz_body_url.write_unaligned(ptr::null_mut());
    }
    let url = match read_ansi_str(psz_url) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let rest = match url.get(..6) {
        Some(prefix) if prefix.eq_ignore_ascii_case("mhtml:") => &url[6..],
        _ => return E_INVALIDARG,
    };
    let (root, body) = match rest.split_once('!') {
        Some((r, b)) => (r, if b.is_empty() { None } else { Some(b) }),
        None => (rest, None),
    };
    if root.is_empty() {
        return E_INVALIDARG;
    }
    let alloc_root = if !ppsz_root_url.is_null() {
        match alloc_ansi(root) {
            Ok(p) => Some(p),
            Err(hr) => return hr,
        }
    } else {
        None
    };
    let alloc_body = if !ppsz_body_url.is_null() {
        match body {
            Some(b) => match alloc_ansi(b) {
                Ok(p) => Some(p),
                Err(hr) => {
                    if let Some(rp) = alloc_root {
                        CoTaskMemFree(rp.cast());
                    }
                    return hr;
                }
            },
            None => None,
        }
    } else {
        None
    };
    if let Some(rp) = alloc_root {
        ppsz_root_url.write_unaligned(rp);
    }
    if let Some(bp) = alloc_body {
        ppsz_body_url.write_unaligned(bp);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// 3. MIME extension / content-type / file info / filename helpers
// ---------------------------------------------------------------------------

const MIME_MAP: &[(&str, &str, &str)] = &[
    (".txt", "text/plain", "Text Document"),
    (".htm", "text/html", "HTML Document"),
    (".html", "text/html", "HTML Document"),
    (".mht", "message/rfc822", "MHTML Document"),
    (".mhtml", "message/rfc822", "MHTML Document"),
    (".eml", "message/rfc822", "Internet E-Mail Message"),
    (".xml", "text/xml", "XML Document"),
    (".css", "text/css", "Cascading Style Sheet"),
    (".csv", "text/csv", "CSV File"),
    (".etx", "text/enriched", "Enriched Text Document"),
    (".rtf", "application/rtf", "Rich Text Format"),
    (".pdf", "application/pdf", "PDF Document"),
    (".json", "application/json", "JSON Document"),
    (".zip", "application/zip", "ZIP Archive"),
    (".gz", "application/gzip", "GZIP Archive"),
    (".bin", "application/octet-stream", "Binary File"),
    (".dat", "application/octet-stream", "Data File"),
    (".doc", "application/msword", "Word Document"),
    (".png", "image/png", "PNG Image"),
    (".jpg", "image/jpeg", "JPEG Image"),
    (".jpeg", "image/jpeg", "JPEG Image"),
    (".gif", "image/gif", "GIF Image"),
    (".bmp", "image/bmp", "Bitmap Image"),
    (".tif", "image/tiff", "TIFF Image"),
    (".tiff", "image/tiff", "TIFF Image"),
    (".ico", "image/x-icon", "Icon Image"),
    (".svg", "image/svg+xml", "SVG Image"),
    (".webp", "image/webp", "WebP Image"),
    (".mp3", "audio/mpeg", "MP3 Audio"),
    (".wav", "audio/wav", "WAV Audio"),
    (".mp4", "video/mp4", "MP4 Video"),
    (".avi", "video/x-msvideo", "AVI Video"),
    (".p7s", "application/pkcs7-signature", "S/MIME Signature"),
    (".p7m", "application/pkcs7-mime", "S/MIME Message"),
    (".cer", "application/x-x509-ca-cert", "Security Certificate"),
];

fn file_basename(path: &str) -> &str {
    let idx = path.rfind(['\\', '/']).map_or(0, |i| i + 1);
    &path[idx..]
}

fn file_extension(path: &str) -> Option<&str> {
    let base = file_basename(path);
    let dot = base.rfind('.')?;
    if dot + 1 >= base.len() {
        return None;
    }
    Some(&base[dot..])
}

unsafe fn lookup_ext_for_content_type(content_type: &str) -> Option<String> {
    let primary = content_type.split(';').next().unwrap_or("").trim();
    if primary.is_empty() {
        return None;
    }
    let key = format!("MIME\\Database\\Content Type\\{primary}");
    if let Some(ext) = reg_query_hkcr_string(&key, "Extension") {
        if ext.starts_with('.') {
            return Some(ext);
        }
        return Some(format!(".{ext}"));
    }
    let lower = primary.to_ascii_lowercase();
    MIME_MAP
        .iter()
        .find(|&&(_, ct, _)| ct == lower)
        .map(|&(ext, _, _)| ext.to_owned())
}

unsafe fn lookup_content_type_for_ext(ext: &str) -> Option<(String, String)> {
    let norm = if ext.starts_with('.') {
        ext.to_ascii_lowercase()
    } else {
        format!(".{}", ext.to_ascii_lowercase())
    };
    if norm.len() <= 1 {
        return None;
    }
    if let Some(ct) = reg_query_hkcr_string(&norm, "Content Type") {
        let desc = format!("{} File", norm[1..].to_ascii_uppercase());
        return Some((ct, desc));
    }
    MIME_MAP
        .iter()
        .find(|&&(e, _, _)| e == norm)
        .map(|&(_, ct, desc)| (ct.to_owned(), desc.to_owned()))
}

pub unsafe extern "win64" fn MimeOleGetFileExtension(
    psz_file_path: LPCSTR,
    psz_ext: LPSTR,
    cch_max: ULONG,
) -> HRESULT {
    if psz_ext.is_null() || cch_max == 0 || inaccessible(psz_ext as usize, cch_max as usize, true).is_some()
    {
        return E_INVALIDARG;
    }
    let path = match read_ansi_str(psz_file_path) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let Some(ext) = file_extension(&path) else {
        psz_ext.write_unaligned(0);
        return MIME_E_NOT_FOUND;
    };
    let bytes = ext.as_bytes();
    if bytes.len() + 1 > cch_max as usize {
        return MIME_E_BUFFER_TOO_SMALL;
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), psz_ext, bytes.len());
    psz_ext.add(bytes.len()).write_unaligned(0);
    S_OK
}

pub unsafe extern "win64" fn MimeOleGetContentTypeExt(
    psz_content_type: LPCSTR,
    ppsz_extension: *mut LPSTR,
) -> HRESULT {
    if !writable(ppsz_extension) {
        return E_INVALIDARG;
    }
    ppsz_extension.write_unaligned(ptr::null_mut());
    let ct = match read_ansi_str(psz_content_type) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let Some(ext) = lookup_ext_for_content_type(&ct) else {
        return MIME_E_NOT_FOUND;
    };
    match alloc_ansi(&ext) {
        Ok(p) => {
            ppsz_extension.write_unaligned(p);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn MimeOleGetExtContentType(
    psz_extension: LPCSTR,
    ppsz_content_type: *mut LPSTR,
) -> HRESULT {
    if !writable(ppsz_content_type) {
        return E_INVALIDARG;
    }
    ppsz_content_type.write_unaligned(ptr::null_mut());
    let ext = match read_ansi_str(psz_extension) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let Some((ct, _)) = lookup_content_type_for_ext(&ext) else {
        return MIME_E_NOT_FOUND;
    };
    match alloc_ansi(&ct) {
        Ok(p) => {
            ppsz_content_type.write_unaligned(p);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn compute_file_info(path: &str) -> (String, String, String, String, String) {
    let fname = file_basename(path).to_owned();
    let ext = file_extension(path).unwrap_or("").to_owned();
    let (ct, desc) = if !ext.is_empty() {
        lookup_content_type_for_ext(&ext)
            .unwrap_or_else(|| ("application/octet-stream".to_owned(), format!("{} File", ext[1..].to_ascii_uppercase())))
    } else {
        ("application/octet-stream".to_owned(), "File".to_owned())
    };
    let (pri, sub) = ct
        .split_once('/')
        .map(|(a, b)| (a.trim().to_owned(), b.trim().to_owned()))
        .unwrap_or_else(|| ("application".to_owned(), "octet-stream".to_owned()));
    (pri, sub, desc, fname, ext)
}

pub unsafe extern "win64" fn MimeOleGetFileInfo(
    psz_file_path: LPSTR,
    ppsz_cnt_type: *mut LPSTR,
    ppsz_sub_type: *mut LPSTR,
    ppsz_cnt_desc: *mut LPSTR,
    ppsz_file_name: *mut LPSTR,
    ppsz_extension: *mut LPSTR,
) -> HRESULT {
    let outs = [
        ppsz_cnt_type,
        ppsz_sub_type,
        ppsz_cnt_desc,
        ppsz_file_name,
        ppsz_extension,
    ];
    for &p in &outs {
        if !p.is_null() {
            if !writable(p) {
                return E_INVALIDARG;
            }
            p.write_unaligned(ptr::null_mut());
        }
    }
    let path = match read_ansi_str(psz_file_path) {
        Ok(s) if !s.is_empty() => s,
        _ => return E_INVALIDARG,
    };
    let (pri, sub, desc, fname, ext) = compute_file_info(&path);
    let vals = [pri, sub, desc, fname, ext];
    let mut allocated: [LPSTR; 5] = [ptr::null_mut(); 5];
    for i in 0..5 {
        if !outs[i].is_null() {
            match alloc_ansi(&vals[i]) {
                Ok(p) => allocated[i] = p,
                Err(hr) => {
                    for p in allocated {
                        if !p.is_null() {
                            CoTaskMemFree(p.cast());
                        }
                    }
                    return hr;
                }
            }
        }
    }
    for i in 0..5 {
        if !outs[i].is_null() {
            outs[i].write_unaligned(allocated[i]);
        }
    }
    S_OK
}

pub unsafe extern "win64" fn MimeOleGetFileInfoW(
    pwsz_file_path: LPWSTR,
    ppwsz_cnt_type: *mut LPWSTR,
    ppwsz_sub_type: *mut LPWSTR,
    ppwsz_cnt_desc: *mut LPWSTR,
    ppwsz_file_name: *mut LPWSTR,
    ppwsz_extension: *mut LPWSTR,
) -> HRESULT {
    let outs = [
        ppwsz_cnt_type,
        ppwsz_sub_type,
        ppwsz_cnt_desc,
        ppwsz_file_name,
        ppwsz_extension,
    ];
    for &p in &outs {
        if !p.is_null() {
            if !writable(p) {
                return E_INVALIDARG;
            }
            p.write_unaligned(ptr::null_mut());
        }
    }
    let path = match read_wide_str(pwsz_file_path) {
        Ok(s) if !s.is_empty() => s,
        _ => return E_INVALIDARG,
    };
    let (pri, sub, desc, fname, ext) = compute_file_info(&path);
    let vals = [pri, sub, desc, fname, ext];
    let mut allocated: [LPWSTR; 5] = [ptr::null_mut(); 5];
    for i in 0..5 {
        if !outs[i].is_null() {
            match alloc_wide(&vals[i]) {
                Ok(p) => allocated[i] = p,
                Err(hr) => {
                    for p in allocated {
                        if !p.is_null() {
                            CoTaskMemFree(p.cast());
                        }
                    }
                    return hr;
                }
            }
        }
    }
    for i in 0..5 {
        if !outs[i].is_null() {
            outs[i].write_unaligned(allocated[i]);
        }
    }
    S_OK
}

fn sanitize_filename_component(raw: &str) -> String {
    let base = file_basename(raw).trim();
    let mut out = String::with_capacity(base.len());
    for ch in base.chars() {
        if ch.is_control() || matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_matches([' ', '.']);
    trimmed.to_owned()
}

pub unsafe extern "win64" fn MimeOleGenerateFileName(
    psz_content_type: LPCSTR,
    psz_suggest: LPCSTR,
    psz_default_ext: LPCSTR,
    ppsz_file_name: *mut LPSTR,
) -> HRESULT {
    static NEXT_ATT: AtomicU32 = AtomicU32::new(1);
    if !writable(ppsz_file_name) {
        return E_INVALIDARG;
    }
    ppsz_file_name.write_unaligned(ptr::null_mut());

    let suggest = if psz_suggest.is_null() {
        String::new()
    } else {
        match read_ansi_str(psz_suggest) {
            Ok(s) => sanitize_filename_component(&s),
            Err(hr) => return hr,
        }
    };
    let ct_ext = if psz_content_type.is_null() {
        None
    } else {
        match read_ansi_str(psz_content_type) {
            Ok(s) => lookup_ext_for_content_type(&s),
            Err(hr) => return hr,
        }
    };
    let def_ext = if psz_default_ext.is_null() {
        None
    } else {
        match read_ansi_str(psz_default_ext) {
            Ok(s) => {
                let s = s.trim();
                if s.is_empty() {
                    None
                } else if s.starts_with('.') {
                    Some(s.to_owned())
                } else {
                    Some(format!(".{s}"))
                }
            }
            Err(hr) => return hr,
        }
    };

    let fallback_ext = ct_ext.or(def_ext).unwrap_or_else(|| ".dat".to_owned());
    let name = if suggest.is_empty() {
        let id = NEXT_ATT.fetch_add(1, Ordering::Relaxed);
        format!("ATT{id:05}{fallback_ext}")
    } else if file_extension(&suggest).is_some() {
        suggest
    } else {
        format!("{suggest}{fallback_ext}")
    };

    match alloc_ansi(&name) {
        Ok(p) => {
            ppsz_file_name.write_unaligned(p);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// 4. MimeOleOpenFileStream (guest VFS IStream)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MimeOleOpenFileStream(
    psz_file_path: LPCSTR,
    dw_creation_distribution: DWORD,
    dw_access: DWORD,
    pp_stream: *mut LPVOID,
) -> HRESULT {
    if !writable(pp_stream) {
        return E_INVALIDARG;
    }
    pp_stream.write_unaligned(ptr::null_mut());
    let path = match read_ansi_str(psz_file_path) {
        Ok(s) if !s.is_empty() => s,
        _ => return E_INVALIDARG,
    };
    let wide = strings::to_wide_z(&path);

    const CREATE_NEW: DWORD = 1;
    const CREATE_ALWAYS: DWORD = 2;
    const OPEN_EXISTING: DWORD = 3;
    const OPEN_ALWAYS: DWORD = 4;
    const TRUNCATE_EXISTING: DWORD = 5;
    const GENERIC_WRITE: DWORD = 0x4000_0000;
    const GENERIC_READ: DWORD = 0x8000_0000;
    const STGM_READ: u32 = 0x0000_0000;
    const STGM_WRITE: u32 = 0x0000_0001;
    const STGM_READWRITE: u32 = 0x0000_0002;
    const STGM_SHARE_DENY_NONE: u32 = 0x0000_0040;
    const STGM_CREATE: u32 = 0x0000_1000;

    let access_mode = match (dw_access & GENERIC_READ != 0, dw_access & GENERIC_WRITE != 0) {
        (true, true) => STGM_READWRITE,
        (false, true) => STGM_WRITE,
        (true, false) => STGM_READ,
        (false, false) => dw_access & 0x3,
    } | STGM_SHARE_DENY_NONE;

    match dw_creation_distribution {
        CREATE_NEW => SHCreateStreamOnFileEx(wide.as_ptr(), access_mode, 0x80, TRUE, ptr::null_mut(), pp_stream),
        CREATE_ALWAYS => SHCreateStreamOnFileEx(
            wide.as_ptr(),
            access_mode | STGM_CREATE,
            0x80,
            TRUE,
            ptr::null_mut(),
            pp_stream,
        ),
        OPEN_EXISTING => SHCreateStreamOnFileEx(wide.as_ptr(), access_mode, 0x80, FALSE, ptr::null_mut(), pp_stream),
        OPEN_ALWAYS => {
            let hr = SHCreateStreamOnFileEx(wide.as_ptr(), access_mode, 0x80, FALSE, ptr::null_mut(), pp_stream);
            if hr >= 0 {
                hr
            } else {
                SHCreateStreamOnFileEx(wide.as_ptr(), access_mode, 0x80, TRUE, ptr::null_mut(), pp_stream)
            }
        }
        TRUNCATE_EXISTING => {
            let probe = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                1,
                ptr::null_mut(),
                OPEN_EXISTING,
                0x80,
                ptr::null_mut(),
            );
            if probe == INVALID_HANDLE_VALUE {
                let code = crate::teb::last_error();
                return (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT;
            }
            CloseHandle(probe);
            SHCreateStreamOnFileEx(
                wide.as_ptr(),
                access_mode | STGM_CREATE,
                0x80,
                FALSE,
                ptr::null_mut(),
                pp_stream,
            )
        }
        _ => E_INVALIDARG,
    }
}

// ---------------------------------------------------------------------------
// 5. MimeOleParseRfc822Address / MimeOleParseRfc822AddressW
// ---------------------------------------------------------------------------

struct ParsedAddress {
    friendly: Option<String>,
    email: String,
}

fn split_rfc822_items(input: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut comment_depth = 0u32;
    let mut angle_depth = 0u32;
    let mut in_group = false;

    for ch in input.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && (in_quotes || comment_depth > 0) {
            cur.push(ch);
            escaped = true;
            continue;
        }
        if comment_depth > 0 {
            cur.push(ch);
            if ch == '(' {
                comment_depth += 1;
            } else if ch == ')' {
                comment_depth -= 1;
            }
            continue;
        }
        if in_quotes {
            cur.push(ch);
            if ch == '"' {
                in_quotes = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_quotes = true;
                cur.push(ch);
            }
            '(' => {
                comment_depth += 1;
                cur.push(ch);
            }
            '<' => {
                angle_depth += 1;
                cur.push(ch);
            }
            '>' => {
                angle_depth = angle_depth.saturating_sub(1);
                cur.push(ch);
            }
            ':' if angle_depth == 0 => {
                // Group syntax `group-name: a@b, c@d;` -> discard group label.
                in_group = true;
                cur.clear();
            }
            ';' if angle_depth == 0 && in_group => {
                in_group = false;
                let t = cur.trim();
                if !t.is_empty() {
                    items.push(t.to_owned());
                }
                cur.clear();
            }
            ',' if angle_depth == 0 => {
                let t = cur.trim();
                if !t.is_empty() {
                    items.push(t.to_owned());
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let t = cur.trim();
    if !t.is_empty() {
        items.push(t.to_owned());
    }
    items
}

fn unquote_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let mut out = String::with_capacity(trimmed.len() - 2);
        let mut esc = false;
        for ch in trimmed[1..trimmed.len() - 1].chars() {
            if esc {
                out.push(ch);
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        trimmed.to_owned()
    }
}

fn strip_comments_and_extract(raw: &str) -> (String, Option<String>) {
    let mut main = String::new();
    let mut comment = String::new();
    let mut in_quotes = false;
    let mut esc = false;
    let mut depth = 0u32;

    for ch in raw.chars() {
        if esc {
            if depth > 0 {
                comment.push(ch);
            } else {
                main.push(ch);
            }
            esc = false;
            continue;
        }
        if ch == '\\' && (in_quotes || depth > 0) {
            if depth > 0 {
                esc = true;
            } else {
                main.push(ch);
                esc = true;
            }
            continue;
        }
        if depth > 0 {
            if ch == '(' {
                depth += 1;
                comment.push(ch);
            } else if ch == ')' {
                depth -= 1;
                if depth > 0 {
                    comment.push(ch);
                }
            } else {
                comment.push(ch);
            }
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            main.push(ch);
        } else if ch == '(' && !in_quotes {
            depth = 1;
            if !comment.is_empty() {
                comment.push(' ');
            }
        } else {
            main.push(ch);
        }
    }
    let c = comment.trim();
    (main.trim().to_owned(), (!c.is_empty()).then(|| c.to_owned()))
}

fn parse_single_rfc822(item: &str) -> Option<ParsedAddress> {
    let (cleaned, comment) = strip_comments_and_extract(item);
    if cleaned.is_empty() {
        return None;
    }
    // Look for unquoted `<addr>`.
    let mut in_quotes = false;
    let mut esc = false;
    let mut open_idx = None;
    let mut close_idx = None;
    for (idx, ch) in cleaned.char_indices() {
        if esc {
            esc = false;
            continue;
        }
        if ch == '\\' && in_quotes {
            esc = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if !in_quotes && ch == '<' && open_idx.is_none() {
            open_idx = Some(idx);
        } else if !in_quotes && ch == '>' && open_idx.is_some() {
            close_idx = Some(idx);
            break;
        }
    }
    if let (Some(lo), Some(hi)) = (open_idx, close_idx) {
        let email = cleaned[lo + 1..hi].trim();
        if email.is_empty() {
            return None;
        }
        let before = unquote_display(&cleaned[..lo]);
        let friendly = if !before.is_empty() {
            Some(before)
        } else {
            comment
        };
        return Some(ParsedAddress {
            friendly,
            email: email.to_owned(),
        });
    }
    let email = cleaned.trim();
    if email.is_empty() {
        return None;
    }
    Some(ParsedAddress {
        friendly: comment,
        email: email.to_owned(),
    })
}

unsafe fn parse_rfc822_impl(
    dw_adr_type: DWORD,
    iet_encoding: DWORD,
    input: &str,
    p_list: *mut ADDRESSLIST,
    wide_friendly: bool,
) -> HRESULT {
    if p_list.is_null() || inaccessible(p_list as usize, size_of::<ADDRESSLIST>(), true).is_some() {
        return E_INVALIDARG;
    }
    p_list.write_unaligned(ADDRESSLIST {
        cAdrs: 0,
        prgAdr: ptr::null_mut(),
    });
    let raw_items = split_rfc822_items(input);
    let mut parsed = Vec::new();
    for raw in raw_items {
        if parsed.len() >= MAX_ADDRESSES {
            return E_OUTOFMEMORY;
        }
        if let Some(addr) = parse_single_rfc822(&raw) {
            parsed.push(addr);
        }
    }
    if parsed.is_empty() {
        return S_OK;
    }
    let arr_bytes = match parsed.len().checked_mul(size_of::<ADDRESSPROPS>()) {
        Some(n) => n,
        None => return E_OUTOFMEMORY,
    };
    let arr = CoTaskMemAlloc(arr_bytes).cast::<ADDRESSPROPS>();
    if arr.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::write_bytes(arr.cast::<u8>(), 0, arr_bytes);

    for (i, addr) in parsed.iter().enumerate() {
        let email_ptr = match alloc_ansi(&addr.email) {
            Ok(p) => p,
            Err(hr) => {
                let mut partial = ADDRESSLIST {
                    cAdrs: i as ULONG,
                    prgAdr: arr,
                };
                alloc_free_address_list(ptr::null_mut(), &mut partial);
                return hr;
            }
        };
        let mut dw_props = IAP_ADRTYPE | IAP_EMAIL | IAP_ENCODING;
        let mut friendly_a: LPSTR = ptr::null_mut();
        let mut friendly_w: LPWSTR = ptr::null_mut();
        if let Some(ref f) = addr.friendly {
            match alloc_ansi(f) {
                Ok(p) => {
                    friendly_a = p;
                    dw_props |= IAP_FRIENDLY;
                }
                Err(hr) => {
                    CoTaskMemFree(email_ptr.cast());
                    let mut partial = ADDRESSLIST {
                        cAdrs: i as ULONG,
                        prgAdr: arr,
                    };
                    alloc_free_address_list(ptr::null_mut(), &mut partial);
                    return hr;
                }
            }
            if wide_friendly {
                match alloc_wide(f) {
                    Ok(p) => {
                        friendly_w = p;
                        dw_props |= IAP_FRIENDLYW;
                    }
                    Err(hr) => {
                        CoTaskMemFree(email_ptr.cast());
                        CoTaskMemFree(friendly_a.cast());
                        let mut partial = ADDRESSLIST {
                            cAdrs: i as ULONG,
                            prgAdr: arr,
                        };
                        alloc_free_address_list(ptr::null_mut(), &mut partial);
                        return hr;
                    }
                }
            }
        }
        arr.add(i).write_unaligned(ADDRESSPROPS {
            dwProps: dw_props,
            hAddress: ptr::null_mut(),
            ietFriendly: iet_encoding,
            hCharset: ptr::null_mut(),
            dwAdrType: dw_adr_type,
            pszFriendly: friendly_a,
            pwszReserved: friendly_w,
            pszEmail: email_ptr,
            certstate: CERTIFICATE_OK,
            tbSigning: THUMBBLOB {
                cbSize: 0,
                pBlobData: ptr::null_mut(),
            },
            tbEncryption: THUMBBLOB {
                cbSize: 0,
                pBlobData: ptr::null_mut(),
            },
            dwCookie: 0,
            dwReserved1: 0,
            dwReserved2: 0,
        });
    }
    p_list.write_unaligned(ADDRESSLIST {
        cAdrs: parsed.len() as ULONG,
        prgAdr: arr,
    });
    S_OK
}

pub unsafe extern "win64" fn MimeOleParseRfc822Address(
    dw_adr_type: DWORD,
    iet_encoding: DWORD,
    psz_rfc822_adr: LPCSTR,
    p_list: *mut ADDRESSLIST,
) -> HRESULT {
    let input = match read_ansi_str(psz_rfc822_adr) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    parse_rfc822_impl(dw_adr_type, iet_encoding, &input, p_list, false)
}

pub unsafe extern "win64" fn MimeOleParseRfc822AddressW(
    dw_adr_type: DWORD,
    iet_encoding: DWORD,
    pwsz_rfc822_adr: LPCWSTR,
    p_list: *mut ADDRESSLIST,
) -> HRESULT {
    let input = match read_wide_str(pwsz_rfc822_adr) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    parse_rfc822_impl(dw_adr_type, iet_encoding, &input, p_list, true)
}

// ---------------------------------------------------------------------------
// 6. MimeOleConvertEnrichedToHTML (RFC 1896 text/enriched -> HTML)
// ---------------------------------------------------------------------------

pub(super) unsafe fn read_all_stream(src: LPVOID, limit: usize) -> Result<Vec<u8>, HRESULT> {
    if src.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let hr = stream::call(
            src,
            3, // ISequentialStream::Read
            &[
                chunk.as_mut_ptr() as u64,
                chunk.len() as u64,
                ptr::addr_of_mut!(read) as u64,
            ],
        );
        if hr < 0 {
            return Err(hr);
        }
        let n = read as usize;
        if n > chunk.len() {
            return Err(stream::STG_E_READFAULT);
        }
        if data.len().saturating_add(n) > limit {
            return Err(E_OUTOFMEMORY);
        }
        data.try_reserve(n).map_err(|_| E_OUTOFMEMORY)?;
        data.extend_from_slice(&chunk[..n]);
        if n == 0 || hr == S_FALSE {
            break;
        }
    }
    Ok(data)
}

fn push_html_escaped(out: &mut String, ch: char) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '"' => out.push_str("&quot;"),
        _ => out.push(ch),
    }
}

fn enriched_to_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 32);
    out.push_str("<html><body>");
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut nofill_depth = 0u32;
    let mut param_depth = 0u32;
    let mut pending_cmd: Option<String> = None;
    let mut param_buf = String::new();

    while i < chars.len() {
        let ch = chars[i];
        if ch == '<' {
            if i + 1 < chars.len() && chars[i + 1] == '<' {
                if param_depth > 0 {
                    param_buf.push('<');
                } else {
                    out.push_str("&lt;");
                }
                i += 2;
                continue;
            }
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '>') {
                let raw_tag: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                i += rel_end + 2;
                let tag = raw_tag.trim().to_ascii_lowercase();
                if tag == "param" {
                    param_depth += 1;
                    param_buf.clear();
                    continue;
                }
                if tag == "/param" {
                    if param_depth > 0 {
                        param_depth -= 1;
                        if param_depth == 0 {
                            if let Some(cmd) = pending_cmd.take() {
                                let val = param_buf.trim();
                                let safe: String = val
                                    .chars()
                                    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '#' | ',' | ' ' | '-' | '_'))
                                    .collect();
                                match cmd.as_str() {
                                    "color" => out.push_str(&format!("<font color=\"{safe}\">")),
                                    "fontfamily" => {
                                        out.push_str(&format!("<font face=\"{safe}\">"))
                                    }
                                    _ => {}
                                }
                            }
                            param_buf.clear();
                        }
                    }
                    continue;
                }
                if param_depth > 0 {
                    continue;
                }
                match tag.as_str() {
                    "bold" => out.push_str("<b>"),
                    "/bold" => out.push_str("</b>"),
                    "italic" => out.push_str("<i>"),
                    "/italic" => out.push_str("</i>"),
                    "underline" => out.push_str("<u>"),
                    "/underline" => out.push_str("</u>"),
                    "fixed" => out.push_str("<tt>"),
                    "/fixed" => out.push_str("</tt>"),
                    "smaller" => out.push_str("<small>"),
                    "/smaller" => out.push_str("</small>"),
                    "bigger" => out.push_str("<big>"),
                    "/bigger" => out.push_str("</big>"),
                    "center" => out.push_str("<div align=\"center\">"),
                    "/center" => out.push_str("</div>"),
                    "flushleft" => out.push_str("<div align=\"left\">"),
                    "/flushleft" => out.push_str("</div>"),
                    "flushright" => out.push_str("<div align=\"right\">"),
                    "/flushright" => out.push_str("</div>"),
                    "indent" | "indentright" | "excerpt" => out.push_str("<blockquote>"),
                    "/indent" | "/indentright" | "/excerpt" => out.push_str("</blockquote>"),
                    "nofill" => {
                        if nofill_depth == 0 {
                            out.push_str("<pre>");
                        }
                        nofill_depth += 1;
                    }
                    "/nofill" => {
                        if nofill_depth > 0 {
                            nofill_depth -= 1;
                            if nofill_depth == 0 {
                                out.push_str("</pre>");
                            }
                        }
                    }
                    "color" | "fontfamily" => {
                        pending_cmd = Some(tag);
                    }
                    "/color" | "/fontfamily" => {
                        pending_cmd = None;
                        out.push_str("</font>");
                    }
                    _ => {}
                }
                continue;
            }
        }
        if param_depth > 0 {
            param_buf.push(ch);
            i += 1;
            continue;
        }
        if ch == '\r' || ch == '\n' {
            let mut newlines = 0usize;
            while i < chars.len() && (chars[i] == '\r' || chars[i] == '\n') {
                if chars[i] == '\r' && i + 1 < chars.len() && chars[i + 1] == '\n' {
                    i += 2;
                } else {
                    i += 1;
                }
                newlines += 1;
            }
            if nofill_depth > 0 {
                for _ in 0..newlines {
                    out.push('\n');
                }
            } else if newlines == 1 {
                out.push(' ');
            } else {
                for _ in 1..newlines {
                    out.push_str("<br>");
                }
            }
            continue;
        }
        push_html_escaped(&mut out, ch);
        i += 1;
    }
    out.push_str("</body></html>");
    out
}

pub unsafe extern "win64" fn MimeOleConvertEnrichedToHTML(
    codepage: CODEPAGEID,
    p_in: LPVOID,
    p_out: LPVOID,
) -> HRESULT {
    if p_in.is_null() || p_out.is_null() {
        return E_INVALIDARG;
    }
    let raw = match read_all_stream(p_in, MAX_STREAM_BYTES) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let text = match codepage {
        0 | 65001 => String::from_utf8_lossy(&raw).into_owned(),
        28591 => raw.iter().copied().map(char::from).collect(),
        cp => headers::decode_text(&raw, cp).unwrap_or_else(|_| String::from_utf8_lossy(&raw).into_owned()),
    };
    let html = enriched_to_html(&text);
    let hr = stream::write(p_out, html.as_bytes());
    if hr < 0 {
        hr
    } else {
        S_OK
    }
}

// ---------------------------------------------------------------------------
// 7. MimeOleGetRelatedSection
// ---------------------------------------------------------------------------

unsafe fn tree_get_body(tree: LPVOID, location: DWORD, pivot: HBODY) -> Result<HBODY, HRESULT> {
    let mut out: HBODY = ptr::null_mut();
    // IMimeMessageTree::GetBody is vtable slot 19.
    let hr = stream::call(
        tree,
        19,
        &[location as u64, pivot as u64, ptr::addr_of_mut!(out) as u64],
    );
    if hr < 0 {
        Err(hr)
    } else {
        Ok(out)
    }
}

unsafe fn tree_is_content_type(tree: LPVOID, body: HBODY, pri: &[u8], sub: &[u8]) -> HRESULT {
    // IMimeMessageTree::IsContentType is vtable slot 31.
    stream::call(
        tree,
        31,
        &[body as u64, pri.as_ptr() as u64, sub.as_ptr() as u64],
    )
}

pub unsafe extern "win64" fn MimeOleGetRelatedSection(
    p_tree: LPVOID,
    f_create: u8,
    ph_related: *mut HBODY,
    pf_multiple: *mut u8,
) -> HRESULT {
    if p_tree.is_null() || !writable(ph_related) {
        return E_INVALIDARG;
    }
    ph_related.write_unaligned(ptr::null_mut());
    if !pf_multiple.is_null() {
        if !writable(pf_multiple) {
            return E_INVALIDARG;
        }
        pf_multiple.write_unaligned(0);
    }
    let root = match tree_get_body(p_tree, IBL_ROOT, ptr::null_mut()) {
        Ok(h) if !h.is_null() => h,
        Ok(_) => return MIME_E_NOT_FOUND,
        Err(hr) => return hr,
    };

    let mut stack = vec![root];
    let mut visited = 0usize;
    let mut first_related: Option<HBODY> = None;
    let mut multiple = false;

    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > 1024 {
            break;
        }
        if tree_is_content_type(p_tree, cur, b"multipart\0", b"related\0") == S_OK {
            if first_related.is_none() {
                first_related = Some(cur);
            } else {
                multiple = true;
            }
        }
        if let Ok(mut child) = tree_get_body(p_tree, IBL_FIRST, cur) {
            let mut siblings = Vec::new();
            while !child.is_null() && siblings.len() < 256 {
                siblings.push(child);
                match tree_get_body(p_tree, IBL_NEXT, child) {
                    Ok(next) => child = next,
                    Err(_) => break,
                }
            }
            for s in siblings.into_iter().rev() {
                stack.push(s);
            }
        }
    }

    if let Some(found) = first_related {
        ph_related.write_unaligned(found);
        if !pf_multiple.is_null() {
            pf_multiple.write_unaligned(u8::from(multiple));
        }
        S_OK
    } else if f_create != 0 {
        E_NOTIMPL
    } else {
        MIME_E_NOT_FOUND
    }
}

// ---------------------------------------------------------------------------
// 8. MimeOleStripHeaders
// ---------------------------------------------------------------------------

fn strip_and_add_rfc2822_headers(raw: &[u8], delete_name: Option<&str>, add_header: Option<&str>) -> Vec<u8> {
    // Split header block from body at CRLFCRLF or LFLF.
    let (hdr_bytes, sep, body_bytes) = if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        (&raw[..pos + 2], &b"\r\n"[..], &raw[pos + 4..])
    } else if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
        (&raw[..pos + 1], &b"\n"[..], &raw[pos + 2..])
    } else {
        (raw, &b""[..], &b""[..])
    };

    let targets: Vec<&str> = delete_name
        .map(|s| {
            s.split([';', ','])
                .map(|part| part.trim().trim_end_matches(':'))
                .filter(|part| !part.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let mut out = Vec::with_capacity(raw.len() + add_header.map_or(0, |h| h.len() + 4));
    let mut dropping = false;
    for line in hdr_bytes.split_inclusive(|&b| b == b'\n') {
        let is_continuation = line.starts_with(b" ") || line.starts_with(b"\t");
        if is_continuation {
            if !dropping {
                out.extend_from_slice(line);
            }
            continue;
        }
        let header_name = line
            .iter()
            .position(|&b| b == b':')
            .and_then(|colon| std::str::from_utf8(&line[..colon]).ok())
            .map(str::trim);
        dropping = header_name.is_some_and(|name| {
            targets
                .iter()
                .any(|target| name.eq_ignore_ascii_case(target))
        });
        if !dropping {
            out.extend_from_slice(line);
        }
    }

    if let Some(add) = add_header {
        let trimmed = add.trim_end_matches(['\r', '\n']);
        if !trimmed.is_empty() {
            if !out.is_empty() && !out.ends_with(b"\n") {
                out.extend_from_slice(b"\r\n");
            }
            out.extend_from_slice(trimmed.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
    }
    out.extend_from_slice(sep);
    out.extend_from_slice(body_bytes);
    out
}

pub unsafe extern "win64" fn MimeOleStripHeaders(
    p_message: LPVOID,
    h_body: HBODY,
    psz_name_delete: LPCSTR,
    psz_header_add: LPCSTR,
    pp_stream: *mut LPVOID,
) -> HRESULT {
    if p_message.is_null() || !writable(pp_stream) {
        return E_INVALIDARG;
    }
    pp_stream.write_unaligned(ptr::null_mut());
    let delete_name = if psz_name_delete.is_null() {
        None
    } else {
        match read_ansi_str(psz_name_delete) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    let add_header = if psz_header_add.is_null() {
        None
    } else {
        match read_ansi_str(psz_header_add) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };

    // Retrieve raw source stream: IMimeMessageTree::GetMessageSource (slot 9) for root/null,
    // or BindToObject(h_body, IID_IMimeBody) + Save(stream, FALSE) for a specific body handle.
    let mut src_stream: LPVOID = ptr::null_mut();
    let root = tree_get_body(p_message, IBL_ROOT, ptr::null_mut()).unwrap_or(ptr::null_mut());
    if h_body.is_null() || h_body == root {
        let hr = stream::call(p_message, 9, &[ptr::addr_of_mut!(src_stream) as u64, 0]);
        if hr < 0 {
            return hr;
        }
    } else {
        let mut body_obj: LPVOID = ptr::null_mut();
        let hr = stream::call(
            p_message,
            16, // IMimeMessageTree::BindToObject
            &[
                h_body as u64,
                &IID_IMimeBody as *const _ as u64,
                ptr::addr_of_mut!(body_obj) as u64,
            ],
        );
        if hr < 0 || body_obj.is_null() {
            return if hr < 0 { hr } else { MIME_E_NOT_FOUND };
        }
        let tmp = memory_stream(&[]);
        if tmp.is_null() {
            com_call_release(body_obj);
            return E_OUTOFMEMORY;
        }
        // IPersistStreamInit::Save on IMimeBody is vtable slot 6.
        let save_hr = stream::call(body_obj, 6, &[tmp as u64, 0]);
        com_call_release(body_obj);
        if save_hr < 0 {
            com_call_release(tmp);
            return save_hr;
        }
        let _ = stream::seek(tmp, 0, 0);
        src_stream = tmp;
    }

    if src_stream.is_null() {
        return MIME_E_NO_DATA;
    }
    let _ = stream::seek(src_stream, 0, 0);
    let raw = match read_all_stream(src_stream, MAX_STREAM_BYTES) {
        Ok(b) => {
            com_call_release(src_stream);
            b
        }
        Err(hr) => {
            com_call_release(src_stream);
            return hr;
        }
    };

    let filtered = strip_and_add_rfc2822_headers(&raw, delete_name.as_deref(), add_header.as_deref());
    let out = memory_stream(&filtered);
    if out.is_null() {
        return E_OUTOFMEMORY;
    }
    pp_stream.write_unaligned(out);
    S_OK
}

// ---------------------------------------------------------------------------
// 9. MimeOleGetCertsFromThumbprints (caller-provided HCERTSTORE lookup)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MimeOleGetCertsFromThumbprints(
    rg_thumbprint: *const THUMBBLOB,
    p_results: *mut X509CERTRESULT,
    rgh_cert_store: *const LPVOID,
    c_cert_store: DWORD,
) -> HRESULT {
    if rg_thumbprint.is_null()
        || p_results.is_null()
        || inaccessible(p_results as usize, size_of::<X509CERTRESULT>(), false).is_some()
    {
        return E_INVALIDARG;
    }
    let res = p_results.read_unaligned();
    let count = res.cEntries as usize;
    if count == 0 {
        return S_OK;
    }
    if count > 4096
        || res.rgcs.is_null()
        || res.rgpCert.is_null()
        || inaccessible(rg_thumbprint as usize, count * size_of::<THUMBBLOB>(), false).is_some()
        || inaccessible(res.rgcs as usize, count * size_of::<DWORD>(), true).is_some()
        || inaccessible(res.rgpCert as usize, count * size_of::<LPVOID>(), true).is_some()
    {
        return E_INVALIDARG;
    }
    if c_cert_store > 0
        && (rgh_cert_store.is_null()
            || inaccessible(
                rgh_cert_store as usize,
                (c_cert_store as usize) * size_of::<LPVOID>(),
                false,
            )
            .is_some())
    {
        return E_INVALIDARG;
    }

    for i in 0..count {
        let blob = rg_thumbprint.add(i).read_unaligned();
        let mut found: LPVOID = ptr::null_mut();
        if blob.cbSize > 0 && !blob.pBlobData.is_null() {
            for s in 0..(c_cert_store as usize) {
                let store = rgh_cert_store.add(s).read_unaligned();
                if store.is_null() {
                    continue;
                }
                let cert = CertFindCertificateInStore(
                    store,
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    0,
                    CERT_FIND_SHA1_HASH,
                    ptr::addr_of!(blob).cast(),
                    ptr::null_mut(),
                );
                if !cert.is_null() {
                    found = cert;
                    break;
                }
            }
        }
        res.rgpCert.add(i).write_unaligned(found);
        res.rgcs.add(i).write_unaligned(if found.is_null() {
            CERTIFICATE_NOT_PRESENT
        } else {
            CERTIFICATE_OK
        });
    }
    S_OK
}

// ---------------------------------------------------------------------------
// 10. MimeOleUnEscapeStringInPlace
// ---------------------------------------------------------------------------

/// Removes backslash escapes (`\`) before `\`, `"`, `(`, and `)` in place,
/// shifting remaining bytes left and NUL-terminating the result.
///
/// Prototype from Microsoft Windows 10 SDK `10.0.16299.0/um/mimeole.idl:3476-3477`
/// (`MIMEOLEAPI MimeOleUnEscapeStringInPlace(_Inout_opt_ LPSTR pszIn);`) and
/// Microsoft Learn `MimeOleUnEscapeStringInPlace`.
pub unsafe extern "win64" fn MimeOleUnEscapeStringInPlace(psz_in: LPSTR) -> HRESULT {
    if psz_in.is_null() {
        return E_INVALIDARG;
    }
    let Ok(raw) = read_terminated_bytes::<1>(psz_in as usize, strings::DEFAULT_MAX_STR_LEN) else {
        return E_INVALIDARG;
    };
    if inaccessible(psz_in as usize, raw.len() + 1, true).is_some() {
        return E_INVALIDARG;
    }
    let mut write_idx = 0usize;
    let mut read_idx = 0usize;
    while read_idx < raw.len() {
        let b = raw[read_idx];
        if b == b'\\' && read_idx + 1 < raw.len() {
            let next = raw[read_idx + 1];
            if matches!(next, b'\\' | b'"' | b'(' | b')') {
                ptr::write_unaligned(psz_in.add(write_idx), next);
                write_idx += 1;
                read_idx += 2;
                continue;
            }
        }
        ptr::write_unaligned(psz_in.add(write_idx), b);
        write_idx += 1;
        read_idx += 1;
    }
    ptr::write_unaligned(psz_in.add(write_idx), 0);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mhtml_url_and_file_metadata_helpers_work_and_handle_unaligned() {
        unsafe {
            assert_eq!(GetDllMajorVersion(), 6);

            let mut root: LPSTR = ptr::null_mut();
            let mut body: LPSTR = ptr::null_mut();
            let mut url = *b"MHTML:file://C:/mail/msg.mht!cid:part1\0";
            assert_eq!(
                MimeOleParseMhtmlUrl(url.as_mut_ptr(), &mut root, &mut body),
                S_OK
            );
            assert_eq!(strings::from_ansi(root), "file://C:/mail/msg.mht");
            assert_eq!(strings::from_ansi(body), "cid:part1");
            CoTaskMemFree(root.cast());
            CoTaskMemFree(body.cast());

            let mut bad = *b"http://example.invalid/no-mhtml\0";
            assert_eq!(
                MimeOleParseMhtmlUrl(bad.as_mut_ptr(), &mut root, &mut body),
                E_INVALIDARG
            );

            let mut ext_buf = [0u8; 16];
            assert_eq!(
                MimeOleGetFileExtension(b"C:\\dir.v1\\report.pdf\0".as_ptr(), ext_buf.as_mut_ptr(), 16),
                S_OK
            );
            assert_eq!(strings::from_ansi(ext_buf.as_ptr()), ".pdf");
            assert_eq!(
                MimeOleGetFileExtension(b"C:\\dir.v1\\noext\0".as_ptr(), ext_buf.as_mut_ptr(), 16),
                MIME_E_NOT_FOUND
            );

            let mut ct: LPSTR = ptr::null_mut();
            let mut ext: LPSTR = ptr::null_mut();
            assert_eq!(MimeOleGetExtContentType(b"html\0".as_ptr(), &mut ct), S_OK);
            assert_eq!(strings::from_ansi(ct), "text/html");
            assert_eq!(MimeOleGetContentTypeExt(b"text/html; charset=utf-8\0".as_ptr(), &mut ext), S_OK);
            assert_eq!(strings::from_ansi(ext), ".htm");
            CoTaskMemFree(ct.cast());
            CoTaskMemFree(ext.cast());

            let mut path_a = *b"C:\\docs\\photo.png\0";
            let (mut p_ty, mut p_sub, mut p_desc, mut p_fn, mut p_ext) =
                (ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            assert_eq!(
                MimeOleGetFileInfo(
                    path_a.as_mut_ptr(),
                    &mut p_ty,
                    &mut p_sub,
                    &mut p_desc,
                    &mut p_fn,
                    &mut p_ext
                ),
                S_OK
            );
            assert_eq!(strings::from_ansi(p_ty), "image");
            assert_eq!(strings::from_ansi(p_sub), "png");
            assert_eq!(strings::from_ansi(p_fn), "photo.png");
            assert_eq!(strings::from_ansi(p_ext), ".png");
            for p in [p_ty, p_sub, p_desc, p_fn, p_ext] {
                CoTaskMemFree(p.cast());
            }

            let mut wide_raw = [0xAAu8; 64];
            let wide_unaligned = wide_raw.as_mut_ptr().add(1).cast::<u16>();
            strings::write_wide_z(wide_unaligned, 31, "C:\\mail\\note.txt");
            let mut w_ty: LPWSTR = ptr::null_mut();
            let mut w_ext: LPWSTR = ptr::null_mut();
            assert_eq!(
                MimeOleGetFileInfoW(
                    wide_unaligned,
                    &mut w_ty,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut w_ext
                ),
                S_OK
            );
            assert_eq!(strings::from_wide(w_ty), "text");
            assert_eq!(strings::from_wide(w_ext), ".txt");
            CoTaskMemFree(w_ty.cast());
            CoTaskMemFree(w_ext.cast());

            let mut gen: LPSTR = ptr::null_mut();
            assert_eq!(
                MimeOleGenerateFileName(b"text/plain\0".as_ptr(), b"bad:name\0".as_ptr(), ptr::null(), &mut gen),
                S_OK
            );
            assert_eq!(strings::from_ansi(gen), "bad_name.txt");
            CoTaskMemFree(gen.cast());
        }
    }

    #[test]
    fn rfc822_address_parser_and_enriched_html_and_strip_headers() {
        unsafe {
            let mut list = ADDRESSLIST {
                cAdrs: 0,
                prgAdr: ptr::null_mut(),
            };
            let input = b"\"Alice, A.\" <alice@example.invalid>, bob@example.invalid (Bob B.)\0";
            assert_eq!(MimeOleParseRfc822Address(2, 0, input.as_ptr(), &mut list), S_OK);
            assert_eq!(list.cAdrs, 2);
            let a0 = list.prgAdr.read_unaligned();
            let a1 = list.prgAdr.add(1).read_unaligned();
            assert_eq!(strings::from_ansi(a0.pszFriendly), "Alice, A.");
            assert_eq!(strings::from_ansi(a0.pszEmail), "alice@example.invalid");
            assert_eq!(strings::from_ansi(a1.pszFriendly), "Bob B.");
            assert_eq!(strings::from_ansi(a1.pszEmail), "bob@example.invalid");
            assert_eq!(alloc_free_address_list(ptr::null_mut(), &mut list), S_OK);
            assert_eq!(list.cAdrs, 0);
            assert!(list.prgAdr.is_null());

            let wide_in = strings::to_wide_z("Carol <carol@example.invalid>");
            assert_eq!(MimeOleParseRfc822AddressW(1, 0, wide_in.as_ptr(), &mut list), S_OK);
            assert_eq!(list.cAdrs, 1);
            let c0 = list.prgAdr.read_unaligned();
            assert_eq!(strings::from_wide(c0.pwszReserved), "Carol");
            assert_eq!(strings::from_ansi(c0.pszEmail), "carol@example.invalid");
            assert_eq!(alloc_free_address_list(ptr::null_mut(), &mut list), S_OK);

            let enriched = b"<bold>Hello</bold> <<world>\r\nline2\r\n\r\npara2";
            let src = memory_stream(enriched);
            let dst = memory_stream(&[]);
            assert_eq!(MimeOleConvertEnrichedToHTML(65001, src, dst), S_OK);
            let _ = stream::seek(dst, 0, 0);
            let html = String::from_utf8(read_all_stream(dst, 4096).unwrap()).unwrap();
            assert_eq!(html, "<html><body><b>Hello</b> &lt;world&gt; line2<br>para2</body></html>");
            com_call_release(src);
            com_call_release(dst);

            let stripped = strip_and_add_rfc2822_headers(
                b"From: a@b\r\nX-Secret: line1\r\n folded\r\nSubject: Hi\r\n\r\nBody",
                Some("x-secret"),
                Some("X-Added: yes"),
            );
            assert_eq!(
                stripped,
                b"From: a@b\r\nSubject: Hi\r\nX-Added: yes\r\n\r\nBody"
            );

            // End-to-end MimeOleGetRelatedSection + MimeOleStripHeaders on IMimeMessage.
            let raw_msg = concat!(
                "From: sender@example.invalid\r\n",
                "X-Drop: secret\r\n",
                "MIME-Version: 1.0\r\n",
                "Content-Type: multipart/related; boundary=\"relb\"\r\n",
                "\r\n",
                "--relb\r\n",
                "Content-Type: text/html\r\n",
                "\r\n",
                "<b>Hi</b>\r\n",
                "--relb--\r\n"
            );
            let mut msg: LPVOID = ptr::null_mut();
            assert_eq!(MimeOleCreateMessage(ptr::null_mut(), &mut msg), S_OK);
            let msg_src = memory_stream(raw_msg.as_bytes());
            // IPersistStreamInit::Load is slot 5.
            assert_eq!(stream::call(msg, 5, &[msg_src as u64]), S_OK);
            com_call_release(msg_src);

            let mut rel: HBODY = ptr::null_mut();
            let mut mult: u8 = 9;
            assert_eq!(MimeOleGetRelatedSection(msg, 0, &mut rel, &mut mult), S_OK);
            assert!(!rel.is_null());
            assert_eq!(mult, 0);

            let mut stripped_stream: LPVOID = ptr::null_mut();
            assert_eq!(
                MimeOleStripHeaders(
                    msg,
                    ptr::null_mut(),
                    b"X-Drop\0".as_ptr(),
                    b"X-Keep: ok\0".as_ptr(),
                    &mut stripped_stream
                ),
                S_OK
            );
            let out_bytes = read_all_stream(stripped_stream, 8192).unwrap();
            let out_str = String::from_utf8_lossy(&out_bytes);
            assert!(!out_str.contains("X-Drop"));
            assert!(out_str.contains("X-Keep: ok"));
            com_call_release(stripped_stream);
            com_call_release(msg);

            // MimeOleGetCertsFromThumbprints against empty store reports CERTIFICATE_NOT_PRESENT.
            let mut hash_bytes = [0x11u8; 20];
            let blob = THUMBBLOB {
                cbSize: 20,
                pBlobData: hash_bytes.as_mut_ptr(),
            };
            let mut cs = [99u32; 1];
            let mut certs = [0x1234usize as LPVOID; 1];
            let mut res = X509CERTRESULT {
                cEntries: 1,
                rgcs: cs.as_mut_ptr(),
                rgpCert: certs.as_mut_ptr(),
            };
            assert_eq!(
                MimeOleGetCertsFromThumbprints(&blob, &mut res, ptr::null(), 0),
                S_OK
            );
            assert_eq!(cs[0], CERTIFICATE_NOT_PRESENT);
            assert!(certs[0].is_null());

            // MimeOleUnEscapeStringInPlace
            assert_eq!(MimeOleUnEscapeStringInPlace(ptr::null_mut()), E_INVALIDARG);
            let mut esc = b"\\\"Alice \\(A\\)\\\\B\\\"\\x\\\0".to_vec();
            assert_eq!(MimeOleUnEscapeStringInPlace(esc.as_mut_ptr()), S_OK);
            assert_eq!(strings::from_ansi(esc.as_ptr()), "\"Alice (A)\\B\"\\x\\");

            let mut empty = [0u8; 1];
            assert_eq!(MimeOleUnEscapeStringInPlace(empty.as_mut_ptr()), S_OK);
            assert_eq!(empty[0], 0);
        }
    }
}
