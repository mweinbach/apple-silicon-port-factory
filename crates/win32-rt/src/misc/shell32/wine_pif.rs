//! Win32 PIF property manager, named extension blocks. Layout from
//! Wine 12.0-rc2 programs/winevdm/winevdm.c, Copyright 2003 Alexandre
//! Julliard, LGPL-2.1-or-later. The SDK PifMgr_* contracts define the
//! opaque property handle, cached updates, discard and enumeration.
//!
//! Parsing does not launch an application. Only a newly created guest
//! .pif can be saved. No existing file is rewritten on close.
use super::{
    notify, shell_item_parent_win_path,
    wine_dialog::read_text,
    wine_link,
    wine_paths::{readable, valid_mutation_path, writable},
};
use crate::teb::set_last_error;
use crate::types::*;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

const STANDARD: usize = 0x171;
const RECORD: usize = 22;
const LIMIT: usize = 0x7fff;
const PIFEX: &[u8] = b"MICROSOFT PIFEX";
const INVALID: DWORD = err::ERROR_INVALID_PARAMETER;
const BAD: DWORD = err::ERROR_INVALID_DATA;
const DENIED: DWORD = err::ERROR_ACCESS_DENIED;
const UNSUPPORTED: DWORD = err::ERROR_NOT_SUPPORTED;

#[derive(Clone)]
struct Block {
    name: Vec<u8>,
    bytes: Vec<u8>,
}

struct Properties {
    file: String,
    blocks: Vec<Block>,
    exists: bool,
    dirty: bool,
}

static NEXT: AtomicUsize = AtomicUsize::new(0x5049_4600_0000_0001);
static OPEN: Mutex<BTreeMap<usize, Properties>> = Mutex::new(BTreeMap::new());

fn fail<T>(error: DWORD, result: T) -> T {
    set_last_error(error);
    result
}

fn parse(input: &[u8]) -> Result<Vec<Block>, DWORD> {
    if input.len() < STANDARD || input.len() > LIMIT {
        return Err(BAD);
    }
    let mut result = vec![Block {
        name: PIFEX.to_vec(),
        bytes: input[..STANDARD].to_vec(),
    }];
    if input.len() == STANDARD {
        return Ok(result);
    }
    let mut pos = STANDARD;
    let mut used = vec![false; input.len()];
    used[..STANDARD].fill(true);
    loop {
        let head = input.get(pos..pos + RECORD).ok_or(BAD)?;
        let mark = used.get_mut(pos..pos + RECORD).ok_or(BAD)?;
        if mark.contains(&true) {
            return Err(BAD);
        }
        mark.fill(true);
        let len = head[..16].iter().position(|b| *b == 0).unwrap_or(16);
        let name = &head[..len];
        let word = |offset| u16::from_le_bytes([head[offset], head[offset + 1]]) as usize;
        let next = word(16);
        let start = word(18);
        let size = word(20);
        if pos == STANDARD {
            if name != PIFEX || start != 0 || size != STANDARD {
                return Err(BAD);
            }
        } else if !name.is_empty() {
            if size == 0
                || result
                    .iter()
                    .any(|entry| entry.name.eq_ignore_ascii_case(name))
            {
                return Err(BAD);
            }
            let range = used.get_mut(start..start + size).ok_or(BAD)?;
            if range.contains(&true) {
                return Err(BAD);
            }
            range.fill(true);
            result.push(Block {
                name: name.to_vec(),
                bytes: input[start..start + size].to_vec(),
            });
        }
        if next == 0xffff {
            break;
        }
        pos = next;
    }
    Ok(result)
}

fn encode(blocks: &[Block]) -> Result<Vec<u8>, DWORD> {
    let Some(base) = blocks.first() else {
        return Err(BAD);
    };
    if base.name != PIFEX || base.bytes.len() != STANDARD {
        return Err(BAD);
    }
    let mut data = base.bytes.clone();
    for (index, block) in blocks.iter().enumerate() {
        let start = data.len();
        let end = start + RECORD + if index == 0 { 0 } else { block.bytes.len() };
        if end > LIMIT || block.name.len() > 16 || block.name.is_empty() || block.bytes.is_empty() {
            return Err(BAD);
        }
        data.resize(start + 16, 0);
        data[start..start + block.name.len()].copy_from_slice(&block.name);
        let next = if index + 1 == blocks.len() {
            0xffff
        } else {
            end as u16
        };
        let offset = if index == 0 {
            0
        } else {
            (start + RECORD) as u16
        };
        data.extend(next.to_le_bytes());
        data.extend(offset.to_le_bytes());
        data.extend((block.bytes.len() as u16).to_le_bytes());
        if index != 0 {
            data.extend_from_slice(&block.bytes);
        }
    }
    Ok(data)
}

fn defaults(app: Option<&str>) -> Result<Vec<Block>, DWORD> {
    let mut primary = vec![0; STANDARD];
    if let Some(app) = app {
        if !app.is_ascii() || app.len() >= 63 {
            return Err(UNSUPPORTED);
        }
        let title = app.rsplit('\\').next().unwrap_or("").as_bytes();
        primary[2..32].fill(b' ');
        let len = title.len().min(30);
        primary[2..2 + len].copy_from_slice(&title[..len]);
        primary[0x24..0x24 + app.len()].copy_from_slice(app.as_bytes());
    }
    primary[1] = primary[2..].iter().fold(0u8, |a, b| a.wrapping_add(*b));
    Ok(vec![Block {
        name: PIFEX.to_vec(),
        bytes: primary,
    }])
}

unsafe fn open(app: LPCWSTR, pif: LPCWSTR, inf: UINT, options: UINT) -> Result<Properties, DWORD> {
    if !matches!(inf, 0 | u32::MAX) {
        return Err(UNSUPPORTED);
    }
    // OPENPROPS_INHIBITPIF is ignored on NT.
    if options & !0x8000 != 0 || (app.is_null() && pif.is_null()) {
        return Err(INVALID);
    }
    let text = |p: LPCWSTR| -> Result<Option<String>, DWORD> {
        if p.is_null() {
            return Ok(None);
        }
        let value = read_text(p.cast(), true, 260)?.replace('/', "\\");
        if value.is_empty() || value.contains('%') || crate::path::is_unc_path(&value) {
            return Err(INVALID);
        }
        let value = crate::path::absolute(&value);
        if !valid_mutation_path(&value) || value.encode_utf16().count() >= 260 {
            return Err(INVALID);
        }
        Ok(Some(value))
    };
    let app = text(app)?;
    let file = if let Some(explicit) = text(pif)? {
        explicit
    } else {
        let mut name = app.clone().ok_or(INVALID)?;
        if let Some((before, ext)) = name.rsplit_once('.') {
            if !ext.contains('\\') {
                name.truncate(before.len());
            }
        }
        name.push_str(".pif");
        name
    };
    if !file.to_ascii_lowercase().ends_with(".pif") || file.encode_utf16().count() >= 260 {
        return Err(err::ERROR_INVALID_NAME);
    }
    let source = super::wine_inspect::read_guest_file(&file, LIMIT)?;
    let blocks = match &source {
        Some(data) => parse(data)?,
        None => defaults(app.as_deref())?,
    };
    Ok(Properties {
        file,
        blocks,
        exists: source.is_some(),
        dirty: false,
    })
}

pub unsafe extern "win64" fn PifMgr_OpenProperties(
    app: LPCWSTR,
    pif: LPCWSTR,
    inf: UINT,
    options: UINT,
) -> HANDLE {
    let properties = match open(app, pif, inf, options) {
        Ok(p) => p,
        Err(e) => return fail(e, NULL),
    };
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    if id == 0 || open.len() >= 1024 || open.contains_key(&id) {
        return fail(err::ERROR_TOO_MANY_OPEN_FILES, NULL);
    }
    open.insert(id, properties);
    id as HANDLE
}

unsafe fn group_name(group: LPCSTR) -> Result<Vec<u8>, DWORD> {
    if (group as usize) <= 0xffff {
        return Err(UNSUPPORTED);
    }
    let bytes = super::wine_paths::checked_units(group, 17)?;
    if !(1..=16).contains(&bytes.len()) {
        return Err(INVALID);
    }
    Ok(bytes)
}

pub unsafe extern "win64" fn PifMgr_GetProperties(
    handle: HANDLE,
    group: LPCSTR,
    output: *mut u8,
    bytes: i32,
    options: UINT,
) -> i32 {
    if bytes < 0 || options != 0 {
        return fail(INVALID, 0);
    }
    let open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(props) = open.get(&(handle as usize)) else {
        return fail(err::ERROR_INVALID_HANDLE, 0);
    };
    if group.is_null() {
        let Some(block) = props.blocks.get(bytes as usize) else {
            return 0;
        };
        if !writable(output, 16) {
            return fail(INVALID, 0);
        }
        let mut name = [0u8; 16];
        name[..block.name.len()].copy_from_slice(&block.name);
        output.cast::<[u8; 16]>().write_unaligned(name);
        return block.bytes.len() as i32;
    }
    let name = match group_name(group) {
        Ok(name) => name,
        Err(e) => return fail(e, 0),
    };
    let Some(block) = props
        .blocks
        .iter()
        .find(|b| b.name.eq_ignore_ascii_case(&name))
    else {
        return fail(err::ERROR_FILE_NOT_FOUND, 0);
    };
    let len = block.bytes.len();
    if bytes > 0 {
        if (bytes as usize) < len {
            return fail(err::ERROR_INSUFFICIENT_BUFFER, 0);
        }
        if !writable(output, len) {
            return fail(INVALID, 0);
        }
        std::ptr::copy_nonoverlapping(block.bytes.as_ptr(), output, len);
    }
    len as i32
}

pub unsafe extern "win64" fn PifMgr_SetProperties(
    handle: HANDLE,
    group: LPCSTR,
    input: *const u8,
    bytes: i32,
    options: UINT,
) -> i32 {
    if bytes <= 0 || bytes as usize > LIMIT || options != 0 || !readable(input, bytes as usize) {
        return fail(INVALID, 0);
    }
    let name = match group_name(group) {
        Ok(name) => name,
        Err(e) => return fail(e, 0),
    };
    if name.eq_ignore_ascii_case(PIFEX) {
        return fail(UNSUPPORTED, 0);
    }
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(props) = open.get_mut(&(handle as usize)) else {
        return fail(err::ERROR_INVALID_HANDLE, 0);
    };
    let mut blocks = props.blocks.clone();
    let data = std::slice::from_raw_parts(input, bytes as usize);
    match blocks
        .iter_mut()
        .find(|b| b.name.eq_ignore_ascii_case(&name))
    {
        Some(block) if block.bytes == data => return bytes,
        Some(block) => block.bytes = data.to_vec(),
        None => blocks.push(Block {
            name,
            bytes: data.to_vec(),
        }),
    }
    if encode(&blocks).is_err() {
        return fail(err::ERROR_INSUFFICIENT_BUFFER, 0);
    }
    props.blocks = blocks;
    props.dirty = true;
    bytes
}

fn save(props: &Properties) -> Result<PathBuf, DWORD> {
    if props.exists {
        return Err(UNSUPPORTED);
    }
    let data = encode(&props.blocks)?;
    let folder = shell_item_parent_win_path(&props.file).ok_or(INVALID)?;
    wine_link::write_new(&folder, &props.file, &data).map_err(|hr| {
        if hr as u32 >> 16 == 0x8007 {
            hr as u32 & 0xffff
        } else {
            DENIED
        }
    })
}

pub unsafe extern "win64" fn PifMgr_CloseProperties(handle: HANDLE, options: UINT) -> HANDLE {
    if options & !1 != 0 {
        return fail(INVALID, handle);
    }
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(props) = open.get(&(handle as usize)) else {
        return fail(err::ERROR_INVALID_HANDLE, handle);
    };
    let created = if options == 0 && props.dirty {
        match save(props) {
            Ok(host) => Some(host),
            Err(e) => return fail(e, handle),
        }
    } else {
        None
    };
    open.remove(&(handle as usize));
    drop(open);
    if let Some(file) = created {
        notify::created(&file, false);
    }
    NULL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::teb::last_error;
    use std::fs;
    use std::ptr::{null, null_mut};

    #[test]
    fn pif_named_blocks_roundtrip_discard_and_preserve_existing_files() {
        let m = super::super::wine_dialog::testing::Mount::new();
        let pif = to_wide_z(r"Q:\TestShell\new.pif");
        let name = c"Test section".as_ptr().cast();
        let data = b"abc\0xyz";
        let host = m.root.join("new.pif");
        unsafe {
            assert!(PifMgr_OpenProperties(null(), null(), 0, 0).is_null());
            let props = PifMgr_OpenProperties(null(), pif.as_ptr(), u32::MAX, 0);
            assert!(!props.is_null());
            assert_eq!(PifMgr_SetProperties(props, name, data.as_ptr(), 7, 0), 7);
            assert_eq!(PifMgr_GetProperties(props, name, null_mut(), 0, 0), 7);
            let mut raw = [0xccu8; 18];
            let output = raw.as_mut_ptr().add(1);
            assert_eq!(PifMgr_GetProperties(props, name, output, 6, 0), 0);
            assert_eq!(last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(raw.iter().all(|b| *b == 0xcc));
            assert_eq!(PifMgr_GetProperties(props, null(), output, 1, 0), 7);
            assert_eq!(&raw[1..13], b"Test section");
            assert_eq!(&raw[13..17], &[0; 4]);
            assert_eq!([raw[0], raw[17]], [0xcc; 2]);
            assert_eq!(PifMgr_CloseProperties(props, 2), props);
            assert_eq!(PifMgr_CloseProperties(props, 1), NULL);
            assert!(!host.exists());
            assert_eq!(PifMgr_CloseProperties(props, 0), props);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            let props = PifMgr_OpenProperties(null(), pif.as_ptr(), 0, 0);
            assert!(!props.is_null());
            assert_eq!(PifMgr_SetProperties(props, name, data.as_ptr(), 7, 0), 7);
            assert_eq!(PifMgr_CloseProperties(props, 0), NULL);
            let saved = fs::read(&host).unwrap();
            let props = PifMgr_OpenProperties(null(), pif.as_ptr(), 0, 0);
            assert!(!props.is_null());
            assert_eq!(
                PifMgr_GetProperties(props, c"test SECTION".as_ptr().cast(), output, 7, 0),
                7
            );
            assert_eq!(&raw[1..8], data);
            assert_eq!(PifMgr_SetProperties(props, name, data.as_ptr(), 4, 0), 4);
            assert_eq!(PifMgr_CloseProperties(props, 0), props);
            assert_eq!(last_error(), UNSUPPORTED);
            assert_eq!(PifMgr_CloseProperties(props, 1), NULL);
            assert_eq!(fs::read(&host).unwrap(), saved);
            let mut broken = saved;
            broken[STANDARD + 16..STANDARD + 18].copy_from_slice(&(STANDARD as u16).to_le_bytes());
            fs::write(&host, &broken).unwrap();
            assert!(PifMgr_OpenProperties(null(), pif.as_ptr(), 0, 0).is_null());
            assert_eq!(last_error(), BAD);
            std::os::unix::fs::symlink(&host, m.root.join("alias.pif")).unwrap();
            let alias = to_wide_z(r"Q:\TestShell\alias.pif");
            assert!(PifMgr_OpenProperties(null(), alias.as_ptr(), 0, 0).is_null());
            assert_eq!(last_error(), DENIED);
        }
    }
}
