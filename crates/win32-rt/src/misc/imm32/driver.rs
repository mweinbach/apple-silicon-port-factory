//! Guest IME provider loading and request routing. Adapted from Wine
//! 12.0-rc2 dlls/imm32/imm.c and include/immdev.h. Copyright 1998 Patrik
//! Stridvall, 2002, 2003, 2007 CodeWeavers, Aric Stewart, 2022 Jacek
//! Caban and 2023 Rémi Bernon for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Only a registered guest System32 PE can supply these entry points.
//! Calls through the guest dispatcher are synchronous and never hold the
//! loader table, context table, or provider cache lock. An acquisition
//! keeps the module live through every reentrant call it makes.

use super::{layout, *};
use crate::user32::guest;
use crate::{LoaderOps, ProcName};
use std::sync::Arc;

mod request;
pub(crate) use request::send_ime_request;
pub(super) mod install;
pub use install::{ImmInstallIMEA, ImmInstallIMEW};
mod hotkey;
pub use hotkey::ImmSimulateHotKey;
mod menu;
pub use menu::{ImmGetImeMenuItemsA, ImmGetImeMenuItemsW};
mod selection;
pub(crate) use selection::switch_layout;
pub(super) use selection::{
    active, ensure, notify as notify_selected, unselect, virtual_key, Selection,
};
pub use selection::{ImmActivateLayout, ImmProcessKey, ImmTranslateMessage};
mod composition;
pub(super) use self::composition::set as set_composition;
mod dictionary;
pub use dictionary::*;
mod conversion;
pub use conversion::*;

const ERROR_BUSY: u32 = 170;
const IME_PROP_UNICODE: u32 = 0x0008_0000;
const IME_PROP_END_UNLOAD: u32 = 1;
const MAX_OUTPUT: usize = 4 * 1024 * 1024;
const MAX_UNITS: usize = 32768;
const DEFAULT_LAYOUT: usize = 0x0409_0409;

#[derive(Copy, Clone)]
#[repr(usize)]
enum Api {
    Inquire,
    Destroy,
    Select,
    Configure,
    Escape,
    Active,
    ToAscii,
    Notify,
    Register,
    Unregister,
    Enum,
    Composition,
    Conversion,
    ProcessKey,
    Styles,
    Menu,
}

const REQUIRED: [(Api, &str); 16] = [
    (Api::Inquire, "ImeInquire"),
    (Api::Destroy, "ImeDestroy"),
    (Api::Select, "ImeSelect"),
    (Api::Configure, "ImeConfigure"),
    (Api::Escape, "ImeEscape"),
    (Api::Active, "ImeSetActiveContext"),
    (Api::ToAscii, "ImeToAsciiEx"),
    (Api::Notify, "NotifyIME"),
    (Api::Register, "ImeRegisterWord"),
    (Api::Unregister, "ImeUnregisterWord"),
    (Api::Enum, "ImeEnumRegisterWord"),
    (Api::Composition, "ImeSetCompositionString"),
    (Api::Conversion, "ImeConversionList"),
    (Api::ProcessKey, "ImeProcessKey"),
    (Api::Styles, "ImeGetRegisterWordStyle"),
    (Api::Menu, "ImeGetImeMenuItems"),
];

pub(super) struct Provider {
    module: usize,
    entry: [usize; REQUIRED.len()],
    info: [u32; 7], // IMEINFO, all DWORDs
    ui_class: [u16; 16],
}

fn callable() -> bool {
    crate::has_guest_dispatcher() && crate::user32::misc::can_invoke_guest_hooks_on_this_thread()
}

impl Provider {
    pub(super) fn module(&self) -> usize { self.module }
    pub(super) fn info(&self) -> [u32; 7] { self.info }
    pub(super) fn ui_class(&self) -> [u16; 16] { self.ui_class }
    pub(super) fn dpi_entries(&self) -> [usize; 16] {
        use Api::*;
        [Inquire, Conversion, Register, Unregister, Styles, Enum, Configure, Destroy,
            Escape, ProcessKey, Select, Active, ToAscii, Notify, Composition, Menu]
            .map(|api| self.entry[api as usize])
    }

    fn wide(&self) -> bool {
        self.info[1] & IME_PROP_UNICODE != 0
    }

    fn property(&self, index: u32) -> u32 {
        match index {
            0xffff_fffc => 0x0004_0000, // IMEVER_0400
            4 | 8 | 12 | 16 | 20 | 24 => self.info[index as usize / 4],
            _ => 0,
        }
    }

    // All IME entries use only integer and pointer slots. Narrowing is
    // explicit at each public boundary (particularly UINT vs LRESULT).
    unsafe fn call(&self, api: Api, args: [usize; 6]) -> usize {
        let Some(loader) = crate::try_loader() else {
            return 0;
        };
        let entry = self.entry[api as usize];
        if !callable()
            || !loader.is_module_live(self.module)
            || loader.module_from_address(entry) != Some(self.module)
            || !loader.is_guest_pe_code(entry)
        {
            return 0;
        }
        let [a, b, c, d, e, f] = args;
        crate::call_guest8(
            entry, a as u64, b as u64, c as u64, d as u64, e as u64, f as u64, 0, 0,
        ) as usize
    }

    unsafe fn inspect(loader: &dyn LoaderOps, module: usize, expected: &str) -> Option<Self> {
        if loader.is_builtin_module(module)
            || !loader.is_module_live(module)
            || !loader
                .module_path(Some(module))?
                .replace('/', "\\")
                .eq_ignore_ascii_case(expected)
        {
            return None;
        }
        let mut ime = Self {
            module,
            entry: [0; REQUIRED.len()],
            info: [0; 7],
            ui_class: [0; 16],
        };
        for (api, name) in REQUIRED {
            let address = loader.get_proc_address(module, ProcName::Name(name))?;
            if loader.module_from_address(address) != Some(module)
                || !loader.is_guest_pe_code(address)
            {
                return None;
            }
            ime.entry[api as usize] = address;
        }
        let mut info = [0u32; 7];
        let mut class = [0u16; 260];
        if ime.call(
            Api::Inquire,
            [
                info.as_mut_ptr() as usize,
                class.as_mut_ptr() as usize,
                0,
                0,
                0,
                0,
            ],
        ) as BOOL
            == FALSE
        {
            return None;
        }
        if info[0] as usize > MAX_OUTPUT {
            log::warn!("ImmLoadIME: unsupported private block size {}", info[0]);
            ime.call(Api::Destroy, [0; 6]);
            return None;
        }
        ime.info = info;
        if ime.wide() {
            ime.ui_class.copy_from_slice(&class[..16]);
        } else {
            let bytes = std::slice::from_raw_parts(class.as_ptr().cast::<u8>(), std::mem::size_of_val(&class));
            let Some(text) = decode_fixed(bytes, false) else {
                ime.call(Api::Destroy, [0; 6]);
                return None;
            };
            for (unit, ch) in ime.ui_class.iter_mut().zip(text.encode_utf16()) {
                *unit = ch;
            }
        }
        ime.ui_class[15] = 0;
        Some(ime)
    }
}

pub(super) fn provider_path(value: &str) -> Option<String> {
    // Restrict the DLL name before the load, including paths that would
    // otherwise resolve through a search directory, UNC or a device name.
    let dir = crate::kernel32::sysinfo::SYSTEM_DIR;
    let value = value.replace('/', "\\");
    let name = match value.rsplit_once('\\') {
        Some((parent, file)) if parent.eq_ignore_ascii_case(dir) => file,
        Some(_) => return None,
        None => value.as_str(),
    };
    let (base, extension) = name.rsplit_once('.')?;
    if base.is_empty()
        || name.starts_with([' ', '.'])
        || base.ends_with([' ', '.'])
        || name
            .chars()
            .any(|c| c.is_control() || ":*?\"<>|".contains(c))
        || !(extension.eq_ignore_ascii_case("ime") || extension.eq_ignore_ascii_case("dll"))
    {
        return None;
    }
    let path = format!("{dir}\\{name}");
    let wide = crate::strings::to_wide_z(&path);
    (wide.len() <= 260 && unsafe { crate::ntdll::RtlIsDosDeviceName_U(wide.as_ptr()) } == 0)
        .then_some(path)
}

unsafe fn open(hkl: usize) -> Option<Arc<Provider>> {
    let value = layout::value(hkl, "Ime File")?;
    let Some(path) = provider_path(&value) else {
        log::warn!("ImmLoadIME: only registered guest System32 providers are supported");
        return None;
    };
    let loader = crate::try_loader()?;
    let module = loader.load_library(&path, 0x800).ok()?; // LOAD_LIBRARY_SEARCH_SYSTEM32
    let Some(provider) = Provider::inspect(loader, module, &path) else {
        loader.free_library(module);
        return None;
    };
    Some(Arc::new(provider))
}

#[derive(Default)]
struct Providers {
    live: HashMap<usize, Arc<Provider>>,
    // Reserve a key while guest code could reenter DllMain, ImeInquire
    // or ImeDestroy. Recursion fails promptly instead of deadlocking.
    changing: HashSet<usize>,
}

fn providers() -> &'static Mutex<Providers> {
    static TABLE: OnceLock<Mutex<Providers>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

fn key(hkl: usize) -> Option<usize> {
    let value = hkl as u32;
    if value == 0 || (hkl != value as usize && hkl != value as i32 as usize) {
        return None;
    }
    Some(value as usize)
}

pub(super) fn loaded_provider(hkl: usize) -> Option<(usize, Arc<Provider>)> {
    let hkl = key(hkl)?;
    let provider = crate::thread::defer_lock(providers()).live.get(&hkl)?.clone();
    crate::try_loader()?.is_module_live(provider.module).then_some((hkl, provider))
}

unsafe fn acquire(hkl: usize) -> Option<Arc<Provider>> {
    if super::legacy::legacy_disabled() {
        return None;
    }
    let hkl = key(hkl)?;
    if !callable() {
        return None;
    }
    {
        let mut cache = crate::thread::defer_lock(providers());
        if let Some(module) = cache.live.get(&hkl) {
            return Some(module.clone());
        }
        if !cache.changing.insert(hkl) {
            crate::teb::set_last_error(ERROR_BUSY);
            return None;
        }
    }
    let result = open(hkl);
    let mut cache = crate::thread::defer_lock(providers());
    cache.changing.remove(&hkl);
    if let Some(module) = &result {
        cache.live.insert(hkl, module.clone());
    }
    result
}

unsafe fn with_ime<T: Default>(hkl: usize, call: impl FnOnce(&Provider) -> T) -> T {
    let Some(module) = acquire(hkl) else {
        return T::default();
    };
    let result = call(&module);
    let automatic = module.info[1] & IME_PROP_END_UNLOAD != 0;
    drop(module);
    if automatic {
        let error = crate::teb::last_error();
        ImmFreeLayout(hkl);
        crate::teb::set_last_error(error);
    }
    result
}

pub(super) unsafe fn property(hkl: usize, index: u32) -> Option<u32> {
    let hkl = key(hkl)?;
    if hkl == DEFAULT_LAYOUT && layout::value(hkl, "Ime File").is_none() {
        return None;
    }
    Some(with_ime(hkl, |ime| ime.property(index)))
}

pub unsafe extern "win64" fn ImmLoadIME(hkl: usize) -> BOOL {
    acquire(hkl).is_some() as BOOL
}

pub unsafe extern "win64" fn ImmFreeLayout(hkl: usize) -> BOOL {
    let Some(hkl) = key(hkl) else { return FALSE };
    if hkl != DEFAULT_LAYOUT && crate::user32::input::layout_in_use(hkl) {
        crate::teb::set_last_error(ERROR_BUSY);
        return FALSE;
    }
    let provider = {
        let mut cache = crate::thread::defer_lock(providers());
        if cache.changing.contains(&hkl) {
            crate::teb::set_last_error(ERROR_BUSY);
            return FALSE;
        }
        let Some(ime) = cache.live.get(&hkl) else {
            // Wine's API is idempotent for a layout with no driver.
            return TRUE;
        };
        if Arc::strong_count(ime) != 1 || !callable() {
            crate::teb::set_last_error(ERROR_BUSY);
            return FALSE;
        }
        cache.changing.insert(hkl);
        cache.live.remove(&hkl).unwrap()
    };
    let destroyed = provider.call(Api::Destroy, [0; 6]) as BOOL;
    super::client115::on_layout_unloaded(hkl);
    selection::forget(hkl);
    let released = crate::try_loader().is_some_and(|loader| loader.free_library(provider.module));
    crate::thread::defer_lock(providers()).changing.remove(&hkl);
    (destroyed != FALSE && released) as BOOL
}

// Owned strings keep source and target encodings separate even when an
// IME makes a reentrant call which mutates the originating guest buffer.
enum Text {
    Missing,
    Ansi(Vec<u8>),
    Wide(Vec<u16>),
}

impl Text {
    unsafe fn read(value: usize, from_wide: bool, to_wide: bool, optional: bool) -> Option<Self> {
        if value == 0 && optional {
            return Some(Self::Missing);
        }
        let text = guest::text(value as *const u8, !from_wide, MAX_UNITS)?;
        Some(if to_wide {
            Self::Wide(crate::strings::to_wide_z(&text))
        } else {
            let mut bytes = text.into_bytes();
            bytes.push(0);
            Self::Ansi(bytes)
        })
    }
    fn address(&self) -> usize {
        match self {
            Self::Missing => 0,
            Self::Ansi(buf) => buf.as_ptr() as usize,
            Self::Wide(buf) => buf.as_ptr() as usize,
        }
    }
}

fn decode_fixed(source: &[u8], wide: bool) -> Option<String> {
    if wide {
        let units = source
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|&u| u != 0)
            .collect::<Vec<_>>();
        String::from_utf16(&units).ok()
    } else {
        let end = source.iter().position(|&x| x == 0).unwrap_or(source.len());
        Some(std::str::from_utf8(&source[..end]).ok()?.to_owned())
    }
}

fn encode_fixed(out: &mut [u8], wide: bool, text: &str) -> usize {
    out.fill(0);
    let unit = if wide { 2 } else { 1 };
    let mut cursor = 0;
    for c in text.chars() {
        let n = if wide {
            c.len_utf16() * 2
        } else {
            c.len_utf8()
        };
        if cursor + n + unit > out.len() {
            break;
        }
        if wide {
            for value in c.encode_utf16(&mut [0u16; 2]) {
                out[cursor..cursor + 2].copy_from_slice(&value.to_le_bytes());
                cursor += 2;
            }
        } else {
            c.encode_utf8(&mut out[cursor..cursor + n]);
            cursor += n;
        }
    }
    cursor + unit
}

#[cfg(test)]
mod tests;

#[cfg(test)]
impl Provider {
    pub(super) fn for_test(module: usize, entry: [usize; 16], info: [u32; 7], ui_class: [u16; 16]) -> Self {
        Self { module, entry, info, ui_class }
    }
}
