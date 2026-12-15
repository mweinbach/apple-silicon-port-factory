//! Resource-only visual styles. An absent or invalid ThemeManager selection
//! leaves the desktop classic. Style files are never mapped as executable code.
//!
//! Adapted from Wine 12.0-rc2 dlls/uxtheme/{msstyles,system,uxini}.c and
//! include/uxtheme.h, Copyright 2003-2004 Kevin Koltzau.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{buffered, theme_keys, E_HANDLE, STG_E_INVALIDPARAMETER};
use crate::advapi32 as reg;
use crate::kernel32::memory::{guest_io_accessible, write_guest_io_bytes};
use crate::misc::gdi32 as gdi;
use crate::strings::to_wide_z;
use crate::types::*;
use crate::user32::{
    resources::{
        Name::{Id, Text},
        Resources,
    },
    window, RECT,
};
use std::collections::{HashMap, HashSet};
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex};

mod animation562;
pub(crate) use animation562::animation_duration;
mod draw;
pub(super) mod files;
pub(super) mod ini;
pub(super) mod preview;
mod property;
mod schema;
mod stream;
pub use stream::GetThemeStream;
pub use draw::*;
pub use property::*;
use schema::Kind;

const E_PROP_ID_UNSUPPORTED: HRESULT = 0x8007_0490u32 as HRESULT;
const BAD_FORMAT: HRESULT = 0x8007_000bu32 as HRESULT;
const THEME_MANAGER: &str = r"Software\Microsoft\Windows\CurrentVersion\ThemeManager";
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;

unsafe fn read_string(p: LPCWSTR, limit: usize) -> Result<String, HRESULT> {
    read_units(p, limit).map(|units| String::from_utf16_lossy(&units))
}

pub(super) unsafe fn read_units(p: LPCWSTR, limit: usize) -> Result<Vec<u16>, HRESULT> {
    let mut units = Vec::new();
    for i in 0..limit {
        let unit = buffered::input(p.wrapping_add(i)).map_err(|_| E_POINTER)?;
        if unit == 0 {
            return Ok(units);
        }
        units.push(unit);
    }
    Err(E_INVALIDARG)
}

unsafe fn write_string(out: LPWSTR, capacity: i32, text: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if capacity <= 0 {
        return E_INVALIDARG;
    }
    let bytes: Vec<_> = text
        .encode_utf16()
        .take(capacity as usize - 1)
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    if guest_io_accessible(out as usize, bytes.len(), true)
        && write_guest_io_bytes(out.cast(), &bytes).is_ok()
    {
        S_OK
    } else {
        E_POINTER
    }
}

// Only padding-free ABI values (integers, arrays of integers and RECT).
unsafe fn output<T: Copy>(p: *mut T, value: Result<T, HRESULT>) -> HRESULT {
    match value {
        Err(hr) => hr,
        Ok(value) if buffered::output(p, value) => S_OK,
        Ok(_) => E_POINTER,
    }
}

fn win32_error(code: u32) -> HRESULT {
    if code == 0 {
        E_FAIL
    } else {
        (0x8007_0000 | (code & 0xffff)) as HRESULT
    }
}

#[derive(Clone, Eq, PartialEq)]
struct Selection {
    file: String,
    color: String,
    size: String,
}

impl Selection {
    fn configured(require_active: bool) -> Option<Self> {
        let _guard = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
        let subkey = to_wide_z(THEME_MANAGER);
        let read = |name: &str| {
            let mut buf = [0u16; 260];
            let mut bytes = std::mem::size_of_val(&buf) as u32;
            // RRF_RT_REG_SZ also expands a REG_EXPAND_SZ DllName.
            let rc = unsafe {
                reg::RegGetValueW(
                    HKCU,
                    subkey.as_ptr(),
                    to_wide_z(name).as_ptr(),
                    2,
                    null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            if rc != 0 || bytes % 2 != 0 {
                return None;
            }
            let len = buf.iter().position(|&c| c == 0)?;
            String::from_utf16(&buf[..len]).ok()
        };
        if require_active && read("ThemeActive")? != "1" {
            return None;
        }
        let file = read("DllName")?;
        if file.is_empty() {
            return None;
        }
        Some(Self {
            file,
            color: read("ColorName").unwrap_or_default(),
            size: read("SizeName").unwrap_or_default(),
        })
    }
}

fn wide_resource(bytes: &[u8]) -> Option<String> {
    if bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|v| u16::from_le_bytes([v[0], v[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

fn name_list(resources: &Resources, kind: &str) -> Result<Vec<String>, HRESULT> {
    let data = resources.get(Text(kind), Id(1)).ok_or(BAD_FORMAT)?;
    if data.len() > 1024 * 1024 {
        return Err(BAD_FORMAT);
    }
    let list = wide_resource(data).ok_or(BAD_FORMAT)?;
    if !list.ends_with('\0') || list.starts_with('\0') {
        return Err(BAD_FORMAT);
    }
    Ok(list
        .split('\0')
        .take_while(|name| !name.is_empty())
        .map(str::to_owned)
        .collect())
}

fn metadata(resources: &Resources) -> Result<(Vec<String>, Vec<String>), HRESULT> {
    if resources.get(Text("PACKTHEM_VERSION"), Id(1)) != Some(&[3, 0][..]) {
        return Err(BAD_FORMAT);
    }
    Ok((
        name_list(resources, "COLORNAMES")?,
        name_list(resources, "SIZENAMES")?,
    ))
}

fn ini_resource(resources: &Resources, name: &str) -> Option<String> {
    let bytes = resources.get(Text("TEXTFILE"), Text(name))?;
    if bytes.len() > 8 * 1024 * 1024 {
        return None;
    }
    wide_resource(bytes)
}

fn ini_lines(s: &str) -> impl Iterator<Item = &str> {
    s.trim_start_matches('\u{feff}')
        .split('\0')
        .next()
        .unwrap_or_default()
        .lines()
        .map(|line| line.split(';').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
}

fn resource_string(resources: &Resources, index: u16) -> Option<String> {
    let mut block = resources.get(Id(6), Id(index / 16 + 1))?;
    for i in 0..=index % 16 {
        let len = block.get(..2)?;
        let end = 2 + u16::from_le_bytes([len[0], len[1]]) as usize * 2;
        let data = block.get(2..end)?;
        if i == index % 16 && !data.is_empty() {
            return wide_resource(data);
        }
        block = block.get(end..)?;
    }
    None
}

fn documentation(resources: &Resources, key: &str) -> Option<String> {
    // Standard documentation strings are RT_STRING entries 5000..5007.
    if let Some((id @ 601..=608, _)) = schema::property(&key.to_ascii_uppercase()) {
        if let Some(value) = resource_string(resources, (id - 601 + 5000) as u16) {
            return Some(value);
        }
    }
    let ini = ini_resource(resources, "THEMES_INI")?;
    let mut in_doc = false;
    for line in ini_lines(&ini) {
        if line.starts_with('[') {
            in_doc = line.eq_ignore_ascii_case("[documentation]");
        } else if in_doc {
            if let Some((name, value)) = line.split_once('=') {
                if name.trim().eq_ignore_ascii_case(key) {
                    return Some(value.trim().to_owned());
                }
            }
        }
    }
    None
}

fn read_file(file: &str) -> Result<Resources, HRESULT> {
    Resources::open(file).map_err(|code| {
        if code == err::ERROR_INVALID_DATA {
            BAD_FORMAT
        } else {
            win32_error(code)
        }
    })
}

pub unsafe extern "win64" fn GetThemeDocumentationProperty(
    file: LPCWSTR,
    property: LPCWSTR,
    out: LPWSTR,
    capacity: i32,
) -> HRESULT {
    let file = match read_string(file, 32768) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let key = match read_string(property, 256) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let resources = match read_file(&file) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    if let Err(hr) = metadata(&resources) {
        return hr;
    }
    match documentation(&resources, &key) {
        Some(value) => write_string(out, capacity, &value),
        None => E_PROP_ID_UNSUPPORTED,
    }
}

struct Property {
    kind: Kind,
    raw: String,
}

type Properties = HashMap<i32, Property>;
type Sections = HashMap<(i32, i32), Properties>;

struct Style {
    selected: Selection,
    classes: HashMap<String, Sections>,
    metrics: Properties,
    resources: Resources,
}

fn section(name: &str) -> Option<(String, i32, i32)> {
    let (name, state) = match name.split_once('(') {
        Some((name, state)) => (name, Some(state.strip_suffix(')')?)),
        None => (name, None),
    };
    let (key, part) = match name.split_once('.') {
        Some((key, part)) => (key, Some(part)),
        None => (name, None),
    };
    let class = key.split_once("::").map_or(key, |(_, c)| c);
    if class.is_empty() {
        return None;
    }
    let (part, state) = schema::section(class, part, state)?;
    Some((key.to_owned(), part, state))
}

impl Style {
    fn parse(resources: Resources, requested: &Selection) -> Result<Self, HRESULT> {
        let (colors, sizes) = metadata(&resources)?;
        let select = |list: &[String], wanted: &str| {
            list.iter()
                .position(|value| wanted.is_empty() || value.eq_ignore_ascii_case(wanted))
                .ok_or(E_PROP_ID_UNSUPPORTED)
        };
        let color = select(&colors, &requested.color)?;
        let size = select(&sizes, &requested.size)?;
        let index = color
            .checked_mul(sizes.len())
            .and_then(|n| n.checked_add(size))
            .ok_or(BAD_FORMAT)?;
        let names = name_list(&resources, "FILERESNAMES")?;
        let ini =
            ini_resource(&resources, names.get(index).ok_or(BAD_FORMAT)?).ok_or(BAD_FORMAT)?;
        let mut style = Self {
            selected: Selection {
                file: requested.file.clone(),
                color: colors[color].clone(),
                size: sizes[size].clone(),
            },
            classes: HashMap::new(),
            metrics: HashMap::new(),
            resources,
        };
        let mut current: Option<&mut Properties> = None;
        for line in ini_lines(&ini) {
            if line.starts_with('[') {
                current = None;
                let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
                    continue;
                };
                if name.eq_ignore_ascii_case("SysMetrics") {
                    current = Some(&mut style.metrics);
                } else if let Some((key, part, state)) = section(&name.to_ascii_uppercase()) {
                    current = Some(
                        style
                            .classes
                            .entry(key)
                            .or_default()
                            .entry((part, state))
                            .or_default(),
                    );
                }
                continue;
            }
            let Some(props) = current.as_deref_mut() else {
                continue;
            };
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            if let Some((id, kind)) = schema::property(&name.trim().to_ascii_uppercase()) {
                // A repeated section can add properties, the first definition wins.
                props.entry(id).or_insert_with(|| Property {
                    kind,
                    raw: value.trim().to_owned(),
                });
            }
        }
        if style.classes.is_empty() {
            return Err(BAD_FORMAT);
        }
        Ok(style)
    }
}

struct Cache {
    request: Selection,
    style: Arc<Style>,
}
static ACTIVE: Mutex<Option<Cache>> = Mutex::new(None);
// Serialize multi-value registry reads with the changes made by ApplyTheme
// and EnableTheming. No drawing, file I/O or callback runs under this lock.
static SETTINGS: Mutex<()> = Mutex::new(());

fn load(request: Selection) -> Result<Arc<Style>, HRESULT> {
    {
        let cached = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cached.as_ref().filter(|c| c.request == request) {
            return Ok(entry.style.clone());
        }
    }
    // File I/O and registry calls must never run under a theme table lock.
    let style = Arc::new(Style::parse(read_file(&request.file)?, &request)?);
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Cache {
        request,
        style: style.clone(),
    });
    Ok(style)
}

fn active() -> Option<Arc<Style>> {
    load(Selection::configured(true)?).ok()
}

pub unsafe extern "win64" fn IsThemeActive() -> BOOL {
    let result = active().is_some();
    crate::teb::set_last_error(0);
    result as BOOL
}

pub unsafe extern "win64" fn IsAppThemed() -> BOOL {
    IsThemeActive()
}

pub unsafe extern "win64" fn IsCompositionActive() -> BOOL {
    let mut enabled = FALSE;
    if crate::misc::dwmapi::DwmIsCompositionEnabled(&mut enabled) == S_OK {
        enabled
    } else {
        FALSE
    }
}

// UXTHEME.132 and .138 query different preferences. A missing value
// keeps the light default. Preserve the caller's last error as verified by
// Wine 12.0-rc2 dlls/uxtheme/tests/system.c.
unsafe fn dark_mode(name: &str) -> BOOLEAN {
    const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    let previous = crate::teb::last_error();
    let mut light = 1u32;
    let mut size = 4u32;
    let rc = reg::RegGetValueW(
        HKCU,
        to_wide_z(PERSONALIZE).as_ptr(),
        to_wide_z(name).as_ptr(),
        0x10, // RRF_RT_REG_DWORD
        null_mut(),
        std::ptr::addr_of_mut!(light).cast(),
        &mut size,
    );
    crate::teb::set_last_error(previous);
    (rc == 0 && size == 4 && light == 0) as BOOLEAN
}

pub(super) unsafe extern "win64" fn ShouldAppsUseDarkMode() -> BOOLEAN {
    dark_mode("AppsUseLightTheme")
}

pub(super) unsafe extern "win64" fn ShouldSystemUseDarkMode() -> BOOLEAN {
    dark_mode("SystemUsesLightTheme")
}

pub unsafe extern "win64" fn EnableTheming(enable: BOOL) -> HRESULT {
    let enabled = enable != FALSE;
    if active().is_some() == enabled {
        return S_OK;
    }
    if enabled {
        let Some(request) = Selection::configured(false) else {
            return E_PROP_ID_UNSUPPORTED;
        };
        if let Err(hr) = load(request) {
            return hr;
        }
    }
    let guard = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    let mut key = null_mut();
    let rc = reg::RegOpenKeyExW(HKCU, to_wide_z(THEME_MANAGER).as_ptr(), 0, 2, &mut key);
    if rc != 0 {
        return win32_error(rc);
    }
    let value = to_wide_z(if enabled { "1" } else { "0" });
    let rc = reg::RegSetValueExW(
        key,
        to_wide_z("ThemeActive").as_ptr(),
        0,
        1,
        value.as_ptr().cast(),
        4,
    );
    reg::RegCloseKey(key);
    if rc != 0 {
        return win32_error(rc);
    }
    if !enabled {
        ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
    drop(guard);
    notify_theme_changed();
    S_OK
}

unsafe fn notify_theme_changed() {
    let mut pending = window::top_level_windows();
    let mut seen = HashSet::new();
    while let Some(hwnd) = pending.pop() {
        if seen.insert(hwnd) {
            pending.extend(window::children_of(hwnd));
            crate::user32::message::PostMessageW(hwnd as HWND, 0x031a, 0, 0);
        }
    }
}

pub unsafe extern "win64" fn GetCurrentThemeName(
    file: LPWSTR,
    file_len: i32,
    color: LPWSTR,
    color_len: i32,
    size: LPWSTR,
    size_len: i32,
) -> HRESULT {
    let Some(style) = active() else {
        return E_PROP_ID_UNSUPPORTED;
    };
    let selected = &style.selected;
    for (out, cap, value) in [
        (file, file_len, &selected.file),
        (color, color_len, &selected.color),
        (size, size_len, &selected.size),
    ] {
        if !out.is_null() && cap > 0 {
            let hr = write_string(out, cap, value);
            if hr != S_OK {
                return hr;
            }
        }
    }
    S_OK
}

struct Class {
    style: Arc<Style>,
    key: String,
    dpi: u32,
    bitmaps: Mutex<draw::BitmapCache>,
    force_rect: bool,
}

impl Class {
    fn find(style: Arc<Style>, list: &str, app: Option<&str>, dpi: u32) -> Option<Self> {
        for name in list.split(';').filter(|s| !s.is_empty()) {
            let (namespace, base) = match name.split_once("::") {
                Some(_) if app.is_some() => return None,
                Some((prefix, class)) => (Some(prefix), class),
                None => (app, name),
            };
            if base.eq_ignore_ascii_case("globals") {
                continue;
            }
            let mut key = base.to_ascii_uppercase();
            if let Some(prefix) = namespace {
                let qualified = format!("{}::{key}", prefix.to_ascii_uppercase());
                if style.classes.contains_key(&qualified) {
                    key = qualified;
                }
            }
            if style.classes.contains_key(&key) {
                return Some(Self {
                    style,
                    key,
                    dpi,
                    bitmaps: Mutex::default(),
                    force_rect: false,
                });
            }
        }
        None
    }

    fn chain(&self) -> impl Iterator<Item = (&str, &Sections)> {
        let base = self.key.split_once("::").map(|(_, name)| name);
        [Some(self.key.as_str()), base, Some("GLOBALS")]
            .into_iter()
            .flatten()
            .filter_map(|name| {
                self.style
                    .classes
                    .get(name)
                    .map(|sections| (name, sections))
            })
    }

    fn lookup(&self, part: i32, state: i32, prop: i32) -> Option<(&Property, i32)> {
        // State, part, class. At each level the application override precedes
        // the base class, followed by the global section.
        for key in [(part, state), (part, 0), (0, 0)] {
            for (name, sections) in self.chain() {
                if let Some(value) = sections.get(&key).and_then(|p| p.get(&prop)) {
                    let origin = if key.1 != 0 {
                        0
                    } else if key.0 != 0 {
                        1
                    } else if name == "GLOBALS" {
                        3
                    } else {
                        2
                    };
                    return Some((value, origin));
                }
            }
        }
        None
    }
}

// A monotonic token never exposes an Arc address or revives a closed handle.
// Cloning under the lock keeps concurrent queries alive through CloseThemeData.
static CLASSES: LazyLock<Mutex<HashMap<usize, Arc<Class>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn class(theme: usize) -> Result<Arc<Class>, HRESULT> {
    CLASSES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&theme)
        .cloned()
        .ok_or(E_HANDLE)
}

fn register(class: Class) -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0x5548_0000_0000_0001);
    let token = NEXT.fetch_add(1, Ordering::Relaxed);
    CLASSES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(token, Arc::new(class));
    token
}

unsafe fn window_name(hwnd: HWND, slot: usize) -> Option<String> {
    let atom = window::GetPropW(hwnd, theme_keys()[slot] as usize as LPCWSTR);
    if atom == usize::MAX {
        return Some(String::new());
    }
    if atom == 0 || atom > u16::MAX as usize {
        return None;
    }
    let mut buf = [0u16; 256];
    let n = crate::kernel32::process::GetAtomNameW(atom as u16, buf.as_mut_ptr(), 256);
    if n == 0 {
        None
    } else {
        String::from_utf16(buf.get(..n as usize)?).ok()
    }
}

unsafe fn open(
    hwnd: HWND,
    list: LPCWSTR,
    dpi: u32,
    flags: u32,
    source: impl FnOnce() -> Option<Arc<Style>>,
) -> usize {
    if list.is_null() {
        crate::teb::set_last_error(E_POINTER as u32);
        return 0;
    }
    let valid_window = window::exists(hwnd as usize);
    let opened = source().and_then(|style| {
        let app = valid_window.then(|| window_name(hwnd, 1)).flatten();
        let override_list = valid_window.then(|| window_name(hwnd, 2)).flatten();
        let list = override_list.or_else(|| read_string(list, 32768).ok())?;
        if app.as_deref() == Some("") {
            return None;
        }
        let mut selected = Class::find(style, &list, app.as_deref(), dpi)?;
        // OTD_FORCE_RECT_SIZING. OTD_NONCLIENT permits callers to supply
        // a non-client DC and imposes no additional bounds on this renderer.
        selected.force_rect = flags & 1 != 0;
        Some(selected)
    });
    let handle = opened.map_or(0, register);
    if valid_window {
        window::SetPropW(hwnd, theme_keys()[0] as usize as LPCWSTR, handle);
    }
    crate::teb::set_last_error(if handle == 0 {
        E_PROP_ID_UNSUPPORTED as u32
    } else {
        0
    });
    handle
}

unsafe fn open_for_window(
    hwnd: HWND,
    list: LPCWSTR,
    flags: u32,
    source: impl FnOnce() -> Option<Arc<Style>>,
) -> usize {
    if flags & !3 != 0 {
        crate::teb::set_last_error(E_INVALIDARG as u32);
        return 0;
    }
    let dpi = window::GetDpiForWindow(hwnd);
    open(
        hwnd,
        list,
        if dpi == 0 {
            window::GetDpiForSystem()
        } else {
            dpi
        },
        flags,
        source,
    )
}

pub unsafe extern "win64" fn OpenThemeDataEx(hwnd: HWND, list: LPCWSTR, flags: u32) -> usize {
    open_for_window(hwnd, list, flags, active)
}

pub unsafe extern "win64" fn OpenThemeData(hwnd: HWND, list: LPCWSTR) -> usize {
    OpenThemeDataEx(hwnd, list, 0)
}

pub unsafe extern "win64" fn OpenThemeDataForDpi(hwnd: HWND, list: LPCWSTR, dpi: u32) -> usize {
    open(
        hwnd,
        list,
        if dpi == 0 {
            window::GetDpiForSystem()
        } else {
            dpi
        },
        0,
        active,
    )
}

pub unsafe extern "win64" fn CloseThemeData(theme: usize) -> HRESULT {
    if let Some(hr) = super::retail::close_object_theme(theme) {
        return hr;
    }
    let removed = CLASSES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&theme);
    if removed.is_some() {
        S_OK
    } else {
        E_HANDLE
    }
}

pub unsafe extern "win64" fn IsThemePartDefined(theme: usize, part: i32, state: i32) -> BOOL {
    if super::retail::is_object_theme(theme) {
        crate::teb::set_last_error(0);
        return (part <= 0 && state <= 0) as BOOL;
    }
    let Ok(c) = class(theme) else {
        crate::teb::set_last_error(E_HANDLE as u32);
        return FALSE;
    };
    crate::teb::set_last_error(0);
    let defined = part > 0
        && state == 0
        && c.chain()
            .any(|(_, sections)| sections.keys().any(|k| k.0 == part));
    defined as BOOL
}

#[cfg(test)]
mod tests;
