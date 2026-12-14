//! Resource-only theme files and enumerators. Adapted from Wine 12.0-rc2
//! dlls/uxtheme/{system.c,msstyles.c,uxthemedll.h,uxtheme.spec}.
//! Copyright 2003 Kevin Koltzau. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::file;
use std::sync::atomic::{AtomicUsize, Ordering};

// These tokens refer to entire styles. HTHEME refers to a selected class,
// and the two handle types cannot be interchanged.
static FILES: LazyLock<Mutex<HashMap<usize, Arc<Style>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn register_file(style: Arc<Style>) -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0x5546_0000_0000_0001);
    let token = NEXT.fetch_add(1, Ordering::Relaxed);
    FILES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(token, style);
    token
}

fn opened_file(handle: usize) -> Result<Arc<Style>, HRESULT> {
    FILES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&handle)
        .cloned()
        .ok_or(E_HANDLE)
}

unsafe fn optional_variant(p: LPCWSTR) -> Result<String, HRESULT> {
    if p.is_null() {
        return Ok(String::new());
    }
    let s = read_string(p, 261)?;
    if s.is_empty() {
        Err(E_PROP_ID_UNSUPPORTED)
    } else {
        Ok(s)
    }
}

pub(super) unsafe fn open_file(file: LPCWSTR, color: LPCWSTR, size: LPCWSTR) -> Result<Arc<Style>, HRESULT> {
    let path = read_string(file, 32768)?;
    let mut full = [0u16; 260];
    let n = file::GetFullPathNameW(
        to_wide_z(&path).as_ptr(),
        full.len() as u32,
        full.as_mut_ptr(),
        null_mut(),
    ) as usize;
    if n == 0 {
        return Err(win32_error(crate::teb::last_error()));
    }
    if n >= full.len() {
        return Err(win32_error(206)); // ERROR_FILENAME_EXCED_RANGE
    }
    let requested = Selection {
        file: String::from_utf16_lossy(&full[..n]),
        color: optional_variant(color)?,
        size: optional_variant(size)?,
    };
    let style = Style::parse(read_file(&requested.file)?, &requested)?;
    if style.selected.color.encode_utf16().count() >= 260
        || style.selected.size.encode_utf16().count() >= 260
    {
        return Err(BAD_FORMAT);
    }
    Ok(Arc::new(style))
}

// Wine's CheckThemeSignature opens the default variants and immediately
// releases them. This is format validation only, never a trust decision.
pub(in crate::misc::uxtheme) unsafe extern "win64" fn CheckThemeSignature(
    file: LPCWSTR,
) -> HRESULT {
    match open_file(file, std::ptr::null(), std::ptr::null()) {
        Ok(_) => S_OK,
        Err(hr) => hr,
    }
}

// HTHEME WINAPI OpenThemeDataFromFile(HTHEMEFILE, HWND, LPCWSTR, DWORD).
// See ReactOS sdk/include/reactos/uxundoc.h for the private #16 ABI.
// An opened class owns a reference to the style, independent of the
// HTHEMEFILE and of any change to the active desktop style.
pub(in crate::misc::uxtheme) unsafe extern "win64" fn OpenThemeDataFromFile(
    handle: usize,
    hwnd: HWND,
    list: LPCWSTR,
    flags: u32,
) -> usize {
    let Ok(style) = opened_file(handle) else {
        crate::teb::set_last_error(E_HANDLE as u32);
        return 0;
    };
    open_for_window(hwnd, list, flags, || Some(style))
}

// HRESULT WINAPI OpenThemeFileFromData(HTHEME hTheme, HTHEMEFILE *phThemeFile).
// Corroborated by public Win10 uxtheme ordinal header (theme_hacks.hpp @17)
// and inverse of ReactOS sdk/include/reactos/uxundoc.h #16 OpenThemeDataFromFile.
// The returned HTHEMEFILE holds its own Arc<Style> reference independent of
// the source HTHEME and must be released with CloseThemeFile (#3).
pub(in crate::misc::uxtheme) unsafe extern "win64" fn OpenThemeFileFromData(
    theme: usize,
    out: *mut usize,
) -> HRESULT {
    if !buffered::output(out, 0) {
        return E_POINTER;
    }
    let Ok(selected) = class(theme) else {
        return E_HANDLE;
    };
    let token = register_file(selected.style.clone());
    if !buffered::output(out, token) {
        CloseThemeFile(token);
        return E_POINTER;
    }
    S_OK
}

unsafe fn read_theme_manager_value(name: &str) -> Option<String> {
    let subkey = to_wide_z(THEME_MANAGER);
    let mut buf = [0u16; 260];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    let rc = reg::RegGetValueW(
        HKCU,
        subkey.as_ptr(),
        to_wide_z(name).as_ptr(),
        2, // RRF_RT_REG_SZ (also expands REG_EXPAND_SZ)
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut bytes,
    );
    if rc != 0 || bytes % 2 != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0)?;
    String::from_utf16(&buf[..len]).ok()
}

// Writes the default style coordinates to the guest ThemeManager key.
// When `override_existing` is false, preserves any already-registered DllName.
// Returns (updated, was_active).
unsafe fn register_default(style: &Style, override_existing: bool) -> Result<(bool, bool), HRESULT> {
    if !override_existing
        && read_theme_manager_value("DllName")
            .filter(|value| !value.is_empty())
            .is_some()
    {
        return Ok((false, false));
    }
    let existing_active = read_theme_manager_value("ThemeActive");
    let was_active = existing_active.as_deref() == Some("1");
    let mut key = null_mut();
    let rc = reg::RegCreateKeyExW(
        HKCU,
        to_wide_z(THEME_MANAGER).as_ptr(),
        0,
        null_mut(),
        0,
        2, // KEY_SET_VALUE
        null_mut(),
        &mut key,
        null_mut(),
    );
    if rc != 0 {
        return Err(win32_error(rc));
    }
    let write = |name: &str, value: &str| {
        let data = to_wide_z(value);
        let rc = reg::RegSetValueExW(
            key,
            to_wide_z(name).as_ptr(),
            0,
            1, // REG_SZ
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        );
        if rc == 0 {
            Ok(())
        } else {
            Err(win32_error(rc))
        }
    };
    let result: Result<(), HRESULT> = (|| {
        if was_active {
            write("ThemeActive", "0")?;
        }
        write("ColorName", &style.selected.color)?;
        write("SizeName", &style.selected.size)?;
        write("DllName", &style.selected.file)?;
        if was_active {
            write("ThemeActive", "1")?;
        } else if existing_active.is_none() {
            write("ThemeActive", "0")?;
        }
        Ok(())
    })();
    reg::RegCloseKey(key);
    result?;
    Ok((true, was_active))
}

// HRESULT WINAPI RegisterDefaultTheme(LPCWSTR pszFileName, BOOL fOverride).
// Corroborated by public Win10 uxtheme ordinal header (theme_hacks.hpp @14)
// and Wine 12 dlls/uxtheme/uxtheme.spec (#14). Validates the resource-only
// v3 style file and stores its guest path and default color/size in the
// guest HKCU ThemeManager registry key without touching host state.
pub(in crate::misc::uxtheme) unsafe extern "win64" fn RegisterDefaultTheme(
    file: LPCWSTR,
    override_existing: BOOL,
) -> HRESULT {
    let style = match open_file(file, std::ptr::null(), std::ptr::null()) {
        Ok(style) => style,
        Err(hr) => return hr,
    };
    let notify = {
        let _guard = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
        let (updated, was_active) = match register_default(&style, override_existing != FALSE) {
            Ok(flags) => flags,
            Err(hr) => return hr,
        };
        if updated {
            let mut cache = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
            *cache = if was_active {
                Some(Cache {
                    request: style.selected.clone(),
                    style,
                })
            } else {
                None
            };
        }
        updated && was_active
    };
    if notify {
        notify_theme_changed();
    }
    S_OK
}

fn format_theme_dump(style: &Style, packed: bool, full_info: bool) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    if packed {
        let _ = write!(
            out,
            "Theme|File={}|Color={}|Size={}|Metrics={}|Classes={}\r\n",
            style.selected.file,
            style.selected.color,
            style.selected.size,
            style.metrics.len(),
            style.classes.len(),
        );
    } else {
        let _ = write!(
            out,
            "[Theme]\r\nFile={}\r\nColor={}\r\nSize={}\r\nMetrics={}\r\nClasses={}\r\n",
            style.selected.file,
            style.selected.color,
            style.selected.size,
            style.metrics.len(),
            style.classes.len(),
        );
    }

    let mut class_keys: Vec<&str> = style.classes.keys().map(String::as_str).collect();
    class_keys.sort_unstable();

    if full_info {
        let mut metric_ids: Vec<i32> = style.metrics.keys().copied().collect();
        metric_ids.sort_unstable();
        if !metric_ids.is_empty() {
            if packed {
                out.push_str("SysMetrics|");
                for (i, id) in metric_ids.iter().enumerate() {
                    if i > 0 {
                        out.push(';');
                    }
                    let _ = write!(out, "{}={}", id, style.metrics[id].raw);
                }
                out.push_str("\r\n");
            } else {
                out.push_str("\r\n[SysMetrics]\r\n");
                for id in metric_ids {
                    let _ = write!(out, "{}={}\r\n", id, style.metrics[&id].raw);
                }
            }
        }
        for key in class_keys {
            let sections = &style.classes[key];
            let mut section_keys: Vec<(i32, i32)> = sections.keys().copied().collect();
            section_keys.sort_unstable();
            for (part, state) in section_keys {
                let props = &sections[&(part, state)];
                let mut prop_ids: Vec<i32> = props.keys().copied().collect();
                prop_ids.sort_unstable();
                if packed {
                    let _ = write!(out, "{key}:{part}:{state}|");
                    for (i, id) in prop_ids.iter().enumerate() {
                        if i > 0 {
                            out.push(';');
                        }
                        let _ = write!(out, "{}={}", id, props[id].raw);
                    }
                    out.push_str("\r\n");
                } else {
                    let _ = write!(out, "\r\n[{key}:{part}:{state}]\r\n");
                    for id in prop_ids {
                        let _ = write!(out, "{}={}\r\n", id, props[&id].raw);
                    }
                }
            }
        }
    } else if packed {
        out.push_str("Classes|");
        for (i, key) in class_keys.iter().enumerate() {
            if i > 0 {
                out.push(';');
            }
            let sections = &style.classes[*key];
            let prop_count: usize = sections.values().map(HashMap::len).sum();
            let _ = write!(out, "{}={}:{}", key, sections.len(), prop_count);
        }
        out.push_str("\r\n");
    } else {
        out.push_str("\r\n[Classes]\r\n");
        for key in class_keys {
            let sections = &style.classes[key];
            let prop_count: usize = sections.values().map(HashMap::len).sum();
            let _ = write!(
                out,
                "{key}={} sections, {prop_count} properties\r\n",
                sections.len()
            );
        }
    }

    out
}

unsafe fn write_guest_text_file(path: &str, data: &[u8]) -> Result<(), HRESULT> {
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

    let wide = to_wide_z(path);
    let handle = file::CreateFileW(
        wide.as_ptr(),
        GENERIC_WRITE,
        FILE_SHARE_READ,
        null_mut(),
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        return Err(win32_error(crate::teb::last_error()));
    }
    let mut offset = 0usize;
    let mut result = Ok(());
    while offset < data.len() {
        let chunk = (data.len() - offset).min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        let ok = file::WriteFile(
            handle,
            data[offset..].as_ptr().cast(),
            chunk,
            &mut written,
            null_mut(),
        );
        if ok == FALSE || written == 0 {
            result = Err(win32_error(crate::teb::last_error()));
            break;
        }
        offset += written as usize;
    }
    crate::kernel32::threads::CloseHandle(handle);
    result
}

// HRESULT WINAPI DumpLoadedThemeToTextFile(
//     HTHEMEFILE hThemeFile, LPCWSTR pszTextFile, BOOL fPacked, BOOL fFullInfo
// ).
// Corroborated by public Win10 uxtheme ordinal header (theme_hacks.hpp @15)
// and Wine 12 dlls/uxtheme/uxtheme.spec (#15). Writes a deterministic text
// dump of the loaded style through guest file I/O.
pub(in crate::misc::uxtheme) unsafe extern "win64" fn DumpLoadedThemeToTextFile(
    handle: usize,
    text_file: LPCWSTR,
    packed: BOOL,
    full_info: BOOL,
) -> HRESULT {
    let style = match opened_file(handle) {
        Ok(style) => style,
        Err(hr) => return hr,
    };
    let path = match read_string(text_file, 32768) {
        Ok(path) if !path.is_empty() => path,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let dump = format_theme_dump(&style, packed != FALSE, full_info != FALSE);
    match write_guest_text_file(&path, dump.as_bytes()) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

pub(in crate::misc::uxtheme) unsafe extern "win64" fn OpenThemeFile(
    file: LPCWSTR,
    color: LPCWSTR,
    size: LPCWSTR,
    out: *mut usize,
    _reserved: u32,
) -> HRESULT {
    if !buffered::output(out, 0) {
        return E_POINTER;
    }
    let style = match open_file(file, color, size) {
        Ok(style) => style,
        Err(hr) => return hr,
    };
    let token = register_file(style);
    if !buffered::output(out, token) {
        CloseThemeFile(token);
        return E_POINTER;
    }
    S_OK
}

pub(in crate::misc::uxtheme) unsafe extern "win64" fn CloseThemeFile(handle: usize) -> HRESULT {
    let removed = FILES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&handle);
    if removed.is_some() {
        S_OK
    } else {
        E_HANDLE
    }
}

unsafe fn configure(style: Option<&Style>) -> Result<(), HRESULT> {
    // Only the runtime's guest registry is touched. A partial selection must
    // never be observed as a newly active theme.
    let mut key = null_mut();
    let rc = reg::RegCreateKeyExW(
        HKCU,
        to_wide_z(THEME_MANAGER).as_ptr(),
        0,
        null_mut(),
        0,
        2,
        null_mut(),
        &mut key,
        null_mut(),
    );
    if rc != 0 {
        return Err(win32_error(rc));
    }
    let write = |name: &str, value: &str| {
        let data = to_wide_z(value);
        let rc = reg::RegSetValueExW(
            key,
            to_wide_z(name).as_ptr(),
            0,
            1,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        );
        if rc == 0 {
            Ok(())
        } else {
            Err(win32_error(rc))
        }
    };
    let result = (|| {
        write("ThemeActive", "0")?;
        if let Some(style) = style {
            write("ColorName", &style.selected.color)?;
            write("SizeName", &style.selected.size)?;
            write("DllName", &style.selected.file)?;
            write("LoadedBefore", "1")?;
            write("ThemeActive", "1")?;
        } else {
            for name in ["ColorName", "SizeName", "DllName", "LoadedBefore"] {
                let rc = reg::RegDeleteValueW(key, to_wide_z(name).as_ptr());
                if rc != 0 && rc != err::ERROR_FILE_NOT_FOUND {
                    return Err(win32_error(rc));
                }
            }
        }
        Ok(())
    })();
    reg::RegCloseKey(key);
    result
}

pub(in crate::misc::uxtheme) unsafe extern "win64" fn ApplyTheme(
    handle: usize,
    _reserved: *const u8,
    _hwnd: HWND,
) -> HRESULT {
    let selected = if handle == 0 {
        None
    } else {
        match opened_file(handle) {
            Ok(style) => Some(style),
            Err(hr) => return hr,
        }
    };
    {
        let _guard = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(hr) = configure(selected.as_deref()) {
            return hr;
        }
        *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = selected.map(|style| Cache {
            request: style.selected.clone(),
            style,
        });
    }
    notify_theme_changed();
    S_OK
}

unsafe fn defaults(
    resources: &Resources,
    color: LPWSTR,
    color_len: u32,
    size: LPWSTR,
    size_len: u32,
) -> HRESULT {
    let (colors, sizes) = match metadata(resources) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    for (out, limit, value) in [(color, color_len, &colors[0]), (size, size_len, &sizes[0])] {
        if out.is_null() {
            return E_POINTER;
        }
        if limit == 0 || limit > i32::MAX as u32 {
            return E_INVALIDARG;
        }
        let hr = write_string(out, limit as i32, value);
        if hr != S_OK {
            return hr;
        }
    }
    S_OK
}

pub(in crate::misc::uxtheme) unsafe extern "win64" fn GetThemeDefaults(
    file: LPCWSTR,
    color: LPWSTR,
    color_len: u32,
    size: LPWSTR,
    size_len: u32,
) -> HRESULT {
    match read_string(file, 32768).and_then(|path| read_file(&path)) {
        Ok(resources) => defaults(&resources, color, color_len, size, size_len),
        Err(hr) => hr,
    }
}

// THEMENAMES is three consecutive WCHAR[MAX_PATH + 1] fields.
const NAME_LEN: usize = 261;
const NAME_BYTES: usize = NAME_LEN * 3 * 2;

unsafe fn variant(
    resources: &Resources,
    filter: &str,
    index: u32,
    out: LPWSTR,
    colors: bool,
) -> HRESULT {
    let (available_colors, sizes) = match metadata(resources) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let (list, other, base) = if colors {
        (available_colors, sizes, 1000)
    } else {
        (sizes, available_colors, 3000)
    };
    if !filter.is_empty() && !other.iter().any(|s| s.eq_ignore_ascii_case(filter)) {
        return E_PROP_ID_UNSUPPORTED;
    }
    let Some(name) = list.get(index as usize) else {
        return E_PROP_ID_UNSUPPORTED;
    };
    if name.encode_utf16().count() >= NAME_LEN {
        return BAD_FORMAT;
    }
    let Ok(resource) = u16::try_from(index + base) else {
        return BAD_FORMAT;
    };
    if !guest_io_accessible(out as usize, NAME_BYTES, true) {
        return E_POINTER;
    }
    let display = resource_string(resources, resource).unwrap_or_default();
    let tip = resource
        .checked_add(1000)
        .and_then(|id| resource_string(resources, id))
        .unwrap_or_default();
    for (i, field) in [name, &display, &tip].into_iter().enumerate() {
        let hr = write_string(out.wrapping_add(i * NAME_LEN), NAME_LEN as i32, field);
        if hr != S_OK {
            return hr;
        }
    }
    S_OK
}

unsafe fn enum_variant(
    file: LPCWSTR,
    filter: LPCWSTR,
    index: u32,
    out: LPWSTR,
    colors: bool,
) -> HRESULT {
    let resources = match read_string(file, 32768).and_then(|path| read_file(&path)) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    match optional_variant(filter) {
        Ok(filter) => variant(&resources, &filter, index, out, colors),
        Err(hr) => hr,
    }
}

pub(in crate::misc::uxtheme) unsafe extern "win64" fn EnumThemeColors(
    file: LPCWSTR,
    size: LPCWSTR,
    index: u32,
    out: LPWSTR,
) -> HRESULT {
    enum_variant(file, size, index, out, true)
}

pub(in crate::misc::uxtheme) unsafe extern "win64" fn EnumThemeSizes(
    file: LPCWSTR,
    color: LPCWSTR,
    index: u32,
    out: LPWSTR,
) -> HRESULT {
    enum_variant(file, color, index, out, false)
}

fn theme_path(directory: &str, data: &[u8; 592]) -> Option<String> {
    let attributes = u32::from_le_bytes(data[..4].try_into().ok()?);
    if attributes & file::FILE_ATTRIBUTE_DIRECTORY == 0 {
        return None;
    }
    let name = wide_resource(&data[44..564])?;
    let name = name.split_once('\0')?.0;
    if matches!(name, "" | "." | "..") || name.contains(['/', '\\', ':']) {
        return None;
    }
    Some(format!("{directory}{name}\\{name}.msstyles"))
}

unsafe fn visit_theme(path: &str, resources: &Resources, callback: usize, param: usize) -> bool {
    if metadata(resources).is_err() {
        return true;
    }
    let (Some(name), Some(tip)) = (
        documentation(resources, "displayname"),
        documentation(resources, "tooltip"),
    ) else {
        return true;
    };
    let label = |s: &str| s.encode_utf16().take(59).chain([0]).collect::<Vec<_>>();
    let file = to_wide_z(path);
    let (name, tip) = (label(&name), label(&tip));
    crate::call_guest8(
        callback,
        0,
        file.as_ptr() as u64,
        name.as_ptr() as u64,
        tip.as_ptr() as u64,
        0,
        param as u64,
        0,
        0,
    ) as BOOL
        != FALSE
}

pub(in crate::misc::uxtheme) unsafe extern "win64" fn EnumThemes(
    directory: LPCWSTR,
    callback: usize,
    param: usize,
) -> HRESULT {
    if callback <= 0xffff || crate::audit_guest_callable(callback, "EnumThemes").is_err() {
        return E_POINTER;
    }
    let mut dir = match read_string(directory, 32768) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if !dir.is_empty() && !dir.ends_with(['/', '\\']) {
        dir.push('\\');
    }
    let pattern = to_wide_z(&format!("{dir}*.*"));
    let mut entry = [0u8; 592];
    let search = file::FindFirstFileW(pattern.as_ptr(), entry.as_mut_ptr());
    if search == INVALID_HANDLE_VALUE {
        return match crate::teb::last_error() {
            err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => S_OK,
            code => win32_error(code),
        };
    }
    let hr = loop {
        if let Some(path) = theme_path(&dir, &entry) {
            if let Ok(resources) = read_file(&path) {
                if !visit_theme(&path, &resources, callback, param) {
                    break S_OK;
                }
            }
        }
        if file::FindNextFileW(search, entry.as_mut_ptr()) == FALSE {
            break match crate::teb::last_error() {
                err::ERROR_NO_MORE_FILES => S_OK,
                code => win32_error(code),
            };
        }
    };
    file::FindClose(search);
    hr
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixture, style};
    use super::*;
    use std::ptr::null;

    #[test]
    fn registration_uses_ordinals_without_debug_symbol_names() {
        type Open = unsafe extern "win64" fn(LPCWSTR, LPCWSTR, LPCWSTR, *mut usize, u32) -> HRESULT;
        type Close = unsafe extern "win64" fn(usize) -> HRESULT;
        type Apply = unsafe extern "win64" fn(usize, *const u8, HWND) -> HRESULT;
        type Defaults = unsafe extern "win64" fn(LPCWSTR, LPWSTR, u32, LPWSTR, u32) -> HRESULT;
        type Directory = unsafe extern "win64" fn(LPCWSTR, usize, usize) -> HRESULT;
        type Enum = unsafe extern "win64" fn(LPCWSTR, LPCWSTR, u32, LPWSTR) -> HRESULT;
        type FromFile = unsafe extern "win64" fn(usize, HWND, LPCWSTR, u32) -> usize;
        type FromData = unsafe extern "win64" fn(usize, *mut usize) -> HRESULT;
        type RegisterDefault = unsafe extern "win64" fn(LPCWSTR, BOOL) -> HRESULT;
        type DumpText = unsafe extern "win64" fn(usize, LPCWSTR, BOOL, BOOL) -> HRESULT;
        type Signature = unsafe extern "win64" fn(LPCWSTR) -> HRESULT;
        let exports = [
            (2, "OpenThemeFile", OpenThemeFile as Open as *const ()),
            (3, "CloseThemeFile", CloseThemeFile as Close as *const ()),
            (4, "ApplyTheme", ApplyTheme as Apply as *const ()),
            (
                7,
                "GetThemeDefaults",
                GetThemeDefaults as Defaults as *const (),
            ),
            (8, "EnumThemes", EnumThemes as Directory as *const ()),
            (9, "EnumThemeColors", EnumThemeColors as Enum as *const ()),
            (10, "EnumThemeSizes", EnumThemeSizes as Enum as *const ()),
            (
                14,
                "RegisterDefaultTheme",
                RegisterDefaultTheme as RegisterDefault as *const (),
            ),
            (
                15,
                "DumpLoadedThemeToTextFile",
                DumpLoadedThemeToTextFile as DumpText as *const (),
            ),
            (
                16,
                "OpenThemeDataFromFile",
                OpenThemeDataFromFile as FromFile as *const (),
            ),
            (
                17,
                "OpenThemeFileFromData",
                OpenThemeFileFromData as FromData as *const (),
            ),
            (
                29,
                "CheckThemeSignature",
                CheckThemeSignature as Signature as *const (),
            ),
        ];
        for (slot, name, ptr) in exports {
            assert_eq!(crate::lookup_ordinal("uxtheme.dll", slot), Some(ptr));
            assert_eq!(crate::lookup("uxtheme.dll", name), None);
            assert_eq!(crate::lookup("uxtheme.dll", &format!("#{slot}")), None);
        }
    }

    #[test]
    fn file_tokens_are_distinct_from_theme_data_and_fail_closed() {
        unsafe {
            let mut token = 1;
            assert_eq!(
                OpenThemeFile(null(), null(), null(), &mut token, 0),
                E_POINTER
            );
            assert_eq!(token, 0);
            let original = style();
            token = register_file(original.clone());
            assert!(Arc::ptr_eq(&original, &opened_file(token).unwrap()));
            assert_eq!(CloseThemeData(token), E_HANDLE);
            assert_eq!(CloseThemeFile(token), S_OK);
            assert_eq!(CloseThemeFile(token), E_HANDLE);
            assert_eq!(ApplyTheme(token, null(), null_mut()), E_HANDLE);
            assert_eq!(EnumThemes(null(), 0, 0), E_POINTER);
        }
    }

    #[test]
    fn explicit_theme_file_classes_retain_their_style_but_not_the_file_token() {
        unsafe {
            assert_eq!(CheckThemeSignature(null()), E_POINTER);
            let style = style();
            let file = register_file(style.clone());
            let list = to_wide_z("Missing;Button");
            assert_eq!(OpenThemeDataFromFile(file, null_mut(), null(), 0), 0);
            assert_eq!(crate::teb::last_error(), E_POINTER as u32);
            assert_eq!(OpenThemeDataFromFile(file, null_mut(), list.as_ptr(), 4), 0);
            assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
            let theme = OpenThemeDataFromFile(file, null_mut(), list.as_ptr(), 1);
            assert_ne!(theme, 0);
            assert_eq!(CloseThemeFile(file), S_OK);
            assert_eq!(OpenThemeDataFromFile(file, null_mut(), list.as_ptr(), 0), 0);
            assert_eq!(crate::teb::last_error(), E_HANDLE as u32);
            let selected = class(theme).unwrap();
            assert!(Arc::ptr_eq(&selected.style, &style));
            assert!(selected.force_rect);
            assert_eq!(IsThemePartDefined(theme, 1, 0), TRUE);
            assert_eq!(CloseThemeData(theme), S_OK);
        }
    }

    #[test]
    fn defaults_and_variants_use_resource_strings_and_enforce_bounds() {
        unsafe {
            let resources = fixture("", 3);
            let mut bytes = [0xaau8; NAME_BYTES + 2];
            let names = bytes.as_mut_ptr().add(1).cast::<u16>();
            let display = names.add(NAME_LEN);
            let tip = names.add(2 * NAME_LEN);
            assert_eq!(defaults(&resources, names, 3, display, 7), S_OK);
            assert_eq!(read_string(names, NAME_LEN).unwrap(), "Sk");
            assert_eq!(read_string(display, NAME_LEN).unwrap(), "Normal");
            assert_eq!(variant(&resources, "large", 0, names, true), S_OK);
            assert_eq!(read_string(names, NAME_LEN).unwrap(), "Sky");
            assert_eq!(read_string(display, NAME_LEN).unwrap(), "Sky color");
            assert_eq!(read_string(tip, NAME_LEN).unwrap(), "Bright");
            assert_eq!(variant(&resources, "sky", 1, names, false), S_OK);
            assert_eq!(read_string(names, NAME_LEN).unwrap(), "Large");
            assert_eq!(read_string(display, NAME_LEN).unwrap(), "Large size");
            assert_eq!(read_string(tip, NAME_LEN).unwrap(), "Zoomed");
            let before = bytes;
            assert_eq!(
                variant(&resources, "absent", 0, names, false),
                E_PROP_ID_UNSUPPORTED
            );
            assert_eq!(
                variant(&resources, "", u32::MAX, names, true),
                E_PROP_ID_UNSUPPORTED
            );
            assert_eq!(variant(&resources, "", 0, null_mut(), false), E_POINTER);
            assert_eq!(bytes, before);
            assert_eq!((bytes[0], bytes[NAME_BYTES + 1]), (0xaa, 0xaa));
        }
    }

    #[test]
    fn directory_callback_receives_metadata_and_can_stop() {
        unsafe extern "win64" fn visit(
            before: u64,
            path: u64,
            label: u64,
            tip: u64,
            after: u64,
            param: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let passed = before == 0
                && after == 0
                && read_string(path as LPCWSTR, 260).as_deref()
                    == Ok(r"C:\Styles\Sky\Sky.msstyles")
                && read_string(label as LPCWSTR, 60).as_deref() == Ok("Blue Sky")
                && read_string(tip as LPCWSTR, 60).as_deref() == Ok("Sky tooltip");
            (param as *mut bool).write_unaligned(passed);
            0
        }
        let mut data = [0u8; 592];
        data[..4].copy_from_slice(&file::FILE_ATTRIBUTE_DIRECTORY.to_le_bytes());
        assert_eq!(theme_path("", &data), None);
        for (pair, code) in data[44..].chunks_exact_mut(2).zip("Sky".encode_utf16()) {
            pair.copy_from_slice(&code.to_le_bytes());
        }
        let path = theme_path("C:\\Styles\\", &data).unwrap();
        let mut called = false;
        unsafe {
            assert!(!visit_theme(
                &path,
                &fixture("", 3),
                visit as *const () as usize,
                std::ptr::addr_of_mut!(called) as usize
            ));
        }
        assert!(called);
    }

    #[test]
    fn open_theme_file_from_data_round_trips_and_handles_unaligned_out() {
        unsafe {
            assert_eq!(OpenThemeFileFromData(0, null_mut()), E_POINTER);
            let mut slot = 0x55usize;
            assert_eq!(OpenThemeFileFromData(0, &mut slot), E_HANDLE);
            assert_eq!(slot, 0);

            let original = style();
            let first_file = register_file(original.clone());
            // Passing an HTHEMEFILE where an HTHEME is required must fail with E_HANDLE.
            slot = 0x77;
            assert_eq!(OpenThemeFileFromData(first_file, &mut slot), E_HANDLE);
            assert_eq!(slot, 0);

            let list = to_wide_z("Button");
            let theme = OpenThemeDataFromFile(first_file, null_mut(), list.as_ptr(), 0);
            assert_ne!(theme, 0);
            assert_eq!(CloseThemeFile(first_file), S_OK);

            // Unaligned output buffer with sentinel guard bytes.
            let mut raw = [0x99u8; std::mem::size_of::<usize>() + 2];
            let out = raw.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(OpenThemeFileFromData(theme, out), S_OK);
            assert_eq!((raw[0], raw[raw.len() - 1]), (0x99, 0x99));
            let extracted = out.read_unaligned();
            assert_ne!(extracted, 0);
            assert_ne!(extracted, first_file);
            assert!(Arc::ptr_eq(&original, &opened_file(extracted).unwrap()));

            // Extracted HTHEMEFILE remains valid after the source HTHEME is closed.
            assert_eq!(CloseThemeData(theme), S_OK);
            assert_eq!(OpenThemeFileFromData(theme, &mut slot), E_HANDLE);
            assert_eq!(slot, 0);

            let reopened = OpenThemeDataFromFile(extracted, null_mut(), list.as_ptr(), 0);
            assert_ne!(reopened, 0);
            assert_eq!(IsThemePartDefined(reopened, 1, 0), TRUE);
            assert_eq!(CloseThemeData(reopened), S_OK);
            assert_eq!(CloseThemeFile(extracted), S_OK);
            assert_eq!(CloseThemeFile(extracted), E_HANDLE);
        }
    }

    #[test]
    fn dump_loaded_theme_validates_inputs_and_formats_modes_deterministically() {
        unsafe {
            let empty = to_wide_z("");
            let dummy = to_wide_z(r"C:\Temp\dump.txt");
            assert_eq!(DumpLoadedThemeToTextFile(0, dummy.as_ptr(), FALSE, FALSE), E_HANDLE);

            let original = style();
            let file_token = register_file(original.clone());
            let list = to_wide_z("Button");
            let theme_token = OpenThemeDataFromFile(file_token, null_mut(), list.as_ptr(), 0);
            assert_ne!(theme_token, 0);
            // HTHEME is not an HTHEMEFILE.
            assert_eq!(
                DumpLoadedThemeToTextFile(theme_token, dummy.as_ptr(), FALSE, TRUE),
                E_HANDLE
            );
            assert_eq!(
                DumpLoadedThemeToTextFile(file_token, null(), FALSE, FALSE),
                E_POINTER
            );
            assert_eq!(
                DumpLoadedThemeToTextFile(file_token, empty.as_ptr(), FALSE, FALSE),
                E_INVALIDARG
            );
            assert_eq!(CloseThemeData(theme_token), S_OK);
            assert_eq!(CloseThemeFile(file_token), S_OK);

            let unpacked_summary = format_theme_dump(&original, false, false);
            let unpacked_full = format_theme_dump(&original, false, true);
            let packed_summary = format_theme_dump(&original, true, false);
            let packed_full = format_theme_dump(&original, true, true);

            assert!(unpacked_summary.contains("[Theme]\r\nFile=fixture.msstyles\r\n"));
            assert!(unpacked_summary.contains("Color=Sky\r\nSize=Normal\r\n"));
            assert!(unpacked_summary.contains("[Classes]\r\n"));
            assert!(unpacked_summary.contains("BUTTON="));
            assert!(!unpacked_summary.contains("[SysMetrics]"));
            assert!(!unpacked_summary.contains("48 64 80"));

            assert!(unpacked_full.contains("[SysMetrics]\r\n"));
            assert!(unpacked_full.contains("1401=Skin\r\n"));
            assert!(unpacked_full.contains("[BUTTON:1:0]\r\n"));
            assert!(unpacked_full.contains("48 64 80"));
            assert!(unpacked_full.len() > unpacked_summary.len());

            assert!(packed_summary.starts_with("Theme|File=fixture.msstyles|Color=Sky|Size=Normal|"));
            assert!(packed_summary.contains("Classes|"));
            assert!(packed_summary.len() < unpacked_summary.len());

            assert!(packed_full.contains("SysMetrics|"));
            assert!(packed_full.contains("BUTTON:1:0|"));
            assert!(packed_full.contains("48 64 80"));
            assert!(packed_full.len() < unpacked_full.len());
            assert!(packed_full.len() > packed_summary.len());
        }
    }

    #[test]
    fn register_default_theme_respects_override_and_restores_registry() {
        unsafe {
            assert_eq!(RegisterDefaultTheme(null(), FALSE), E_POINTER);
            let empty = to_wide_z("");
            assert!(RegisterDefaultTheme(empty.as_ptr(), TRUE) < 0);

            let _guard = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
            let prior = [
                ("DllName", read_theme_manager_value("DllName")),
                ("ColorName", read_theme_manager_value("ColorName")),
                ("SizeName", read_theme_manager_value("SizeName")),
                ("ThemeActive", read_theme_manager_value("ThemeActive")),
            ];
            let prior_active_cache = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).take();

            let clear_and_write = |values: &[(&str, Option<String>)]| {
                let mut key = null_mut();
                if reg::RegCreateKeyExW(
                    HKCU,
                    to_wide_z(THEME_MANAGER).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    2,
                    null_mut(),
                    &mut key,
                    null_mut(),
                ) == 0
                {
                    for (name, val) in values {
                        let wname = to_wide_z(name);
                        if let Some(v) = val {
                            let data = to_wide_z(v);
                            reg::RegSetValueExW(
                                key,
                                wname.as_ptr(),
                                0,
                                1,
                                data.as_ptr().cast(),
                                (data.len() * 2) as u32,
                            );
                        } else {
                            reg::RegDeleteValueW(key, wname.as_ptr());
                        }
                    }
                    reg::RegCloseKey(key);
                }
            };

            // Start from an empty ThemeManager key.
            clear_and_write(&[
                ("DllName", None),
                ("ColorName", None),
                ("SizeName", None),
                ("ThemeActive", None),
            ]);

            let first = Style::parse(
                fixture("[Button]\nBorderSize=1\n", 3),
                &Selection {
                    file: r"C:\Themes\First\First.msstyles".into(),
                    color: String::new(),
                    size: String::new(),
                },
            )
            .unwrap();
            let second = Style::parse(
                fixture("[Button]\nBorderSize=2\n", 3),
                &Selection {
                    file: r"C:\Themes\Second\Second.msstyles".into(),
                    color: String::new(),
                    size: "Large".into(),
                },
            )
            .unwrap();

            assert_eq!(register_default(&first, false), Ok((true, false)));
            assert_eq!(
                read_theme_manager_value("DllName").as_deref(),
                Some(r"C:\Themes\First\First.msstyles")
            );
            assert_eq!(read_theme_manager_value("ColorName").as_deref(), Some("Sky"));
            assert_eq!(read_theme_manager_value("SizeName").as_deref(), Some("Normal"));
            assert_eq!(read_theme_manager_value("ThemeActive").as_deref(), Some("0"));

            // fOverride=FALSE preserves existing registration.
            assert_eq!(register_default(&second, false), Ok((false, false)));
            assert_eq!(
                read_theme_manager_value("DllName").as_deref(),
                Some(r"C:\Themes\First\First.msstyles")
            );

            // fOverride=TRUE replaces the registered default.
            assert_eq!(register_default(&second, true), Ok((true, false)));
            assert_eq!(
                read_theme_manager_value("DllName").as_deref(),
                Some(r"C:\Themes\Second\Second.msstyles")
            );
            assert_eq!(read_theme_manager_value("SizeName").as_deref(), Some("Large"));

            // Restore prior guest registry & cache state.
            clear_and_write(&prior);
            *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = prior_active_cache;
        }
    }
}
