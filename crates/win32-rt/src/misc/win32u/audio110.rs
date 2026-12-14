//! Verified guest-local Win64 `win32u.dll` event-sound and session sound
//! channel syscalls (`win32u::audio110`).
//!
//! # Implemented exports (3 `win32u.dll` syscalls)
//! - `win32u!NtUserDoSoundConnect() -> NTSTATUS`:
//!   disconnects any prior guest session sound channel (`CUserPlaySound`),
//!   opens the caller's effective token (`NtOpenThreadToken` falling back on
//!   `STATUS_NO_TOKEN` to `NtOpenProcessToken`) and queries `TokenUser` to
//!   capture the caller's SID, and binds the guest session channel
//!   (`PlaySoundKRpc<SessionId:X>`) while preserving `LastError`.
//!   (Retail `user32.dll` ordinal `#1709` `DoSoundConnect` tail-jumps directly
//!   to `win32u!NtUserDoSoundConnect`.)
//! - `win32u!NtUserDoSoundDisconnect() -> NTSTATUS`:
//!   disconnects the active guest session sound channel under exclusive lock,
//!   returning `STATUS_SUCCESS` (`0`) when a channel was connected and
//!   `STATUS_ACCESS_DENIED` (`0xC0000022`) when already disconnected, while
//!   preserving `LastError`.
//!   (Retail `user32.dll` ordinal `#1710` `DoSoundDisconnect` tail-jumps
//!   directly to `win32u!NtUserDoSoundDisconnect`.)
//! - `win32u!NtUserPlayEventSound(id_sound: u32) -> BOOL`:
//!   honors `HKCU\Control Panel\Sound\ExtendedSounds`, checks the active guest
//!   session sound channel under shared lock, resolves the retail
//!   `playsndsrv.dll` event-sound table (`0..=13`, out-of-range low word
//!   clamped to `0 = ".Default"`; high word `1` accessibility events `0..=5`
//!   clamped to `0`) against the guest sound scheme
//!   (`HKCU\AppEvents\Schemes\Apps\.Default\<alias>\{.Current,.Default}` and
//!   `win.ini` `[Sounds]`), dispatches async playback through the real guest
//!   audio output stack (`winmm::PlaySoundW` + `audio::backend::output_devices`),
//!   notifies live guest `SetWinEventHook` subscribers with
//!   `(EVENT_SYSTEM_SOUND, NULL, OBJID_SOUND, SOUND_SYSTEM_*)`, and triggers
//!   guest `SoundSentry` when enabled, preserving `LastError` and returning
//!   `TRUE`.
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + public PDB inspection)
//! - Retail x64 `win32u.dll` (`10.0.26100.863`, SHA-256
//!   `e3d7c79abd850ea500ef1b34a27727781c95ac33fc2a5f858b9a9c38017064cd`):
//!   - `NtUserDoSoundConnect`: ord `886`, RVA `0x8f90`, syscall `0x13e9`.
//!   - `NtUserDoSoundDisconnect`: ord `887`, RVA `0x8fb0`, syscall `0x13ea`.
//!   - `NtUserPlayEventSound`: ord `1203`, RVA `0xad50`, syscall `0x14d7`.
//! - Retail x64 `win32kfull.sys` (`10.0.26100.863`, SHA-256
//!   `382e11dcba405c6a42aca36fdea0c8dea88138c9571016f4f7dbb54f2cedae6c`,
//!   `ImageBase 0x1c0000000`, public `win32kfull.pdb` GUID
//!   `AD4A432B6CF0B6268BFD5143A39F4EFA1`):
//!   - `NtUserDoSoundConnect` (`0x24cc00..0x24cd31`): 0 args, calls
//!     `CUserPlaySound::DisconnectPlaySound` (`0x24cdd4`),
//!     `OpenEffectiveToken` + `ZwQueryInformationToken(TokenUser)`
//!     (`0x24cc24..0x24cce1`), `CUserPlaySound::Connect` (`0x24cd3c..0x24cdc9`),
//!     and `PlaySoundConnect` (`0x3bb48c..0x3bb647`, `L"PlaySoundKRpc%X"`).
//!     Corroborated by Win11 `9dae91b0104bb21c` (`0x207a20`),
//!     `4c345429be9bbf66` (`0x22ffb0`), and Win10 `03a5af4bc2398d30`
//!     (`0x11f8d0`).
//!   - `NtUserDoSoundDisconnect` (`0x24cbe0..0x24cbed`): 0 args, calls
//!     `CUserPlaySound::DisconnectPlaySound` (`0x24cdd4`) ->
//!     `CUserPlaySound::Disconnect` (`0x24cdfc..0x24ce59`) ->
//!     `PlaySoundDisconnect` (`0x3bb6a4`); returns `STATUS_ACCESS_DENIED`
//!     (`0xC0000022` at `0x24ce4a`) when no handle is connected.
//!     Corroborated by `9dae91b0104bb21c` (`0x207a00`), `4c345429be9bbf66`
//!     (`0x22ff90`), and Win10 `03a5af4bc2398d30` (`0x1239c0`, `0xC0000022` at
//!     `0x123a29`).
//!   - `NtUserPlayEventSound` (`0x2a2f40..0x2a2f76`): 1 arg `(ULONG idSound)`,
//!     calls `xxxPlayEventSound` (`0xba040..0xba109`) which checks
//!     `PUDF_EXTENDEDSOUNDS` (`0x01000000` at `0xba06b`), checks thread flag
//!     bit `0x4` (`0xba085`), calls `CUserPlaySound::PlaySync`
//!     (`0xbaa0c..0xbaa7f`, shared pushlock, skips RPC when handle is NULL),
//!     and returns `TRUE` (`1`). Corroborated by `9dae91b0104bb21c`
//!     (`0x29b860`/`0x38dc0`), `4c345429be9bbf66` (`0x2b6da0`/`0x1fa7a0`), and
//!     Win10 `03a5af4bc2398d30` (`PlayEventSound` `0x101ad0` ->
//!     `PostPlaySoundMessage` `0x101b10`).
//! - Retail x64 `playsndsrv.dll` (`10.0.26100.712`, SHA-256
//!   `ffb16fd73cd88dba5475903d59700f92bdb2ab05c3a863609f1696b1289bd2ca`,
//!   `ImageBase 0x180000000`, public `PlaySndSrv.pdb` GUID
//!   `54E4CFF9679D204145D3F41A2E7BA2EB1`):
//!   - `I_PlaySoundkPostMessage` (`0x1290`), `PlaySoundUsingAudioPlayer`
//!     (`0x1490`), `PlaySoundUsingPlaySound` (`0x8bb8..0x8ca6`), 14-entry
//!     event alias table (`0xd2e0`, indices `0..=13`, out-of-range low word
//!     clamped to `0` via `cmp ecx, 0xe; sbb eax, eax; and ecx, eax`), and
//!     6-entry accessibility resource table (`0xe6d8`, `0xbb8..=0xbbd`,
//!     out-of-range clamped to `0`).
//! - Retail x64 `user32.dll` (`10.0.26100.712`, SHA-256
//!   `f307705f9a1582ddf531c7d1bbbca1cc75047c9c2c8d3532b7236d7eff3106ad`,
//!   public `user32.pdb` GUID `20E5AE406791F46E08CB670A76AD4B7B1`):
//!   - `DoSoundConnect` ord `1709` (`0x734f0` -> `__imp_NtUserDoSoundConnect`).
//!   - `DoSoundDisconnect` ord `1710` (`0x73500` -> `__imp_NtUserDoSoundDisconnect`).
//! - Wine 12 `include/winuser.h` (`EVENT_SYSTEM_SOUND = 0x01`,
//!   `OBJID_SOUND = -11`, `SOUND_SYSTEM_* = 1..=16`).
//!
//! # Audited remaining sound/MMCSS rows intentionally omitted
//! - `user32.dll!PlaySoundEvent` (`db/wine12_exports.tsv`, Wine 12
//!   `dlls/user32/user32.spec:906` `@ stub PlaySoundEvent` with no argument
//!   signature): absent from retail Win64 `user32.dll` (`f307705f9a1582dd`),
//!   `user32.pdb` (`20E5AE406791F46E08CB670A76AD4B7B1`), `win32u.dll`
//!   (`e3d7c79abd850ea5`), and `win32kfull.sys` (`382e11dcba405c6a`,
//!   `9dae91b0104bb21c`, `4c345429be9bbf66`, `03a5af4bc2398d30`). Omitted
//!   because no retail Win64 binary or public symbol verifies its argument
//!   count, parameter types, or return contract.
//! - `win32u.dll!NtUserEnableSessionForMMCSS` (and retail `user32.dll` ord
//!   `1745` `EnableSessionForMMCSS` `0x70490`): folded into the 3-byte
//!   constant-zero stub `xor eax, eax; ret` (`33 c0 c3`) across all retail
//!   Win11 `win32kfull.sys` builds (`382e11dcba405c6a` `0x20f9d0`,
//!   `9dae91b0104bb21c` `0x1cdab0`, `4c345429be9bbf66` `0x1f7fd0`) and absent
//!   in Win10 `03a5af4bc2398d30`. Omitted to avoid a constant-zero provider.
//!
//! # Documented limits
//! - Guest-local only: models the session `CUserPlaySound` channel in process
//!   memory without spawning a kernel ALPC/MSRPC server or modifying host
//!   macOS/iOS alert preferences.
//! - Audio playback resolves guest virtual registry sound schemes
//!   (`HKCU\AppEvents\Schemes\Apps\.Default\<alias>\{.Current,.Default}`) and
//!   `win.ini` `[Sounds]` onto the existing guest audio output pipeline
//!   (`winmm::PlaySoundW` + `audio::backend::output_devices`). Accessibility
//!   resource IDs (`hi == 1`, `0xbb8..=0xbbd`) do not load external Windows
//!   `imageres.dll` binaries; they resolve optional guest scheme entries and
//!   still deliver guest `EVENT_SYSTEM_SOUND` / `SoundSentry` notifications.

use crate::advapi32;
use crate::audio::backend;
use crate::handles;
use crate::kernel32::{process, profile};
use crate::misc::winmm;
use crate::ntdll;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{BOOL, HANDLE, NTSTATUS, TRUE};
use crate::user32::misc as u32_misc;
use std::ptr::{null, null_mut};
use std::sync::{OnceLock, RwLock};

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022u32 as i32;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023u32 as i32;
const STATUS_NO_TOKEN: NTSTATUS = 0xC000_007Cu32 as i32;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_USER_CLASS: u32 = 1;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const ERROR_SUCCESS: u32 = 0;
const ERROR_MORE_DATA: u32 = 234;

const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_FILENAME: u32 = 0x0002_0000;

const EVENT_SYSTEM_SOUND: u32 = 0x0001;
const OBJID_SOUND: i32 = -11;

const SOUND_SYSTEM_SHUTDOWN: i32 = 2;
const SOUND_SYSTEM_BEEP: i32 = 3;
const SOUND_SYSTEM_ERROR: i32 = 4;
const SOUND_SYSTEM_QUESTION: i32 = 5;
const SOUND_SYSTEM_WARNING: i32 = 6;
const SOUND_SYSTEM_INFORMATION: i32 = 7;
const SOUND_SYSTEM_MAXIMIZE: i32 = 8;
const SOUND_SYSTEM_MINIMIZE: i32 = 9;
const SOUND_SYSTEM_RESTOREUP: i32 = 10;
const SOUND_SYSTEM_RESTOREDOWN: i32 = 11;
const SOUND_SYSTEM_APPSTART: i32 = 12;
const SOUND_SYSTEM_MENUCOMMAND: i32 = 15;
const SOUND_SYSTEM_MENUPOPUP: i32 = 16;

/// Retail `playsndsrv.dll` (`10.0.26100.712` RVA `0xd2e0`) 14-entry USER event
/// sound table paired with `winuser.h` `SOUND_SYSTEM_*` `idChild` identifiers.
const EVENT_SOUND_TABLE: [(&str, i32); 14] = [
    (".Default", SOUND_SYSTEM_BEEP),              // 0
    ("SystemHand", SOUND_SYSTEM_ERROR),           // 1
    ("SystemQuestion", SOUND_SYSTEM_QUESTION),    // 2
    ("SystemExclamation", SOUND_SYSTEM_WARNING),  // 3
    ("SystemAsterisk", SOUND_SYSTEM_INFORMATION), // 4
    ("MenuPopup", SOUND_SYSTEM_MENUPOPUP),        // 5
    ("MenuCommand", SOUND_SYSTEM_MENUCOMMAND),    // 6
    ("Open", SOUND_SYSTEM_APPSTART),              // 7
    ("Close", SOUND_SYSTEM_SHUTDOWN),             // 8
    ("RestoreUp", SOUND_SYSTEM_RESTOREUP),        // 9
    ("RestoreDown", SOUND_SYSTEM_RESTOREDOWN),    // 10
    ("Minimize", SOUND_SYSTEM_MINIMIZE),          // 11
    ("Maximize", SOUND_SYSTEM_MAXIMIZE),          // 12
    ("SnapShot", SOUND_SYSTEM_INFORMATION),       // 13
];

/// Retail `playsndsrv.dll` (`10.0.26100.712` RVA `0xe6d8`) 6-entry
/// accessibility resource ID table selected when `(id_sound >> 16) == 1`.
const ACCESSIBILITY_SOUND_RESOURCES: [u16; 6] = [0x0bb8, 0x0bb9, 0x0bba, 0x0bbb, 0x0bbc, 0x0bbd];

#[derive(Clone, Debug)]
struct SoundConnection {
    session_id: u32,
    endpoint: String,
    user_sid: Vec<u8>,
    generation: u64,
}

#[derive(Default)]
struct SoundChannelState {
    connection: Option<SoundConnection>,
    next_generation: u64,
}

fn sound_channel() -> &'static RwLock<SoundChannelState> {
    static STATE: OnceLock<RwLock<SoundChannelState>> = OnceLock::new();
    STATE.get_or_init(|| RwLock::new(SoundChannelState::default()))
}

unsafe fn current_session_id() -> u32 {
    let saved_err = teb::last_error();
    let mut sid = 0u32;
    let pid = process::GetCurrentProcessId();
    let ok = process::ProcessIdToSessionId(pid, &mut sid);
    teb::set_last_error(saved_err);
    if ok != 0 {
        sid
    } else {
        0
    }
}

/// Mirrors `win32kbase!OpenEffectiveToken` + `ZwQueryInformationToken(TokenUser)`
/// in `win32kfull!NtUserDoSoundConnect` (`0x24cc24..0x24cce1`).
unsafe fn capture_effective_user_sid() -> Result<Vec<u8>, NTSTATUS> {
    let mut token: HANDLE = null_mut();
    let mut status = ntdll::NtOpenThreadToken(handles::CURRENT_THREAD, TOKEN_QUERY, 1, &mut token);
    if status == STATUS_NO_TOKEN {
        status = ntdll::NtOpenProcessToken(handles::CURRENT_PROCESS, TOKEN_QUERY, &mut token);
    }
    if status != STATUS_SUCCESS {
        return Err(status);
    }

    let mut stack_buf = [0u8; 128];
    let mut returned = 0u32;
    let st = ntdll::NtQueryInformationToken(
        token,
        TOKEN_USER_CLASS,
        stack_buf.as_mut_ptr(),
        stack_buf.len() as u32,
        &mut returned,
    );
    let result = if st == STATUS_SUCCESS {
        let end = (returned as usize).min(stack_buf.len());
        if end > 16 {
            Ok(stack_buf[16..end].to_vec())
        } else {
            Err(STATUS_ACCESS_DENIED)
        }
    } else if st == STATUS_BUFFER_TOO_SMALL && returned > 16 {
        let mut heap_buf = vec![0u8; returned as usize];
        let mut got = 0u32;
        let st2 = ntdll::NtQueryInformationToken(
            token,
            TOKEN_USER_CLASS,
            heap_buf.as_mut_ptr(),
            heap_buf.len() as u32,
            &mut got,
        );
        if st2 == STATUS_SUCCESS {
            let end = (got as usize).min(heap_buf.len());
            if end > 16 {
                Ok(heap_buf[16..end].to_vec())
            } else {
                Err(STATUS_ACCESS_DENIED)
            }
        } else {
            Err(st2)
        }
    } else {
        Err(st)
    };

    let _ = ntdll::NtClose(token);
    result
}

/// Mirrors `CUserPlaySound::DisconnectPlaySound` (`0x24cdd4`) ->
/// `CUserPlaySound::Disconnect` (`0x24cdfc..0x24ce59`).
fn disconnect_play_sound() -> NTSTATUS {
    let prev = {
        let mut state = sound_channel().write().unwrap_or_else(|e| e.into_inner());
        state.connection.take()
    };
    if let Some(conn) = prev {
        log::debug!(
            "win32u!NtUserDoSoundDisconnect: unbound {} (gen={}, sid_len={})",
            conn.endpoint,
            conn.generation,
            conn.user_sid.len()
        );
        STATUS_SUCCESS
    } else {
        STATUS_ACCESS_DENIED
    }
}

unsafe fn read_hkcu_string(subkey: &str, value_name: Option<&str>) -> Option<String> {
    let saved_err = teb::last_error();
    let sub_w = to_wide_z(subkey);
    let val_w = value_name.map(to_wide_z);
    let val_ptr = val_w.as_ref().map_or(null(), |v| v.as_ptr());

    let mut buf = vec![0u16; 512];
    let mut bytes = (buf.len() * 2) as u32;
    let mut rc = advapi32::RegGetValueW(
        HKEY_CURRENT_USER,
        sub_w.as_ptr(),
        val_ptr,
        RRF_RT_REG_SZ,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut bytes,
    );
    if rc == ERROR_MORE_DATA && bytes > 0 {
        let needed_units = (bytes as usize).div_ceil(2);
        if needed_units <= 65_536 {
            buf.resize(needed_units, 0);
            bytes = (buf.len() * 2) as u32;
            rc = advapi32::RegGetValueW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                val_ptr,
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            );
        }
    }
    teb::set_last_error(saved_err);
    if rc != ERROR_SUCCESS {
        return None;
    }
    let unit_len = (bytes as usize / 2).min(buf.len());
    let units = &buf[..unit_len];
    let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

unsafe fn extended_sounds_enabled() -> bool {
    match read_hkcu_string(r"Control Panel\Sound", Some("ExtendedSounds")) {
        Some(val) => {
            let t = val.trim();
            !(t.eq_ignore_ascii_case("no") || t == "0")
        }
        None => true,
    }
}

unsafe fn read_ini_sound(alias: &str) -> Option<String> {
    let saved_err = teb::last_error();
    let mut buf = vec![0u16; 1024];
    let n = profile::GetProfileStringW(
        to_wide_z("Sounds").as_ptr(),
        to_wide_z(alias).as_ptr(),
        to_wide_z("").as_ptr(),
        buf.as_mut_ptr(),
        buf.len() as u32,
    ) as usize;
    teb::set_last_error(saved_err);
    if n == 0 || n >= buf.len() - 1 {
        return None;
    }
    let raw = String::from_utf16_lossy(&buf[..n]);
    let entry = raw.split(',').next()?.trim().trim_matches('"');
    (!entry.is_empty()).then(|| entry.to_owned())
}

/// Resolves a guest sound scheme entry for `alias`:
/// 1. `HKCU\AppEvents\Schemes\Apps\.Default\<alias>\.Current`: if present and
///    empty `""`, explicitly disables sound (no fallback to `.Default`).
/// 2. `HKCU\AppEvents\Schemes\Apps\.Default\<alias>\.Default`: fallback when
///    `.Current` does not exist.
/// 3. `win.ini` `[Sounds]` fallback.
unsafe fn resolve_event_sound_path(alias: &str) -> Option<String> {
    let cur_key = format!(r"AppEvents\Schemes\Apps\.Default\{alias}\.Current");
    if let Some(val) = read_hkcu_string(&cur_key, None) {
        let trimmed = val.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    let def_key = format!(r"AppEvents\Schemes\Apps\.Default\{alias}\.Default");
    if let Some(val) = read_hkcu_string(&def_key, None) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    read_ini_sound(alias)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SoundEventRoute {
    alias: &'static str,
    sound_child: i32,
    accessibility_resource: Option<u16>,
    accessibility_index: usize,
}

fn classify_event_sound(id_sound: u32) -> SoundEventRoute {
    let lo = (id_sound & 0xFFFF) as usize;
    let hi = id_sound >> 16;
    if hi == 1 {
        let idx = if lo < ACCESSIBILITY_SOUND_RESOURCES.len() {
            lo
        } else {
            0
        };
        SoundEventRoute {
            alias: ".Default",
            sound_child: SOUND_SYSTEM_BEEP,
            accessibility_resource: Some(ACCESSIBILITY_SOUND_RESOURCES[idx]),
            accessibility_index: idx,
        }
    } else {
        let idx = if lo < EVENT_SOUND_TABLE.len() { lo } else { 0 };
        let (alias, sound_child) = EVENT_SOUND_TABLE[idx];
        SoundEventRoute {
            alias,
            sound_child,
            accessibility_resource: None,
            accessibility_index: 0,
        }
    }
}

unsafe fn play_event_sound_file(path: &str) -> bool {
    if backend::output_devices().is_empty() {
        return false;
    }
    let wide = to_wide_z(path);
    winmm::PlaySoundW(
        wide.as_ptr(),
        null_mut(),
        SND_FILENAME | SND_NODEFAULT | SND_ASYNC,
    ) != 0
}

/// Connects the current session's guest event-sound channel (`CUserPlaySound`)
/// using the caller's effective token user SID, mirroring retail Win11
/// `win32kfull!NtUserDoSoundConnect` (`0x24cc00`).
pub unsafe extern "win64" fn NtUserDoSoundConnect() -> NTSTATUS {
    let saved_err = teb::last_error();
    let _ = disconnect_play_sound();

    let user_sid = match capture_effective_user_sid() {
        Ok(sid) => sid,
        Err(status) => {
            teb::set_last_error(saved_err);
            return status;
        }
    };

    let session_id = current_session_id();
    let endpoint = format!("PlaySoundKRpc{session_id:X}");
    let generation = {
        let mut state = sound_channel().write().unwrap_or_else(|e| e.into_inner());
        state.next_generation = state.next_generation.wrapping_add(1).max(1);
        let generation = state.next_generation;
        state.connection = Some(SoundConnection {
            session_id,
            endpoint: endpoint.clone(),
            user_sid,
            generation,
        });
        generation
    };

    log::debug!("win32u!NtUserDoSoundConnect: bound {endpoint} (gen={generation})");
    teb::set_last_error(saved_err);
    STATUS_SUCCESS
}

/// Disconnects the current session's guest event-sound channel, returning
/// `STATUS_ACCESS_DENIED` (`0xC0000022`) when not connected, mirroring retail
/// Win10/11 `win32kfull!NtUserDoSoundDisconnect` (`0x24cbe0` / `0x1239c0`).
pub unsafe extern "win64" fn NtUserDoSoundDisconnect() -> NTSTATUS {
    let saved_err = teb::last_error();
    let status = disconnect_play_sound();
    teb::set_last_error(saved_err);
    status
}

/// Triggers a guest USER event sound over the connected session sound channel,
/// honoring `ExtendedSounds`, guest sound schemes, guest audio outputs,
/// `EVENT_SYSTEM_SOUND` WinEvent subscribers, and `SoundSentry`, mirroring
/// retail Win11 `win32kfull!NtUserPlayEventSound` (`0x2a2f40` -> `0xba040`)
/// and `playsndsrv.dll!PlaySoundUsingPlaySound` (`0x8bb8`).
pub unsafe extern "win64" fn NtUserPlayEventSound(id_sound: u32) -> BOOL {
    let saved_err = teb::last_error();

    if !extended_sounds_enabled() {
        teb::set_last_error(saved_err);
        return TRUE;
    }

    let session_id = current_session_id();
    let Ok(sid) = capture_effective_user_sid() else {
        teb::set_last_error(saved_err);
        return TRUE;
    };
    let connected_endpoint = {
        let state = sound_channel().read().unwrap_or_else(|e| e.into_inner());
        state
            .connection
            .as_ref()
            .filter(|c| c.session_id == session_id && c.user_sid == sid)
            .map(|c| (c.endpoint.clone(), c.generation))
    };

    let Some((endpoint, generation)) = connected_endpoint else {
        teb::set_last_error(saved_err);
        return TRUE;
    };

    let route = classify_event_sound(id_sound);
    let resolved_path = if route.accessibility_resource.is_some() {
        let a11y_alias = format!("AccessibilitySound{}", route.accessibility_index);
        resolve_event_sound_path(&a11y_alias).or_else(|| resolve_event_sound_path(route.alias))
    } else {
        resolve_event_sound_path(route.alias)
    };

    let played = if let Some(ref path) = resolved_path {
        play_event_sound_file(path)
    } else {
        false
    };

    log::debug!(
        "win32u!NtUserPlayEventSound({id_sound:#x}) via {endpoint} (gen={generation}) -> alias={} child={} res={:?} played={played}",
        route.alias,
        route.sound_child,
        route.accessibility_resource
    );

    // No internal locks held while invoking guest WinEvent hooks or SoundSentry.
    u32_misc::dispatch_win_event(EVENT_SYSTEM_SOUND, 0, OBJID_SOUND, route.sound_child);
    let _ = u32_misc::trigger_sound_sentry();

    teb::set_last_error(saved_err);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::backend::Backend;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

    const STATUS_CANT_OPEN_ANONYMOUS: NTSTATUS = 0xC000_00A6u32 as i32;
    const SND_NOSTOP: u32 = 0x0010;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const SPI_GETSOUNDSENTRY: u32 = 0x0040;
    const SPI_SETSOUNDSENTRY: u32 = 0x0041;
    const SSF_SOUNDSENTRYON: u32 = 0x0001;
    const SSF_AVAILABLE: u32 = 0x0002;
    const SSWF_TITLE: u32 = 1;

    static HOOK_COUNT: AtomicU32 = AtomicU32::new(0);
    static LAST_EVENT: AtomicU32 = AtomicU32::new(0);
    static LAST_HWND: AtomicU32 = AtomicU32::new(0);
    static LAST_OBJ: AtomicI32 = AtomicI32::new(0);
    static LAST_CHILD: AtomicI32 = AtomicI32::new(0);
    static REENTRANT_DISCONNECT: AtomicBool = AtomicBool::new(false);
    static REENTRANT_STATUS: AtomicI32 = AtomicI32::new(-1);

    unsafe extern "win64" fn sound_win_event_cb(
        _hook: usize,
        event: u32,
        hwnd: usize,
        id_object: i32,
        id_child: i32,
        _tid: u32,
        _time: u32,
    ) {
        HOOK_COUNT.fetch_add(1, Ordering::Relaxed);
        LAST_EVENT.store(event, Ordering::Relaxed);
        LAST_HWND.store(hwnd as u32, Ordering::Relaxed);
        LAST_OBJ.store(id_object, Ordering::Relaxed);
        LAST_CHILD.store(id_child, Ordering::Relaxed);
        if REENTRANT_DISCONNECT.swap(false, Ordering::AcqRel) {
            let st = NtUserDoSoundDisconnect();
            REENTRANT_STATUS.store(st, Ordering::Release);
        }
    }

    struct BackendResetGuard;
    impl Drop for BackendResetGuard {
        fn drop(&mut self) {
            backend::force_output_devices(None);
            backend::force_backend(None);
        }
    }

    struct TempDirGuard {
        dir: PathBuf,
    }
    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU32 = AtomicU32::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "port_audio110_{}_{}_{}",
                tag,
                std::process::id(),
                id
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }
    }
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn silent_wav(frames: usize) -> Vec<u8> {
        let data_bytes = (frames * 4) as u32; // 48 kHz, 2ch, 16-bit PCM silence
        let mut wav = Vec::with_capacity(44 + data_bytes as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        wav.resize(44 + data_bytes as usize, 0);
        wav
    }

    unsafe fn set_hkcu_str(subkey: &str, name: Option<&str>, ty: u32, value: &str) {
        let sub_w = to_wide_z(subkey);
        let mut hkey: HANDLE = null_mut();
        assert_eq!(
            advapi32::RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hkey,
                null_mut(),
            ),
            ERROR_SUCCESS
        );
        let val_w = to_wide_z(value);
        let name_w = name.map(to_wide_z);
        let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
        assert_eq!(
            advapi32::RegSetValueExW(
                hkey,
                name_ptr,
                0,
                ty,
                val_w.as_ptr().cast(),
                (val_w.len() * 2) as u32,
            ),
            ERROR_SUCCESS
        );
        assert_eq!(advapi32::RegCloseKey(hkey), ERROR_SUCCESS);
    }

    unsafe fn delete_hkcu_value(subkey: &str, name: &str) {
        let sub_w = to_wide_z(subkey);
        let mut hkey: HANDLE = null_mut();
        if advapi32::RegOpenKeyExW(
            HKEY_CURRENT_USER,
            sub_w.as_ptr(),
            0,
            KEY_ALL_ACCESS,
            &mut hkey,
        ) == ERROR_SUCCESS
        {
            let name_w = to_wide_z(name);
            let _ = advapi32::RegDeleteValueW(hkey, name_w.as_ptr());
            let _ = advapi32::RegCloseKey(hkey);
        }
    }

    unsafe fn delete_hkcu_tree(subkey: &str) {
        let _ = advapi32::RegDeleteTreeW(HKEY_CURRENT_USER, to_wide_z(subkey).as_ptr());
    }

    #[test]
    fn classify_matches_retail_playsndsrv_tables() {
        for (i, &(alias, child)) in EVENT_SOUND_TABLE.iter().enumerate() {
            let route = classify_event_sound(i as u32);
            assert_eq!(route.alias, alias);
            assert_eq!(route.sound_child, child);
            assert_eq!(route.accessibility_resource, None);
        }
        // Out-of-range low word clamps to index 0 (".Default").
        let clamped = classify_event_sound(14);
        assert_eq!(clamped.alias, ".Default");
        assert_eq!(clamped.sound_child, SOUND_SYSTEM_BEEP);
        let clamped_hi = classify_event_sound(0x0002_FFFF);
        assert_eq!(clamped_hi.alias, ".Default");
        assert_eq!(clamped_hi.accessibility_resource, None);

        // High word 1 selects the 6-entry accessibility resource table.
        for (i, &res_id) in ACCESSIBILITY_SOUND_RESOURCES.iter().enumerate() {
            let route = classify_event_sound(0x0001_0000 | i as u32);
            assert_eq!(route.accessibility_resource, Some(res_id));
            assert_eq!(route.accessibility_index, i);
        }
        let a11y_clamped = classify_event_sound(0x0001_0006);
        assert_eq!(a11y_clamped.accessibility_resource, Some(0x0bb8));
        assert_eq!(a11y_clamped.accessibility_index, 0);
    }

    #[test]
    fn sound_channel_connect_disconnect_and_anonymous_token_rejection() {
        let _audio_lock = crate::audio::audio_test_lock();
        unsafe {
            let _ = NtUserDoSoundDisconnect();

            teb::set_last_error(0x1357);
            assert_eq!(NtUserDoSoundDisconnect(), STATUS_ACCESS_DENIED);
            assert_eq!(teb::last_error(), 0x1357);

            assert_eq!(NtUserDoSoundConnect(), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x1357);
            let gen1 = {
                let s = sound_channel().read().unwrap();
                let c = s.connection.as_ref().expect("connected");
                assert!(!c.user_sid.is_empty());
                assert!(c.endpoint.starts_with("PlaySoundKRpc"));
                c.generation
            };

            // Reconnect disconnects previous binding and bumps generation.
            assert_eq!(NtUserDoSoundConnect(), STATUS_SUCCESS);
            let gen2 = sound_channel()
                .read()
                .unwrap()
                .connection
                .as_ref()
                .unwrap()
                .generation;
            assert!(gen2 > gen1);

            // Anonymous impersonation fails OpenEffectiveToken and leaves channel disconnected.
            assert_eq!(
                ntdll::NtImpersonateAnonymousToken(handles::CURRENT_THREAD),
                STATUS_SUCCESS
            );
            teb::set_last_error(0x2468);
            let anon_st = NtUserDoSoundConnect();
            assert_eq!(anon_st, STATUS_CANT_OPEN_ANONYMOUS);
            assert_eq!(teb::last_error(), 0x2468);
            assert!(sound_channel().read().unwrap().connection.is_none());
            assert_eq!(advapi32::RevertToSelf(), TRUE);

            // Disconnect after failed connect returns STATUS_ACCESS_DENIED.
            assert_eq!(NtUserDoSoundDisconnect(), STATUS_ACCESS_DENIED);

            // Fresh connect + disconnect + second disconnect cycle.
            assert_eq!(NtUserDoSoundConnect(), STATUS_SUCCESS);
            assert_eq!(NtUserDoSoundDisconnect(), STATUS_SUCCESS);
            assert_eq!(NtUserDoSoundDisconnect(), STATUS_ACCESS_DENIED);
            assert_eq!(teb::last_error(), 0x2468);
        }
    }

    #[test]
    fn play_event_sound_uses_guest_scheme_outputs_and_subscriptions() {
        let _audio_lock = crate::audio::audio_test_lock();
        let _backend_reset = BackendResetGuard;
        backend::force_backend(Some(Backend::Null));

        let tmp = TempDirGuard::new("scheme");
        let wav_bytes = silent_wav(12_000); // 250 ms silent PCM
        std::fs::write(tmp.dir.join("menu.wav"), &wav_bytes).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"M:\Audio110", &tmp.dir);

        let menu_cur = r"AppEvents\Schemes\Apps\.Default\MenuPopup\.Current";
        let menu_def = r"AppEvents\Schemes\Apps\.Default\MenuPopup\.Default";
        let open_def = r"AppEvents\Schemes\Apps\.Default\Open\.Default";
        let saved_ext = unsafe { read_hkcu_string(r"Control Panel\Sound", Some("ExtendedSounds")) };
        let saved_menu_cur = unsafe { read_hkcu_string(menu_cur, None) };
        let saved_menu_def = unsafe { read_hkcu_string(menu_def, None) };
        let saved_open_def = unsafe { read_hkcu_string(open_def, None) };

        unsafe {
            let _ = NtUserDoSoundDisconnect();
            let _ = winmm::PlaySoundW(null(), null_mut(), 0);

            HOOK_COUNT.store(0, Ordering::SeqCst);
            REENTRANT_DISCONNECT.store(false, Ordering::SeqCst);
            REENTRANT_STATUS.store(-1, Ordering::SeqCst);

            let tid = teb::thread_id();
            let hook = u32_misc::SetWinEventHook(
                EVENT_SYSTEM_SOUND,
                EVENT_SYSTEM_SOUND,
                null_mut(),
                sound_win_event_cb as *const () as usize,
                0,
                tid,
                0,
            );
            assert_ne!(hook, 0);

            // Configure MenuPopup\.Current and Open\.Default (for fallback check).
            set_hkcu_str(menu_cur, None, REG_SZ, r"M:\Audio110\menu.wav");
            set_hkcu_str(menu_def, None, REG_SZ, r"M:\Audio110\menu.wav");
            set_hkcu_str(open_def, None, REG_EXPAND_SZ, r"M:\Audio110\menu.wav");
            set_hkcu_str(r"Control Panel\Sound", Some("ExtendedSounds"), REG_SZ, "yes");

            // Disconnected: returns TRUE, no audio started, no WinEvent callback.
            teb::set_last_error(0x3141);
            assert_eq!(NtUserPlayEventSound(5), TRUE);
            assert_eq!(teb::last_error(), 0x3141);
            assert_eq!(HOOK_COUNT.load(Ordering::SeqCst), 0);
            assert_eq!(winmm::PlaySoundW(null(), null_mut(), SND_NOSTOP), TRUE);

            // Connect and play MenuPopup (5): starts real async WAV playback and fires EVENT_SYSTEM_SOUND.
            assert_eq!(NtUserDoSoundConnect(), STATUS_SUCCESS);
            assert_eq!(NtUserPlayEventSound(5), TRUE);
            assert_eq!(teb::last_error(), 0x3141);
            assert_eq!(HOOK_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(LAST_EVENT.load(Ordering::SeqCst), EVENT_SYSTEM_SOUND);
            assert_eq!(LAST_HWND.load(Ordering::SeqCst), 0);
            assert_eq!(LAST_OBJ.load(Ordering::SeqCst), OBJID_SOUND);
            assert_eq!(LAST_CHILD.load(Ordering::SeqCst), SOUND_SYSTEM_MENUPOPUP);
            assert_eq!(winmm::PlaySoundW(null(), null_mut(), SND_NOSTOP), 0);
            assert_eq!(winmm::PlaySoundW(null(), null_mut(), 0), TRUE);

            // Empty .Current explicitly disables sound even when .Default is populated.
            set_hkcu_str(menu_cur, None, REG_SZ, "");
            assert_eq!(NtUserPlayEventSound(5), TRUE);
            assert_eq!(winmm::PlaySoundW(null(), null_mut(), SND_NOSTOP), TRUE);
            assert_eq!(HOOK_COUNT.load(Ordering::SeqCst), 2);

            // Absent .Current falls back to .Default (event 7 = "Open").
            delete_hkcu_tree(r"AppEvents\Schemes\Apps\.Default\Open\.Current");
            assert_eq!(NtUserPlayEventSound(7), TRUE);
            assert_eq!(LAST_CHILD.load(Ordering::SeqCst), SOUND_SYSTEM_APPSTART);
            assert_eq!(winmm::PlaySoundW(null(), null_mut(), SND_NOSTOP), 0);
            assert_eq!(winmm::PlaySoundW(null(), null_mut(), 0), TRUE);

            // No output devices: skips WAV render gracefully, still delivers WinEvent subscription.
            backend::force_output_devices(Some(vec![]));
            assert_eq!(NtUserPlayEventSound(7), TRUE);
            assert_eq!(winmm::PlaySoundW(null(), null_mut(), SND_NOSTOP), TRUE);
            assert_eq!(HOOK_COUNT.load(Ordering::SeqCst), 4);
            backend::force_output_devices(None);

            // ExtendedSounds = "no" suppresses both playback and WinEvent dispatch.
            set_hkcu_str(r"Control Panel\Sound", Some("ExtendedSounds"), REG_SZ, "no");
            assert_eq!(NtUserPlayEventSound(7), TRUE);
            assert_eq!(HOOK_COUNT.load(Ordering::SeqCst), 4);
            assert_eq!(winmm::PlaySoundW(null(), null_mut(), SND_NOSTOP), TRUE);
            set_hkcu_str(r"Control Panel\Sound", Some("ExtendedSounds"), REG_SZ, "yes");

            // SoundSentry enabled path remains safe and preserves LastError.
            let mut old_ss = [0u8; 56];
            old_ss[0..4].copy_from_slice(&56u32.to_le_bytes());
            let _ = u32_misc::SystemParametersInfoW(SPI_GETSOUNDSENTRY, 56, old_ss.as_mut_ptr(), 0);
            let mut new_ss = [0u8; 56];
            new_ss[0..4].copy_from_slice(&56u32.to_le_bytes());
            new_ss[4..8].copy_from_slice(&(SSF_SOUNDSENTRYON | SSF_AVAILABLE).to_le_bytes());
            new_ss[32..36].copy_from_slice(&SSWF_TITLE.to_le_bytes());
            assert_eq!(
                u32_misc::SystemParametersInfoW(SPI_SETSOUNDSENTRY, 56, new_ss.as_mut_ptr(), 0),
                TRUE
            );

            // Re-entrant hook calling NtUserDoSoundDisconnect() must not deadlock.
            REENTRANT_DISCONNECT.store(true, Ordering::SeqCst);
            teb::set_last_error(0x7777);
            assert_eq!(NtUserPlayEventSound(12), TRUE);
            assert_eq!(teb::last_error(), 0x7777);
            assert_eq!(LAST_CHILD.load(Ordering::SeqCst), SOUND_SYSTEM_MAXIMIZE);
            assert_eq!(REENTRANT_STATUS.load(Ordering::Acquire), STATUS_SUCCESS);

            // Now disconnected by the re-entrant hook: next call is suppressed.
            let before = HOOK_COUNT.load(Ordering::SeqCst);
            assert_eq!(NtUserPlayEventSound(12), TRUE);
            assert_eq!(HOOK_COUNT.load(Ordering::SeqCst), before);

            // Restore SoundSentry, hook, playback, and registry values.
            let _ = u32_misc::SystemParametersInfoW(SPI_SETSOUNDSENTRY, 56, old_ss.as_mut_ptr(), 0);
            assert_eq!(u32_misc::UnhookWinEvent(hook), TRUE);
            let _ = winmm::PlaySoundW(null(), null_mut(), 0);

            match saved_ext {
                Some(v) => set_hkcu_str(r"Control Panel\Sound", Some("ExtendedSounds"), REG_SZ, &v),
                None => delete_hkcu_value(r"Control Panel\Sound", "ExtendedSounds"),
            }
            match saved_menu_cur {
                Some(v) => set_hkcu_str(menu_cur, None, REG_SZ, &v),
                None => delete_hkcu_tree(menu_cur),
            }
            match saved_menu_def {
                Some(v) => set_hkcu_str(menu_def, None, REG_SZ, &v),
                None => delete_hkcu_tree(menu_def),
            }
            match saved_open_def {
                Some(v) => set_hkcu_str(open_def, None, REG_SZ, &v),
                None => delete_hkcu_tree(open_def),
            }
        }
    }
}
