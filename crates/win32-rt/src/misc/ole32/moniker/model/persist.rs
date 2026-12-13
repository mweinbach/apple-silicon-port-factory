//! IPersistStream formats. Adapted from Wine 12.0-rc2
//! dlls/ole32/{item,class,file,anti,composite}moniker.c and tests/moniker.c.
//! Copyright 1999 Noomen Hamza and 2005-2007 Robert Shearman.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::string::{MultiByteToWideChar, WideCharToMultiByte};

const READ_FAULT: HRESULT = 0x8003_001eu32 as i32;
const WRITE_FAULT: HRESULT = 0x8003_001du32 as i32;

unsafe fn read(stream: Interface, buffer: &mut [u8]) -> Hr<()> {
    if buffer.is_empty() {
        return Ok(());
    }
    let mut actual = 0u32;
    succeeds(call(
        stream,
        3,
        &[
            buffer.as_mut_ptr() as u64,
            buffer.len() as u64,
            (&mut actual) as *mut _ as u64,
        ],
    ))?;
    if actual as usize != buffer.len() {
        return Err(READ_FAULT);
    }
    Ok(())
}

unsafe fn write(stream: Interface, buffer: &[u8]) -> Hr<()> {
    if buffer.is_empty() {
        return Ok(());
    }
    let mut actual = 0u32;
    succeeds(call(
        stream,
        4,
        &[
            buffer.as_ptr() as u64,
            buffer.len() as u64,
            (&mut actual) as *mut _ as u64,
        ],
    ))?;
    if actual as usize != buffer.len() {
        return Err(WRITE_FAULT);
    }
    Ok(())
}

unsafe fn dword(stream: Interface) -> Hr<u32> {
    let mut b = [0; 4];
    read(stream, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

unsafe fn word(stream: Interface) -> Hr<u16> {
    let mut b = [0; 2];
    read(stream, &mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn decode_wide(bytes: &[u8]) -> Hr<Vec<u16>> {
    if bytes.len() % 2 != 0 || bytes.len() > NAME_MAX * 2 {
        return Err(E_INVALIDARG);
    }
    let mut text: Vec<_> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    if text.last() == Some(&0) {
        text.pop();
    }
    if text.contains(&0) {
        return Err(E_INVALIDARG);
    }
    Ok(text)
}

fn wide_bytes(units: &[u16]) -> Vec<u8> {
    units.iter().flat_map(|c| c.to_le_bytes()).collect()
}

unsafe fn read_text(stream: Interface) -> Hr<Option<Vec<u16>>> {
    let len = dword(stream)? as usize;
    if len == 0 {
        return Ok(None);
    }
    if len > 6 * NAME_MAX {
        return Err(E_INVALIDARG);
    }
    let mut bytes = vec![0; len];
    read(stream, &mut bytes)?;
    let end = bytes.iter().position(|&c| c == 0).ok_or(E_INVALIDARG)?;
    // The optional Unicode spelling follows the ANSI terminator without
    // padding. Its first code unit can therefore be unaligned.
    if end + 1 < len {
        return decode_wide(&bytes[end + 1..]).map(Some);
    }
    if end == 0 {
        return Ok(Some(Vec::new()));
    }
    let count = MultiByteToWideChar(0, 0, bytes.as_ptr(), end as i32, null_mut(), 0);
    if count <= 0 || count as usize > NAME_MAX {
        return Err(E_INVALIDARG);
    }
    let mut units = vec![0; count as usize];
    if MultiByteToWideChar(0, 0, bytes.as_ptr(), end as i32, units.as_mut_ptr(), count) != count {
        return Err(E_INVALIDARG);
    }
    Ok(Some(units))
}

unsafe fn encoded(units: &[u16]) -> Hr<(Vec<u8>, bool)> {
    if units.is_empty() {
        return Ok((vec![0], false));
    }
    let mut replaced = 0;
    let n = WideCharToMultiByte(
        0,
        0,
        units.as_ptr(),
        units.len() as i32,
        null_mut(),
        0,
        null(),
        &mut replaced,
    );
    if n <= 0 || n as usize > NAME_MAX * 4 {
        return Err(E_INVALIDARG);
    }
    let mut bytes = vec![0; n as usize + 1];
    let got = WideCharToMultiByte(
        0,
        0,
        units.as_ptr(),
        units.len() as i32,
        bytes.as_mut_ptr(),
        n,
        null(),
        &mut replaced,
    );
    if got != n {
        return Err(E_INVALIDARG);
    }
    Ok((bytes, replaced != 0))
}

unsafe fn write_text(stream: Interface, text: Option<&[u16]>) -> Hr<()> {
    let Some(units) = text else {
        return write(stream, &[0; 4]);
    };
    let (mut bytes, loss) = encoded(units)?;
    if loss {
        bytes.extend(wide_bytes(units));
    }
    write(stream, &(bytes.len() as u32).to_le_bytes())?;
    write(stream, &bytes)
}

unsafe fn read_file(stream: Interface) -> Hr<Form> {
    let parents = word(stream)? as usize;
    let mut path = read_text(stream)?.ok_or(E_INVALIDARG)?;
    // End-of-server and version, followed by 20 reserved bytes.
    let mut trailer = [0u8; 24];
    read(stream, &mut trailer)?;
    let section = dword(stream)? as usize;
    if section > 0 {
        let len = dword(stream)? as usize;
        if section != len + 6 || len > NAME_MAX * 2 || word(stream)? != 3 {
            return Err(E_INVALIDARG);
        }
        let mut bytes = vec![0; len];
        read(stream, &mut bytes)?;
        path = decode_wide(&bytes)?;
    }
    if 3 * parents + path.len() > NAME_MAX {
        return Err(E_INVALIDARG);
    }
    let mut full = [46u16, 46, 92].repeat(parents);
    full.extend(path);
    Ok(Form::File(full))
}

unsafe fn write_file(stream: Interface, path: &[u16]) -> Hr<()> {
    let (bytes, loss) = encoded(path)?;
    write(stream, &0u16.to_le_bytes())?;
    write(stream, &(bytes.len() as u32).to_le_bytes())?;
    write(stream, &bytes)?;
    write(stream, &[0xff, 0xff, 0xad, 0xde])?;
    write(stream, &[0; 20])?;
    if loss || path.last() == Some(&92) || path.iter().any(|&c| c > 0xff) {
        let wide = wide_bytes(path);
        write(stream, &(wide.len() as u32 + 6).to_le_bytes())?;
        write(stream, &(wide.len() as u32).to_le_bytes())?;
        write(stream, &3u16.to_le_bytes())?;
        write(stream, &wide)
    } else {
        write(stream, &[0; 4])
    }
}

unsafe fn read_form(stream: Interface, class: Guid) -> Hr<Form> {
    match class {
        OBJREF => {
            log::warn!("OBJREF monikers support live COM transfers but no persistent disk format");
            Err(E_NOTIMPL)
        }
        ITEM => {
            let delimiter = read_text(stream)?;
            let name = read_text(stream)?.ok_or(E_INVALIDARG)?;
            if delimiter.as_ref().map_or(0, Vec::len) + name.len() > NAME_MAX {
                return Err(E_INVALIDARG);
            }
            Ok(Form::Item(delimiter, name))
        }
        ANTI => {
            let count = dword(stream)?;
            if count > 0xfffff {
                return Err(E_INVALIDARG);
            }
            Ok(Form::Anti(count))
        }
        FILE => read_file(stream),
        CLASS => {
            let mut bytes = [0u8; 16];
            read(stream, &mut bytes)?;
            let len = dword(stream)? as usize;
            if len > NAME_MAX * 2 {
                return Err(E_INVALIDARG);
            }
            let mut extra = vec![0u8; len];
            read(stream, &mut extra)?;
            Ok(Form::Class(Guid::from_bytes(bytes), decode_wide(&extra)?))
        }
        COMPOSITE => {
            let count = dword(stream)? as usize;
            if !(2..=MAX_COMPONENTS).contains(&count) {
                return Err(E_INVALIDARG);
            }
            let mut parts = Vec::with_capacity(count);
            for _ in 0..count {
                let mut bytes = [0; 16];
                read(stream, &mut bytes)?;
                let class = Guid::from_bytes(bytes);
                // The on-disk representation is flattened. Loading a nested
                // class server from arbitrary stream data is unsupported.
                if !matches!(class, ITEM | FILE | CLASS | ANTI) {
                    return Err(E_NOINTERFACE);
                }
                parts.push(Arc::new(make(read_form(stream, class)?)));
            }
            Ok(Form::Composite(parts))
        }
        _ => Err(E_NOTIMPL),
    }
}

unsafe fn write_form(stream: Interface, form: &Form) -> Hr<()> {
    match form {
        Form::Item(delimiter, name) => {
            write_text(stream, delimiter.as_deref())?;
            write_text(stream, Some(name))
        }
        Form::Anti(count) => write(stream, &count.to_le_bytes()),
        Form::File(path) => write_file(stream, path),
        Form::Class(id, data) => {
            write(stream, &id.to_bytes())?;
            let mut extra = wide_bytes(data);
            if !data.is_empty() {
                extra.extend([0, 0]);
            }
            write(stream, &(extra.len() as u32).to_le_bytes())?;
            write(stream, &extra)
        }
        Form::Composite(items) => {
            if items.len() < 2 {
                return Err(E_UNEXPECTED);
            }
            write(stream, &(items.len() as u32).to_le_bytes())?;
            for item in items {
                succeeds(crate::misc::ole32::OleSaveToStream(item.as_ptr(), stream))?;
            }
            Ok(())
        }
        Form::Pointer(_) | Form::Objref(_) => {
            log::warn!("IMoniker::Save cannot persist a live interface reference");
            Err(E_NOTIMPL)
        }
    }
}

unsafe fn size_of_form(form: &Form) -> Hr<u64> {
    Ok(match form {
        Form::Item(delimiter, name) => {
            let units = delimiter.as_ref().map_or(0, |d| d.len() + 1) + name.len() + 1;
            26 + 4 * units as u64
        }
        Form::Anti(_) => 20,
        Form::File(path) => 0x38 + 4 * path.len() as u64,
        Form::Class(_, data) => 20 + 2 * (data.len() as u64 + u64::from(!data.is_empty())),
        Form::Composite(items) => {
            let mut total = 4u64;
            for item in items {
                let mut bound = 0u64;
                succeeds(call(item.as_ptr(), 7, &[(&mut bound) as *mut _ as u64]))?;
                total = total
                    .checked_add(16)
                    .and_then(|n| n.checked_add(bound))
                    .ok_or(E_OUTOFMEMORY)?;
            }
            total
        }
        Form::Pointer(_) | Form::Objref(_) => return Err(E_NOTIMPL),
    })
}

pub(super) unsafe extern "win64" fn load(this: This, stream: Interface) -> HRESULT {
    if stream.is_null() {
        return E_POINTER;
    }
    let state = Arc::clone(&ComObj::inner(this).state);
    let class = snapshot(this).system().0;
    match read_form(stream, class) {
        Ok(form) => {
            let old = std::mem::replace(
                &mut *state.lock().unwrap_or_else(|e| e.into_inner()),
                Arc::new(form),
            );
            drop(old);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub(super) unsafe extern "win64" fn save(
    this: This,
    stream: Interface,
    _clear_dirty: BOOL,
) -> HRESULT {
    if stream.is_null() {
        return E_POINTER;
    }
    write_form(stream, &snapshot(this)).map_or_else(|hr| hr, |()| S_OK)
}

pub(super) unsafe extern "win64" fn size(this: This, out: *mut u64) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    match size_of_form(&snapshot(this)) {
        Ok(bytes) => {
            out.write_unaligned(bytes);
            S_OK
        }
        Err(hr) => hr,
    }
}
