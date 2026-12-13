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
                16,
                "OpenThemeDataFromFile",
                OpenThemeDataFromFile as FromFile as *const (),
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
}
