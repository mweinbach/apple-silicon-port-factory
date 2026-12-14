//! Verified guest-local Win64 `win32u.dll` text-stack readiness and session
//! font-loading syscalls (`win32u::text166`).
//!
//! # Implemented exports (2 `win32u.dll` syscalls)
//! - `win32u!NtGdiWaitForTextReady() -> BOOL`:
//!   synchronizes on the guest session text-stack startup phase
//!   (`gdi32::add_initial_fonts()`, baseline stock-font materialization, and
//!   one-shot local permanent font loading for `marlett.ttf`,
//!   `HKLM\Software\Microsoft\Windows NT\CurrentVersion\Fonts`, and
//!   `HKLM\Software\Microsoft\Windows NT\CurrentVersion\Console\RasterFonts`).
//!   Concurrent threads block on a real `Condvar` while startup is in progress;
//!   the initializing thread passes re-entrantly without self-deadlock
//!   (matching `IsCurrentThreadAddInitialFontsThread`). Preserves `LastError`
//!   and returns `TRUE` on success; sets `LastError = ERROR_INTERNAL_ERROR`
//!   (`1359`, `RtlNtStatusToDosError(STATUS_INTERNAL_ERROR)`) and returns
//!   `FALSE` if the text stack fails to initialize.
//! - `win32u!NtUserLW_LoadFonts(remote: BOOL) -> BOOL`:
//!   ensures session text-stack readiness, then executes the requested startup
//!   phase while preserving `LastError`:
//!   - `remote == 0` (local phase, invoked by `user32!LoadLocalFonts` and
//!     `UserOnGreTextReady`): attempts `marlett.ttf` via `gdi32::AddFontResourceW`
//!     and runs one-shot permanent registry font loading (`HKLM\...\Fonts` and
//!     `HKLM\...\Console\RasterFonts`, including immediate subkeys, guarded by
//!     the session `permanent_fonts_loaded` latch).
//!   - `remote != 0` (per-user / remote phase, invoked by
//!     `user32!LoadRemoteFonts`): ensures the local permanent phase has
//!     completed, then enumerates `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts`
//!     and `HKLM\Software\Microsoft\Windows NT\CurrentVersion\Fonts` (plus
//!     immediate subkeys) and loads any unregistered `REG_SZ` font files into
//!     `gdi32`'s live font table (appending `.FON` when a value lacks `.`).
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB inspection)
//! Verified against retail Windows 11 `10.0.26100.863` x64:
//! - `win32u.dll` (`7l7jm0tw`, ImageBase `0x180000000`):
//!   - `NtGdiWaitForTextReady` (ordinal `650`, RVA `0x7790`, syscall `0x1329`).
//!   - `NtUserLW_LoadFonts` (ordinal `1153`, RVA `0xa8b0`, syscall `0x14b2`).
//! - `user32.dll` (`ke1f8san`):
//!   - `LoadLocalFonts` (`0x18006c8e0`): `xorl %ecx, %ecx; jmpq *__imp_win32u!NtUserLW_LoadFonts`.
//!   - `LoadRemoteFonts` (`0x1800680e0`): calls `NtUserLW_LoadFonts(1)` then tail-jumps to `gdi32!EnableEUDC(1)`.
//! - `gdi32.dll` (`3yeej40w`):
//!   - `GdiWaitForTextReady` (`0x18000c520`): forwards to `NtGdiWaitForTextReady`.
//! - `win32kfull.sys` (`qnt2bcs5`, ImageBase `0x1c0000000`, matching PDB
//!   `AD4A432B6CF0B6268BFD5143A39F4EFA1`, cross-checked with `43bds43r` and
//!   `zp91opoo`):
//!   - `NtGdiWaitForTextReady` (`0x1c0262040..0x1c0262079`): 0-arg, calls
//!     `UmfdHostLifeTimeManager::WaitForSessionRasterizerInitialization()`
//!     (`0x1c00b78bc`); if `NTSTATUS < 0`, calls `RtlNtStatusToDosError` and
//!     `EngSetLastError`; returns `(~(u32)status) >> 31` (`BOOL`).
//!   - `UmfdHostLifeTimeManager::WaitForSessionRasterizerInitialization`
//!     (`0x1c00b78bc..0x1c00b7a21`): checks session events `+0x5ea0`, `+0x5ea8`
//!     and bool `+0x5ee2` (missing -> `STATUS_INTERNAL_ERROR` `0xC00000E5`),
//!     fast-paths when all signaled, allows re-entry on the UMFD host or
//!     `IsCurrentThreadAddInitialFontsThread` (`0x1c01af1e0`, returning
//!     `STATUS_PENDING` `0x103 >= 0`), and waits on `+0x5ea0` / `+0x5ea8`.
//!   - `UmfdHostLifeTimeManager::AddInitialFonts` (`0x1c01a8e50..0x1c01a8fcf`):
//!     initializes EUDC/stock fonts, sets `+0x5ee2 = 1` and `+0x5ea0`, invokes
//!     `UserOnGreTextReady` (`0x1c01a8fd8`) which calls `UserReinitializeStockFonts`
//!     and `xxxLW_LoadFonts(0)` (`0x1c01a9030`), then signals `+0x5ea8`.
//!   - `NtUserLW_LoadFonts` (`0x1c01a9ff0..0x1c01aa026`) -> `xxxLW_LoadFonts`
//!     (`0x1c01aa030..0x1c01aa20a`): 1-arg `(BOOL bRemote /* %ecx */) -> BOOL`
//!     (sign-extended via `movslq %eax, %rbx`), calls
//!     `WaitForSessionRasterizerInitialization()` (returning `0` on `< 0` without
//!     calling `UserSetLastError`), then:
//!     - `bRemote == 0` (`0x1c01aa199..0x1c01aa1f9`): calls
//!       `xxxAddFontResourceW(L"marlett.ttf", 1, NULL)` (`0x1c0341db8`),
//!       `xxxLoadPermanentFonts()` (`0x1c01aa4c8..0x1c01aa55d`, latched by
//!       `session+0xecf8`, enumerating `PMAP_FONTS` `0x06` and
//!       `PMAP_CONSOLE_RASTERFONTS` `0x39`), sets `session+0xecfc = 1`, returns `1`.
//!     - `bRemote != 0` (`0x1c01aa0c0..0x1c01aa197`): waits for `session+0xecf8`,
//!       enumerates `PMAP_USER_FONTS` (`0x38`) and `PMAP_FONTS` (`0x06`), sets
//!       `W32GetUserGdiSessionState()+0x18 = 1`, returns `1`.
//!   - `xxxbEnumerateRegistryFonts` (`0x1c01aa214..0x1c01aa4bf`) &
//!     `xxxbEnumerateRegistryFontsInternal` (`0x1c00e2124..0x1c00e2355`): opens
//!     registry key with `KEY_READ` (`0x20019`), enumerates `REG_SZ` (`1`)
//!     values of the key and its immediate subkeys, appends `".FON"` when the
//!     value contains no `'.'` (`0x1c00e227c..0x1c00e233e`), and loads each
//!     via `xxxAddFontResourceW`.
//! - `win32kbase.sys` (`pexk4xyk`, PDB `6D76500C9E5AA59812CC93815DB95EA21`):
//!   - `OpenCacheKeyEx` (`0x1c00826b0`) / `aFastRegMap` (`0x1c0257380`, roots
//!     `0x1c0257320`): confirms `0x06` = `HKLM\Software\Microsoft\Windows NT\CurrentVersion\Fonts`,
//!     `0x36` = `HKLM\...\TrustedFonts` (CSRSS-only), `0x38` =
//!     `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts`, `0x39` =
//!     `HKLM\Software\Microsoft\Windows NT\CurrentVersion\Console\RasterFonts`.
//!
//! # Documented limits
//! - Partial: guest-local CoreText + `gdi32` font registry and guest registry
//!   (`HKLM`/`HKCU`) only; no cross-process CSRSS/Winlogon `fontdrvhost.exe`
//!   UMFD process, no Type-1 (`ClientLoadLocalT1Fonts`) or remote UNC font
//!   loading, and no host macOS/iOS font-database mutations.

use crate::advapi32;
use crate::misc::gdi32::{self, TEXTMETRICW};
use crate::ntdll;
use crate::strings;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, NTSTATUS, TRUE};
use std::mem::MaybeUninit;
use std::ptr::null_mut;
use std::sync::{Condvar, Mutex, OnceLock};

const STATUS_INTERNAL_ERROR: NTSTATUS = 0xC000_00E5u32 as NTSTATUS;
const ERROR_INTERNAL_ERROR: u32 = 1359; // RtlNtStatusToDosError(STATUS_INTERNAL_ERROR)

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;

const REG_FONTS_SUBKEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Fonts";
const REG_CONSOLE_RASTER_FONTS_SUBKEY: &str =
    r"Software\Microsoft\Windows NT\CurrentVersion\Console\RasterFonts";
const MARLETT_FONT_NAME: &str = "marlett.ttf";

// Stock font indices verified during session text initialization:
// SYSTEM_FONT (13), SYSTEM_FIXED_FONT (16), DEFAULT_GUI_FONT (17).
const STOCK_FONT_INDICES: [i32; 3] = [13, 16, 17];

const MAX_REG_VALUES_PER_KEY: u32 = 4096;
const MAX_REG_SUBKEYS_PER_KEY: u32 = 256;
const MAX_REG_NAME_WCHARS: usize = 16_384;
const MAX_REG_DATA_BYTES: usize = 32_768;
const MAX_FONT_PATH_WCHARS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextInitPhase {
    Uninitialized,
    Initializing { owner_tid: u32 },
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug)]
struct TextStartupState {
    phase: TextInitPhase,
    /// Mirrors `session+0x5ee2` (`s_SessionRasterizerInitialized`).
    rasterizer_ready: bool,
    /// Mirrors `session+0xecf8` (`gbPermanentFontsLoaded`, one-shot latch).
    permanent_fonts_loaded: bool,
}

impl Default for TextStartupState {
    fn default() -> Self {
        Self {
            phase: TextInitPhase::Uninitialized,
            rasterizer_ready: false,
            permanent_fonts_loaded: false,
        }
    }
}

struct TextStartupController {
    state: Mutex<TextStartupState>,
    ready_cv: Condvar,
}

/// Ensures an unwinding initializer transitions `Initializing` -> `Failed` and
/// wakes every waiting thread instead of leaving them deadlocked.
struct InitPhaseGuard<'a> {
    ctrl: &'a TextStartupController,
    committed: bool,
}

impl Drop for InitPhaseGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let mut st = self.ctrl.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(st.phase, TextInitPhase::Initializing { .. }) {
                st.phase = TextInitPhase::Failed;
                st.rasterizer_ready = false;
                self.ctrl.ready_cv.notify_all();
            }
        }
    }
}

impl TextStartupController {
    fn new() -> Self {
        Self {
            state: Mutex::new(TextStartupState::default()),
            ready_cv: Condvar::new(),
        }
    }

    unsafe fn ensure_text_ready<R, L>(
        &self,
        init_rasterizer: &mut R,
        load_font: &mut L,
    ) -> Result<(), NTSTATUS>
    where
        R: FnMut() -> bool,
        L: FnMut(&str) -> bool,
    {
        let current_tid = teb::thread_id();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match st.phase {
                    TextInitPhase::Ready if st.rasterizer_ready => return Ok(()),
                    TextInitPhase::Ready | TextInitPhase::Failed => {
                        return Err(STATUS_INTERNAL_ERROR);
                    }
                    TextInitPhase::Initializing { owner_tid } => {
                        if owner_tid == current_tid {
                            // Mirrors IsCurrentThreadAddInitialFontsThread (0x1c01af1e0)
                            // returning STATUS_PENDING (>= 0) without self-deadlock.
                            return Ok(());
                        }
                        st = self
                            .ready_cv
                            .wait(st)
                            .unwrap_or_else(|e| e.into_inner());
                    }
                    TextInitPhase::Uninitialized => {
                        st.phase = TextInitPhase::Initializing {
                            owner_tid: current_tid,
                        };
                        break;
                    }
                }
            }
        }

        let mut guard = InitPhaseGuard {
            ctrl: self,
            committed: false,
        };
        let saved_err = teb::last_error();
        let rasterizer_ok = init_rasterizer();
        if !rasterizer_ok {
            teb::set_last_error(saved_err);
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.phase = TextInitPhase::Failed;
            st.rasterizer_ready = false;
            guard.committed = true;
            self.ready_cv.notify_all();
            return Err(STATUS_INTERNAL_ERROR);
        }

        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.rasterizer_ready = true;
        }

        // Mirrors UserOnGreTextReady (0x1c01a8fd8) -> xxxLW_LoadFonts(0) before
        // signaling s_InitialFontsAddedEvent (0x5ea8).
        self.run_local_phase_inner(load_font);
        teb::set_last_error(saved_err);

        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.phase = TextInitPhase::Ready;
            guard.committed = true;
            self.ready_cv.notify_all();
        }
        Ok(())
    }

    unsafe fn run_local_phase_inner<L>(&self, load_font: &mut L)
    where
        L: FnMut(&str) -> bool,
    {
        // Mirrors xxxLW_LoadFonts(0) (0x1c01aa19c): always attempt marlett.ttf
        // before checking the one-shot permanent-fonts latch.
        let _ = load_font(MARLETT_FONT_NAME);

        let should_load_permanent = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            !st.permanent_fonts_loaded
        };
        if should_load_permanent {
            // Mirrors xxxLoadPermanentFonts (0x1c01aa4c8): PMAP_FONTS (0x06)
            // and PMAP_CONSOLE_RASTERFONTS (0x39), latched by session+0xecf8.
            enumerate_registry_fonts(HKEY_LOCAL_MACHINE, REG_FONTS_SUBKEY, load_font);
            enumerate_registry_fonts(
                HKEY_LOCAL_MACHINE,
                REG_CONSOLE_RASTER_FONTS_SUBKEY,
                load_font,
            );
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.permanent_fonts_loaded = true;
        }

    }

    unsafe fn wait_for_text_ready<R, L>(
        &self,
        init_rasterizer: &mut R,
        load_font: &mut L,
    ) -> BOOL
    where
        R: FnMut() -> bool,
        L: FnMut(&str) -> bool,
    {
        match self.ensure_text_ready(init_rasterizer, load_font) {
            Ok(()) => TRUE,
            Err(status) => {
                teb::set_last_status(status as u32);
                teb::set_last_error(ntstatus_to_dos_error(status));
                FALSE
            }
        }
    }

    unsafe fn lw_load_fonts<R, L>(
        &self,
        remote: BOOL,
        init_rasterizer: &mut R,
        load_font: &mut L,
    ) -> BOOL
    where
        R: FnMut() -> bool,
        L: FnMut(&str) -> bool,
    {
        let saved_err = teb::last_error();
        if self.ensure_text_ready(init_rasterizer, load_font).is_err() {
            // Mirrors xxxLW_LoadFonts (0x1c01aa075..0x1c01aa097): returns FALSE
            // without modifying LastError when WaitForSessionRasterizerInitialization fails.
            teb::set_last_error(saved_err);
            return FALSE;
        }

        if remote == FALSE {
            self.run_local_phase_inner(load_font);
        } else {
            // Mirrors xxxLW_LoadFonts(remote != 0) (0x1c01aa0c8..0x1c01aa197):
            // requires permanent fonts phase, then enumerates PMAP_USER_FONTS
            // (0x38 = HKCU\...\Fonts) and PMAP_FONTS (0x06 = HKLM\...\Fonts).
            let need_permanent = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                !st.permanent_fonts_loaded
            };
            if need_permanent {
                self.run_local_phase_inner(load_font);
            }
            enumerate_registry_fonts(HKEY_CURRENT_USER, REG_FONTS_SUBKEY, load_font);
            enumerate_registry_fonts(HKEY_LOCAL_MACHINE, REG_FONTS_SUBKEY, load_font);
        }

        teb::set_last_error(saved_err);
        TRUE
    }
}

fn controller() -> &'static TextStartupController {
    static CTRL: OnceLock<TextStartupController> = OnceLock::new();
    CTRL.get_or_init(TextStartupController::new)
}

#[inline]
fn ntstatus_to_dos_error(status: NTSTATUS) -> u32 {
    if status == STATUS_INTERNAL_ERROR {
        ERROR_INTERNAL_ERROR
    } else {
        unsafe { ntdll::RtlNtStatusToDosErrorNoTeb(status) }
    }
}

/// Real guest text-stack rasterizer initialization:
/// 1. Initializes GDI's font table and verifies baseline system faces via
///    `gdi32::add_initial_fonts()`.
/// 2. Materializes stock UI/fixed fonts (`SYSTEM_FONT`, `SYSTEM_FIXED_FONT`,
///    `DEFAULT_GUI_FONT`) through `CreateCompatibleDC` + `GetTextMetricsW`.
unsafe fn real_init_rasterizer() -> bool {
    if !gdi32::add_initial_fonts() {
        return false;
    }
    let dc = gdi32::CreateCompatibleDC(0);
    if dc == 0 {
        return false;
    }
    let mut metrics = MaybeUninit::<TEXTMETRICW>::uninit();
    let mut ok = true;
    for index in STOCK_FONT_INDICES {
        let stock = gdi32::GetStockObject(index);
        if stock == 0 {
            ok = false;
            break;
        }
        let old = gdi32::SelectObject(dc, stock);
        if old == 0 || gdi32::GetTextMetricsW(dc, metrics.as_mut_ptr()) == FALSE {
            if old != 0 {
                let _ = gdi32::SelectObject(dc, old);
            }
            ok = false;
            break;
        }
        let _ = gdi32::SelectObject(dc, old);
    }
    let _ = gdi32::DeleteDC(dc);
    ok
}

/// Normalizes a `REG_SZ` font filename/path according to Windows
/// `xxxbEnumerateRegistryFontsInternal` (`0x1c00e2273..0x1c00e233e`):
/// skips empty or multi-file Type-1 (`|`) strings, enforces a sane length cap,
/// and appends `".FON"` when the value contains no `'.'`.
fn normalize_registry_font_spec(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('|') {
        return None;
    }
    let mut out = if raw.contains('.') {
        raw.to_owned()
    } else {
        let mut s = String::with_capacity(raw.len() + 4);
        s.push_str(raw);
        s.push_str(".FON");
        s
    };
    if out.encode_utf16().count() >= MAX_FONT_PATH_WCHARS {
        return None;
    }
    if out.contains('\0') {
        out.retain(|c| c != '\0');
        if out.is_empty() {
            return None;
        }
    }
    Some(out)
}

/// Decodes UTF-16LE `REG_SZ` bytes up to the first NUL unit, safely handling
/// unaligned slices and missing terminators.
fn decode_reg_sz_utf16(bytes: &[u8]) -> Option<String> {
    let even = bytes.len() & !1;
    if even == 0 {
        return None;
    }
    let mut units = Vec::with_capacity(even / 2);
    for chunk in bytes[..even].chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    if units.is_empty() {
        return None;
    }
    String::from_utf16(&units).ok()
}

/// Loads `spec` into `gdi32`'s live public font registry if not already live.
unsafe fn load_guest_font_if_absent(spec: &str) -> bool {
    let Some(normalized) = normalize_registry_font_spec(spec) else {
        return false;
    };
    gdi32::discover_session_font(&normalized)
}

/// Enumerates all `REG_SZ` font entries in `hkey` (mirrors
/// `win32kfull!xxxbEnumerateRegistryFontsInternal`, `0x1c00e2124..0x1c00e2355`).
unsafe fn enumerate_key_font_values<L>(hkey: HANDLE, load_font: &mut L, remaining: &mut u32)
where
    L: FnMut(&str) -> bool,
{
    let mut name_buf = vec![0u16; 256];
    let mut data_buf = vec![0u8; 1024];

    for idx in 0..MAX_REG_VALUES_PER_KEY {
        if *remaining == 0 {
            return;
        }
        *remaining -= 1;
        let mut retries = 0u32;
        loop {
            let mut name_len = name_buf.len() as u32;
            let mut val_type = 0u32;
            let mut data_len = data_buf.len() as u32;
            let rc = advapi32::RegEnumValueW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                &mut val_type,
                data_buf.as_mut_ptr(),
                &mut data_len,
            );
            if rc == err::ERROR_SUCCESS {
                if val_type == REG_SZ {
                    let used = (data_len as usize).min(data_buf.len());
                    if let Some(raw_spec) = decode_reg_sz_utf16(&data_buf[..used]) {
                        let _ = load_font(&raw_spec);
                    }
                }
                break;
            }
            if rc == err::ERROR_NO_MORE_ITEMS {
                return;
            }
            if rc == err::ERROR_MORE_DATA && retries < 8 {
                retries += 1;
                if (data_len as usize) > data_buf.len() {
                    if (data_len as usize) > MAX_REG_DATA_BYTES {
                        break;
                    }
                    data_buf.resize(data_len as usize, 0);
                } else if name_buf.len() < MAX_REG_NAME_WCHARS {
                    let next = (name_buf.len() * 2).min(MAX_REG_NAME_WCHARS);
                    name_buf.resize(next, 0);
                } else {
                    break;
                }
                continue;
            }
            return;
        }
    }
}

/// Enumerates `REG_SZ` font entries under `root\subkey` and its immediate
/// subkeys (mirrors `win32kfull!xxxbEnumerateRegistryFonts`, `0x1c01aa214..0x1c01aa4bf`).
unsafe fn enumerate_registry_fonts<L>(root: HANDLE, subkey: &str, load_font: &mut L)
where
    L: FnMut(&str) -> bool,
{
    let subkey_w = strings::to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    if advapi32::RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey)
        != err::ERROR_SUCCESS
        || hkey.is_null()
    {
        return;
    }

    let mut remaining = MAX_REG_VALUES_PER_KEY;
    enumerate_key_font_values(hkey, load_font, &mut remaining);

    let mut sub_buf = vec![0u16; 256];
    for idx in 0..MAX_REG_SUBKEYS_PER_KEY {
        let mut retries = 0u32;
        loop {
            let mut sub_len = sub_buf.len() as u32;
            let rc = advapi32::RegEnumKeyExW(
                hkey,
                idx,
                sub_buf.as_mut_ptr(),
                &mut sub_len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if rc == err::ERROR_SUCCESS {
                let mut child: HANDLE = null_mut();
                if advapi32::RegOpenKeyExW(hkey, sub_buf.as_ptr(), 0, KEY_READ, &mut child)
                    == err::ERROR_SUCCESS
                    && !child.is_null()
                {
                    enumerate_key_font_values(child, load_font, &mut remaining);
                    let _ = advapi32::RegCloseKey(child);
                }
                break;
            }
            if rc == err::ERROR_NO_MORE_ITEMS {
                let _ = advapi32::RegCloseKey(hkey);
                return;
            }
            if rc == err::ERROR_MORE_DATA && retries < 8 && sub_buf.len() < MAX_REG_NAME_WCHARS {
                retries += 1;
                let next = (sub_buf.len() * 2).min(MAX_REG_NAME_WCHARS);
                sub_buf.resize(next, 0);
                continue;
            }
            let _ = advapi32::RegCloseKey(hkey);
            return;
        }
    }

    let _ = advapi32::RegCloseKey(hkey);
}

/// `win32u!NtGdiWaitForTextReady() -> BOOL`:
/// synchronizes on session text-stack startup (initial fonts, stock fonts, and
/// local permanent registry fonts), preserving `LastError` on success and
/// setting `ERROR_INTERNAL_ERROR` (`1359`) on failure.
pub unsafe extern "win64" fn NtGdiWaitForTextReady() -> BOOL {
    let mut init = || unsafe { real_init_rasterizer() };
    let mut loader = |spec: &str| unsafe { load_guest_font_if_absent(spec) };
    controller().wait_for_text_ready(&mut init, &mut loader)
}

/// `win32u!NtUserLW_LoadFonts(BOOL bRemote) -> BOOL`:
/// loads local permanent fonts (`bRemote == 0`: `marlett.ttf` plus one-shot
/// `HKLM\...\Fonts` and `HKLM\...\Console\RasterFonts`) or per-user/remote
/// fonts (`bRemote != 0`: `HKCU\...\Fonts` and `HKLM\...\Fonts`), preserving
/// `LastError`.
pub unsafe extern "win64" fn NtUserLW_LoadFonts(remote: BOOL) -> BOOL {
    let mut init = || unsafe { real_init_rasterizer() };
    let mut loader = |spec: &str| unsafe { load_guest_font_if_absent(spec) };
    controller().lw_load_fonts(remote, &mut init, &mut loader)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_DWORD: u32 = 4;

    #[test]
    fn normalize_registry_font_spec_matches_windows_fon_fallback_and_rejects_bad() {
        assert_eq!(
            normalize_registry_font_spec("arial.ttf").as_deref(),
            Some("arial.ttf")
        );
        assert_eq!(
            normalize_registry_font_spec("vgasys").as_deref(),
            Some("vgasys.FON")
        );
        assert_eq!(
            normalize_registry_font_spec(r"C:\Temp\custom.otf").as_deref(),
            Some(r"C:\Temp\custom.otf")
        );
        assert!(normalize_registry_font_spec("").is_none());
        assert!(normalize_registry_font_spec("a.pfm|a.pfb").is_none());
        let huge = "a".repeat(MAX_FONT_PATH_WCHARS + 10);
        assert!(normalize_registry_font_spec(&huge).is_none());
    }

    #[test]
    fn decode_reg_sz_utf16_handles_unaligned_and_non_terminated_slices() {
        assert_eq!(decode_reg_sz_utf16(&[]), None);
        assert_eq!(decode_reg_sz_utf16(&[0x41]), None);
        assert_eq!(decode_reg_sz_utf16(&[0, 0]), None);

        // Odd-offset slice without trailing NUL.
        let mut backing = vec![0xFFu8];
        for u in "ab.ttf".encode_utf16() {
            backing.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_reg_sz_utf16(&backing[1..]).as_deref(), Some("ab.ttf"));

        // Truncates cleanly at embedded NUL.
        let mut with_nul = Vec::new();
        for u in "x.ttf\0ignored".encode_utf16() {
            with_nul.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_reg_sz_utf16(&with_nul).as_deref(), Some("x.ttf"));
    }

    #[test]
    fn wait_for_text_ready_blocks_concurrent_waiter_allows_reentry_and_preserves_last_error() {
        let ctrl = Arc::new(TextStartupController::new());
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (waiter_done_tx, waiter_done_rx) = mpsc::channel();
        let init_calls = Arc::new(AtomicUsize::new(0));
        let reentrant_ok = Arc::new(AtomicBool::new(false));

        let ctrl_init = Arc::clone(&ctrl);
        let init_calls_t1 = Arc::clone(&init_calls);
        let reentrant_t1 = Arc::clone(&reentrant_ok);
        let t1 = std::thread::spawn(move || unsafe {
            teb::set_last_error(0x1122_3344);
            let mut init = || {
                init_calls_t1.fetch_add(1, Ordering::SeqCst);
                // Re-entrant call from the initializing thread must succeed
                // immediately without deadlocking (IsCurrentThreadAddInitialFontsThread).
                let mut never_init = || false;
                let mut noop_load = |_: &str| false;
                let ok = ctrl_init.wait_for_text_ready(&mut never_init, &mut noop_load) == TRUE;
                reentrant_t1.store(ok, Ordering::SeqCst);
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                true
            };
            let mut noop_load = |_: &str| false;
            let res = ctrl_init.wait_for_text_ready(&mut init, &mut noop_load);
            assert_eq!(res, TRUE);
            assert_eq!(teb::last_error(), 0x1122_3344);
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(reentrant_ok.load(Ordering::SeqCst));

        // Second thread must block on the Condvar until t1 finishes startup.
        let ctrl_wait = Arc::clone(&ctrl);
        let init_calls_t2 = Arc::clone(&init_calls);
        let t2 = std::thread::spawn(move || unsafe {
            teb::set_last_error(0x5566_7788);
            let mut init = || {
                init_calls_t2.fetch_add(1, Ordering::SeqCst);
                true
            };
            let mut noop_load = |_: &str| false;
            let res = ctrl_wait.wait_for_text_ready(&mut init, &mut noop_load);
            let err_after = teb::last_error();
            waiter_done_tx.send((res, err_after)).unwrap();
        });

        // Waiter must still be blocked while t1 holds Initializing.
        assert!(waiter_done_rx
            .recv_timeout(Duration::from_millis(40))
            .is_err());

        // Release t1 -> t2 wakes and succeeds with preserved LastError.
        release_tx.send(()).unwrap();
        let (res2, err2) = waiter_done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(res2, TRUE);
        assert_eq!(err2, 0x5566_7788);
        assert_eq!(init_calls.load(Ordering::SeqCst), 1);

        t1.join().unwrap();
        t2.join().unwrap();
    }

    #[test]
    fn startup_failure_sets_internal_error_on_wait_and_preserves_error_on_lw_load_fonts() {
        let ctrl = Arc::new(TextStartupController::new());
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (waiter_done_tx, waiter_done_rx) = mpsc::channel();

        let ctrl_t1 = Arc::clone(&ctrl);
        let t1 = std::thread::spawn(move || unsafe {
            teb::set_last_error(0xCAFE_0001);
            let mut failing_init = || {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                false
            };
            let mut noop_load = |_: &str| false;
            assert_eq!(
                ctrl_t1.wait_for_text_ready(&mut failing_init, &mut noop_load),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INTERNAL_ERROR);
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let ctrl_t2 = Arc::clone(&ctrl);
        let t2 = std::thread::spawn(move || unsafe {
            teb::set_last_error(0xCAFE_0002);
            let mut never_init = || true;
            let mut noop_load = |_: &str| false;
            let res = ctrl_t2.wait_for_text_ready(&mut never_init, &mut noop_load);
            waiter_done_tx.send((res, teb::last_error())).unwrap();
        });

        assert!(waiter_done_rx
            .recv_timeout(Duration::from_millis(40))
            .is_err());
        release_tx.send(()).unwrap();

        let (res2, err2) = waiter_done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(res2, FALSE);
        assert_eq!(err2, ERROR_INTERNAL_ERROR);
        t1.join().unwrap();
        t2.join().unwrap();

        // NtUserLW_LoadFonts returns FALSE without clobbering LastError on failure.
        unsafe {
            let mut never_init = || true;
            let mut noop_load = |_: &str| false;
            teb::set_last_error(0xDEAD_BEEF);
            assert_eq!(
                ctrl.lw_load_fonts(FALSE, &mut never_init, &mut noop_load),
                FALSE
            );
            assert_eq!(teb::last_error(), 0xDEAD_BEEF);
            assert_eq!(
                ctrl.lw_load_fonts(TRUE, &mut never_init, &mut noop_load),
                FALSE
            );
            assert_eq!(teb::last_error(), 0xDEAD_BEEF);
        }
    }

    #[test]
    fn lw_load_fonts_local_latch_and_remote_registry_phases_drive_real_gdi32_fonts() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        unsafe {
            // Obtain a real TrueType SFNT payload from a live GDI font.
            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let arial_w = strings::to_wide_z("Arial");
            let hfont = gdi32::CreateFontW(
                -24,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                arial_w.as_ptr(),
            );
            assert_ne!(hfont, 0);
            let prev = gdi32::SelectObject(dc, hfont);
            assert_ne!(prev, 0);
            let sfnt_len = gdi32::GetFontData(dc, 0, 0, null_mut(), 0);
            assert!(sfnt_len > 128 && sfnt_len != 0xFFFF_FFFF);
            let mut sfnt = vec![0u8; sfnt_len as usize];
            assert_eq!(
                gdi32::GetFontData(dc, 0, 0, sfnt.as_mut_ptr(), sfnt_len),
                sfnt_len
            );
            let _ = gdi32::SelectObject(dc, prev);
            let _ = gdi32::DeleteObject(hfont);
            let _ = gdi32::DeleteDC(dc);

            let pid = std::process::id();
            let tmp_dir = format!(r"C:\text166_ut_{pid}");
            let _mount = crate::path::tests::temp_mount(&tmp_dir);

            let p_hklm_root = format!(r"{tmp_dir}\hklm_root.ttf");
            let p_hklm_sub = format!(r"{tmp_dir}\hklm_sub.ttf");
            let p_hklm_con = format!(r"{tmp_dir}\hklm_con.ttf");
            let p_hklm_late = format!(r"{tmp_dir}\hklm_late.ttf");
            let p_hkcu_root = format!(r"{tmp_dir}\hkcu_root.ttf");
            let p_corrupt = format!(r"{tmp_dir}\corrupt.ttf");
            let p_missing = format!(r"{tmp_dir}\does_not_exist.ttf");

            for p in [
                &p_hklm_root,
                &p_hklm_sub,
                &p_hklm_con,
                &p_hklm_late,
                &p_hkcu_root,
            ] {
                std::fs::write(crate::path::to_host(p).unwrap(), &sfnt).unwrap();
            }
            std::fs::write(crate::path::to_host(&p_corrupt).unwrap(), b"not-a-font").unwrap();

            let set_reg_sz = |root: HANDLE, sub: &str, name: &str, val: &str| {
                let sub_w = strings::to_wide_z(sub);
                let mut h: HANDLE = null_mut();
                assert_eq!(
                    advapi32::RegCreateKeyExW(
                        root,
                        sub_w.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        KEY_ALL_ACCESS,
                        null_mut(),
                        &mut h,
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
                let name_w = strings::to_wide_z(name);
                let val_w = strings::to_wide_z(val);
                let bytes: Vec<u8> = val_w.iter().flat_map(|u| u.to_le_bytes()).collect();
                assert_eq!(
                    advapi32::RegSetValueExW(
                        h,
                        name_w.as_ptr(),
                        0,
                        REG_SZ,
                        bytes.as_ptr(),
                        bytes.len() as u32,
                    ),
                    err::ERROR_SUCCESS
                );
                let _ = advapi32::RegCloseKey(h);
            };
            let set_reg_dword = |root: HANDLE, sub: &str, name: &str, val: u32| {
                let sub_w = strings::to_wide_z(sub);
                let mut h: HANDLE = null_mut();
                assert_eq!(
                    advapi32::RegCreateKeyExW(
                        root,
                        sub_w.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        KEY_ALL_ACCESS,
                        null_mut(),
                        &mut h,
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
                let name_w = strings::to_wide_z(name);
                let bytes = val.to_le_bytes();
                assert_eq!(
                    advapi32::RegSetValueExW(
                        h,
                        name_w.as_ptr(),
                        0,
                        REG_DWORD,
                        bytes.as_ptr(),
                        bytes.len() as u32,
                    ),
                    err::ERROR_SUCCESS
                );
                let _ = advapi32::RegCloseKey(h);
            };
            let del_reg_val = |root: HANDLE, sub: &str, name: &str| {
                let sub_w = strings::to_wide_z(sub);
                let mut h: HANDLE = null_mut();
                if advapi32::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_ALL_ACCESS, &mut h)
                    == err::ERROR_SUCCESS
                    && !h.is_null()
                {
                    let name_w = strings::to_wide_z(name);
                    let _ = advapi32::RegDeleteValueW(h, name_w.as_ptr());
                    let _ = advapi32::RegCloseKey(h);
                }
            };
            let font_loaded = |path: &str| -> bool {
                let w = strings::to_wide_z(path);
                let mut sz = 0u32;
                gdi32::GetFontResourceInfoW(w.as_ptr(), &mut sz, null_mut(), 0) != FALSE
            };

            let sub_key = format!(r"{REG_FONTS_SUBKEY}\Text166Sub_{pid}");
            let v_root = format!("Text166Root_{pid}");
            let v_sub = format!("Text166SubVal_{pid}");
            let v_con = format!("Text166Con_{pid}");
            let v_late = format!("Text166Late_{pid}");
            let v_user = format!("Text166User_{pid}");
            let v_dword = format!("Text166Dword_{pid}");
            let v_corrupt = format!("Text166Corrupt_{pid}");
            let v_missing = format!("Text166Missing_{pid}");

            set_reg_sz(HKEY_LOCAL_MACHINE, REG_FONTS_SUBKEY, &v_root, &p_hklm_root);
            set_reg_sz(HKEY_LOCAL_MACHINE, &sub_key, &v_sub, &p_hklm_sub);
            set_reg_sz(
                HKEY_LOCAL_MACHINE,
                REG_CONSOLE_RASTER_FONTS_SUBKEY,
                &v_con,
                &p_hklm_con,
            );
            set_reg_dword(HKEY_LOCAL_MACHINE, REG_FONTS_SUBKEY, &v_dword, 0x1234);
            set_reg_sz(
                HKEY_LOCAL_MACHINE,
                REG_FONTS_SUBKEY,
                &v_corrupt,
                &p_corrupt,
            );
            set_reg_sz(
                HKEY_LOCAL_MACHINE,
                REG_FONTS_SUBKEY,
                &v_missing,
                &p_missing,
            );
            set_reg_sz(HKEY_CURRENT_USER, REG_FONTS_SUBKEY, &v_user, &p_hkcu_root);

            assert!(!font_loaded(&p_hklm_root));
            assert!(!font_loaded(&p_hklm_sub));
            assert!(!font_loaded(&p_hklm_con));
            assert!(!font_loaded(&p_hkcu_root));

            // Use an isolated controller so this test exercises the full
            // Uninitialized -> Local Permanent -> Remote lifecycle reliably.
            let ctrl = TextStartupController::new();
            let c0 = gdi32::public_font_table_change_cookie();

            teb::set_last_error(0x1660_0001);
            let mut init = || real_init_rasterizer();
            let mut loader = |spec: &str| load_guest_font_if_absent(spec);
            assert_eq!(ctrl.lw_load_fonts(FALSE, &mut init, &mut loader), TRUE);
            assert_eq!(teb::last_error(), 0x1660_0001);

            let c1 = gdi32::public_font_table_change_cookie();
            assert!(c1 > c0);
            assert!(font_loaded(&p_hklm_root));
            assert!(font_loaded(&p_hklm_sub));
            assert!(font_loaded(&p_hklm_con));
            // HKCU fonts and invalid/corrupt entries must NOT be loaded in local phase.
            assert!(!font_loaded(&p_hkcu_root));
            assert!(!font_loaded(&p_corrupt));
            assert!(!font_loaded(&p_missing));

            // One-shot permanent-fonts latch: adding a late HKLM entry after
            // local startup must NOT be loaded by a second local call.
            set_reg_sz(HKEY_LOCAL_MACHINE, REG_FONTS_SUBKEY, &v_late, &p_hklm_late);
            teb::set_last_error(0x1660_0002);
            assert_eq!(ctrl.lw_load_fonts(FALSE, &mut init, &mut loader), TRUE);
            assert_eq!(teb::last_error(), 0x1660_0002);
            assert!(!font_loaded(&p_hklm_late));
            assert!(!font_loaded(&p_hkcu_root));

            // Remote / per-user phase loads HKCU\...\Fonts and HKLM\...\Fonts.
            teb::set_last_error(0x1660_0003);
            assert_eq!(ctrl.lw_load_fonts(TRUE, &mut init, &mut loader), TRUE);
            assert_eq!(teb::last_error(), 0x1660_0003);
            let c2 = gdi32::public_font_table_change_cookie();
            assert!(c2 > c1);
            assert!(font_loaded(&p_hkcu_root));
            assert!(font_loaded(&p_hklm_late));
            assert!(!font_loaded(&p_corrupt));
            assert!(!font_loaded(&p_missing));

            // Process-global Win64 exports also succeed and preserve LastError.
            teb::set_last_error(0x1660_0004);
            assert_eq!(NtGdiWaitForTextReady(), TRUE);
            assert_eq!(teb::last_error(), 0x1660_0004);
            assert_eq!(NtUserLW_LoadFonts(FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x1660_0004);
            assert_eq!(NtUserLW_LoadFonts(2), TRUE);
            assert_eq!(teb::last_error(), 0x1660_0004);

            // Clean up all font registrations, registry entries, and temp files.
            for p in [
                &p_hklm_root,
                &p_hklm_sub,
                &p_hklm_con,
                &p_hklm_late,
                &p_hkcu_root,
            ] {
                let w = strings::to_wide_z(p);
                let _ = gdi32::RemoveFontResourceW(w.as_ptr());
            }
            del_reg_val(HKEY_LOCAL_MACHINE, REG_FONTS_SUBKEY, &v_root);
            del_reg_val(HKEY_LOCAL_MACHINE, REG_FONTS_SUBKEY, &v_late);
            del_reg_val(HKEY_LOCAL_MACHINE, REG_FONTS_SUBKEY, &v_dword);
            del_reg_val(HKEY_LOCAL_MACHINE, REG_FONTS_SUBKEY, &v_corrupt);
            del_reg_val(HKEY_LOCAL_MACHINE, REG_FONTS_SUBKEY, &v_missing);
            del_reg_val(HKEY_LOCAL_MACHINE, REG_CONSOLE_RASTER_FONTS_SUBKEY, &v_con);
            del_reg_val(HKEY_CURRENT_USER, REG_FONTS_SUBKEY, &v_user);
            let sub_w = strings::to_wide_z(&sub_key);
            let _ = advapi32::RegDeleteKeyW(HKEY_LOCAL_MACHINE, sub_w.as_ptr());
        }
    }
}
