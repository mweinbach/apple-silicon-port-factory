//! Setup class icons and owned image lists. GUIDs and ABI adapted from Wine
//! 12.0-rc2 include/devguid.h and include/setupapi.h, Copyright (C) 2004
//! CodeWeavers (Aric Stewart), 2000 Andreas Mohr. LGPL-2.1-or-later.
//! Read only icon resources that the guest registry actually names. Never
//! load installer code or substitute an arbitrary stock icon for missing data.

use super::*;
use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
use crate::misc::comctl32_v6 as images;
use crate::user32::{cursor, misc::GetSystemMetrics};
use std::ptr::null_mut;

type Class = [u8; 16];
const UNKNOWN: Class = crate::com::guid("4d36e97e-e325-11ce-bfc1-08002be10318").to_bytes();
const UNKNOWN_INDEX: i32 = 18;
const ERROR_NO_DEVICE_ICON: u32 = 0xe000_0229;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const LIST_SIZE: u32 = 24; // Win64 SP_CLASSIMAGELIST_DATA
const ILC_MASK_COLOR32: u32 = 0x21;

// Documented SetupDiDrawMiniIcon indexes are independent of the device
// inventory and of the per-image-list indexes returned by GetClassImageIndex.
fn predefined(class: Class) -> Option<i32> {
    if class[4..] != UNKNOWN[4..] {
        return None;
    }
    match u32::from_le_bytes(class[..4].try_into().unwrap()) {
        0x4d36e966 | 0x4d36e97d => Some(0), // Computer, System
        0x4d36e968 | 0x4d36e96e => Some(2), // Display, Monitor
        0x4d36e972 => Some(3),              // Net
        0x4d36e96f => Some(5),              // Mouse
        0x4d36e96b => Some(6),              // Keyboard
        0x4d36e96c => Some(8),              // Media
        0x4d36e969 | 0x4d36e96a => Some(9), // FDC, HDC
        0x4d36e978 => Some(10),             // Ports
        0x4d36e979 => Some(14),             // Printer
        0x4d36e975 => Some(15),             // NetTrans
        0x4d36e973 => Some(16),             // NetClient
        0x4d36e974 => Some(17),             // NetService
        0x4d36e97e => Some(UNKNOWN_INDEX),
        _ => None,
    }
}

// IconPath is a list of shell resource specifiers. A bare Installer32
// DLL, in contrast, names a file in the guest system directory.
#[derive(Debug, PartialEq, Eq)]
struct Resource {
    file: String,
    index: i32,
}

impl Resource {
    fn new(path: &str, index: i32, system_dll: bool) -> Option<Self> {
        let path = path.trim().trim_matches('"').replace('/', "\\");
        let mut file = path.clone();
        if index == i32::MIN || path.is_empty() {
            return None;
        }
        for var in ["%SystemRoot%", "%windir%"] {
            if path
                .get(..var.len())
                .is_some_and(|v| v.eq_ignore_ascii_case(var))
                && path.as_bytes().get(var.len()) == Some(&b'\\')
            {
                file = format!("{WINDOWS_DIR}{}", &path[var.len()..]);
                break;
            }
        }
        if system_dll && !file.contains([':', '\\']) {
            file = format!(r"{SYSTEM_DIR}\{file}");
        }
        let b = file.as_bytes();
        if b.len() < 4
            || !b[0].is_ascii_alphabetic()
            || &b[1..3] != b":\\"
            || file.encode_utf16().count() >= 260
            || file[3..].split('\\').any(|s| {
                s.is_empty()
                    || s.ends_with(['.', ' '])
                    || s.contains([':', '%', '*', '?', '"', '<', '>', '|'])
                    || s.chars().any(char::is_control)
            })
        {
            return None;
        }
        Some(Self { file, index })
    }

    fn parse(spec: &str) -> Option<Self> {
        let (file, index) = spec.rsplit_once(',')?;
        Self::new(file, index.trim().parse().ok()?, false)
    }

    fn extract(&self, small: bool) -> Option<Icon> {
        let (cx, cy) = size(small);
        let mut handle = 0;
        let count = unsafe {
            cursor::PrivateExtractIconsW(
                to_wide_z(&self.file).as_ptr(),
                self.index,
                cx,
                cy,
                &mut handle,
                null_mut(),
                1,
                0,
            )
        };
        if handle == 0 {
            return None;
        }
        let icon = Icon(handle);
        (count == 1).then_some(icon)
    }
}

fn size(small: bool) -> (i32, i32) {
    let metric = if small { 49 } else { 11 }; // SM_CXSMICON / SM_CXICON
    unsafe { (GetSystemMetrics(metric), GetSystemMetrics(metric + 1)) }
}

struct Icon(usize);

impl Drop for Icon {
    fn drop(&mut self) {
        unsafe {
            cursor::DestroyIcon(self.0);
        }
    }
}

fn legacy(class: Class) -> Option<Resource> {
    let value = registry::class_text(class, (DEVICE_CLASS, 4))?
        .trim()
        .parse::<i32>()
        .ok()?;
    match value {
        i32::MIN | 1 => None,
        ..=-1 => Resource::new("setupapi.dll", value, true),
        _ => {
            let dll = registry::class_text(class, (DEVICE_CLASS, 5))
                .or_else(|| registry::class_text(class, (DEVICE_CLASS, 6)))?;
            let name = if let Some(quoted) = dll.trim().strip_prefix('"') {
                quoted.split_once('"')?.0
            } else {
                dll.split(',').next()?
            };
            // The legacy Icon value is a positive resource ID. Zero means
            // the first group; PrivateExtractIcons uses negative IDs.
            Resource::new(name, -value, true)
        }
    }
}

fn registered<T>(class: Class, mut load: impl FnMut(Resource) -> Option<T>) -> Option<T> {
    if class != UNKNOWN && !CLASSES.contains(&class) {
        return None;
    }
    if let Ok((DEVPROP_TYPE_STRING_LIST, data)) =
        registry::class_value(class, (DEVICE_CLASS, 12), 0)
    {
        if registry::properties::valid_value(DEVPROP_TYPE_STRING_LIST, &data) {
            let words: Vec<_> = data
                .chunks_exact(2)
                .map(|v| u16::from_le_bytes([v[0], v[1]]))
                .collect();
            for word in words.split(|&v| v == 0).take_while(|s| !s.is_empty()) {
                let Some(source) = String::from_utf16(word)
                    .ok()
                    .and_then(|s| Resource::parse(&s))
                else {
                    continue;
                };
                if let Some(icon) = load(source) {
                    return Some(icon);
                }
            }
        }
    }
    load(legacy(class)?)
}

fn large_icon(class: Class) -> Option<(Resource, Icon)> {
    registered(class, |source| {
        let icon = source.extract(false)?;
        Some((source, icon))
    })
}

struct Mini {
    source: Resource,
    index: i32,
    icon: Arc<Icon>,
}

struct MiniState {
    classes: HashMap<Class, Mini>,
    custom: HashMap<i32, Arc<Icon>>,
    next_index: i32,
}

impl Default for MiniState {
    fn default() -> Self {
        Self {
            classes: HashMap::new(),
            custom: HashMap::new(),
            next_index: UNKNOWN_INDEX + 1,
        }
    }
}

#[derive(Default)]
struct MiniCache(Mutex<MiniState>);

impl MiniCache {
    fn get(&self, class: Class, source: Resource) -> Option<(i32, Arc<Icon>)> {
        let cached = |entry: &Mini| (entry.index, Arc::clone(&entry.icon));
        let same = |entry: &&Mini| entry.source == source;
        if let Some(entry) = self.0.lock().unwrap().classes.get(&class).filter(same) {
            return Some(cached(entry));
        }
        // Never perform file IO or icon destruction with the cache locked.
        let icon = Arc::new(source.extract(true)?);
        let mut state = self.0.lock().unwrap();
        if let Some(entry) = state.classes.get(&class).filter(same) {
            return Some(cached(entry));
        }
        // Keep an existing class's slot stable if its registration changes.
        // A concurrent image-list builder retains its old image until copied.
        let index = if let Some(slot) = predefined(class) {
            slot
        } else if let Some(entry) = state.classes.get(&class) {
            entry.index
        } else {
            let slot = state.next_index;
            let Some(next) = slot.checked_add(1) else {
                drop(state);
                return None;
            };
            state.next_index = next;
            slot
        };
        let old = state.classes.insert(
            class,
            Mini {
                source,
                index,
                icon: Arc::clone(&icon),
            },
        );
        drop(state);
        drop(old);
        Some((index, icon))
    }

    fn add_custom(&self, icon: Icon) -> Option<i32> {
        let icon = Arc::new(icon);
        let mut state = self.0.lock().unwrap();
        // Custom slots have process lifetime and no individual removal API.
        if state.custom.len() >= 4096 {
            return None;
        }
        let slot = state.next_index;
        let Some(next) = slot.checked_add(1) else {
            drop(state);
            return None;
        };
        state.next_index = next;
        state.custom.insert(slot, icon);
        Some(slot)
    }

    fn lookup(&self, index: i32) -> Option<Arc<Icon>> {
        let state = self.0.lock().unwrap();
        state.custom.get(&index).map(Arc::clone).or_else(|| {
            state
                .classes
                .values()
                .find(|entry| entry.index == index)
                .map(|entry| Arc::clone(&entry.icon))
        })
    }
}

fn mini_cache() -> &'static MiniCache {
    static MINI: OnceLock<MiniCache> = OnceLock::new();
    MINI.get_or_init(Default::default)
}

pub(in super::super) fn add_custom_mini_icon(handle: usize) -> Option<i32> {
    if handle == 0 {
        return None;
    }
    mini_cache().add_custom(Icon(handle))
}

fn registered_mini(class: Class) -> Option<(i32, Arc<Icon>)> {
    registered(class, |source| mini_cache().get(class, source))
}

pub unsafe extern "win64" fn SetupDiGetClassBitmapIndex(class: *const u8, index: *mut i32) -> BOOL {
    if !accessible(index as usize, 4, true)
        || (!class.is_null() && !accessible(class as usize, 16, false))
    {
        return setup_error(ERROR_INVALID_PARAMETER);
    }
    let value = read_guid(class).and_then(|guid| {
        predefined(guid).or_else(|| registered_mini(guid).map(|(index, _)| index))
    });
    index.write_unaligned(value.unwrap_or(UNKNOWN_INDEX));
    if value.is_some() {
        setup_result(CR_SUCCESS)
    } else {
        setup_error(ERROR_NO_DEVICE_ICON)
    }
}

pub unsafe extern "win64" fn SetupDiLoadClassIcon(
    class: *const u8,
    large: *mut usize,
    mini: *mut i32,
) -> BOOL {
    if (large.is_null() && mini.is_null())
        || (!class.is_null() && !accessible(class as usize, 16, false))
        || (!large.is_null() && !accessible(large as usize, 8, true))
        || (!mini.is_null() && !accessible(mini as usize, 4, true))
    {
        return setup_error(ERROR_INVALID_PARAMETER);
    }
    if large.is_null() {
        return SetupDiGetClassBitmapIndex(class, mini);
    }
    let mut guid = read_guid(class).unwrap_or(UNKNOWN);
    let Some((source, icon)) = large_icon(guid).or_else(|| {
        if guid == UNKNOWN {
            return None;
        }
        guid = UNKNOWN;
        large_icon(guid)
    }) else {
        return setup_error(ERROR_NO_DEVICE_ICON);
    };
    if !mini.is_null() {
        let Some(i) =
            predefined(guid).or_else(|| mini_cache().get(guid, source).map(|(index, _)| index))
        else {
            return setup_error(ERROR_NO_DEVICE_ICON);
        };
        mini.write_unaligned(i);
    }
    large.write_unaligned(icon.0);
    std::mem::forget(icon); // Caller now owns the large HICON.
    setup_result(CR_SUCCESS)
}

struct ClassImages {
    handle: usize,
    indices: HashMap<Class, i32>,
}

impl ClassImages {
    fn build(
        classes: Vec<Class>,
        mut load: impl FnMut(Class) -> Option<Arc<Icon>>,
    ) -> Result<Self, u32> {
        let (cx, cy) = size(true);
        let handle = unsafe {
            images::ImageList_Create(cx, cy, ILC_MASK_COLOR32, classes.len() as i32 + 1, 1)
        };
        if handle.is_null() {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut list = Self {
            handle: handle as usize,
            indices: HashMap::new(),
        };
        // GetClassImageIndex must return a real Unknown image for classes
        // missing from the snapshot. Without one no complete list exists.
        for class in std::iter::once(UNKNOWN).chain(classes) {
            let Some(icon) = load(class) else {
                if class == UNKNOWN {
                    return Err(ERROR_NO_DEVICE_ICON);
                }
                continue;
            };
            let index = unsafe { images::ImageList_ReplaceIcon(handle, -1, icon.0) };
            if index < 0 {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            list.indices.insert(class, index);
        }
        Ok(list)
    }

    unsafe fn publish(self, data: *mut u8) {
        let token = devices::new_cookie();
        let handle = self.handle;
        lists().lock().unwrap().insert(token, self);
        data.add(8).cast::<usize>().write_unaligned(handle);
        data.add(16).cast::<usize>().write_unaligned(token);
    }
}

impl Drop for ClassImages {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe {
                images::ImageList_Destroy(self.handle as HANDLE);
            }
        }
    }
}

fn lists() -> &'static Mutex<HashMap<usize, ClassImages>> {
    static LISTS: OnceLock<Mutex<HashMap<usize, ClassImages>>> = OnceLock::new();
    LISTS.get_or_init(Default::default)
}

unsafe fn valid_list(data: *const u8, write: bool) -> bool {
    accessible(data as usize, LIST_SIZE as usize, write)
        && data.cast::<u32>().read_unaligned() == LIST_SIZE
}

unsafe fn token(data: *const u8, table: &HashMap<usize, ClassImages>) -> Option<usize> {
    let handle = data.add(8).cast::<usize>().read_unaligned();
    let token = data.add(16).cast::<usize>().read_unaligned();
    (table.get(&token)?.handle == handle).then_some(token)
}

pub unsafe extern "win64" fn SetupDiGetClassImageList(data: *mut u8) -> BOOL {
    if !valid_list(data, true) {
        return setup_error(ERROR_INVALID_USER_BUFFER);
    }
    let classes = match registry::setup_classes(registry::ClassQuery::All) {
        Ok(classes) => classes,
        Err(cr) => return setup_result(cr),
    };
    match ClassImages::build(classes, |class| {
        registered_mini(class).map(|(_, icon)| icon)
    }) {
        Ok(list) => {
            list.publish(data);
            setup_result(CR_SUCCESS)
        }
        Err(error) => setup_error(error),
    }
}
local_setup_ex!(SetupDiGetClassImageListExA,SetupDiGetClassImageList,LPCSTR,(data:*mut u8));
local_setup_ex!(SetupDiGetClassImageListExW,SetupDiGetClassImageList,LPCWSTR,(data:*mut u8));

pub unsafe extern "win64" fn SetupDiGetClassImageIndex(
    data: *const u8,
    class: *const u8,
    index: *mut i32,
) -> BOOL {
    if !valid_list(data, false) {
        return setup_error(ERROR_INVALID_USER_BUFFER);
    }
    if !accessible(index as usize, 4, true) || !accessible(class as usize, 16, false) {
        return setup_error(ERROR_INVALID_PARAMETER);
    }
    let table = lists().lock().unwrap();
    let Some(id) = token(data, &table) else {
        return setup_error(ERROR_INVALID_HANDLE);
    };
    let list = &table[&id];
    let guid = class.cast::<Class>().read_unaligned();
    let value = list.indices.get(&guid).unwrap_or(&list.indices[&UNKNOWN]);
    if *value >= images::ImageList_GetImageCount(list.handle as HANDLE) {
        return setup_error(ERROR_INVALID_HANDLE);
    }
    index.write_unaligned(*value);
    setup_result(CR_SUCCESS)
}

pub unsafe extern "win64" fn SetupDiDestroyClassImageList(data: *mut u8) -> BOOL {
    if !valid_list(data, true) {
        return setup_error(ERROR_INVALID_USER_BUFFER);
    }
    let mut list = {
        let mut table = lists().lock().unwrap();
        let Some(id) = token(data, &table) else {
            return setup_error(ERROR_INVALID_HANDLE);
        };
        table.remove(&id).unwrap()
    };
    let handle = std::mem::take(&mut list.handle);
    if images::ImageList_Destroy(handle as HANDLE) == FALSE {
        return setup_error(ERROR_INVALID_HANDLE);
    }
    data.add(8).cast::<usize>().write_unaligned(0);
    data.add(16).cast::<usize>().write_unaligned(0);
    setup_result(CR_SUCCESS)
}

// Win64 passes the by-value RECT indirectly, through the second argument.
// The HICON is retained across GDI calls without holding the image cache lock.
unsafe fn draw_mini(
    cache: &MiniCache,
    dc: usize,
    rect: *const u8,
    index: i32,
    flags: u32,
) -> Result<i32, u32> {
    const DMI_MASK: u32 = 1;
    const DMI_BKCOLOR: u32 = 2;
    const DMI_USERECT: u32 = 4;
    if !accessible(rect as usize, 16, false) || index < 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & 0xfff8 != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let [left, top, right, bottom] = rect.cast::<[i32; 4]>().read_unaligned();
    let width = right
        .checked_sub(left)
        .filter(|n| *n > 0)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let height = bottom
        .checked_sub(top)
        .filter(|n| *n > 0)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let (w, h, y) = if flags & DMI_USERECT != 0 {
        (width, height, top)
    } else {
        let (w, h) = size(true);
        (
            w,
            h,
            top.checked_add((height - h) / 2)
                .ok_or(ERROR_INVALID_PARAMETER)?,
        )
    };
    if w <= 0 || h <= 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let known = cache.lookup(index);
    let icon = known
        .or_else(|| {
            CLASSES
                .into_iter()
                .chain([UNKNOWN])
                .filter(|c| predefined(*c) == Some(index))
                .find_map(|c| registered_mini(c).map(|(_, icon)| icon))
        })
        .ok_or(ERROR_NO_DEVICE_ICON)?;
    let color = if flags & DMI_BKCOLOR != 0 {
        (flags >> 16) as i32
    } else {
        5
    };
    let brush = crate::user32::misc::GetSysColorBrush(color);
    if brush == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mode = if flags & DMI_MASK != 0 { 1 } else { 3 };
    if cursor::DrawIconEx(dc, left, y, icon.0, w, h, 0, brush, mode) == FALSE {
        return Err(crate::teb::last_error().max(1));
    }
    Ok(w)
}

pub unsafe extern "win64" fn SetupDiDrawMiniIcon(
    dc: usize,
    rect: *const u8,
    index: i32,
    flags: u32,
) -> i32 {
    draw_mini(mini_cache(), dc, rect, index, flags).unwrap_or_else(|e| {
        set_err(e);
        0
    })
}

#[cfg(test)]
mod tests;
