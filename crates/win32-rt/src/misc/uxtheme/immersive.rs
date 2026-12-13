//! Win10 immersive color and dark-mode APIs. See Wine 12.0-rc2
//! dlls/uxtheme/{system.c,tests/system.c} and dlls/windows.ui/uisettings.c
//! (Copyright 2023 Mohamad Al-Jaf) for the ABIs, color channel order
//! and HKCU AccentPalette layout. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The private Win10 enum values and named-record layout are documented in
//! https://gist.github.com/razielanarki/6d707ffdcf49709904feaec8210cb1cf
//! We expose only colors backed by the guest desktop. This is the current
//! user palette model, without the old Win8 collection of preset themes.

use super::visual;
use crate::advapi32 as reg;
use crate::misc::windows_ui::ACCENT_PALETTE;
use crate::strings::to_wide_z;
use crate::types::*;
use crate::user32::{misc, window};
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

const NAMES: [&str; 10] = [
    "ApplicationText",
    "SystemAccentLight3",
    "SystemAccentLight2",
    "SystemAccentLight1",
    "SystemAccent",
    "SystemAccentDark1",
    "SystemAccentDark2",
    "SystemAccentDark3",
    "SystemText",
    "StartBackground",
];

#[repr(C)]
struct NamedType {
    name: usize,
    kind: u32,
    reserved: u32,
}

// #100 returns the address of the pointer, not the string. The pointers
// remain valid across palette changes and for the lifetime of the module.
static WIDE: LazyLock<[Vec<u16>; NAMES.len()]> = LazyLock::new(|| NAMES.map(to_wide_z));
static TYPES: LazyLock<[NamedType; NAMES.len()]> = LazyLock::new(|| {
    std::array::from_fn(|i| NamedType {
        name: WIDE[i].as_ptr() as usize,
        kind: i as u32,
        reserved: 0,
    })
});

pub(super) unsafe extern "win64" fn GetImmersiveColorNamedTypeByIndex(
    index: u32,
) -> *const LPCWSTR {
    TYPES
        .get(index as usize)
        .map_or(null(), |entry| std::ptr::addr_of!(entry.name).cast())
}

pub(super) unsafe extern "win64" fn GetImmersiveColorTypeFromName(name: LPCWSTR) -> u32 {
    let Ok(units) = visual::read_units(name, 128) else {
        return u32::MAX;
    };
    let Ok(text) = String::from_utf16(&units) else {
        return u32::MAX;
    };
    let Some(tail) = text.strip_prefix("Immersive") else {
        return u32::MAX;
    };
    NAMES
        .iter()
        .position(|n| *n == tail)
        .map_or(u32::MAX, |i| i as u32)
}

#[derive(Clone, Copy)]
struct Policy {
    set: i32,
    palette: [u32; 7],
    start: u32,
    high_contrast: bool,
}

static POLICY: Mutex<Option<Policy>> = Mutex::new(None);
static MODE: AtomicI32 = AtomicI32::new(0);
static ALLOWED: LazyLock<Mutex<HashMap<usize, Weak<window::Window>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn preserving_error<T>(action: impl FnOnce() -> T) -> T {
    let saved = crate::teb::last_error();
    let result = action();
    crate::teb::set_last_error(saved);
    result
}

fn accent_value(name: &str, filter: u32, out: &mut [u32]) -> Result<u32, u32> {
    const ACCENT: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent";
    let mut size = std::mem::size_of_val(out) as u32;
    let status = unsafe {
        reg::RegGetValueW(
            0x8000_0001usize as HANDLE,
            to_wide_z(ACCENT).as_ptr(),
            to_wide_z(name).as_ptr(),
            filter,
            null_mut(),
            out.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status == 0 {
        Ok(size)
    } else {
        Err(status as u32)
    }
}

fn accent_dword(name: &str) -> Result<u32, u32> {
    let mut out = [0];
    match accent_value(name, 0x10, &mut out)? {
        // RRF_RT_REG_DWORD
        4 => Ok(out[0]),
        _ => Err(13), // ERROR_INVALID_DATA
    }
}

fn high_contrast() -> bool {
    let mut hc = [16u32, 0, 0, 0]; // HIGHCONTRASTW
    unsafe {
        misc::SystemParametersInfoW(0x42, 16, hc.as_mut_ptr().cast(), 0) != FALSE && hc[1] & 1 != 0
    }
}

impl Policy {
    fn load() -> Self {
        // On a clean guest profile no key exists. No registry writes or
        // host preference changes are needed to produce the default palette.
        let set = match accent_dword("ColorSet_Version3") {
            Ok(value @ 0..=24) => value as i32,
            Err(2 | 3) => 0,
            _ => -1,
        };
        let mut raw = [0; 8];
        let mut palette = ACCENT_PALETTE;
        if matches!(accent_value("AccentPalette", 8, &mut raw), Ok(28 | 32)) {
            palette.copy_from_slice(&raw[..7]);
        }
        if let Ok(accent) = accent_dword("AccentColorMenu") {
            palette[3] = accent;
        }
        Self {
            set,
            palette,
            start: accent_dword("StartColorMenu").unwrap_or(palette[3]),
            high_contrast: high_contrast(),
        }
    }

    fn current(force: bool) -> Self {
        let mut policy = POLICY.lock().unwrap_or_else(|e| e.into_inner());
        if force {
            *policy = None;
        }
        *policy.get_or_insert_with(Self::load)
    }

    fn color(&self, kind: u32, hc: bool) -> u32 {
        if hc {
            let index = match kind {
                0 | 8 => 8,  // COLOR_WINDOWTEXT
                1..=7 => 13, // COLOR_HIGHLIGHT
                9 => 5,      // COLOR_WINDOW
                _ => return 0,
            };
            return 0xff00_0000 | unsafe { misc::GetSysColor(index) };
        }
        let text = |dark| if dark { 0xffffffff } else { 0xff000000 };
        match kind {
            0 => text(apps_use_dark_mode()),
            1..=7 => 0xff00_0000 | self.palette[kind as usize - 1],
            8 => text(unsafe { visual::ShouldSystemUseDarkMode() != 0 }),
            9 => 0xff00_0000 | self.start,
            _ => 0,
        }
    }
}

pub unsafe extern "win64" fn GetImmersiveUserColorSetPreference(
    force: BOOL,
    skip_retry: BOOL,
) -> i32 {
    preserving_error(|| {
        let set = Policy::current(force != FALSE).set;
        if set < 0 && skip_retry == FALSE {
            Policy::current(true).set.max(0)
        } else {
            set
        }
    })
}

pub unsafe extern "win64" fn GetImmersiveColorFromColorSetEx(
    set: UINT,
    kind: UINT,
    ignore_high_contrast: BOOL,
    cache_mode: UINT,
) -> DWORD {
    preserving_error(|| {
        let policy = Policy::current(false);
        if set != policy.set.max(0) as u32 || kind as usize >= NAMES.len() {
            return 0;
        }
        let hc = ignore_high_contrast == FALSE
            && if cache_mode == 1 {
                let hc = high_contrast();
                if let Some(current) = POLICY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    current.high_contrast = hc;
                }
                hc
            } else {
                policy.high_contrast
            };
        policy.color(kind, hc)
    })
}

pub(super) fn apps_use_dark_mode() -> bool {
    match MODE.load(Ordering::Relaxed) {
        2 => true,  // ForceDark
        3 => false, // ForceLight
        _ => unsafe { visual::ShouldAppsUseDarkMode() != 0 },
    }
}

fn repaint_frames(menus_only: bool) {
    for hwnd in window::top_level_windows() {
        if !menus_only
            || unsafe { misc::GetMenu(hwnd as HWND) != 0 }
            || misc::existing_system_menu(hwnd as HWND) != 0
        {
            window::invalidate_frame(hwnd);
        }
    }
}

pub(super) unsafe extern "win64" fn RefreshImmersiveColorPolicyState() {
    preserving_error(|| {
        Policy::current(true);
        repaint_frames(false);
    });
}

pub(super) unsafe extern "win64" fn SetPreferredAppMode(mode: i32) -> i32 {
    // Windows 10 1903+ uses the four-value enum at #135.
    if !(0..4).contains(&mode) {
        return MODE.load(Ordering::Relaxed);
    }
    let previous = MODE.swap(mode, Ordering::Relaxed);
    if mode != previous {
        preserving_error(|| repaint_frames(false));
    }
    previous
}

pub(super) unsafe extern "win64" fn FlushMenuThemes() {
    // The USER32 menu renderer holds no separate HTHEME cache. Invalidate
    // the owning frames to repaint their menus on the next WM_NCPAINT.
    preserving_error(|| repaint_frames(true));
}

pub(super) fn forget_window(hwnd: usize) {
    ALLOWED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd);
}

fn live_window(hwnd: HWND) -> Option<Arc<window::Window>> {
    let target = window::get(hwnd as usize)?;
    let valid = {
        let data = target.data();
        !data.message_only && !data.destroying
    };
    valid.then_some(target)
}

pub(super) unsafe extern "win64" fn AllowDarkModeForWindow(hwnd: HWND, allow: BOOLEAN) -> BOOLEAN {
    let Some(target) = live_window(hwnd) else {
        return 0;
    };
    let changed = {
        let mut allowed = ALLOWED.lock().unwrap_or_else(|e| e.into_inner());
        if allow == 0 {
            allowed.remove(&target.hwnd).is_some()
        } else {
            allowed
                .insert(target.hwnd, Arc::downgrade(&target))
                .is_none_or(|old| old.as_ptr() != Arc::as_ptr(&target))
        }
    };
    if changed {
        preserving_error(|| window::invalidate_frame(target.hwnd));
    }
    1
}

pub(super) unsafe extern "win64" fn IsDarkModeAllowedForWindow(hwnd: HWND) -> BOOLEAN {
    let Some(target) = live_window(hwnd) else {
        return 0;
    };
    ALLOWED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&target.hwnd)
        .is_some_and(|w| w.as_ptr() == Arc::as_ptr(&target)) as BOOLEAN
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lookup, lookup_ordinal};

    #[test]
    fn immersive_namespace_and_known_colors() {
        let dll = "uxtheme.dll";
        assert_eq!(std::mem::size_of::<NamedType>(), 16);
        for (slot, name) in [
            (95, "GetImmersiveColorFromColorSetEx"),
            (98, "GetImmersiveUserColorSetPreference"),
        ] {
            assert!(lookup(dll, name).is_some());
            assert_eq!(lookup_ordinal(dll, slot), lookup(dll, name));
        }
        for (slot, name) in [
            (96, "GetImmersiveColorTypeFromName"),
            (100, "GetImmersiveColorNamedTypeByIndex"),
            (104, "RefreshImmersiveColorPolicyState"),
            (133, "AllowDarkModeForWindow"),
            (135, "SetPreferredAppMode"),
            (136, "FlushMenuThemes"),
            (137, "IsDarkModeAllowedForWindow"),
        ] {
            assert!(lookup_ordinal(dll, slot).is_some());
            assert!(lookup(dll, name).is_none());
            assert!(lookup(dll, &format!("#{slot}")).is_none());
        }

        unsafe {
            for (i, name) in NAMES.iter().enumerate() {
                let record = GetImmersiveColorNamedTypeByIndex(i as u32);
                assert!(!record.is_null());
                assert_eq!(record.read_unaligned(), WIDE[i].as_ptr());
                assert_eq!(record.cast::<u32>().add(2).read_unaligned(), i as u32);
                let mut raw = vec![0x47u8];
                raw.extend(
                    to_wide_z(&format!("Immersive{name}"))
                        .into_iter()
                        .flat_map(u16::to_le_bytes),
                );
                let kind = GetImmersiveColorTypeFromName(raw.as_ptr().add(1).cast());
                assert_eq!(kind, i as u32);
            }
            assert!(GetImmersiveColorNamedTypeByIndex(NAMES.len() as u32).is_null());
            assert!(GetImmersiveColorNamedTypeByIndex(u32::MAX).is_null());
            assert_eq!(GetImmersiveColorTypeFromName(null()), u32::MAX);
            for invalid in [
                "",
                "ApplicationText",
                "NoSuchImmersiveColorName",
                "Immersive",
            ] {
                assert_eq!(
                    GetImmersiveColorTypeFromName(to_wide_z(invalid).as_ptr()),
                    u32::MAX
                );
            }
            let old = SetPreferredAppMode(2);
            crate::teb::set_last_error(0xdecafbad);
            let set = GetImmersiveUserColorSetPreference(TRUE, FALSE) as u32;
            assert!(set <= 24);
            assert_eq!(
                GetImmersiveColorFromColorSetEx(set, 0, FALSE, 0),
                0xffffffff
            );
            assert_eq!(SetPreferredAppMode(4), 2);
            assert_eq!(SetPreferredAppMode(-1), 2);
            assert_eq!(SetPreferredAppMode(3), 2);
            assert_eq!(GetImmersiveColorFromColorSetEx(set, 0, TRUE, 0), 0xff000000);
            assert_eq!(GetImmersiveColorFromColorSetEx(set, u32::MAX, FALSE, 0), 0);
            assert_eq!(GetImmersiveColorFromColorSetEx(u32::MAX, 0, FALSE, 0), 0);
            assert_eq!(SetPreferredAppMode(old), 3);
            assert_eq!(crate::teb::last_error(), 0xdecafbad);
        }
    }

    #[test]
    fn palette_is_opaque_abgr_and_system_colors_follow_high_contrast() {
        let policy = Policy {
            set: 0,
            palette: [0x22112233, 2, 3, 4, 5, 6, 0x7f993399],
            start: 0x00123456,
            high_contrast: false,
        };
        assert_eq!(policy.color(1, false), 0xff112233);
        assert_eq!(policy.color(4, false), 0xff000004);
        assert_eq!(policy.color(7, false), 0xff993399);
        assert_eq!(policy.color(9, false), 0xff123456);
        assert_eq!(
            policy.color(4, true),
            0xff000000 | unsafe { misc::GetSysColor(13) }
        );
        assert_eq!(
            policy.color(9, true),
            0xff000000 | unsafe { misc::GetSysColor(5) }
        );
    }

    #[test]
    fn dark_mode_allowed_is_per_live_hwnd() {
        let create = || {
            window::create_virtual_dialog_hwnd(
                "ThemeDarkModeTest",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND
        };
        let a = create();
        let b = create();
        assert!(!a.is_null() && !b.is_null() && a != b);
        unsafe {
            assert_eq!(AllowDarkModeForWindow(null_mut(), 1), 0);
            assert_eq!(IsDarkModeAllowedForWindow(a), 0);
            assert_eq!(AllowDarkModeForWindow(a, 1), 1);
            assert_eq!(IsDarkModeAllowedForWindow(a), 1);
            assert_eq!(IsDarkModeAllowedForWindow(b), 0);
            assert_eq!(AllowDarkModeForWindow(a, 0), 1);
            assert_eq!(IsDarkModeAllowedForWindow(a), 0);
            assert_eq!(AllowDarkModeForWindow(b, 1), 1);
            FlushMenuThemes();
            RefreshImmersiveColorPolicyState();
            assert_eq!(IsDarkModeAllowedForWindow(b), 1);
            assert_ne!(window::DestroyWindow(a), FALSE);
            assert_ne!(window::DestroyWindow(b), FALSE);
            assert_eq!(IsDarkModeAllowedForWindow(b), 0);
            assert_eq!(AllowDarkModeForWindow(a, 1), 0);
            assert!(!ALLOWED.lock().unwrap().contains_key(&(b as usize)));
        }
    }
}
