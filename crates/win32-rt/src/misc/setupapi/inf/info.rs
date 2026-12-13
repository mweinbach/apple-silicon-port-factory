//! SP_INF_INFORMATION queries following Wine 12.0-rc2 dlls/setupapi/query.c
//! (Copyright 2006 James Hawkins, LGPL-2.1-or-later) and include/setupapi.h.
//! VersionData is opaque on Windows. Store relocatable UTF-16 records in it
//! so a query still works after closing the HINF or changing its source file.
use super::*;
use crate::strings::to_wide_z;
use std::ptr::null_mut;

const MAX_INFO: usize = 16 * 1024 * 1024;

fn device_paths() -> Api<String> {
    let root = 0x8000_0002usize as HANDLE;
    let subkey = to_wide_z(r"SOFTWARE\Microsoft\Windows\CurrentVersion");
    let name = to_wide_z("DevicePath");
    let mut data = vec![0u16; 32768];
    let mut bytes = (data.len() * 2) as u32;
    let status = unsafe {
        crate::advapi32::RegGetValueW(
            root,
            subkey.as_ptr(),
            name.as_ptr(),
            0x6,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return Err(status);
    }
    let end = data.iter().position(|&v| v == 0).unwrap_or(data.len());
    Ok(String::from_utf16_lossy(&data[..end]))
}

unsafe fn by_spec<T: Unit>(spec: *const c_void, control: u32) -> Api<Files> {
    if control == 1 {
        return files(spec as HANDLE);
    }
    if !matches!(control, 2..=5) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = T::input(spec.cast()).ok_or(ERROR_INVALID_PARAMETER)?;
    if control == 5 {
        for path in device_paths()?
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let path = format!(r"{}\{}", path.trim_end_matches(['\\', '/']), name);
            match read_inf(&path, None, 2, false) {
                Ok(file) => return Ok(vec![Arc::new(file)]),
                Err((2, _)) => continue,
                Err((e, _)) => return Err(e),
            }
        }
        return Err(2);
    }
    let name = if control == 2 {
        crate::path::absolute(&name)
    } else {
        name
    };
    let file = read_inf(&name, None, 2, control == 4).map_err(|(e, _)| e)?;
    Ok(vec![Arc::new(file)])
}

fn push_text(bytes: &mut Vec<u8>, text: &str) -> Api<()> {
    for unit in text.encode_utf16() {
        if bytes.len() >= MAX_INFO {
            return Err(8);
        }
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    Ok(())
}

fn version_data(bytes: &mut Vec<u8>, file: &InfFile) -> Api<()> {
    // Each record contains a filename and key/value pairs, terminated by
    // an empty key. Legacy Identification/Signature fields have Win4 aliases.
    push_text(bytes, &file.filename)?;
    push_text(bytes, "\0")?;
    if file.style == 1 {
        if let Some(class) = file.value("Identification", "OptionType") {
            push_text(bytes, &format!("Class\0{class}\0"))?;
        }
        if let Some(signature) = file.value("Signature", "FileType") {
            push_text(bytes, &format!("Signature\0{signature}\0"))?;
            if signature.eq_ignore_ascii_case("MICROSOFT_FILE") {
                push_text(bytes, "Provider\0Microsoft\0")?;
            }
        }
    } else if let Some(index) = file.section_index("Version") {
        for line in &file.sections[index].lines {
            let Some(key) = line.field(0) else {
                continue;
            };
            let key = file.expand(&key.text);
            if key.is_empty() {
                continue;
            }
            push_text(bytes, &key)?;
            push_text(bytes, "\0")?;
            for (i, field) in line.values.iter().enumerate() {
                if i != 0 {
                    push_text(bytes, ",")?;
                }
                push_text(bytes, &file.expand(&field.text))?;
            }
            push_text(bytes, "\0")?;
        }
    }
    push_text(bytes, "\0")
}

unsafe fn information<T: Unit>(
    spec: *const c_void,
    control: u32,
    out: *mut u8,
    cap: u32,
    needed: *mut u32,
) -> Api<()> {
    let snapshot = by_spec::<T>(spec, control)?;
    let mut data = Vec::new();
    data.extend_from_slice(&snapshot[0].style.to_le_bytes());
    data.extend_from_slice(&(snapshot.len() as u32).to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes()); // byte count for opaque data
    for file in snapshot {
        version_data(&mut data, &file)?;
    }
    let size = data.len() as u32;
    data[8..12].copy_from_slice(&(size - 12).to_le_bytes());
    emit(&data, out, cap, needed)?;
    if out.is_null() && cap >= size {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}
pub unsafe extern "win64" fn SetupGetInfInformationA(
    spec: *const c_void,
    control: u32,
    out: *mut u8,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(information::<u8>(spec, control, out, cap, needed))
}
pub unsafe extern "win64" fn SetupGetInfInformationW(
    spec: *const c_void,
    control: u32,
    out: *mut u8,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(information::<u16>(spec, control, out, cap, needed))
}

struct Info {
    filename: String,
    entries: Vec<(String, String)>,
}
impl Info {
    fn value(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    }
}

fn take_string(data: &mut &[u16]) -> Api<String> {
    let end = data
        .iter()
        .position(|&u| u == 0)
        .ok_or(ERROR_INVALID_DATA)?;
    let value = String::from_utf16_lossy(&data[..end]);
    *data = &data[end + 1..];
    Ok(value)
}

unsafe fn decode_info(p: *const u8, index: u32) -> Api<Info> {
    if p.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut header = [0u8; 12];
    if !crate::crash::safe_read(p as u64, &mut header) {
        return Err(ERROR_INVALID_DATA);
    }
    let count = u32::from_le_bytes(header[4..8].try_into().unwrap());
    if index >= count {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let bytes = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
    if bytes > MAX_INFO || bytes % 2 != 0 || (count as usize) > bytes / 4 {
        return Err(ERROR_INVALID_DATA);
    }
    // No capacity argument accompanies SP_INF_INFORMATION. Bound the size
    // from its opaque header, and fail if the guest region is unreadable.
    let mut raw = vec![0u8; bytes];
    if !crate::crash::safe_read(p.wrapping_add(12) as u64, &mut raw) {
        return Err(ERROR_INVALID_DATA);
    }
    let words: Vec<u16> = raw
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let mut data = words.as_slice();
    for current in 0..=index {
        let filename = take_string(&mut data)?;
        let mut entries = Vec::new();
        loop {
            let key = take_string(&mut data)?;
            if key.is_empty() {
                break;
            }
            let value = take_string(&mut data)?;
            if current == index {
                if entries.len() >= 1 << 19 {
                    return Err(ERROR_INVALID_DATA);
                }
                entries.push((key, value));
            }
        }
        if current == index {
            return Ok(Info { filename, entries });
        }
    }
    Err(ERROR_INVALID_DATA)
}

unsafe fn filename<T: Unit>(
    info: *const u8,
    index: u32,
    out: *mut T,
    cap: u32,
    needed: *mut u32,
) -> Api<()> {
    emit_string(&decode_info(info, index)?.filename, out, cap, needed)
}
pub unsafe extern "win64" fn SetupQueryInfFileInformationA(
    info: *const u8,
    index: u32,
    out: LPSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(filename(info, index, out, cap, needed))
}
pub unsafe extern "win64" fn SetupQueryInfFileInformationW(
    info: *const u8,
    index: u32,
    out: LPWSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(filename(info, index, out, cap, needed))
}
unsafe fn version<T: Unit>(
    info: *const u8,
    index: u32,
    key: *const T,
    out: *mut T,
    cap: u32,
    needed: *mut u32,
) -> Api<()> {
    let record = decode_info(info, index)?;
    if let Some(key) = T::input(key) {
        return emit_string(record.value(&key).ok_or(LINE_NOT_FOUND)?, out, cap, needed);
    }
    let mut strings = Vec::new();
    for (key, _) in record.entries {
        strings.extend(T::encode(&key));
        strings.push(T::default());
    }
    strings.push(T::default());
    emit(&strings, out, cap, needed)
}
pub unsafe extern "win64" fn SetupQueryInfVersionInformationA(
    info: *const u8,
    index: u32,
    key: LPCSTR,
    out: LPSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(version(info, index, key, out, cap, needed))
}
pub unsafe extern "win64" fn SetupQueryInfVersionInformationW(
    info: *const u8,
    index: u32,
    key: LPCWSTR,
    out: LPWSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(version(info, index, key, out, cap, needed))
}

unsafe fn original<T: Unit>(
    info: *const u8,
    index: u32,
    platform: *const u8,
    out: *mut u8,
) -> Api<()> {
    let stride = std::mem::size_of::<T>() * 260;
    if out.is_null() || out.cast::<u32>().read_unaligned() as usize != 4 + 2 * stride {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    let record = decode_info(info, index)?;
    let suffix = query::suffix(platform)?;
    let catalog = record
        .value(&format!("CatalogFile{suffix}"))
        .or_else(|| record.value("CatalogFile.NT"))
        .or_else(|| record.value("CatalogFile"))
        .unwrap_or_default();
    // There is no PNF or installed driver store. As for Wine, the original
    // name for an opened INF is the basename of that file.
    let filename = record
        .filename
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default();
    let mut name = T::encode(filename);
    let mut cat = T::encode(catalog);
    if name.len() >= 260 || cat.len() >= 260 {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    name.push(T::default());
    cat.push(T::default());
    copy_units(out.add(4).cast(), &name);
    copy_units(out.add(4 + stride).cast(), &cat);
    Ok(())
}
pub unsafe extern "win64" fn SetupQueryInfOriginalFileInformationA(
    info: *const u8,
    index: u32,
    platform: *const u8,
    out: *mut u8,
) -> BOOL {
    result(original::<u8>(info, index, platform, out))
}
pub unsafe extern "win64" fn SetupQueryInfOriginalFileInformationW(
    info: *const u8,
    index: u32,
    platform: *const u8,
    out: *mut u8,
) -> BOOL {
    result(original::<u16>(info, index, platform, out))
}
