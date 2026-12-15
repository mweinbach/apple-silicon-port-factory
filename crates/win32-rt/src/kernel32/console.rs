//! Console APIs layered on the process console and file handle table.
//!
//! Adapted from Wine 12.0-rc2 dlls/{kernel32,kernelbase}/console.c and
//! programs/conhost/{conhost,window}.c, with tests informed by dlls/kernel32/tests/console.c.
//! Copyright 1995 Martin von Loewis and Cameron Heide, 1997 Karl Garrison,
//! 1998 John Richardson and Marcus Meissner, 1998,2001 Alexandre Julliard,
//! 2001-2005,2010 Eric Pouech, 2007 Kirill K. Smirnov, 2012 Detlef Riekenberg,
//! 2020 Jacek Caban for CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//! Alias and command history storage are native implementations. See Microsoft
//! Learn's "Console Aliases" and the conhost alias and history API contracts.

use super::file::{self, console_session, FileKind, INVALID_HANDLE_VALUE};
use super::string::{decode_cp_to_utf16, encode_utf16_to_cp};
use super::{memory, process, threads};
use crate::strings::ACP;
use crate::teb;
use crate::types::*;
use std::collections::{BTreeMap, VecDeque};
use std::ptr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

mod pseudo;
// @exports CreatePseudoConsole ResizePseudoConsole ClosePseudoConsole
pub use pseudo::{
    CreatePseudoConsole, ResizePseudoConsole, ClosePseudoConsole,
};

mod bitmap282;
// @exports InvalidateConsoleDIBits SetConsoleCursor
pub use bitmap282::{InvalidateConsoleDIBits, SetConsoleCursor};
pub(super) use bitmap282::console_window;

mod eudc369;
// @exports SetConsoleLocalEUDC
pub use eudc369::SetConsoleLocalEUDC;

pub(super) fn invalidate_text() {
    eudc369::invalidate(None);
}

mod ext;
// @exports ConsoleMenuControl GetConsoleHardwareState GetConsoleNlsMode RegisterConsoleIME
// @exports RegisterConsoleVDM SetConsoleHardwareState SetConsoleMaximumWindowSize
// @exports SetConsoleMenuClose SetConsoleNlsMode SetConsolePalette ShowConsoleCursor
// @exports VDMConsoleOperation
pub use ext::{
    ConsoleMenuControl, GetConsoleHardwareState, GetConsoleNlsMode, RegisterConsoleIME,
    RegisterConsoleVDM, SetConsoleHardwareState, SetConsoleMaximumWindowSize, SetConsoleMenuClose,
    SetConsoleNlsMode, SetConsolePalette, ShowConsoleCursor, VDMConsoleOperation,
};

const ERROR_INVALID_ACCESS: u32 = 12;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const MAX_PATH: usize = 260;
const OPEN_EXISTING: u32 = 3;
const MAX_TEXT: usize = 32_768;

fn fail<T: Default>(error: u32) -> T {
    teb::set_last_error(error);
    T::default()
}

fn invalid_handle(error: u32) -> HANDLE {
    teb::set_last_error(error);
    INVALID_HANDLE_VALUE
}

fn attached() -> Result<MutexGuard<'static, file::ConsoleSession>, u32> {
    let session = console_session().lock().unwrap();
    if !session.attached {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    Ok(session)
}

#[derive(Default)]
pub(super) struct Console {
    window: bitmap282::OwnedConsoleWindow,
    pub(super) lifetime: Arc<()>,
    pub(super) vdm_dirs: Vec<u8>,
    input: Arc<InputQueue>,
    primary: ScreenRef,
    active: Weak<Mutex<Screen>>,
    original_title: Vec<u16>,
    title: Option<Vec<u16>>,
    batch_running: bool,
    icon: Option<crate::user32::cursor::IconPayload>,
    aliases: BTreeMap<Vec<u16>, AliasTable>,
    nls_mode: u32,
    owner_thread_id: u32,
    sys_menu: ext::OwnedMenu,
    menu_close_disabled: bool,
    ime_hwnd: usize,
    vdm: Option<ext::VdmRegistration>,
    eudc: eudc369::LocalFonts,
    vdm_hidden: bool,
}

// Legacy console notifications live on the attachment and are discarded
// together with the old title, input queue and alias table on FreeConsole.
// See Wine 12.0-rc2 dlls/kernel32/process.c, Alexandre Julliard.
pub unsafe extern "win64" fn CmdBatNotification(running: BOOL) -> BOOL {
    let Ok(mut session) = attached() else {
        // Wine's unattached case preserves the last error.
        return FALSE;
    };
    session.data.batch_running = running != FALSE;
    TRUE
}

pub unsafe extern "win64" fn SetConsoleIcon(icon: usize) -> BOOL {
    let payload = if icon == 0 {
        None
    } else {
        let Some(payload) = crate::user32::cursor::icon_payload(icon) else {
            return fail(1414); // ERROR_INVALID_ICON_HANDLE
        };
        Some(payload)
    };
    match attached() {
        Ok(mut session) => {
            session.data.icon = payload;
            TRUE
        }
        Err(error) => fail(error),
    }
}

pub unsafe extern "win64" fn SetConsoleKeyShortcuts(
    set: BOOL,
    reserved: u8,
    application_keys: *const u8,
    count: u32,
) -> BOOL {
    // The legacy VDM APPKEY is a pair of WORDs (modifier and scan code).
    // Never modify host keyboard shortcuts on behalf of a virtual console.
    if set != FALSE {
        if reserved & !0x7f != 0 || (count != 0 && application_keys.is_null()) {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        if count != 0 && !memory::guest_io_accessible(application_keys as usize, 4 * count as usize, false) {
            return fail(err::ERROR_NOACCESS);
        }
    }
    if let Err(error) = attached() {
        return fail(error);
    }
    // There is no VDM or interactive conhost key reservation provider.
    fail(err::ERROR_NOT_SUPPORTED)
}

fn image_path() -> String {
    crate::try_loader()
        .and_then(|loader| loader.module_path(None))
        .unwrap_or_default()
}

impl Console {
    pub(super) fn new(handles: [HANDLE; 3]) -> Self {
        let screen = file::get_file(handles[1])
            .map(|out| Screen::from_terminal(out.fd()))
            .unwrap_or_default();
        let data = Self {
            primary: Arc::new(Mutex::new(screen)),
            eudc: eudc369::LocalFonts::from_guest_nls(),
            original_title: image_path().encode_utf16().collect(),
            owner_thread_id: unsafe { threads::GetCurrentThreadId() },
            ..Self::default()
        };
        for handle in handles {
            if let Some(f) = file::get_file(handle) {
                data.bind(&f, None);
            }
        }
        data
    }
}

// Windows treats these two device names case-insensitively. Restrict the
// delegation to canonical literal names, even if guest memory changes.
pub unsafe extern "win64" fn OpenConsoleW(
    name: LPCWSTR,
    access: u32,
    inherit: BOOL,
    creation: u32,
) -> HANDLE {
    if name.is_null() || creation != OPEN_EXISTING {
        return invalid_handle(err::ERROR_INVALID_PARAMETER);
    }
    let name = match wide_prefix(name, 8) {
        Ok(units) => String::from_utf16_lossy(&units),
        Err(e) => return invalid_handle(e),
    };
    let input = if name.eq_ignore_ascii_case("CONIN$") {
        true
    } else if name.eq_ignore_ascii_case("CONOUT$") {
        false
    } else {
        return invalid_handle(err::ERROR_INVALID_PARAMETER);
    };
    let session = match attached() {
        Ok(s) => s,
        Err(e) => return invalid_handle(e),
    };
    let flags = if inherit != FALSE {
        crate::handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    file::open_console_device(&session, input, access, 0, flags, None)
        .unwrap_or_else(invalid_handle)
}

pub unsafe extern "win64" fn VerifyConsoleIoHandle(handle: HANDLE) -> BOOL {
    // Wine probes the object without overwriting LastError.
    file::get_file(handle).is_some_and(|f| is_live(&f)) as BOOL
}

pub unsafe extern "win64" fn DuplicateConsoleHandle(
    handle: HANDLE,
    access: u32,
    inherit: BOOL,
    options: u32,
) -> HANDLE {
    let current = process::GetCurrentProcess();
    let mut copy = ptr::null_mut();
    if threads::DuplicateHandle(
        current, handle, current, &mut copy, access, inherit, options,
    ) == FALSE
    {
        INVALID_HANDLE_VALUE
    } else {
        copy
    }
}

pub unsafe extern "win64" fn CloseConsoleHandle(handle: HANDLE) -> BOOL {
    threads::CloseHandle(handle)
}

pub unsafe extern "win64" fn GetConsoleInputWaitHandle() -> HANDLE {
    file::GetStdHandle(-10i32 as u32)
}

pub unsafe extern "win64" fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32 {
    if list.is_null() || count == 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // Neither inheriting host stdio nor redirecting it joins another Windows
    // process to this runtime's process-local console.
    if !console_session().lock().unwrap().attached {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    write_guest(list, &[process::GetCurrentProcessId()])
        .map(|_| 1)
        .unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleKeyboardLayoutNameA(name: LPSTR) -> BOOL {
    if name.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut layout = [0u8; 9];
    if crate::user32::input::GetKeyboardLayoutNameA(layout.as_mut_ptr()) == FALSE {
        return FALSE;
    }
    write_guest(name, &layout)
        .map(|_| TRUE)
        .unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleKeyboardLayoutNameW(name: LPWSTR) -> BOOL {
    if name.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut layout = [0u16; 9];
    if crate::user32::input::GetKeyboardLayoutNameW(layout.as_mut_ptr()) == FALSE {
        return FALSE;
    }
    write_guest(name, &layout)
        .map(|_| TRUE)
        .unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetNumberOfConsoleMouseButtons(count: *mut u32) -> BOOL {
    if count.is_null() {
        return fail(ERROR_INVALID_ACCESS);
    }
    store_dword(count, crate::user32::misc::GetSystemMetrics(43) as u32) // SM_CMOUSEBUTTONS
}

pub unsafe extern "win64" fn GetConsoleDisplayMode(flags: *mut u32) -> BOOL {
    if flags.is_null() {
        return fail(ERROR_INVALID_ACCESS);
    }
    if !console_session().lock().unwrap().attached {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    // The PTY backend has no fullscreen or hardware fullscreen mode.
    store_dword(flags, 0)
}

unsafe fn write_z<T: Copy + Default>(dst: *mut T, src: &[T]) -> Result<(), u32> {
    let mut units = Vec::new();
    units
        .try_reserve_exact(src.len() + 1)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    units.extend_from_slice(src);
    units.push(T::default());
    write_guest(dst, &units)
}

// lstrcpyn-style fields can legally end at their fixed maximum. Stop at
// the first NUL without touching the following (possibly protected) page.
unsafe fn wide_prefix(src: *const u16, max: usize) -> Result<Vec<u16>, u32> {
    if src.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    match memory::read_terminated_bytes::<2>(src as usize, max) {
        Ok(bytes) => Ok(utf16_units(&bytes)),
        Err(err::ERROR_INSUFFICIENT_BUFFER) => read_values(src, max),
        Err(e) => Err(e),
    }
}

fn utf16_units(bytes: &[u8]) -> Vec<u16> {
    bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect()
}

#[derive(Clone, Copy)]
enum Encoding {
    Wide,
    Ansi(u32),
}

impl Encoding {
    unsafe fn text(self, src: *const u8) -> Result<Vec<u16>, u32> {
        if src.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let overflow = |e| {
            if e == err::ERROR_INSUFFICIENT_BUFFER {
                ERROR_BUFFER_OVERFLOW
            } else {
                e
            }
        };
        let w = match self {
            Self::Wide => utf16_units(
                &memory::read_terminated_bytes::<2>(src as usize, MAX_TEXT).map_err(overflow)?,
            ),
            Self::Ansi(cp) => {
                let bytes = memory::read_terminated_bytes::<1>(src as usize, MAX_TEXT * 4)
                    .map_err(overflow)?;
                decode_cp_to_utf16(cp, &bytes)?
            }
        };
        if w.len() >= MAX_TEXT {
            return Err(ERROR_BUFFER_OVERFLOW);
        }
        Ok(w)
    }

    unsafe fn key(self, src: *const u8) -> Result<Vec<u16>, u32> {
        let mut name = self.text(src)?;
        fold_key(&mut name);
        Ok(name)
    }
}

fn fold_key(name: &mut [u16]) {
    for unit in name {
        // Simple per-WCHAR lowercasing. Keep lone UTF-16 surrogates intact.
        if let Some(c) = char::from_u32(*unit as u32) {
            let lower = c.to_lowercase().next().unwrap_or(c);
            if lower.len_utf16() == 1 {
                *unit = lower as u16;
            }
        }
    }
}

pub(super) unsafe fn set_title(src: *const u8, wide: bool) -> BOOL {
    let mut session = match attached() {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let encoding = if wide {
        Encoding::Wide
    } else {
        Encoding::Ansi(session.out_cp)
    };
    match encoding.text(src) {
        Ok(units) => {
            session.data.title = Some(units);
            TRUE
        }
        Err(e) => fail(e),
    }
}

unsafe fn get_title(dst: *mut u8, cap: u32, wide: bool, original: bool) -> u32 {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    let session = match attached() {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let data = &session.data;
    let units = if original {
        &data.original_title
    } else {
        data.title.as_ref().unwrap_or(&data.original_title)
    };
    // Even when truncated, GetConsoleTitleW reports the full title length.
    let count = units.len().min(cap as usize - 1);
    let result = if wide {
        write_z(dst.cast(), &units[..count])
    } else {
        let (bytes, _) = match encode_utf16_to_cp(session.out_cp, &units[..count], None) {
            Ok(value) => value,
            Err(e) => return fail(e),
        };
        if bytes.len() >= cap as usize {
            return fail(err::ERROR_INSUFFICIENT_BUFFER);
        }
        write_z(dst, &bytes)
    };
    result.map(|_| units.len() as u32).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleTitleW(dst: LPWSTR, cap: u32) -> u32 {
    get_title(dst.cast(), cap, true, false)
}

pub unsafe extern "win64" fn GetConsoleTitleA(dst: LPSTR, cap: u32) -> u32 {
    get_title(dst, cap, false, false)
}

pub unsafe extern "win64" fn GetConsoleOriginalTitleW(dst: LPWSTR, cap: u32) -> u32 {
    get_title(dst.cast(), cap, true, true)
}

pub unsafe extern "win64" fn GetConsoleOriginalTitleA(dst: LPSTR, cap: u32) -> u32 {
    get_title(dst, cap, false, true)
}

// InputExeName belongs to the process and survives FreeConsole, as in kernelbase.
static INPUT_EXE: Mutex<Option<Vec<u16>>> = Mutex::new(None);

fn input_exe() -> Vec<u16> {
    let name = INPUT_EXE.lock().unwrap().clone();
    name.unwrap_or_else(|| {
        image_path()
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .encode_utf16()
            .take(MAX_PATH)
            .collect()
    })
}

fn set_input_exe(name: Vec<u16>) -> BOOL {
    if name.is_empty() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    *INPUT_EXE.lock().unwrap() = Some(name);
    TRUE
}

pub unsafe extern "win64" fn SetConsoleInputExeNameW(name: LPCWSTR) -> BOOL {
    wide_prefix(name, MAX_PATH)
        .map(set_input_exe)
        .unwrap_or_else(fail)
}

pub unsafe extern "win64" fn SetConsoleInputExeNameA(name: LPCSTR) -> BOOL {
    match Encoding::Ansi(ACP).text(name) {
        Ok(w) if w.len() > MAX_PATH => fail(err::ERROR_INSUFFICIENT_BUFFER),
        Ok(w) => set_input_exe(w),
        Err(e) => fail(e),
    }
}

unsafe fn get_input_exe<T: Copy + Default>(capacity: u32, dst: *mut T, src: &[T]) -> BOOL {
    if src.len() >= capacity as usize {
        // The successful BOOL with ERROR_BUFFER_OVERFLOW is deliberate, even
        // for GetConsoleInputExeNameA(0, NULL). Wine's console tests cover it.
        teb::set_last_error(ERROR_BUFFER_OVERFLOW);
    } else if dst.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    } else if let Err(e) = write_z(dst, src) {
        return fail(e);
    }
    TRUE
}

pub unsafe extern "win64" fn GetConsoleInputExeNameW(capacity: u32, name: LPWSTR) -> BOOL {
    get_input_exe(capacity, name, &input_exe())
}

pub unsafe extern "win64" fn GetConsoleInputExeNameA(capacity: u32, name: LPSTR) -> BOOL {
    match encode_utf16_to_cp(ACP, &input_exe(), None) {
        Ok((bytes, _)) => get_input_exe(capacity, name, &bytes),
        Err(e) => fail(e),
    }
}

// Unlike console titles, alias and history buffers use byte counts, including
// one terminator per entry. The A APIs use the input code page.
fn input_encoding(wide: bool, session: &file::ConsoleSession) -> Encoding {
    if wide {
        Encoding::Wide
    } else {
        Encoding::Ansi(session.in_cp)
    }
}

unsafe fn add_alias(
    source: *const u8,
    target: *const u8,
    exe: *const u8,
    wide: bool,
) -> Result<BOOL, u32> {
    let mut session = attached()?;
    let encoding = input_encoding(wide, &session);
    let source = encoding.key(source)?;
    if source.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let exe = encoding.key(exe)?;
    let target = if target.is_null() {
        Vec::new()
    } else {
        encoding.text(target)?
    };
    let aliases = &mut session.data.aliases;
    if target.is_empty() {
        if let Some(table) = aliases.get_mut(&exe) {
            table.remove(&source);
        }
    } else {
        aliases.entry(exe).or_default().insert(source, target);
    }
    Ok(TRUE)
}

pub unsafe extern "win64" fn AddConsoleAliasA(source: LPCSTR, target: LPCSTR, exe: LPCSTR) -> BOOL {
    add_alias(source, target, exe, false).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn AddConsoleAliasW(
    source: LPCWSTR,
    target: LPCWSTR,
    exe: LPCWSTR,
) -> BOOL {
    add_alias(source.cast(), target.cast(), exe.cast(), true).unwrap_or_else(fail)
}

unsafe fn alias_target(
    source: *const u8,
    dst: *mut u8,
    capacity: u32,
    exe: *const u8,
    wide: bool,
) -> Result<u32, u32> {
    let session = attached()?;
    let encoding = input_encoding(wide, &session);
    let source = encoding.key(source)?;
    let exe = encoding.key(exe)?;
    if dst.is_null() && capacity != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let chars = capacity as usize / if wide { 2 } else { 1 };
    if chars != 0 {
        write_guest(dst, &[0, 0][..if wide { 2 } else { 1 }])?;
    }
    let target = session
        .data
        .aliases
        .get(&exe)
        .and_then(|aliases| aliases.get(&source))
        .ok_or(err::ERROR_GEN_FAILURE)?;
    // Conhost's single-alias API has a historical STATUS_BUFFER_TOO_SMALL
    // exception. Even on overflow the caller receives the supplied character
    // capacity multiplied by sizeof(WCHAR), including for the A entry point.
    let overflow = || {
        teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        (chars * 2) as u32
    };
    match encoding {
        Encoding::Wide => {
            if chars <= target.len() {
                return Ok(overflow());
            }
            write_z(dst.cast(), target)?;
            Ok(((target.len() + 1) * 2) as u32)
        }
        Encoding::Ansi(cp) => {
            let (bytes, _) = encode_utf16_to_cp(cp, target, None)?;
            if chars <= bytes.len() {
                if chars != 0 {
                    write_z(dst, &bytes[..chars - 1])?;
                }
                return Ok(overflow());
            }
            write_z(dst, &bytes)?;
            Ok((bytes.len() + 1) as u32)
        }
    }
}

pub unsafe extern "win64" fn GetConsoleAliasA(
    source: LPCSTR,
    target: LPSTR,
    capacity: u32,
    exe: LPCSTR,
) -> u32 {
    alias_target(source, target, capacity, exe, false).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleAliasW(
    source: LPCWSTR,
    target: LPWSTR,
    capacity: u32,
    exe: LPCWSTR,
) -> u32 {
    alias_target(source.cast(), target.cast(), capacity, exe.cast(), true).unwrap_or_else(fail)
}

// None denotes a length query. Some((null, 0)) is a real zero-sized buffer.
type Output = Option<(*mut u8, u32)>;

unsafe fn packed_strings(units: &[u16], encoding: Encoding, output: Output) -> Result<u32, u32> {
    let encoded;
    let (data, size) = match encoding {
        Encoding::Wide => (units.as_ptr().cast::<u8>(), std::mem::size_of_val(units)),
        Encoding::Ansi(cp) => {
            encoded = encode_utf16_to_cp(cp, units, None)?.0;
            (encoded.as_ptr(), encoded.len())
        }
    };
    let bytes = u32::try_from(size).map_err(|_| ERROR_BUFFER_OVERFLOW)?;
    if let Some((dst, capacity)) = output {
        if dst.is_null() && capacity != 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if bytes > capacity {
            return Err(ERROR_BUFFER_OVERFLOW);
        }
        if bytes != 0 {
            write_guest(dst, std::slice::from_raw_parts(data, size))?;
        }
    }
    Ok(bytes)
}

unsafe fn alias_list(exe: Option<*const u8>, wide: bool, output: Output) -> Result<u32, u32> {
    let session = attached()?;
    let encoding = input_encoding(wide, &session);
    let mut units = Vec::new();
    if let Some(exe) = exe {
        let key = encoding.key(exe)?;
        if let Some(table) = session.data.aliases.get(&key) {
            for (source, target) in table {
                units
                    .try_reserve(source.len() + target.len() + 2)
                    .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
                units.extend_from_slice(source);
                units.push(b'=' as u16);
                units.extend_from_slice(target);
                units.push(0);
            }
        }
    } else {
        for name in session.data.aliases.keys() {
            units
                .try_reserve(name.len() + 1)
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            units.extend_from_slice(name);
            units.push(0);
        }
    }
    packed_strings(&units, encoding, output)
}

pub unsafe extern "win64" fn GetConsoleAliasesLengthA(exe: LPCSTR) -> u32 {
    alias_list(Some(exe), false, None).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleAliasesLengthW(exe: LPCWSTR) -> u32 {
    alias_list(Some(exe.cast()), true, None).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleAliasExesLengthA() -> u32 {
    alias_list(None, false, None).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleAliasExesLengthW() -> u32 {
    alias_list(None, true, None).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleAliasesA(dst: LPSTR, capacity: u32, exe: LPCSTR) -> u32 {
    alias_list(Some(exe), false, Some((dst, capacity))).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleAliasesW(dst: LPWSTR, capacity: u32, exe: LPCWSTR) -> u32 {
    alias_list(Some(exe.cast()), true, Some((dst.cast(), capacity))).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleAliasExesA(dst: LPSTR, capacity: u32) -> u32 {
    alias_list(None, false, Some((dst, capacity))).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleAliasExesW(dst: LPWSTR, capacity: u32) -> u32 {
    alias_list(None, true, Some((dst.cast(), capacity))).unwrap_or_else(fail)
}

// Output state lives in the Windows console, independently of the PTY used
// for stream logging. A handle resolves to a screen when opened. Duplicates
// retain that screen, and later CONOUT$ opens see the current active buffer.
pub(super) type ScreenRef = Arc<Mutex<Screen>>;

#[derive(Clone)]
pub(super) struct Binding {
    session: Weak<()>,
    input: Arc<InputQueue>,
    screen: Option<ScreenRef>,
    // A grant keeps its actual open object alive. Separately opened handles
    // can share the same screen or queue and still have distinct identities.
    original: Option<Arc<dyn crate::handles::KObject>>,
}

pub(super) fn object_identity(
    obj: &Arc<dyn crate::handles::KObject>,
) -> &Arc<dyn crate::handles::KObject> {
    obj.as_any()
        .downcast_ref::<file::FileObj>()
        .and_then(|file| file.console.get())
        .and_then(|binding| binding.original.as_ref())
        .unwrap_or(obj)
}

impl Binding {
    pub(super) fn restricted(&self, object: &Arc<dyn crate::handles::KObject>) -> Self {
        Self {
            original: Some(Arc::clone(object_identity(object))),
            ..self.clone()
        }
    }

    pub(super) fn original_file(&self) -> Option<&file::FileObj> {
        self.original.as_ref()?.as_any().downcast_ref()
    }
}

impl Console {
    fn active(&self) -> ScreenRef {
        self.active
            .upgrade()
            .unwrap_or_else(|| self.primary.clone())
    }

    pub(super) fn bind(&self, file: &file::FileObj, screen: Option<ScreenRef>) {
        let screen = if file::is_console_input(file) {
            None
        } else {
            Some(screen.unwrap_or_else(|| self.active()))
        };
        let _ = file.console.set(Binding {
            session: Arc::downgrade(&self.lifetime),
            input: self.input.clone(),
            screen,
            original: None,
        });
    }
}

pub(super) fn is_live(f: &file::FileObj) -> bool {
    f.kind == FileKind::Console
        && f.console
            .get()
            .is_none_or(|binding| binding.session.upgrade().is_some())
}

fn screen_for(f: &file::FileObj, session: &file::ConsoleSession) -> Result<ScreenRef, u32> {
    if f.kind != FileKind::Console || file::is_console_input(f) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    match f.console.get() {
        Some(binding)
            if binding
                .session
                .ptr_eq(&Arc::downgrade(&session.data.lifetime)) =>
        {
            binding.screen.clone().ok_or(err::ERROR_INVALID_HANDLE)
        }
        Some(_) => Err(err::ERROR_INVALID_HANDLE),
        None => Ok(session.data.primary.clone()),
    }
}

const READ: u32 = 0x9000_0001; // GENERIC_READ | GENERIC_ALL | FILE_READ_DATA
const WRITE: u32 = 0x5000_0002; // GENERIC_WRITE | GENERIC_ALL | FILE_WRITE_DATA

// Wine's condrv.h and Windows Terminal's src/server/ApiDispatchers.cpp
// both distinguish reading mode from setting it. Keep the runtime's
// existing non-attached POSIX terminal probes independent of these grants.
pub(super) fn check_mode_access(
    file: &file::FileObj,
    session: &file::ConsoleSession,
    write: bool,
) -> Result<(), u32> {
    if !is_live(file) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let required = if write { WRITE } else { READ };
    if session.attached && file.console.get().is_some() && file.access & required == 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(())
}

fn screen_handle(handle: HANDLE, mask: u32) -> Result<(ScreenRef, u32), u32> {
    let file = file::get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let session = console_session().lock().unwrap();
    let screen = screen_for(&file, &session)?;
    if file.access & mask == 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok((screen, session.out_cp))
}

fn with_screen<T: Default>(
    handle: HANDLE,
    mask: u32,
    f: impl FnOnce(&mut Screen, u32) -> Result<T, u32>,
) -> T {
    match screen_handle(handle, mask) {
        Ok((buffer, cp)) => {
            let result = f(&mut buffer.lock().unwrap(), cp);
            if mask == WRITE && result.is_ok() {
                eudc369::invalidate(Some(&buffer));
            }
            result.unwrap_or_else(fail)
        }
        Err(e) => fail(e),
    }
}

type Cell = [u16; 2];
const BLANK: Cell = [b' ' as u16, 7];
const LEADING: u16 = 0x0100;
const TRAILING: u16 = 0x0200;
const DBCS: u16 = LEADING | TRAILING;

fn unpack(pos: u32) -> [i32; 2] {
    [pos as i16 as i32, (pos >> 16) as i16 as i32]
}

fn pack([x, y]: [i32; 2]) -> u32 {
    (x as u16 as u32) | ((y as u16 as u32) << 16)
}

// A PTY read, or a sequence of one-byte WriteFile calls, can split one
// Unicode scalar. Keep only a valid incomplete tail between calls.
#[derive(Clone, Copy, Default)]
struct Utf8Stream {
    tail: [u8; 3],
    len: usize,
}

impl Utf8Stream {
    fn decode(&mut self, bytes: &[u8], finish: bool) -> Vec<u16> {
        let mut joined;
        let all = if self.len == 0 {
            bytes
        } else {
            joined = Vec::with_capacity(self.len + bytes.len());
            joined.extend_from_slice(&self.tail[..self.len]);
            joined.extend_from_slice(bytes);
            joined.as_slice()
        };
        self.len = 0;
        if !finish && all.last().is_some_and(|b| !b.is_ascii()) {
            for i in all.len().saturating_sub(3)..all.len() {
                if all[i] >= 0xc2
                    && std::str::from_utf8(&all[i..]).is_err_and(|e| e.error_len().is_none())
                {
                    self.len = all.len() - i;
                    self.tail[..self.len].copy_from_slice(&all[i..]);
                    break;
                }
            }
        }
        String::from_utf8_lossy(&all[..all.len() - self.len])
            .encode_utf16()
            .collect()
    }
}

// Bounded parser for a guest text screen's virtual-terminal output. It
// operates on decoded stream writes only, never on CHAR_INFO or echo. No
// additional host bytes are emitted. Replies go to the guest queue only.
// See Microsoft Learn,
// "Console Virtual Terminal Sequences" and "SetConsoleMode".
#[derive(Clone, Copy, Default)]
enum VtState {
    #[default]
    Text,
    Escape,
    Intermediate,
    Csi,
    IgnoreCsi,
    SoftReset,
    String,
    StringEscape,
}

#[derive(Default)]
struct Vt {
    state: VtState,
    values: [u16; 16],
    index: usize,
    private: bool,
    first: bool,
    application_cursor: bool,
    saved: Option<[i32; 2]>,
    // DECSTBM stores inclusive row offsets relative to the viewport.
    margins: Option<[i32; 2]>,
    osc: Option<Vec<u16>>,
}

// Console-wide effects are published only after releasing the screen
// lock. A line reader may hold the input queue while painting its echo.
#[derive(Default)]
struct VtEffects {
    title: Option<Vec<u16>>,
    replies: Vec<Record>,
    overflow: bool,
    error: Option<u32>,
}

impl VtEffects {
    fn cursor_report(&mut self, row: i32, col: i32) {
        if self.overflow {
            return;
        }
        let response = format!("\x1b[{row};{col}R");
        if response.len() > MAX_RECORDS.saturating_sub(self.replies.len())
            || self.replies.try_reserve(response.len()).is_err()
        {
            self.overflow = true;
            return;
        }
        self.replies
            .extend(response.bytes().map(|b| Record::vt(u16::from(b))));
    }

    fn publish(self, screen: &ScreenRef) {
        if self.title.is_none() && self.replies.is_empty() && !self.overflow {
            return;
        }
        let mut session = console_session().lock().unwrap();
        if !session.attached || !Arc::ptr_eq(&session.data.active(), screen) {
            return;
        }
        if let Some(title) = self.title {
            session.data.title = Some(title);
        }
        if self.overflow {
            log::warn!("WriteConsole: VT response list exceeded the input queue limit");
        }
        if !self.replies.is_empty() {
            if let Err(e) = session
                .data
                .input
                .enqueue(&self.replies, InputOrder::Append)
            {
                log::warn!("WriteConsole: failed to enqueue VT response, error {e}");
            }
        }
    }
}

impl Screen {
    // Return true for a control sequence byte. The decoder remains with
    // the screen across writes, including writes through duplicate handles.
    fn vt_consume(&mut self, unit: u16, effects: &mut VtEffects) -> bool {
        use VtState::*;
        if matches!(self.vt.state, Text) && unit != 0x1b {
            return false;
        }
        if unit == 0x18 || unit == 0x1a {
            // CAN and SUB
            self.vt.state = Text;
            self.vt.osc = None;
            return true;
        }
        if matches!(self.vt.state, String | StringEscape) {
            let escaped = matches!(self.vt.state, StringEscape);
            if unit == 7 || (escaped && unit == 0x5c) {
                if let Some(mut title) = self.vt.osc.take().filter(|s| s.len() >= 2) {
                    effects.title = Some(title.split_off(2));
                }
                self.vt.state = Text;
            } else if unit == 0x1b {
                self.vt.state = StringEscape;
            } else {
                // Only OSC 0 and 2 set a title. Ignore all other payloads
                // through ST/BEL. AdaptDispatch::SetWindowTitle limits the
                // title itself to 1,000 UTF-16 units.
                if let Some(title) = &mut self.vt.osc {
                    let valid = match title.len() {
                        0 => matches!(unit, 0x30 | 0x32),
                        1 => unit == 0x3b,
                        n => n < 1002 && unit >= 32,
                    };
                    if valid && !escaped {
                        title.push(unit);
                    } else {
                        self.vt.osc = None;
                    }
                }
                self.vt.state = String;
            }
            return true;
        }
        if unit == 0x1b {
            self.vt.state = Escape;
            return true;
        }
        if unit < 32 {
            return false;
        }
        let Ok(c) = u8::try_from(unit) else {
            self.vt.state = Text;
            return false;
        };
        match self.vt.state {
            Escape => {
                self.vt.state = Text;
                match c {
                    b'[' => {
                        self.vt.state = Csi;
                        self.vt.values = [0; 16];
                        self.vt.index = 0;
                        self.vt.private = false;
                        self.vt.first = true;
                    }
                    b']' | b'P' | b'^' | b'_' => {
                        self.vt.osc = (c == b']').then(Vec::new);
                        self.vt.state = String;
                    }
                    b'7' => self.vt_position(true),
                    b'8' => self.vt_position(false),
                    b'M' => {
                        self.follow_cursor();
                        let [top, bottom] = self.vt_margins();
                        if self.cursor[1] == top {
                            self.vt_lines(top, bottom, 1, true);
                        } else if self.cursor[1] > self.window[1] {
                            self.cursor[1] -= 1;
                        }
                        self.cursor[0] = self.cursor[0].min(self.width - 1);
                    }
                    0x20..=0x2f => self.vt.state = Intermediate,
                    _ => {}
                }
            }
            Intermediate if c >= 0x30 => self.vt.state = Text,
            IgnoreCsi if (0x40..=0x7e).contains(&c) => self.vt.state = Text,
            SoftReset if c == b'p' => {
                self.vt = Vt::default();
                self.cursor_info[1] = 1;
                self.attributes = self.default_attributes;
            }
            SoftReset if (0x40..=0x7e).contains(&c) => self.vt.state = Text,
            SoftReset => self.vt.state = IgnoreCsi,
            Csi => {
                let index = self.vt.index;
                match c {
                    b'?' if self.vt.first => self.vt.private = true,
                    b'!' if self.vt.first => self.vt.state = SoftReset,
                    b';' if index + 1 < self.vt.values.len() => self.vt.index += 1,
                    b'0'..=b'9' => {
                        let n = &mut self.vt.values[index];
                        *n = (u32::from(*n) * 10 + u32::from(c - b'0')).min(32767) as u16;
                    }
                    0x40..=0x7e => {
                        let args = self.vt.values;
                        self.vt.state = Text;
                        self.vt_command(c, &args[..=index], effects);
                    }
                    _ => self.vt.state = IgnoreCsi,
                }
                self.vt.first = false;
            }
            _ => {}
        }
        true
    }

    fn vt_position(&mut self, save: bool) {
        self.follow_cursor();
        let [left, top, right, bottom] = self.window;
        if save {
            self.vt.saved = Some([self.cursor[0].min(right) - left, self.cursor[1] - top]);
        } else {
            let [x, y] = self.vt.saved.unwrap_or_default();
            self.cursor = [(left + x).min(right), (top + y).min(bottom)];
        }
    }

    // DECSET/DECRST 1049 redirect the same open handles. Microsoft
    // Terminal src/host/screenInfo.cpp keeps only one main and one
    // alternate, using the current viewport as the alternate's size.
    fn vt_alternate(&mut self, enter: bool) -> Result<(), u32> {
        if enter {
            self.follow_cursor();
            let mut next = self.new_buffer();
            next.mode = self.mode;
            next.popup = self.popup;
            next.cursor = [
                self.cursor[0].min(self.window[2]) - self.window[0],
                self.cursor[1] - self.window[1],
            ];
            next.cursor_info = self.cursor_info;
            next.cursor_blink = self.cursor_blink;
            next.cursor_double = self.cursor_double;
            next.cursor_show_count = self.cursor_show_count;
            next.vt.application_cursor = self.vt.application_cursor;
            next.default_attributes = self.default_attributes;
            next.attributes = self.attributes & 0xff;
            next.utf8 = self.utf8;
            next.dbcs_lead = self.dbcs_lead;
            // Re-entering replaces the previous alternate. Reuse its
            // storage if it already has the correct geometry.
            if self.vt_main.is_some() && self.width == next.width && self.height == next.height {
                next.cells = std::mem::take(&mut self.cells);
            } else {
                next.materialize()?;
            }
            next.cells.make_contiguous().fill([32, next.attributes]);
            let mut previous = std::mem::replace(self, next);
            self.vt_main = Some(match previous.vt_main.take() {
                Some(main) => main,
                None => Box::new(previous),
            });
        } else if let Some(mut main) = self.vt_main.take() {
            // Keep the saved text, cursor position, attributes and
            // margins. Cursor style and stream modes survive the return.
            main.cursor_info = self.cursor_info;
            main.cursor_blink = self.cursor_blink;
            main.cursor_double = self.cursor_double;
            main.cursor_show_count = self.cursor_show_count;
            main.mode = self.mode;
            main.vt.application_cursor = self.vt.application_cursor;
            main.utf8 = self.utf8;
            main.dbcs_lead = self.dbcs_lead;
            *self = *main;
        }
        Ok(())
    }

    fn vt_command(&mut self, c: u8, args: &[u16], effects: &mut VtEffects) {
        if self.vt.private {
            if matches!(c, b'h' | b'l') {
                if args.contains(&1) {
                    self.vt.application_cursor = c == b'h';
                }
                if args.contains(&12) {
                    self.cursor_blink = c == b'h'; // ATT160
                }
                if args.contains(&25) {
                    self.cursor_info[1] = (c == b'h') as u32;
                }
                if args.contains(&1049) {
                    effects.error = self.vt_alternate(c == b'h').err();
                }
            }
            return;
        }
        if c == b'm' {
            self.vt_attributes(args);
            return;
        }
        if matches!(c, b's' | b'u') && args == [0] {
            self.vt_position(c == b's');
            return;
        }
        self.follow_cursor();
        let [left, top, right, bottom] = self.window;
        let [x, y] = [self.cursor[0].min(right), self.cursor[1]];
        let n = i32::from(args[0]).max(1);
        let col = i32::from(args.get(1).copied().unwrap_or(1)).max(1);
        let next = match c {
            b'n' if args == [6] => {
                effects.cursor_report(y - top + 1, x - left + 1);
                return;
            }
            b'A' => [x, y - n],
            b'B' => [x, y + n],
            b'C' => [x + n, y],
            b'D' => [x - n, y],
            b'E' => [left, y + n],
            b'F' => [left, y - n],
            b'G' => [left + n - 1, y],
            b'd' => [x, top + n - 1],
            b'H' | b'f' => [left + col - 1, top + n - 1],
            b'K' | b'J' if args[0] <= 2 => {
                let first = if c == b'J' && args[0] != 0 { top } else { y };
                let last = if c == b'J' && args[0] != 1 { bottom } else { y };
                for row in first..=last {
                    let a = if row == y && args[0] == 0 { x } else { left };
                    let b = if row == y && args[0] == 1 { x } else { right };
                    self.vt_blank(a, b, row);
                }
                [x, y]
            }
            b'@' | b'P' | b'X' => {
                let amount = n.min(right - x + 1);
                // Neither the moving edge nor a clipping edge can split
                // a fullwidth glyph into unrelated cells.
                self.vt_split_at(x, y);
                self.vt_split_at(
                    if c == b'@' {
                        right - amount + 1
                    } else {
                        x + amount
                    },
                    y,
                );
                let start = self.index(x, y);
                let end = self.index(right, y) + 1;
                let len = amount as usize;
                match c {
                    b'@' => self
                        .cells
                        .make_contiguous()
                        .copy_within(start..end - len, start + len),
                    b'P' => self
                        .cells
                        .make_contiguous()
                        .copy_within(start + len..end, start),
                    _ => {}
                }
                let a = if c == b'P' { right - amount + 1 } else { x };
                self.vt_blank(a, a + amount - 1, y);
                [x, y]
            }
            b'r' if args.len() <= 2 => {
                let height = bottom - top + 1;
                let end = match args.get(1).copied().unwrap_or(0) {
                    0 => height,
                    row => i32::from(row),
                };
                if n >= end || end > height {
                    return;
                }
                self.vt.margins = (n != 1 || end != height).then_some([n - 1, end - 1]);
                [left, top]
            }
            b'L' | b'M' => {
                let [first, last] = self.vt_margins();
                if !(first..=last).contains(&y) {
                    return;
                }
                self.vt_lines(y, last, n, c == b'L');
                [left, y]
            }
            b'S' | b'T' if args.len() == 1 => {
                // SU and SD move the entire scrolling region, independent
                // of cursor position (Windows Terminal AdaptDispatch).
                let [first, last] = self.vt_margins();
                self.vt_lines(first, last, n, c == b'T');
                [x, y]
            }
            _ => return,
        };
        self.cursor = [next[0].clamp(left, right), next[1].clamp(top, bottom)];
    }

    fn vt_split_at(&mut self, x: i32, row: i32) {
        if x > self.window[0] && x <= self.window[2] {
            let i = self.index(x, row);
            if self.cells[i - 1][1] & DBCS == LEADING && self.cells[i][1] & DBCS == TRAILING {
                self.cells[i - 1] = [32, self.cells[i - 1][1] & !DBCS];
                self.cells[i] = [32, self.cells[i][1] & !DBCS];
            }
        }
    }

    fn vt_blank(&mut self, left: i32, right: i32, row: i32) {
        self.vt_split_at(left, row);
        self.vt_split_at(right + 1, row);
        let from = self.index(left, row);
        let to = self.index(right, row);
        let blank = [32, self.attributes & 0xff];
        for cell in self.cells.range_mut(from..=to) {
            *cell = blank;
        }
    }

    fn vt_margins(&mut self) -> [i32; 2] {
        let [_, top, _, bottom] = self.window;
        if let Some([from, to]) = self.vt.margins {
            if top + to <= bottom {
                return [top + from, top + to];
            }
            // A smaller viewport can invalidate previously saved margins.
            self.vt.margins = None;
        }
        [top, bottom]
    }

    // Insert or delete rows within the visible region only. In particular,
    // a short viewport must never shift the off-screen part of a row.
    fn vt_lines(&mut self, top: i32, bottom: i32, count: i32, insert: bool) {
        let [left, _, right, _] = self.window;
        let height = bottom - top + 1;
        let n = count.min(height);
        for i in 0..height - n {
            let (src, dst) = if insert {
                (bottom - n - i, bottom - i)
            } else {
                (top + n + i, top + i)
            };
            let from = self.index(left, src)..=self.index(right, src);
            let to = self.index(left, dst);
            self.cells.make_contiguous().copy_within(from, to);
        }
        let first = if insert { top } else { bottom - n + 1 };
        for row in first..first + n {
            self.vt_blank(left, right, row);
        }
    }

    fn vt_attributes(&mut self, args: &[u16]) {
        const UNDERLINE: u16 = 0x8000;
        const REVERSE: u16 = 0x4000;
        let mut iter = args.iter().copied();
        while let Some(code) = iter.next() {
            let foreground = |attr: u16, value| (attr & !0x0f) | value;
            let background = |attr: u16, value: u16| (attr & !0xf0) | (value << 4);
            let a = self.attributes;
            self.attributes = match code {
                0 => self.default_attributes,
                1 => a | 8,
                22 => a & !8,
                4 => a | UNDERLINE,
                24 => a & !UNDERLINE,
                7 => a | REVERSE,
                27 => a & !REVERSE,
                30..=37 => foreground(a, ansi_index(code - 30)),
                40..=47 => background(a, ansi_index(code - 40)),
                90..=97 => foreground(a, ansi_index(code - 90) | 8),
                100..=107 => background(a, ansi_index(code - 100) | 8),
                39 => foreground(a, self.default_attributes & 15),
                49 => background(a, (self.default_attributes >> 4) & 15),
                38 | 48 => {
                    let color = match iter.next() {
                        Some(5) => match iter.next() {
                            Some(i @ 0..=15) => ansi_index(i),
                            Some(i @ 16..=231) => {
                                let v = i - 16;
                                let component =
                                    |level| [0u16, 95, 135, 175, 215, 255][level as usize];
                                self.closest_color([
                                    component(v / 36),
                                    component((v / 6) % 6),
                                    component(v % 6),
                                ])
                            }
                            Some(i @ 232..=255) => self.closest_color([8 + 10 * (i - 232); 3]),
                            _ => return,
                        },
                        Some(2) => match (iter.next(), iter.next(), iter.next()) {
                            (Some(r), Some(g), Some(b)) if r.max(g).max(b) <= 255 => {
                                self.closest_color([r, g, b])
                            }
                            _ => return,
                        },
                        _ => return,
                    };
                    if code == 38 {
                        foreground(a, color)
                    } else {
                        background(a, color)
                    }
                }
                _ => a,
            };
        }
    }

    fn closest_color(&self, rgb: [u16; 3]) -> u16 {
        let index = self.colors.iter().enumerate().min_by_key(|(_, color)| {
            let bytes = color.to_le_bytes(); // COLORREF stores red in the low byte.
            (0..3)
                .map(|i| (i32::from(rgb[i]) - i32::from(bytes[i])).pow(2))
                .sum::<i32>()
        });
        index.map_or(0, |(i, _)| i as u16)
    }
}

// ANSI uses red in bit zero, Win32 stores blue there.
fn ansi_index(index: u16) -> u16 {
    (index & 10) | ((index & 1) << 2) | ((index & 4) >> 2)
}

pub(super) struct Screen {
    graphics: Option<bitmap282::GraphicsBuffer>,
    width: i32,
    height: i32,
    max_window: [i32; 2],
    default_window: [i32; 2],
    font: usize,
    window: [i32; 4],
    cursor: [i32; 2],
    cursor_info: [u32; 2],
    // Microsoft Terminal src/buffer/out/cursor.h keeps these independent
    // of the requested cursor height and visibility.
    cursor_blink: bool,
    cursor_double: bool,
    cursor_show_count: i32,
    hw_flags: u32,
    hw_state: u32,
    attributes: u16,
    default_attributes: u16,
    vt: Vt,
    vt_main: Option<Box<Screen>>,
    popup: u16,
    colors: [u32; 16],
    host_palette: bool,
    mode: u32,
    cells: VecDeque<Cell>,
    utf8: Utf8Stream,
    dbcs_lead: Option<(u32, u8)>,
}

impl Default for Screen {
    fn default() -> Self {
        // Retain the runtime's fallback PTY dimensions and scrollback.
        Self::primary(120, 50)
    }
}

impl Screen {
    fn primary(cols: i32, rows: i32) -> Self {
        Self {
            graphics: None,
            width: cols,
            height: rows.max(9000),
            max_window: [cols, rows],
            default_window: [cols, rows],
            font: 0,
            window: [0, 0, cols - 1, rows - 1],
            cursor: [0, 0],
            cursor_info: [25, 1],
            cursor_blink: true,
            cursor_double: false,
            cursor_show_count: 0,
            hw_flags: 0,
            hw_state: 0,
            attributes: 7,
            default_attributes: 7,
            vt: Vt::default(),
            vt_main: None,
            popup: 0xf5,
            colors: file::DEFAULT_CONSOLE_COLORS,
            host_palette: true,
            mode: 7,
            cells: VecDeque::new(),
            utf8: Utf8Stream::default(),
            dbcs_lead: None,
        }
    }

    fn from_terminal(fd: i32) -> Self {
        unsafe {
            let mut ws: libc::winsize = std::mem::zeroed();
            if libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col != 0 && ws.ws_row != 0 {
                return Self::primary(
                    i32::from(ws.ws_col).min(i16::MAX as i32),
                    i32::from(ws.ws_row).min(i16::MAX as i32),
                );
            }
        }
        Self::default()
    }

    fn new_buffer(&self) -> Self {
        let [w, h] = self.window_size();
        Self {
            height: h,
            max_window: self.max_window,
            default_window: self.default_window,
            font: self.font,
            attributes: self.attributes,
            default_attributes: self.attributes,
            popup: self.attributes,
            colors: self.colors,
            host_palette: false,
            mode: 3, // ENABLE_PROCESSED_OUTPUT | ENABLE_WRAP_AT_EOL_OUTPUT
            ..Self::primary(w, h)
        }
    }

    fn window_size(&self) -> [i32; 2] {
        [
            self.window[2] - self.window[0] + 1,
            self.window[3] - self.window[1] + 1,
        ]
    }

    fn window_limit(&self) -> [i32; 2] {
        [
            self.width.min(self.max_window[0]),
            self.height.min(self.max_window[1]),
        ]
    }

    fn in_bounds(&self, [x, y]: [i32; 2]) -> bool {
        x >= 0 && y >= 0 && x < self.width && y < self.height
    }

    fn index(&self, x: i32, y: i32) -> usize {
        debug_assert!(self.in_bounds([x, y]));
        (y * self.width + x) as usize
    }

    fn follow_cursor(&mut self) {
        let [width, height] = self.window_size();
        let x = self.cursor[0].min(self.width - 1);
        let y = self.cursor[1];
        let left = self.window[0].clamp(x - width + 1, x);
        let top = self.window[1].clamp(y - height + 1, y);
        self.window = [left, top, left + width - 1, top + height - 1];
    }

    fn allocate(width: i32, height: i32) -> Result<Vec<Cell>, u32> {
        let count = (width as usize)
            .checked_mul(height as usize)
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        // Bound each guest-controlled backing allocation to 64 MiB.
        if count > (64 * 1024 * 1024) / std::mem::size_of::<Cell>() {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut cells = Vec::new();
        cells
            .try_reserve_exact(count)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        cells.resize(count, BLANK);
        Ok(cells)
    }

    fn materialize(&mut self) -> Result<(), u32> {
        if self.cells.is_empty() {
            self.cells = Self::allocate(self.width, self.height)?.into();
        }
        Ok(())
    }

    fn resize(&mut self, [w, h]: [i32; 2]) -> Result<(), u32> {
        if self.graphics.is_some() && [w, h] != [self.width, self.height] {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let [view_w, view_h] = self.window_size();
        if w < view_w || h < view_h {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if [w, h] == [self.width, self.height] {
            return Ok(());
        }
        let mut cells = Self::allocate(w, h)?;
        if !self.cells.is_empty() {
            let copy_width = w.min(self.width) as usize;
            let original = self.cells.make_contiguous();
            for y in 0..h.min(self.height) as usize {
                let dst = y * w as usize;
                let src = y * self.width as usize;
                cells[dst..dst + copy_width].copy_from_slice(&original[src..src + copy_width]);
                // If narrowing clipped the second half of a double-width
                // glyph, keep its surviving cell's color and erase the orphan.
                let last = &mut cells[dst + copy_width - 1];
                if w < self.width
                    && last[1] & DBCS == LEADING
                    && original[src + copy_width][1] & DBCS == TRAILING
                {
                    *last = [32, last[1] & !DBCS];
                }
            }
        }
        self.cells = cells.into();
        self.width = w;
        self.height = h;
        self.cursor[0] = self.cursor[0].min(w - 1);
        self.cursor[1] = self.cursor[1].min(h - 1);
        if self.window[2] >= w {
            self.window[0] = 0;
            self.window[2] = view_w - 1;
        }
        if self.window[3] >= h {
            self.window[1] = 0;
            self.window[3] = view_h - 1;
        }
        Ok(())
    }
}

pub(super) fn get_mode(f: &file::FileObj, session: &file::ConsoleSession) -> Result<u32, u32> {
    let screen = screen_for(f, session)?;
    let mode = screen.lock().unwrap().mode;
    Ok(mode)
}

pub(super) fn set_mode(
    f: &file::FileObj,
    session: &file::ConsoleSession,
    mode: u32,
) -> Result<(), u32> {
    let buffer = screen_for(f, session)?;
    let mut screen = buffer.lock().unwrap();
    if (screen.mode ^ mode) & 4 != 0 {
        screen.vt = Vt::default();
        if let Some(main) = screen.vt_main.as_mut() {
            main.vt = Vt::default();
        }
    }
    screen.mode = mode;
    Ok(())
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BufferInfoEx {
    size: u32,
    fields: [u16; 11],
    popup: u16,
    fullscreen: BOOL,
    colors: [u32; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FontInfoEx {
    size: u32,
    index: u32,
    cell: u32,
    family: u32,
    weight: u32,
    face: [u16; 32],
}

const _: () = assert!(std::mem::size_of::<BufferInfoEx>() == 96);
const _: () = assert!(std::mem::size_of::<FontInfoEx>() == 84);

unsafe fn check_size<T>(src: *const u8) -> Result<(), u32> {
    if src.is_null() || read_value(src.cast::<u32>())? as usize != std::mem::size_of::<T>() {
        Err(err::ERROR_INVALID_PARAMETER)
    } else {
        Ok(())
    }
}

pub(super) unsafe fn screen_info(handle: HANDLE, dst: *mut u8, extended: bool) -> BOOL {
    if extended {
        if let Err(e) = check_size::<BufferInfoEx>(dst) {
            return fail(e);
        }
    }
    with_screen(handle, READ, |screen, _| {
        if dst.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        // CONSOLE_SCREEN_BUFFER_INFOEX starts with cbSize, followed by the
        // same 22 bytes as the basic structure. Both rectangles are inclusive.
        let limit = screen.window_limit();
        let vals = [
            screen.width as u16,
            screen.height as u16,
            screen.cursor[0].min(screen.width - 1) as u16,
            screen.cursor[1] as u16,
            screen.attributes,
            screen.window[0] as u16,
            screen.window[1] as u16,
            screen.window[2] as u16,
            screen.window[3] as u16,
            limit[0] as u16,
            limit[1] as u16,
        ];
        if extended {
            let info = BufferInfoEx {
                size: std::mem::size_of::<BufferInfoEx>() as u32,
                fields: vals,
                popup: screen.popup,
                fullscreen: FALSE,
                colors: screen.colors,
            };
            write_guest(dst.cast(), &[info])?;
        } else {
            write_guest(dst.cast(), &vals)?;
        }
        Ok(TRUE)
    })
}

pub(super) fn set_attributes(handle: HANDLE, attributes: u16) -> BOOL {
    with_screen(handle, WRITE, |screen, _| {
        screen.attributes = attributes;
        Ok(TRUE)
    })
}

pub(super) fn set_buffer_size(handle: HANDLE, size: u32) -> BOOL {
    let (buffer, _) = match screen_handle(handle, WRITE) {
        Ok(result) => result,
        Err(e) => return fail(e),
    };
    let [width, height] = unpack(size);
    {
        let mut screen = buffer.lock().unwrap();
        if [screen.width, screen.height] == [width, height] {
            return TRUE;
        }
        if let Err(e) = screen.resize([width, height]) {
            return fail(e);
        }
    }
    notify_resize(&buffer, [width, height]);
    eudc369::invalidate(Some(&buffer));
    TRUE
}

fn notify_resize(buffer: &ScreenRef, [width, height]: [i32; 2]) {
    // Do not hold a screen lock when taking the input lock. Echo acquires
    // them in the opposite order. Like Wine's notify_screen_buffer_size,
    // the resize stands even if the input queue is already full.
    let session = console_session().lock().unwrap();
    if session.in_mode & 8 != 0 && Arc::ptr_eq(&session.data.active(), buffer) {
        let mut record = Record::default();
        record.0[0] = WINDOW_BUFFER_SIZE_EVENT;
        record.0[2] = width as u16;
        record.0[3] = height as u16;
        let _ = session.data.input.enqueue(&[record], InputOrder::Append);
    }
}

pub(super) unsafe fn set_screen_info(handle: HANDLE, info: *const u8) -> BOOL {
    let (buffer, _) = match screen_handle(handle, WRITE) {
        Ok(result) => result,
        Err(e) => return fail(e),
    };
    if let Err(e) = check_size::<BufferInfoEx>(info) {
        return fail(e);
    }
    let BufferInfoEx {
        fields,
        popup,
        fullscreen,
        colors,
        ..
    } = match read_value(info.cast::<BufferInfoEx>()) {
        Ok(info) => info,
        Err(e) => return fail(e),
    };
    let [w, h, x, y, attr, left, top, right, bottom, max_w, max_h] =
        fields.map(|v| i32::from(v as i16));
    let mut screen = buffer.lock().unwrap();
    // A PTY cannot install a palette or enter fullscreen. Reject these
    // requests atomically. An alternate screen has its own logical palette.
    if fullscreen != FALSE || (screen.host_palette && colors != screen.colors) {
        log::warn!(
            "SetConsoleScreenBufferInfoEx: unsupported fullscreen={} or PTY palette change={}",
            fullscreen != FALSE,
            screen.host_palette && colors != screen.colors
        );
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    let max_window = [max_w.min(w), max_h.min(h)];
    if x < 0
        || x >= w
        || y < 0
        || y >= h
        || left < 0
        || top < 0
        || left > right
        || top > bottom
        || right >= w
        || bottom >= h
        || right - left + 1 > max_window[0]
        || bottom - top + 1 > max_window[1]
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let resized = [w, h] != [screen.width, screen.height];
    let old_window = std::mem::replace(&mut screen.window, [left, top, right, bottom]);
    if let Err(e) = screen.resize([w, h]) {
        screen.window = old_window;
        return fail(e);
    }
    screen.cursor = [x, y];
    screen.attributes = attr as u16;
    screen.popup = popup;
    screen.colors = colors;
    screen.max_window = max_window;
    drop(screen);
    if resized {
        notify_resize(&buffer, [w, h]);
    }
    eudc369::invalidate(Some(&buffer));
    TRUE
}

pub(super) unsafe fn set_window(handle: HANDLE, absolute: BOOL, rect: *const u16) -> BOOL {
    with_screen(handle, WRITE, |screen, _| {
        if rect.is_null() {
            return Err(ERROR_INVALID_ACCESS);
        }
        let mut next = read_value(rect.cast::<[i16; 4]>())?.map(i32::from);
        if absolute == FALSE {
            for (edge, current) in next.iter_mut().zip(screen.window) {
                *edge += current;
            }
        }
        let [left, top, right, bottom] = next;
        if left > right
            || top > bottom
            || !screen.in_bounds([left, top])
            || !screen.in_bounds([right, bottom])
            || right - left + 1 > screen.max_window[0]
            || bottom - top + 1 > screen.max_window[1]
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        screen.window = next;
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn GetLargestConsoleWindowSize(handle: HANDLE) -> u32 {
    with_screen(handle, READ, |screen, _| Ok(pack(screen.max_window)))
}

// Microsoft's terminal/dep/Console/winconp.h defines the CHAR_TYPE values.
// Classify the actual cell metadata, including a caller-supplied CHAR_INFO
// or a cell moved by scrolling, independently of the current stream CP.
pub unsafe extern "win64" fn GetConsoleCharType(handle: HANDLE, pos: u32, kind: *mut u32) -> BOOL {
    with_screen(handle, READ, |screen, _| {
        let [x, y] = unpack(pos);
        if kind.is_null() || !screen.in_bounds([x, y]) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let attrs = screen
            .cells
            .get(screen.index(x, y))
            .copied()
            .unwrap_or(BLANK)[1];
        let value = match attrs & DBCS {
            0 => 0,        // CHAR_TYPE_SBCS
            LEADING => 2,  // COMMON_LVB_LEADING_BYTE
            TRAILING => 3, // COMMON_LVB_TRAILING_BYTE
            _ => return Err(err::ERROR_INVALID_DATA),
        };
        write_guest(kind, &[value])?;
        Ok(TRUE)
    })
}

// The in-memory guest screen can select either of the two distinct stock
// fixed-cell geometries. Measure them on a GDI memory DC once, on demand.
// No host terminal font or display settings are queried or changed.
struct ConsoleFont {
    cell: [i32; 2],
    family: u32,
    weight: u32,
    face: [u16; 32],
}

fn measure_font(stock_index: i32) -> Result<ConsoleFont, u32> {
    use crate::misc::gdi32;
    let mut lf = [0u8; 92]; // LOGFONTW
    let mut size = gdi32::SIZE { cx: 0, cy: 0 };
    unsafe {
        let stock = gdi32::GetStockObject(stock_index);
        if stock == 0
            || gdi32::GetObjectW(stock, lf.len() as i32, lf.as_mut_ptr()) != lf.len() as i32
        {
            return Err(err::ERROR_GEN_FAILURE);
        }
        let dc = gdi32::CreateCompatibleDC(0);
        if dc == 0 {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let ok = gdi32::SelectObject(dc, stock) != 0
            && gdi32::GetTextExtentPoint32W(dc, [b'M' as u16].as_ptr(), 1, &mut size) != FALSE;
        gdi32::DeleteDC(dc);
        if !ok || size.cx <= 0 || size.cy <= 0 {
            return Err(err::ERROR_GEN_FAILURE);
        }
    }
    Ok(ConsoleFont {
        cell: [size.cx, size.cy],
        family: u32::from(lf[27]),
        weight: u32::from_le_bytes(lf[16..20].try_into().unwrap()),
        face: std::array::from_fn(|i| u16::from_le_bytes([lf[28 + i * 2], lf[29 + i * 2]])),
    })
}

fn console_fonts() -> Result<&'static [ConsoleFont; 2], u32> {
    static FONTS: std::sync::OnceLock<[ConsoleFont; 2]> = std::sync::OnceLock::new();
    if let Some(fonts) = FONTS.get() {
        return Ok(fonts);
    }
    const SYSTEM_FIXED_FONT: i32 = 16;
    const OEM_FIXED_FONT: i32 = 10;
    let measured = [
        measure_font(SYSTEM_FIXED_FONT)?,
        measure_font(OEM_FIXED_FONT)?,
    ];
    Ok(FONTS.get_or_init(|| measured))
}

pub unsafe extern "win64" fn GetNumberOfConsoleFonts() -> u32 {
    console_fonts()
        .map(|fonts| fonts.len() as u32)
        .unwrap_or_else(fail)
}

// COORD is a four-byte aggregate, returned in EAX on Win64.
pub unsafe extern "win64" fn GetConsoleFontSize(handle: HANDLE, index: u32) -> u32 {
    if let Err(e) = screen_handle(handle, READ) {
        return fail(e);
    }
    console_fonts()
        .and_then(|fonts| {
            fonts
                .get(index as usize)
                .map(|font| pack(font.cell))
                .ok_or(err::ERROR_INVALID_PARAMETER)
        })
        .unwrap_or_else(fail)
}

unsafe fn current_font(handle: HANDLE, maximum: BOOL, info: *mut u8, extended: bool) -> BOOL {
    if info.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if extended {
        if let Err(e) = check_size::<FontInfoEx>(info) {
            return fail(e);
        }
    }
    let (screen, _) = match screen_handle(handle, READ) {
        Ok(result) => result,
        Err(e) => return fail(e),
    };
    let fonts = match console_fonts() {
        Ok(fonts) => fonts,
        Err(e) => return fail(e),
    };
    let screen = screen.lock().unwrap();
    let font = &fonts[screen.font];
    let size = if maximum != FALSE {
        screen.window_limit()
    } else {
        font.cell
    };
    let index = screen.font as u32;
    let cell = pack(size);
    let result = if extended {
        let font = FontInfoEx {
            size: std::mem::size_of::<FontInfoEx>() as u32,
            index,
            cell,
            family: font.family,
            weight: font.weight,
            face: font.face,
        };
        write_guest(info.cast(), &[font])
    } else {
        write_guest(info.cast(), &[index, cell])
    };
    result.map(|_| TRUE).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetCurrentConsoleFont(
    handle: HANDLE,
    maximum: BOOL,
    info: *mut u8,
) -> BOOL {
    current_font(handle, maximum, info, false)
}

pub unsafe extern "win64" fn GetCurrentConsoleFontEx(
    handle: HANDLE,
    maximum: BOOL,
    info: *mut u8,
) -> BOOL {
    current_font(handle, maximum, info, true)
}

// Legacy font APIs, declared in Microsoft's terminal/dep/Console/winconp.h.
// Wine dlls/kernel32/tests/console.c test_GetConsoleFontInfo exercises the
// pre-Win10 implementation. Each entry gives viewport dimensions in cells.
pub unsafe extern "win64" fn GetConsoleFontInfo(
    handle: HANDLE,
    maximum: BOOL,
    count: u32,
    info: *mut u8,
) -> u32 {
    let (screen, _) = match screen_handle(handle, READ) {
        Ok(result) => result,
        Err(e) => return fail(e),
    };
    if count == 0 {
        return 0;
    }
    if info.is_null() {
        return fail(ERROR_INVALID_ACCESS);
    }
    let fonts = match console_fonts() {
        Ok(fonts) => fonts,
        Err(e) => return fail(e),
    };
    let screen = screen.lock().unwrap();
    let size = if maximum != FALSE {
        screen.window_limit()
    } else {
        screen.window_size()
    };
    let n = (count as usize).min(fonts.len());
    let mut entries = [[0u32; 2]; 2];
    for (i, font) in fonts[..n].iter().enumerate() {
        let view = font.scale(size, &fonts[screen.font]);
        entries[i] = [i as u32, pack(view)];
    }
    write_guest(info.cast(), &entries[..n])
        .map(|_| n as u32)
        .unwrap_or_else(fail)
}

impl ConsoleFont {
    fn scale(&self, viewport: [i32; 2], previous: &ConsoleFont) -> [i32; 2] {
        std::array::from_fn(|i| {
            (i64::from(viewport[i]) * i64::from(previous.cell[i]) / i64::from(self.cell[i]))
                .clamp(0, i64::from(i16::MAX)) as i32
        })
    }
}

fn select_font(screen: &mut Screen, fonts: &[ConsoleFont], index: usize) -> Result<BOOL, u32> {
    let next = fonts.get(index).ok_or(err::ERROR_INVALID_PARAMETER)?;
    // Scale from the original viewport on every change to avoid cumulative
    // rounding when the guest repeatedly switches between fonts.
    screen.max_window = next
        .scale(screen.default_window, &fonts[0])
        .map(|v| v.max(1));
    screen.font = index;
    let [w, h] = screen.window_size();
    if w > screen.max_window[0] || h > screen.max_window[1] {
        screen.window[2] = screen.window[0] + w.min(screen.max_window[0]) - 1;
        screen.window[3] = screen.window[1] + h.min(screen.max_window[1]) - 1;
        screen.follow_cursor();
    }
    Ok(TRUE)
}

pub unsafe extern "win64" fn SetConsoleFont(handle: HANDLE, index: u32) -> BOOL {
    with_screen(handle, WRITE, |screen, _| {
        select_font(screen, console_fonts()?, index as usize)
    })
}

pub(super) unsafe fn set_current_font(handle: HANDLE, info: *const u8) -> BOOL {
    with_screen(handle, WRITE, |screen, _| {
        check_size::<FontInfoEx>(info)?;
        let FontInfoEx {
            index,
            cell: size,
            family,
            weight,
            face,
            ..
        } = read_value(info.cast::<FontInfoEx>())?;
        let face = &face[..face.iter().position(|&ch| ch == 0).unwrap_or(face.len())];
        let requested = String::from_utf16_lossy(face);
        let [width, height] = unpack(size);
        let fonts = console_fonts()?;
        let found = fonts.iter().enumerate().find(|(i, f)| {
            let len = f.face.iter().position(|&ch| ch == 0).unwrap_or(32);
            (face.is_empty()
                || requested.eq_ignore_ascii_case(&String::from_utf16_lossy(&f.face[..len])))
                && (!face.is_empty() || size != 0 || index as usize == *i)
                && (family == 0 || family == f.family)
                && (weight == 0 || weight == f.weight)
                && (width == 0 || width == f.cell[0])
                && (height == 0 || height == f.cell[1])
        });
        let Some((index, _)) = found else {
            log::warn!("SetCurrentConsoleFontEx: no fixed console font matches {width}x{height}, family {family:#x}, weight {weight}");
            return Err(err::ERROR_NOT_SUPPORTED);
        };
        select_font(screen, fonts, index)
    })
}

// The private ABI in microsoft/terminal dep/Console/winconp.h passes two
// separate BOOLs, unlike CONSOLE_CURSOR_INFO. DBEnable controls the double
// cursor indicator (src/host/screenInfo.cpp SetCursorDBMode). This is
// logical guest screen state. It never configures the host cursor.
pub unsafe extern "win64" fn GetConsoleCursorMode(
    handle: HANDLE,
    blink: *mut BOOL,
    double_size: *mut BOOL,
) -> BOOL {
    with_screen(handle, READ, |screen, _| {
        for out in [blink, double_size] {
            if out.is_null() {
                return Err(ERROR_INVALID_ACCESS);
            }
            if !memory::guest_io_accessible(out as usize, std::mem::size_of::<BOOL>(), true) {
                return Err(err::ERROR_NOACCESS);
            }
        }
        write_guest(blink, &[screen.cursor_blink as BOOL])?;
        write_guest(double_size, &[screen.cursor_double as BOOL])?;
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn SetConsoleCursorMode(
    handle: HANDLE,
    blink: BOOL,
    double_size: BOOL,
) -> BOOL {
    with_screen(handle, WRITE, |screen, _| {
        screen.cursor_blink = blink != FALSE;
        screen.cursor_double = double_size != FALSE;
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn GetConsoleCursorInfo(handle: HANDLE, info: *mut u32) -> BOOL {
    with_screen(handle, READ, |screen, _| {
        if info.is_null() {
            return Err(ERROR_INVALID_ACCESS);
        }
        write_guest(info, &screen.cursor_info)?;
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn SetConsoleCursorInfo(handle: HANDLE, info: *const u32) -> BOOL {
    with_screen(handle, WRITE, |screen, _| {
        if info.is_null() {
            return Err(ERROR_INVALID_ACCESS);
        }
        let [size, visible] = read_value(info.cast::<[u32; 2]>())?;
        if !(1..=100).contains(&size) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        screen.cursor_info = [size, (visible != 0) as u32];
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn SetConsoleCursorPosition(handle: HANDLE, pos: u32) -> BOOL {
    with_screen(handle, WRITE, |screen, _| {
        let xy = unpack(pos);
        if !screen.in_bounds(xy) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        screen.cursor = xy;
        screen.follow_cursor();
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn CreateConsoleScreenBuffer(
    access: u32,
    share: u32,
    security: *const u8,
    flags: u32,
    data: *mut std::ffi::c_void,
) -> HANDLE {
    if !matches!(flags, 1 | bitmap282::CONSOLE_GRAPHICS_BUFFER)
        || (flags == 1) != data.is_null() || share & !3 != 0 {
        return invalid_handle(err::ERROR_INVALID_PARAMETER);
    }
    let mut handle_flags = 0;
    if !security.is_null() {
        let [size, _, desc_lo, desc_hi, inherit, _] = match read_value(security.cast::<[u32; 6]>())
        {
            Ok(attr) => attr,
            Err(e) => return invalid_handle(e),
        };
        if size < 24 {
            return invalid_handle(err::ERROR_INVALID_PARAMETER);
        }
        if desc_lo != 0 || desc_hi != 0 {
            log::warn!("CreateConsoleScreenBuffer: custom security descriptors are unsupported");
            return invalid_handle(err::ERROR_NOT_SUPPORTED);
        }
        if inherit != 0 {
            handle_flags = crate::handles::HANDLE_FLAG_INHERIT;
        }
    }
    if flags == bitmap282::CONSOLE_GRAPHICS_BUFFER {
        return bitmap282::create_graphics_screen_buffer(access, handle_flags, data);
    }
    let session = match attached() {
        Ok(s) => s,
        Err(e) => return invalid_handle(e),
    };
    let screen = session.data.active().lock().unwrap().new_buffer();
    file::open_console_device(
        &session,
        false,
        access,
        0,
        handle_flags,
        Some(Arc::new(Mutex::new(screen))),
    )
    .unwrap_or_else(invalid_handle)
}

pub unsafe extern "win64" fn SetConsoleActiveScreenBuffer(handle: HANDLE) -> BOOL {
    let file = match file::get_file(handle) {
        Some(f) => f,
        None => return fail(err::ERROR_INVALID_HANDLE),
    };
    let mut session = match attached() {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let screen = match screen_for(&file, &session) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    if file.access & WRITE == 0 {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    // Holding only a weak reference lets closing the last handle reactivate
    // the original buffer without leaking the alternate buffer's contents.
    session.data.active = Arc::downgrade(&screen);
    drop(session);
    bitmap282::on_active_screen_changed(&screen);
    TRUE
}

// The Win64 ABI passes COORD (two signed SHORTs) as one DWORD. CHAR_INFO
// has a WORD for the character union and a WORD for attributes.
fn ansi_char(cp: u32, byte: u8) -> Result<u16, u32> {
    if byte < 0x80 {
        return Ok(u16::from(byte));
    }
    super::string::decode_cp_to_utf16_strict(cp, &[byte], false)?
        .first()
        .copied()
        .ok_or(err::ERROR_NO_UNICODE_TRANSLATION)
}

fn narrow_char(cp: u32, unit: u16) -> Result<u8, u32> {
    if unit < 0x80 {
        return Ok(unit as u8);
    }
    let (bytes, _) = encode_utf16_to_cp(cp, &[unit], None)?;
    // The CHAR_INFO and KEY_EVENT_RECORD unions have only one ANSI byte.
    Ok(if bytes.len() == 1 { bytes[0] } else { b'?' })
}

// Return both counters: consuming an ANSI prefix must leave the remainder
// available to a subsequent ReadConsoleW. Wine's conhost read_from_buffer
// consumes the final multibyte character even if only its first byte fits.
// Direct screen reads, on the other hand, only copy complete characters.
fn encoded_prefix(
    cp: u32,
    units: &[u16],
    limit: usize,
    truncate_last: bool,
) -> Result<(usize, Vec<u8>), u32> {
    if cp == ACP {
        let mut used = 0;
        let mut out = Vec::with_capacity(units.len().min(limit));
        for value in char::decode_utf16(units.iter().copied()) {
            if out.len() == limit {
                break;
            }
            let ch = value.unwrap_or(char::REPLACEMENT_CHARACTER);
            let mut encoded = [0; 4];
            let bytes = ch.encode_utf8(&mut encoded).as_bytes();
            let n = bytes.len().min(limit - out.len());
            if n != bytes.len() && !truncate_last {
                break;
            }
            out.extend_from_slice(&bytes[..n]);
            used += ch.len_utf16();
        }
        return Ok((used, out));
    }
    let mut low = 0;
    let mut high = units.len().min(limit);
    while low < high {
        let mid = (low + high).div_ceil(2);
        if encode_utf16_to_cp(cp, &units[..mid], None)?.0.len() <= limit {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let paired = |i: usize| {
        i != 0
            && i < units.len()
            && (0xd800..=0xdbff).contains(&units[i - 1])
            && (0xdc00..=0xdfff).contains(&units[i])
    };
    if paired(low) {
        low -= 1;
    }
    let mut bytes = encode_utf16_to_cp(cp, &units[..low], None)?.0;
    if truncate_last && low < units.len() && bytes.len() < limit {
        low += 1;
        if paired(low) {
            low += 1;
        }
        bytes = encode_utf16_to_cp(cp, &units[..low], None)?.0;
        bytes.truncate(limit);
    }
    if bytes.len() > limit {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    Ok((low, bytes))
}

// Console I/O may target guest subpages that need the VM's staging path.
// The source or destination need not be aligned. Only use T made up of
// integer fields with no implicit padding (including the explicit WORD of
// padding in Record). Keep the checked span to the actual transfer size.
unsafe fn read_guest<T: Copy>(src: *const T, dst: &mut [T]) -> Result<(), u32> {
    let len = std::mem::size_of_val(dst);
    if !memory::guest_io_accessible(src as usize, len, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let bytes = std::slice::from_raw_parts_mut(dst.as_mut_ptr().cast(), len);
    memory::read_guest_io_bytes(src.cast(), bytes).map_err(errno_to_win32)
}

unsafe fn write_guest<T: Copy>(dst: *mut T, src: &[T]) -> Result<(), u32> {
    let len = std::mem::size_of_val(src);
    if !memory::guest_io_accessible(dst as usize, len, true) {
        return Err(err::ERROR_NOACCESS);
    }
    let bytes = std::slice::from_raw_parts(src.as_ptr().cast(), len);
    memory::write_guest_io_bytes(dst.cast(), bytes).map_err(errno_to_win32)
}

unsafe fn read_value<T: Copy + Default>(src: *const T) -> Result<T, u32> {
    let mut value = T::default();
    read_guest(src, std::slice::from_mut(&mut value))?;
    Ok(value)
}

pub(super) unsafe fn store_dword(dst: *mut u32, value: u32) -> BOOL {
    write_guest(dst, &[value])
        .map(|_| TRUE)
        .unwrap_or_else(fail)
}

unsafe fn read_values<T: Copy + Default>(src: *const T, amount: usize) -> Result<Vec<T>, u32> {
    if amount.saturating_mul(std::mem::size_of::<T>()) > 64 * 1024 * 1024 {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut values = Vec::new();
    values
        .try_reserve_exact(amount)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    values.resize(amount, T::default());
    read_guest(src, &mut values)?;
    Ok(values)
}

#[derive(Clone, Copy)]
enum Linear {
    Read(*mut u16, usize),
    ReadAnsi(*mut u8),
    Write(*const u16, usize),
    WriteAnsi(*const u8),
    Fill(u16, usize),
    FillAnsi(u8),
}

// Both halves of a double-width character store its Unicode unit. Return
// that unit once and pad a partial character at either edge with a space.
fn output_text(cells: &[Cell]) -> impl Iterator<Item = u16> + '_ {
    cells
        .iter()
        .enumerate()
        .filter_map(|(i, &[ch, attrs])| match attrs & DBCS {
            TRAILING if i == 0 => Some(32),
            TRAILING => None,
            LEADING if i + 1 == cells.len() => Some(32),
            _ => Some(ch),
        })
}

fn double_width(cp: u32, unit: u16) -> bool {
    if unit < 0x80 || (0xd800..=0xdfff).contains(&unit) {
        return false;
    }
    // Glyph width applies to Unicode writes even when output CP is UTF-8.
    // UCHAR_EAST_ASIAN_WIDTH from Wine include/icu.h, UEastAsianWidth
    // values from ICU uchar.h. Preserve legacy DBCS widths for ambiguous
    // single-unit characters representable in the selected console CP.
    const UCHAR_EAST_ASIAN_WIDTH: i32 = 0x1004;
    let width =
        unsafe { crate::misc::icu::u_getIntPropertyValue(i32::from(unit), UCHAR_EAST_ASIAN_WIDTH) };
    matches!(width, 3 | 5) // U_EA_FULLWIDTH | U_EA_WIDE
        || (dbcs_codepage(cp)
        && encode_utf16_to_cp(cp, &[unit], None)
            .is_ok_and(|(bytes, default)| !default && bytes.len() == 2))
}

impl Screen {
    // Text-only operations preserve colors and leave the cursor untouched.
    // A double-width unit that crosses a row boundary is retried on the
    // following row after padding the final column. Count source units,
    // independently of the number of cells consumed (conhost _output.cpp).
    fn write_text_at(&mut self, mut pos: usize, units: impl Iterator<Item = (u16, bool)>) -> usize {
        let width = self.width as usize;
        let mut consumed = 0;
        for (unit, double) in units {
            if pos == self.cells.len() {
                break;
            }
            if double && pos % width == width - 1 {
                self.unlink_pair(pos);
                self.cells[pos] = [32, self.cells[pos][1] & !DBCS];
                pos += 1;
                if pos == self.cells.len() || width == 1 {
                    break;
                }
            }
            self.unlink_pair(pos);
            self.cells[pos] = [unit, self.cells[pos][1] & !DBCS];
            if double {
                self.unlink_pair(pos + 1);
                self.cells[pos][1] |= LEADING;
                self.cells[pos + 1] = [unit, (self.cells[pos + 1][1] & !DBCS) | TRAILING];
                pos += 1;
            }
            consumed += 1;
            pos += 1;
        }
        consumed
    }
}

unsafe fn linear(handle: HANDLE, op: Linear, length: u32, pos: u32, count: *mut u32) -> BOOL {
    if count.is_null() {
        return fail(ERROR_INVALID_ACCESS);
    }
    let reading = matches!(op, Linear::Read(..) | Linear::ReadAnsi(_));
    let null = match op {
        Linear::Read(dst, _) => dst.is_null(),
        Linear::ReadAnsi(dst) => dst.is_null(),
        Linear::Write(src, _) => src.is_null(),
        Linear::WriteAnsi(src) => src.is_null(),
        _ => false,
    };
    if null && length != 0 {
        return fail(if reading {
            err::ERROR_NOACCESS
        } else {
            ERROR_INVALID_ACCESS
        });
    }
    if store_dword(count, 0) == FALSE {
        return FALSE;
    }
    let mask = if reading { READ } else { WRITE };
    with_screen(handle, mask, |screen, cp| {
        let [x, y] = unpack(pos);
        if length == 0 || !screen.in_bounds([x, y]) {
            return Ok(TRUE);
        }
        screen.materialize()?;
        let start = screen.index(x, y);
        let n = (length as usize).min(screen.cells.len() - start);
        let cells = &mut screen.cells.make_contiguous()[start..start + n];
        let mut done = n;
        match op {
            Linear::Read(dst, 0) => {
                let words: Vec<_> = output_text(cells).collect();
                write_guest(dst, &words)?;
                done = words.len();
            }
            Linear::Read(dst, col) => {
                let words: Vec<_> = cells.iter().map(|cell| cell[col]).collect();
                write_guest(dst, &words)?;
            }
            Linear::ReadAnsi(dst) => {
                let units: Vec<_> = output_text(cells).collect();
                let (used, bytes) = encoded_prefix(cp, &units, length as usize, false)?;
                // ReadConsoleOutputCharacterA returns no bytes if the
                // converted text of the requested cells doesn't fit.
                if used == units.len() {
                    done = bytes.len();
                    write_guest(dst, &bytes)?;
                } else {
                    done = 0;
                }
            }
            Linear::Write(src, 0) => {
                let units = read_values(src, n)?;
                done = screen
                    .write_text_at(start, units.into_iter().map(|u| (u, double_width(cp, u))));
            }
            Linear::Write(src, col) => {
                let values = read_values(src, n)?;
                for (cell, value) in cells.iter_mut().zip(values) {
                    cell[col] = value;
                }
            }
            Linear::WriteAnsi(src) => {
                let bytes = read_values(src, (length as usize).min(n * 4))?;
                let units = decode_cp_to_utf16(cp, &bytes)?;
                let used =
                    screen.write_text_at(start, units.iter().map(|&u| (u, double_width(cp, u))));
                // Unlike the W form, the A API reports the number of
                // original code-page bytes represented by those units.
                done = if used == units.len() {
                    bytes.len()
                } else {
                    encode_utf16_to_cp(cp, &units[..used], None)?
                        .0
                        .len()
                        .min(bytes.len())
                };
            }
            Linear::Fill(value, 0) => {
                done = screen.write_text_at(
                    start,
                    std::iter::repeat_n((value, double_width(cp, value)), n),
                );
            }
            Linear::Fill(value, col) => {
                for cell in cells {
                    cell[col] = value;
                }
            }
            Linear::FillAnsi(value) => {
                let unit = ansi_char(cp, value)?;
                done = screen.write_text_at(
                    start,
                    std::iter::repeat_n((unit, double_width(cp, unit)), n),
                );
            }
        }
        write_guest(count, &[done as u32])?;
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn ReadConsoleOutputCharacterW(
    handle: HANDLE,
    dst: LPWSTR,
    length: u32,
    pos: u32,
    count: *mut u32,
) -> BOOL {
    linear(handle, Linear::Read(dst, 0), length, pos, count)
}

pub unsafe extern "win64" fn ReadConsoleOutputCharacterA(
    handle: HANDLE,
    dst: LPSTR,
    length: u32,
    pos: u32,
    count: *mut u32,
) -> BOOL {
    linear(handle, Linear::ReadAnsi(dst), length, pos, count)
}

pub unsafe extern "win64" fn ReadConsoleOutputAttribute(
    handle: HANDLE,
    dst: *mut u16,
    length: u32,
    pos: u32,
    count: *mut u32,
) -> BOOL {
    linear(handle, Linear::Read(dst, 1), length, pos, count)
}

pub unsafe extern "win64" fn WriteConsoleOutputCharacterW(
    handle: HANDLE,
    src: LPCWSTR,
    length: u32,
    pos: u32,
    count: *mut u32,
) -> BOOL {
    linear(handle, Linear::Write(src, 0), length, pos, count)
}

pub unsafe extern "win64" fn WriteConsoleOutputCharacterA(
    handle: HANDLE,
    src: LPCSTR,
    length: u32,
    pos: u32,
    count: *mut u32,
) -> BOOL {
    linear(handle, Linear::WriteAnsi(src), length, pos, count)
}

pub unsafe extern "win64" fn WriteConsoleOutputAttribute(
    handle: HANDLE,
    src: *const u16,
    length: u32,
    pos: u32,
    count: *mut u32,
) -> BOOL {
    linear(handle, Linear::Write(src, 1), length, pos, count)
}

pub unsafe extern "win64" fn FillConsoleOutputCharacterW(
    handle: HANDLE,
    value: u16,
    length: u32,
    pos: u32,
    count: *mut u32,
) -> BOOL {
    linear(handle, Linear::Fill(value, 0), length, pos, count)
}

pub unsafe extern "win64" fn FillConsoleOutputCharacterA(
    handle: HANDLE,
    value: u8,
    length: u32,
    pos: u32,
    count: *mut u32,
) -> BOOL {
    linear(handle, Linear::FillAnsi(value), length, pos, count)
}

pub unsafe extern "win64" fn FillConsoleOutputAttribute(
    handle: HANDLE,
    value: u16,
    length: u32,
    pos: u32,
    count: *mut u32,
) -> BOOL {
    linear(handle, Linear::Fill(value, 1), length, pos, count)
}

// Convert a clipped row at a time. In an ANSI rectangle a DBCS pair uses
// one byte per cell. A Unicode rectangle carries the same character in both
// cells, distinguished by COMMON_LVB_LEADING_BYTE and TRAILING_BYTE.
// See Windows Terminal src/host/directio.cpp and src/host/output.cpp.
unsafe fn convert_row(cp: u32, row: &mut [Cell], to_wide: bool) -> Result<(), u32> {
    let mut i = 0;
    while i < row.len() {
        let [ch, attr] = row[i];
        if to_wide {
            row[i][1] &= !DBCS;
            if super::string::IsDBCSLeadByteEx(cp, ch as u8) == FALSE {
                row[i][0] = ansi_char(cp, ch as u8)?;
            } else if i + 1 == row.len() {
                row[i][0] = 32;
            } else {
                let bytes = [ch as u8, row[i + 1][0] as u8];
                let units = super::string::decode_cp_to_utf16_strict(cp, &bytes, false)?;
                let unit = units.first().copied().unwrap_or(32);
                row[i][0] = unit;
                row[i][1] |= LEADING;
                i += 1;
                row[i] = [unit, (row[i][1] & !DBCS) | TRAILING];
            }
        } else if attr & LEADING != 0 && i + 1 < row.len() {
            let (bytes, _) = encode_utf16_to_cp(cp, &[ch], None)?;
            row[i][0] = u16::from(bytes.first().copied().unwrap_or(b'?'));
            i += 1;
            row[i][0] = u16::from(bytes.get(1).copied().unwrap_or(0));
        } else if attr & DBCS != 0 {
            row[i] = [32, attr & !DBCS];
        } else {
            row[i][0] = u16::from(narrow_char(cp, ch)?);
        }
        i += 1;
    }
    Ok(())
}

unsafe fn transfer(
    handle: HANDLE,
    buf: *mut Cell,
    size: u32,
    pos: u32,
    region: *mut i16,
    write: bool,
    ansi: bool,
) -> BOOL {
    if region.is_null() || buf.is_null() {
        return fail(ERROR_INVALID_ACCESS);
    }
    let [left, top, right, bottom] = match read_value(region.cast::<[i16; 4]>()) {
        Ok(rect) => rect.map(i32::from),
        Err(e) => return fail(e),
    };
    let update = |rect: [i32; 4]| write_guest(region, &rect.map(|v| v as i16));
    let [w, h] = unpack(size);
    let [x, y] = unpack(pos);
    if x < 0 || y < 0 || w < 0 || h < 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let cols = (right - left + 1).min(w - x);
    let rows = (bottom - top + 1).min(h - y);
    if cols <= 0 || rows <= 0 {
        if write && ansi {
            return update([left, top, left + cols - 1, top + rows - 1])
                .map(|_| TRUE)
                .unwrap_or_else(fail);
        }
        if write {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        if left > right || top > bottom {
            return fail(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        if let Err(e) = update([left, top, left - 1, top - 1]) {
            return fail(e);
        }
        return fail(err::ERROR_INVALID_FUNCTION);
    }
    let right = left + cols - 1;
    let bottom = top + rows - 1;
    if let Err(e) = update([left, top, right, bottom]) {
        return fail(e);
    }
    let mask = if write { WRITE } else { READ };
    with_screen(handle, mask, |screen, cp| {
        let first_x = left.max(0);
        let first_y = top.max(0);
        let last_x = right.min(screen.width - 1);
        let last_y = bottom.min(screen.height - 1);
        if first_x > last_x || first_y > last_y {
            return if write {
                Ok(TRUE)
            } else {
                Err(err::ERROR_INVALID_PARAMETER)
            };
        }
        let width = (last_x - first_x + 1) as usize;
        let row_bytes = width * std::mem::size_of::<Cell>();
        // Both ranges are clipped to their original stride. Preserve
        // the guest origin relative to a negative requested top left.
        let guest_row = |row: i32| {
            let offset = ((y + row - top) * w + x + first_x - left) as usize;
            buf.wrapping_add(offset).cast::<u8>()
        };
        // Preflight every touched row so a bad final row cannot leave a
        // partially updated screen or output buffer. Leave gaps untouched.
        for row in first_y..=last_y {
            let address = guest_row(row) as usize;
            if address < buf as usize || !memory::guest_io_accessible(address, row_bytes, !write) {
                return Err(err::ERROR_NOACCESS);
            }
        }
        screen.materialize()?;
        let mut cells = vec![BLANK; width];
        let screen_width = screen.width as usize;
        let contents = screen.cells.make_contiguous();
        for row in first_y..=last_y {
            let guest = guest_row(row);
            let start = row as usize * screen_width + first_x as usize;
            let screen_row = &mut contents[start..start + width];
            if write {
                let raw = std::slice::from_raw_parts_mut(cells.as_mut_ptr().cast(), row_bytes);
                memory::read_guest_io_bytes(guest, raw).map_err(errno_to_win32)?;
                if ansi {
                    convert_row(cp, &mut cells, true)?;
                }
                screen_row.copy_from_slice(&cells);
            } else {
                cells.copy_from_slice(screen_row);
                if ansi {
                    convert_row(cp, &mut cells, false)?;
                }
                let raw = std::slice::from_raw_parts(cells.as_ptr().cast(), row_bytes);
                memory::write_guest_io_bytes(guest, raw).map_err(errno_to_win32)?;
            }
        }
        update([first_x, first_y, last_x, last_y])?;
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn ReadConsoleOutputA(
    handle: HANDLE,
    dst: *mut u16,
    size: u32,
    pos: u32,
    region: *mut i16,
) -> BOOL {
    transfer(handle, dst.cast(), size, pos, region, false, true)
}

pub unsafe extern "win64" fn ReadConsoleOutputW(
    handle: HANDLE,
    dst: *mut u16,
    size: u32,
    pos: u32,
    region: *mut i16,
) -> BOOL {
    transfer(handle, dst.cast(), size, pos, region, false, false)
}

pub unsafe extern "win64" fn WriteConsoleOutputA(
    handle: HANDLE,
    src: *const u16,
    size: u32,
    pos: u32,
    region: *mut i16,
) -> BOOL {
    transfer(handle, src.cast_mut().cast(), size, pos, region, true, true)
}

pub unsafe extern "win64" fn WriteConsoleOutputW(
    handle: HANDLE,
    src: *const u16,
    size: u32,
    pos: u32,
    region: *mut i16,
) -> BOOL {
    transfer(
        handle,
        src.cast_mut().cast(),
        size,
        pos,
        region,
        true,
        false,
    )
}

unsafe fn scroll(
    handle: HANDLE,
    src: *const i16,
    clip: *const i16,
    dst: u32,
    fill: *const u16,
    ansi: bool,
) -> BOOL {
    if src.is_null() || fill.is_null() {
        return fail(ERROR_INVALID_ACCESS);
    }
    with_screen(handle, WRITE, |screen, cp| {
        let [left, top, right, bottom] = read_value(src.cast::<[i16; 4]>())?.map(i32::from);
        let [dx, dy] = unpack(dst);
        let mut replacement = read_value(fill.cast::<Cell>())?;
        let [x1, y1, x2, y2] = if clip.is_null() {
            [0, 0, screen.width - 1, screen.height - 1]
        } else {
            read_value(clip.cast::<[i16; 4]>())?.map(i32::from)
        };
        let x1 = x1.max(0);
        let y1 = y1.max(0);
        let x2 = x2.min(screen.width - 1);
        let y2 = y2.min(screen.height - 1);
        if x1 > x2
            || y1 > y2
            || left > right
            || top > bottom
            || !screen.in_bounds([left, top])
            || !screen.in_bounds([right, bottom])
            || !screen.in_bounds([dx, dy])
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if ansi {
            replacement[0] = ansi_char(cp, replacement[0] as u8)?;
        }
        screen.materialize()?;
        let dest_right = dx + right - left;
        let dest_bottom = dy + bottom - top;
        let a = dx.max(x1);
        let b = dest_right.min(x2);
        let c = dy.max(y1);
        let d = dest_bottom.min(y2);
        if a <= b && c <= d {
            for i in 0..=(d - c) {
                // Select row order for vertical overlap and use memmove
                // semantics within each row for horizontal overlap.
                let row = if dy > top { d - i } else { c + i };
                let from = screen.index(left + a - dx, top + row - dy);
                let to = screen.index(a, row);
                screen
                    .cells
                    .make_contiguous()
                    .copy_within(from..from + (b - a + 1) as usize, to);
            }
        }
        for y in top.max(y1)..=bottom.min(y2) {
            for x in left.max(x1)..=right.min(x2) {
                if !(dx..=dest_right).contains(&x) || !(dy..=dest_bottom).contains(&y) {
                    let i = screen.index(x, y);
                    screen.cells[i] = replacement;
                }
            }
        }
        Ok(TRUE)
    })
}

pub unsafe extern "win64" fn ScrollConsoleScreenBufferW(
    handle: HANDLE,
    src: *const i16,
    clip: *const i16,
    dst: u32,
    fill: *const u16,
) -> BOOL {
    scroll(handle, src, clip, dst, fill, false)
}

pub unsafe extern "win64" fn ScrollConsoleScreenBufferA(
    handle: HANDLE,
    src: *const i16,
    clip: *const i16,
    dst: u32,
    fill: *const u16,
) -> BOOL {
    scroll(handle, src, clip, dst, fill, true)
}

impl Screen {
    fn line_feed(&mut self) {
        if self.vt.margins.is_some() {
            self.follow_cursor();
            let [first, last] = self.vt_margins();
            if self.vt.margins.is_some() {
                self.cursor[0] = self.window[0];
                if self.cursor[1] == last {
                    self.vt_lines(first, last, 1, false);
                } else if self.cursor[1] < self.window[3] {
                    self.cursor[1] += 1;
                }
                return;
            }
        }
        self.cursor[0] = 0;
        if self.cursor[1] + 1 < self.height {
            self.cursor[1] += 1;
        } else {
            // Scrolling a full scrollback buffer should cost a single row.
            let width = self.width as usize;
            self.cells.rotate_left(width);
            let first = self.cells.len() - width;
            for cell in self.cells.range_mut(first..) {
                *cell = BLANK;
            }
        }
    }

    fn prepare_cell(&mut self, start: i32) {
        if self.cursor[0] == self.width {
            if self.mode & 2 != 0 {
                self.line_feed();
            } else {
                self.cursor[0] = start;
            }
        }
    }

    fn unlink_pair(&mut self, i: usize) {
        // Replacing one half of a double-width cell also invalidates the
        // other half, without removing its color attributes.
        let partner = match self.cells[i][1] & DBCS {
            LEADING if (i + 1) % self.width as usize != 0 => Some((i + 1, TRAILING)),
            TRAILING if i % self.width as usize != 0 => Some((i - 1, LEADING)),
            _ => None,
        };
        if let Some((other, expected)) = partner {
            if self.cells[other][1] & DBCS == expected {
                self.cells[other] = [32, self.cells[other][1] & !DBCS];
            }
        }
    }

    fn put(&mut self, unit: u16, start: i32) {
        self.prepare_cell(start);
        let i = self.index(self.cursor[0], self.cursor[1]);
        self.unlink_pair(i);
        self.cells[i] = [unit, self.attributes & !DBCS];
        self.cursor[0] += 1;
    }

    fn put_double(&mut self, ch: u16, start: i32) {
        self.prepare_cell(start);
        if self.cursor[0] + 1 == self.width {
            self.put(32, start);
            if self.mode & 2 == 0 || self.width == 1 {
                return;
            }
            self.line_feed();
            // A single-column VT scrolling region can start at the last
            // physical column even when the backing row is wider. There
            // is still no complete pair after scrolling that viewport.
            if self.cursor[0] + 1 >= self.width {
                return;
            }
        }
        let first = self.index(self.cursor[0], self.cursor[1]);
        self.put(ch, start);
        self.put(ch, start);
        self.cells[first][1] |= LEADING;
        self.cells[first + 1][1] |= TRAILING;
    }

    fn write_units(&mut self, text: &[u16]) {
        self.write_encoded(text, ACP, false);
    }

    fn write_encoded(&mut self, text: &[u16], cp: u32, stream: bool) -> VtEffects {
        let mut effects = VtEffects::default();
        let vt = stream && self.mode & 4 != 0; // ENABLE_VIRTUAL_TERMINAL_PROCESSING
        let mut start = self.cursor[0].min(self.width - 1);
        for &ch in text {
            if vt && self.vt_consume(ch, &mut effects) {
                if effects.error.is_some() {
                    break;
                }
                start = self.cursor[0].min(self.width - 1);
                continue;
            }
            if self.mode & 1 != 0 {
                match ch {
                    7 => continue, // BEL has no screen cell.
                    8 => {
                        self.cursor[0] = (self.cursor[0].min(self.width - 1) - 1).max(0);
                        start = start.min(self.cursor[0]);
                        continue;
                    }
                    9 => {
                        let spaces = (self.width - self.cursor[0]).min(8 - self.cursor[0] % 8);
                        for _ in 0..if spaces == 0 { 8 } else { spaces } {
                            self.put(b' ' as u16, start);
                        }
                        continue;
                    }
                    10 => {
                        self.line_feed();
                        start = 0;
                        continue;
                    }
                    13 => {
                        self.cursor[0] = 0;
                        start = 0;
                        continue;
                    }
                    _ => {}
                }
            }
            if double_width(cp, ch) {
                self.put_double(ch, start);
            } else {
                self.put(ch, start);
            }
        }
        if self.cursor[0] == self.width {
            if self.mode & 2 == 0 {
                self.cursor[0] = start;
            } else if self.mode & 4 == 0 {
                self.line_feed();
            }
        }
        self.follow_cursor();
        effects
    }
}

fn dbcs_codepage(cp: u32) -> bool {
    // Match the codepages supported by kernel32::string::IsDBCSLeadByteEx.
    matches!(cp, 932 | 936 | 949 | 950)
}

// As in Windows Terminal src/host/_stream.cpp WriteConsoleAImpl, a final
// lead byte counts as consumed but doesn't occupy cells until the next
// ANSI write. Track this per screen and never mix different code pages.
unsafe fn dbcs_stream(
    cp: u32,
    mut bytes: &[u8],
    lead: &mut Option<(u32, u8)>,
) -> Result<Vec<u16>, u32> {
    let mut text = Vec::new();
    if let Some((page, saved)) = lead.take() {
        if page == cp && bytes.first().is_some_and(|&b| b >= 32) {
            text = decode_cp_to_utf16(cp, &[saved, bytes[0]])?;
            bytes = &bytes[1..];
        }
    }
    // A trail byte may also be in a lead-byte range. Only an odd run
    // at the end leaves a byte without its matching partner.
    let count = bytes
        .iter()
        .rev()
        .take_while(|&&b| super::string::IsDBCSLeadByteEx(cp, b) != FALSE)
        .count();
    if count % 2 != 0 {
        *lead = Some((cp, bytes[bytes.len() - 1]));
        bytes = &bytes[..bytes.len() - 1];
    }
    if !bytes.is_empty() {
        let units = decode_cp_to_utf16(cp, bytes)?;
        if text.is_empty() {
            return Ok(units);
        }
        text.extend(units);
    }
    Ok(text)
}

pub(super) unsafe fn write_stream(
    file: &file::FileObj,
    source: *const u8,
    length: u32,
    written: *mut u32,
    wide: bool,
) -> BOOL {
    if !written.is_null() && store_dword(written, 0) == FALSE {
        return FALSE;
    }
    let (buffer, active, cp) = {
        let session = console_session().lock().unwrap();
        let buffer = match screen_for(file, &session) {
            Ok(b) => b,
            Err(e) => return fail(e),
        };
        let active = Arc::ptr_eq(&buffer, &session.data.active());
        (buffer, active, session.out_cp)
    };
    if file.access & WRITE == 0 {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    if length == 0 {
        return TRUE;
    }
    let byte_len = length as usize * if wide { 2 } else { 1 };
    let bytes = match read_values(source, byte_len) {
        Ok(data) => data,
        Err(e) => return fail(e),
    };
    let mut screen = buffer.lock().unwrap();
    let mut utf8_stream = screen.utf8;
    let mut dbcs_lead = screen.dbcs_lead.filter(|(saved_cp, _)| *saved_cp == cp);
    let stream_utf8 = !wide && cp == ACP;
    let units: Vec<u16> = if wide {
        utf16_units(&bytes)
    } else if stream_utf8 {
        utf8_stream.decode(&bytes, false)
    } else if dbcs_codepage(cp) {
        match dbcs_stream(cp, &bytes, &mut dbcs_lead) {
            Ok(units) => units,
            Err(e) => return fail(e),
        }
    } else {
        match decode_cp_to_utf16(cp, &bytes) {
            Ok(units) => units,
            Err(e) => return fail(e),
        }
    };
    if let Err(e) = screen.materialize() {
        return fail(e);
    }
    if active {
        use std::io::Write;
        // Preserve the exact bytes of UTF-8 streams, including partial code
        // points in split writes. Other guest encodings use a UTF-8 PTY.
        let utf8;
        let host_bytes = if stream_utf8 {
            &bytes[..]
        } else {
            utf8 = String::from_utf16_lossy(&units);
            utf8.as_bytes()
        };
        if let Err(e) = file.file().write_all(host_bytes) {
            return fail(
                e.raw_os_error()
                    .map(errno_to_win32)
                    .unwrap_or(err::ERROR_GEN_FAILURE),
            );
        }
    }
    if !stream_utf8 && utf8_stream.len != 0 {
        screen.write_units(&utf8_stream.decode(&[], true));
    }
    screen.utf8 = utf8_stream;
    screen.dbcs_lead = dbcs_lead;
    let effects = screen.write_encoded(&units, cp, true);
    drop(screen);
    let error = effects.error;
    if active {
        effects.publish(&buffer);
        eudc369::invalidate(Some(&buffer));
    }
    if let Some(e) = error {
        return fail(e);
    }
    if !written.is_null() {
        return store_dword(written, length);
    }
    TRUE
}

pub unsafe extern "win64" fn SetConsoleDisplayMode(
    handle: HANDLE,
    flags: u32,
    dims: *mut u32,
) -> BOOL {
    with_screen(handle, WRITE, |screen, _| {
        match flags {
            1 => {
                log::warn!("SetConsoleDisplayMode: fullscreen mode is unavailable on a PTY");
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            2 => {} // CONSOLE_WINDOWED_MODE
            _ => return Err(err::ERROR_INVALID_PARAMETER),
        }
        if !dims.is_null() {
            write_guest(dims, &[pack([screen.width, screen.height])])?;
        }
        Ok(TRUE)
    })
}

// An INPUT_RECORD is a WORD tag, two bytes of padding, and a 16-byte
// discriminated union. Preserve padding and unknown event types on roundtrip.
#[derive(Clone, Copy, Default)]
#[repr(transparent)]
struct Record([u16; 10]);
const _: () = assert!(std::mem::size_of::<Record>() == 20);
const KEY_EVENT: u16 = 1;
const MOUSE_EVENT: u16 = 2;
const WINDOW_BUFFER_SIZE_EVENT: u16 = 4;
// Wine 12.0-rc2 programs/conhost/conhost.c initializes processed, line,
// echo, mouse, insert, quick-edit, extended flags and auto-position.
pub(super) const DEFAULT_INPUT_MODE: u32 = 0x01f7;
const NOREMOVE: u16 = 1;
const NOWAIT: u16 = 2;
const VT_INPUT: u32 = 0x0200;
const MAX_RECORDS: usize = 1024 * 1024;

impl Record {
    // Windows Terminal InputBuffer::_writeString creates text events,
    // with no invented physical key code, scan code or modifier state.
    fn vt(unit: u16) -> Self {
        if unit == 0 {
            // NUL is represented by Ctrl+Space, not an empty key event.
            return Self([KEY_EVENT, 0, 1, 0, 1, 0x20, 0, 0, 8, 0]);
        }
        Self([KEY_EVENT, 0, 1, 0, 1, 0, 0, unit, 0, 0])
    }

    // ENABLE_VIRTUAL_TERMINAL_INPUT affects keys injected into the input
    // buffer too. Follow Windows Terminal InputBuffer::_WriteBuffer and
    // TerminalInput::HandleKey, leaving real PTY bytes as received.
    fn vt_text(self, application_cursor: bool, text: &mut Vec<u16>) {
        let vk = self.0[5];
        let ch = self.0[7];
        let flags = self.flags();
        if !self.down() {
            if vk == 0x12 && flags & 0x20 != 0 && ch != 0 {
                text.push(ch); // completed Alt+numpad input
            }
            return;
        }
        let altgr = flags & 9 == 9; // left Ctrl + right Alt
        let shift = flags & 16 != 0;
        let alt = !altgr && flags & 3 != 0;
        let ctrl = !altgr && flags & 12 != 0;
        let modifier = 1 + shift as u16 + 2 * alt as u16 + 4 * ctrl as u16;
        // (numeric argument, final byte, SS3 in the unmodified case)
        let special = match vk {
            0x21 | 0x22 => Some((vk - 0x21 + 5, b'~', false)), // PgUp/PgDn
            // End, Home, Left, Up, Right, Down.
            0x23..=0x28 => Some((1, b"FHDACB"[(vk - 0x23) as usize], application_cursor)),
            0x2d | 0x2e => Some((vk - 0x2d + 2, b'~', false)), // Ins/Del
            0x70..=0x73 => Some((1, b'P' + (vk - 0x70) as u8, true)),
            0x74..=0x83 => {
                const FN: [u16; 16] = [
                    15, 17, 18, 19, 20, 21, 23, 24, 25, 26, 28, 29, 31, 32, 33, 34,
                ];
                Some((FN[(vk - 0x74) as usize], b'~', false))
            }
            _ => None,
        };
        if let Some((arg, tail, ss3)) = special {
            text.extend([27, if ss3 && modifier == 1 { 79 } else { 91 }]);
            if tail == b'~' || modifier != 1 {
                if arg >= 10 {
                    text.push(48 + arg / 10);
                }
                text.push(48 + arg % 10);
            }
            if modifier != 1 {
                text.extend([59, 48 + modifier]);
            }
            text.push(u16::from(tail));
            return;
        }
        if alt {
            text.push(27);
        }
        match vk {
            8 => text.push(if ctrl { 8 } else { 127 }),
            9 if shift => text.extend([27, 91, 90]),
            9 => text.push(9),
            13 => text.push(if ctrl { 10 } else { 13 }),
            0x13 => text.push(26), // Pause
            0x1b => text.push(27),
            0x20 if ctrl => text.push(0),
            _ if ch != 0 => text.push(ch),
            _ => text.clear(), // modifiers and keys without text
        }
    }

    fn key(unit: u16) -> Self {
        let vk = match unit {
            0x61..=0x7a => unit - 0x20,
            0x30..=0x39 | 0x41..=0x5a | 8 | 9 | 13 | 27 | 32 => unit,
            _ => 0,
        };
        Self([KEY_EVENT, 0, 1, 0, 1, vk, 0, unit, 0, 0])
    }

    fn flags(self) -> u32 {
        self.0[8] as u32 | (self.0[9] as u32) << 16
    }

    fn mouse_move(self) -> bool {
        self.0[0] == MOUSE_EVENT && self.flags() == 1
    }

    fn down(self) -> bool {
        self.0[0] == KEY_EVENT && (self.0[2] != 0 || self.0[3] != 0)
    }

    // Wine conhost map_to_ctrlevent. The key-up record is consumed too,
    // while only key-down should signal the guest's handlers.
    fn ctrl_event(self, mode: u32) -> Option<u32> {
        if self.0[0] != KEY_EVENT {
            return None;
        }
        if mode & 1 != 0 && self.0[7] == 3 && self.flags() & 0x100 == 0 {
            Some(0) // CTRL_C_EVENT, excluding enhanced keys
        } else if self.0[7] == 0 && self.0[5] == 3 && self.flags() == 8 {
            Some(1) // CTRL_BREAK_EVENT (VK_CANCEL with LEFT_CTRL_PRESSED)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Input {
    records: VecDeque<Record>,
    pending: VecDeque<u16>,
    ansi_tail: VecDeque<Record>,
    write_lead: Option<(u32, Record)>,
    host_utf8: Utf8Stream,
    host_cr: bool,
    host_reserved: usize,
    flush_epoch: u64,
    history: BTreeMap<Vec<u16>, History>,
    closed: bool,
}

struct InputQueue {
    state: Mutex<Input>,
    changed: Condvar,
    ready: crate::handles::Event,
    reader: Mutex<()>,
}

impl Default for InputQueue {
    fn default() -> Self {
        Self {
            state: Mutex::new(Input::default()),
            changed: Condvar::new(),
            ready: crate::handles::Event::new(true, false, None),
            reader: Mutex::new(()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputOrder {
    Append,
    Prepend,
}

impl InputQueue {
    fn enqueue(&self, records: &[Record], order: InputOrder) -> Result<(), u32> {
        self.enqueue_locked(&mut self.state.lock().unwrap(), records, order)
    }

    fn enqueue_locked(
        &self,
        state: &mut Input,
        records: &[Record],
        order: InputOrder,
    ) -> Result<(), u32> {
        if state.closed {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        // Windows coalesces an individual mouse move into an adjacent move,
        // but preserves a batch of mouse events written in one call.
        if order == InputOrder::Append
            && records.len() == 1
            && records[0].mouse_move()
            && state.records.back().is_some_and(|r| r.mouse_move())
        {
            *state.records.back_mut().unwrap() = records[0];
        } else {
            if records.len() > MAX_RECORDS.saturating_sub(state.records.len() + state.host_reserved)
            {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            state
                .records
                .try_reserve(records.len())
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            match order {
                InputOrder::Append => state.records.extend(records.iter().copied()),
                InputOrder::Prepend => {
                    for &record in records.iter().rev() {
                        state.records.push_front(record);
                    }
                }
            }
        }
        self.refresh(state);
        self.changed.notify_all();
        Ok(())
    }

    fn refresh(&self, state: &Input) {
        if state.closed || !state.records.is_empty() {
            self.ready.set();
        } else {
            self.ready.reset();
        }
    }

    // Stage only the host bytes already available at a guest input query.
    // Never change descriptor/termios flags, and never hold the queue mutex
    // across host I/O. A concurrent flush or detach invalidates that read.
    fn collect_available<'a>(
        &'a self,
        f: &file::FileObj,
        mut state: MutexGuard<'a, Input>,
    ) -> Result<(MutexGuard<'a, Input>, bool), u32> {
        if state.closed {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        if state.host_reserved != 0 || state.records.len() + 3 >= MAX_RECORDS {
            return Ok((state, false));
        }
        let fd = f.fd();
        let mut available: libc::c_int = 0;
        let known = unsafe { libc::ioctl(fd, libc::FIONREAD, &mut available) } == 0;
        if !known || available <= 0 {
            let mut desc = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let r = unsafe { libc::poll(&mut desc, 1, 0) };
            if r <= 0 || desc.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLIN) == 0 {
                return Ok((state, false));
            }
            if known && desc.revents & libc::POLLIN != 0 {
                // A producer can add (and then close) the last pipe chunk
                // between ioctl and poll. Drain those bytes before EOF.
                unsafe { libc::ioctl(fd, libc::FIONREAD, &mut available) };
            }
            if known
                && available <= 0
                && desc.revents & (libc::POLLHUP | libc::POLLERR) == 0
                && unsafe { libc::isatty(fd) } == 1
            {
                // Darwin PTYs can report POLLIN while a mode transition
                // leaves FIONREAD at zero. A key may also arrive between
                // ioctl and poll. Neither means EOF on a live terminal.
                return Ok((state, false));
            }
            if (known && available <= 0) || desc.revents & libc::POLLIN == 0 {
                // An empty redirected stream at EOF. Complete a possible
                // truncated UTF-8 sequence only when the stream really ends.
                for unit in state.host_utf8.decode(&[], true) {
                    state.records.push_back(Record::key(unit));
                }
                self.refresh(&state);
                return Ok((state, true));
            }
            if !known {
                available = 4096; // regular file without FIONREAD
            }
        }
        let mut bytes = [0u8; 4096];
        let limit = bytes
            .len()
            .min(available as usize)
            .min(MAX_RECORDS - state.records.len() - 3);
        state
            .records
            .try_reserve(limit + 3)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        state.host_reserved = limit + 3;
        let epoch = state.flush_epoch;
        drop(state);
        let n = unsafe { libc::read(fd, bytes.as_mut_ptr().cast(), limit) };
        let error = if n < 0 { last_errno() } else { 0 };
        state = self.state.lock().unwrap();
        state.host_reserved = 0;
        self.changed.notify_all();
        if state.closed {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        if state.flush_epoch != epoch {
            return Ok((state, false));
        }
        if n < 0 {
            return if error == libc::EINTR || error == libc::EAGAIN {
                Ok((state, false))
            } else {
                Err(errno_to_win32(error))
            };
        }
        // Host text uses UTF-8 regardless of the current guest input CP.
        // Treat redirected CRLF as one Enter, including across chunk boundaries.
        for unit in state.host_utf8.decode(&bytes[..n as usize], n == 0) {
            let after_cr = std::mem::replace(&mut state.host_cr, unit == 13);
            if unit == 10 && after_cr {
                continue;
            }
            state
                .records
                .push_back(Record::key(if unit == 10 { 13 } else { unit }));
        }
        self.refresh(&state);
        Ok((state, n == 0))
    }

    fn available<'a>(
        &'a self,
        f: &file::FileObj,
        mut state: MutexGuard<'a, Input>,
        flags: u16,
        stream: bool,
    ) -> Result<MutexGuard<'a, Input>, u32> {
        loop {
            if state.closed {
                return Err(err::ERROR_INVALID_HANDLE);
            }
            if !state.records.is_empty() {
                return Ok(state);
            }
            let eof;
            (state, eof) = self.collect_available(f, state)?;
            if !state.records.is_empty() || flags & NOWAIT != 0 || (eof && stream) {
                return Ok(state);
            }
            state = self
                .changed
                .wait_timeout(state, std::time::Duration::from_millis(30))
                .unwrap()
                .0;
        }
    }
}

impl Console {
    pub(super) fn detach(&self) {
        let mut state = self.input.state.lock().unwrap();
        *state = Input {
            closed: true,
            ..Input::default()
        };
        self.input.refresh(&state);
        self.input.changed.notify_all();
    }
}

impl Binding {
    // Win32 waits on both types of console handle observe the same input
    // record queue, including inactive output buffers (Wine console tests).
    pub(super) fn input_event(&self) -> &crate::handles::Event {
        &self.input.ready
    }
}

fn input_for(
    f: &file::FileObj,
    mask: u32,
    session: &file::ConsoleSession,
) -> Result<Arc<InputQueue>, u32> {
    if !file::is_console_input(f) || !is_live(f) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if f.access & mask == 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if let Some(binding) = f.console.get() {
        if !Arc::ptr_eq(&binding.input, &session.data.input) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
    }
    Ok(session.data.input.clone())
}

fn input_handle(
    handle: HANDLE,
    mask: u32,
) -> Result<(Arc<file::FileObj>, Arc<InputQueue>, u32, u32), u32> {
    let f = file::get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let session = console_session().lock().unwrap();
    let queue = input_for(&f, mask, &session)?;
    Ok((f, queue, session.in_cp, session.in_mode))
}

pub(super) unsafe fn input_count(handle: HANDLE, count: *mut u32) -> BOOL {
    if count.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let (file, queue, _, _) = match input_handle(handle, READ) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let (state, _) = match queue.collect_available(&file, queue.state.lock().unwrap()) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    store_dword(count, state.records.len() as u32)
}

pub unsafe extern "win64" fn FlushConsoleInputBuffer(handle: HANDLE) -> BOOL {
    let (_, queue, _, _) = match input_handle(handle, WRITE) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let mut state = queue.state.lock().unwrap();
    if state.closed {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    state.records.clear();
    state.pending.clear();
    state.ansi_tail.clear();
    state.write_lead = None;
    state.flush_epoch = state.flush_epoch.wrapping_add(1);
    state.host_utf8 = Utf8Stream::default();
    state.host_cr = false;
    queue.refresh(&state);
    TRUE
}

unsafe fn write_input(
    handle: HANDLE,
    src: *const u8,
    length: u32,
    written: *mut u32,
    ansi: bool,
    order: InputOrder,
) -> Result<BOOL, u32> {
    if written.is_null() || (length != 0 && src.is_null()) {
        return Err(ERROR_INVALID_ACCESS);
    }
    write_guest(written, &[0])?;
    let (_, queue, cp, mode) = input_handle(handle, WRITE)?;
    let n = length as usize;
    if n == 0 {
        return Ok(TRUE);
    }
    if n > MAX_RECORDS {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let supplied = read_values(src.cast::<Record>(), n)?;
    let mut records = Vec::new();
    let mut events = Vec::new();
    let mut sequence = Vec::new();
    let application_cursor = mode & VT_INPUT != 0 && {
        let active = console_session().lock().unwrap().data.active();
        let screen = active.lock().unwrap();
        screen.vt.application_cursor
    };
    records
        .try_reserve_exact(n)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut normalized = 0;
    let mut receive = |record: Record| -> Result<(), u32> {
        normalized += 1;
        if let Some(event) = record.ctrl_event(mode) {
            if record.down() {
                events.push(event);
            }
        } else if mode & VT_INPUT != 0 && record.0[0] == KEY_EVENT {
            // Count supplied records, not generated characters. Key-up
            // events are consumed even when no bytes are emitted.
            sequence.clear();
            record.vt_text(application_cursor, &mut sequence);
            if sequence.len() > MAX_RECORDS.saturating_sub(records.len()) {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            records
                .try_reserve(sequence.len())
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            records.extend(sequence.iter().copied().map(Record::vt));
        } else {
            records.push(record);
        }
        Ok(())
    };
    // As in the Windows console's WriteConsoleInputA, retain a final DBCS
    // lead key across calls and keep its key metadata when the pair arrives.
    let mut state = queue.state.lock().unwrap();
    let mut lead = state.write_lead.filter(|(page, _)| *page == cp);
    for mut rec in supplied {
        if !ansi {
            receive(rec)?;
        } else if rec.0[0] != KEY_EVENT {
            lead = None;
            receive(rec)?;
        } else {
            let byte = rec.0[7] as u8;
            if let Some((_, mut saved)) = lead.take() {
                let pair = [saved.0[7] as u8, byte];
                for unit in super::string::decode_cp_to_utf16_strict(cp, &pair, false)? {
                    saved.0[7] = unit;
                    receive(saved)?;
                }
            } else if super::string::IsDBCSLeadByteEx(cp, byte) != FALSE {
                lead = Some((cp, rec));
            } else {
                rec.0[7] = ansi_char(cp, byte)?;
                receive(rec)?;
            }
        }
    }
    queue.enqueue_locked(&mut state, &records, order)?;
    if ansi {
        state.write_lead = lead;
    }
    drop(state);
    write_guest(written, &[normalized])?;
    // The guest may re-enter any console API, detach or close this handle.
    // Consume the caller's memory and release all locks before calling it.
    for event in events {
        file::GenerateConsoleCtrlEvent(event, 0);
    }
    Ok(TRUE)
}

unsafe fn read_input(
    handle: HANDLE,
    dst: *mut u8,
    length: u32,
    count: *mut u32,
    flags: u16,
    ansi: bool,
) -> Result<BOOL, u32> {
    if count.is_null() || (length != 0 && dst.is_null()) {
        return Err(ERROR_INVALID_ACCESS);
    }
    write_guest(count, &[0])?;
    if flags & !(NOREMOVE | NOWAIT) != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let (file, queue, cp, _) = input_handle(handle, READ)?;
    if length == 0 {
        return Ok(TRUE);
    }
    // A bad destination must fail before a blocking wait or a change of
    // input encoding can consume state. Check the actual copy again below.
    let cap = (length as usize).min(MAX_RECORDS);
    if !memory::guest_io_accessible(dst as usize, cap * std::mem::size_of::<Record>(), true) {
        return Err(err::ERROR_NOACCESS);
    }
    let mut state = queue.state.lock().unwrap();
    if !ansi {
        state.ansi_tail.clear();
    }
    if state.ansi_tail.is_empty() {
        state = queue.available(&file, state, flags, false)?;
    }
    // A single wide key can expand into several ANSI records. As in the
    // Windows Terminal input buffer, carry just the unreturned bytes across
    // short reads. A peek must never consume or duplicate the cached tail.
    let cached = state.ansi_tail.len().min(cap);
    let mut output = Vec::new();
    output
        .try_reserve_exact(cap.min(cached + state.records.len()))
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut taken = 0;
    let mut extra = VecDeque::new();
    let mut emit = |rec: Record| {
        if output.len() < cap {
            output.push(rec);
        } else {
            extra.push_back(rec);
        }
        output.len() == cap
    };
    for &rec in state.ansi_tail.iter().take(cached) {
        emit(rec);
    }
    if cached < cap {
        for &rec in &state.records {
            taken += 1;
            let full = if ansi && rec.0[0] == KEY_EVENT && rec.0[7] >= 0x80 {
                let (bytes, _) = encode_utf16_to_cp(cp, &[rec.0[7]], None)?;
                let mut full = false;
                for byte in bytes {
                    let mut part = rec;
                    part.0[7] = u16::from(byte);
                    full = emit(part);
                }
                full
            } else {
                emit(rec)
            };
            if full {
                break;
            }
        }
    }
    // Stage to the caller before removing anything from the shared queue.
    write_guest(dst.cast::<Record>(), &output)?;
    write_guest(count, &[output.len() as u32])?;
    if flags & NOREMOVE == 0 {
        state.ansi_tail.drain(..cached);
        state.ansi_tail.extend(extra);
        state.records.drain(..taken);
        queue.refresh(&state);
    }
    Ok(TRUE)
}

pub unsafe extern "win64" fn WriteConsoleInputW(
    handle: HANDLE,
    src: *const u8,
    length: u32,
    count: *mut u32,
) -> BOOL {
    write_input(handle, src, length, count, false, InputOrder::Append).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn WriteConsoleInputA(
    handle: HANDLE,
    src: *const u8,
    length: u32,
    count: *mut u32,
) -> BOOL {
    write_input(handle, src, length, count, true, InputOrder::Append).unwrap_or_else(fail)
}

// The historical VDM entry points put events at the front of the normal
// input queue, retaining order within the inserted batch. See winconp.h
// and the Append flag in Terminal's ServerWriteConsoleInput dispatcher.
pub unsafe extern "win64" fn WriteConsoleInputVDMW(
    handle: HANDLE,
    src: *const u8,
    length: u32,
    count: *mut u32,
) -> BOOL {
    write_input(handle, src, length, count, false, InputOrder::Prepend).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn WriteConsoleInputVDMA(
    handle: HANDLE,
    src: *const u8,
    length: u32,
    count: *mut u32,
) -> BOOL {
    write_input(handle, src, length, count, true, InputOrder::Prepend).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn ReadConsoleInputExW(
    handle: HANDLE,
    dst: *mut u8,
    length: u32,
    count: *mut u32,
    flags: u16,
) -> BOOL {
    read_input(handle, dst, length, count, flags, false).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn ReadConsoleInputExA(
    handle: HANDLE,
    dst: *mut u8,
    length: u32,
    count: *mut u32,
    flags: u16,
) -> BOOL {
    read_input(handle, dst, length, count, flags, true).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn ReadConsoleInputW(
    handle: HANDLE,
    dst: *mut u8,
    length: u32,
    count: *mut u32,
) -> BOOL {
    ReadConsoleInputExW(handle, dst, length, count, 0)
}

pub unsafe extern "win64" fn ReadConsoleInputA(
    handle: HANDLE,
    dst: *mut u8,
    length: u32,
    count: *mut u32,
) -> BOOL {
    ReadConsoleInputExA(handle, dst, length, count, 0)
}

pub unsafe extern "win64" fn PeekConsoleInputW(
    handle: HANDLE,
    dst: *mut u8,
    length: u32,
    count: *mut u32,
) -> BOOL {
    ReadConsoleInputExW(handle, dst, length, count, NOREMOVE | NOWAIT)
}

pub unsafe extern "win64" fn PeekConsoleInputA(
    handle: HANDLE,
    dst: *mut u8,
    length: u32,
    count: *mut u32,
) -> BOOL {
    ReadConsoleInputExA(handle, dst, length, count, NOREMOVE | NOWAIT)
}

struct History {
    capacity: usize,
    lines: VecDeque<Vec<u16>>,
}

impl Default for History {
    fn default() -> Self {
        // Wine programs/conhost/window.c default HistoryBufferSize.
        Self {
            capacity: 50,
            lines: VecDeque::new(),
        }
    }
}

impl History {
    fn set_limit(&mut self, n: usize) {
        self.capacity = n;
        let drop = self.lines.len().saturating_sub(n);
        self.lines.drain(..drop);
    }

    fn push(&mut self, line: &[u16]) {
        if line.is_empty() || self.capacity == 0 || self.lines.back().is_some_and(|s| s == line) {
            return;
        }
        if self.lines.len() == self.capacity {
            self.lines.pop_front();
        }
        self.lines.push_back(line.to_vec());
    }
}

unsafe fn command_history(exe: *const u8, wide: bool, dst: Output) -> Result<u32, u32> {
    let session = attached()?;
    let encoding = input_encoding(wide, &session);
    let key = encoding.key(exe)?;
    let state = session.data.input.state.lock().unwrap();
    let mut units = Vec::new();
    if let Some(history) = state.history.get(&key) {
        for line in &history.lines {
            units
                .try_reserve(line.len() + 1)
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            units.extend_from_slice(line);
            units.push(0);
        }
    }
    packed_strings(&units, encoding, dst)
}

unsafe fn history_limit(exe: *const u8, wide: bool, limit: Option<u32>) -> Result<BOOL, u32> {
    let session = attached()?;
    let key = input_encoding(wide, &session).key(exe)?;
    let mut state = session.data.input.state.lock().unwrap();
    if let Some(n) = limit {
        state.history.entry(key).or_default().set_limit(n as usize);
    } else if let Some(history) = state.history.get_mut(&key) {
        history.lines.clear();
    }
    Ok(TRUE)
}

pub unsafe extern "win64" fn GetConsoleCommandHistoryLengthA(exe: LPCSTR) -> u32 {
    command_history(exe, false, None).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleCommandHistoryLengthW(exe: LPCWSTR) -> u32 {
    command_history(exe.cast(), true, None).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleCommandHistoryA(dst: LPSTR, bytes: u32, exe: LPCSTR) -> u32 {
    command_history(exe, false, Some((dst, bytes))).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn GetConsoleCommandHistoryW(
    dst: LPWSTR,
    bytes: u32,
    exe: LPCWSTR,
) -> u32 {
    command_history(exe.cast(), true, Some((dst.cast(), bytes))).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn SetConsoleNumberOfCommandsA(limit: u32, exe: LPCSTR) -> BOOL {
    history_limit(exe, false, Some(limit)).unwrap_or_else(fail)
}

pub unsafe extern "win64" fn SetConsoleNumberOfCommandsW(limit: u32, exe: LPCWSTR) -> BOOL {
    history_limit(exe.cast(), true, Some(limit)).unwrap_or_else(fail)
}

// Legacy DOSKEY switch. The DWORD argument selects insert (zero) or
// CONSOLE_OVERSTRIKE (one), independently of duplicate history suppression.
// See Microsoft Learn "doskey" and the Win32 SetConsoleMode input flags.
pub unsafe extern "win64" fn SetConsoleCommandHistoryMode(mode: u32) -> BOOL {
    if mode > 1 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut session = match attached() {
        Ok(session) => session,
        Err(e) => return fail(e),
    };
    session.in_mode |= 0x80; // ENABLE_EXTENDED_FLAGS
    if mode == 0 {
        session.in_mode |= 0x20; // ENABLE_INSERT_MODE
    } else {
        session.in_mode &= !0x20;
    }
    TRUE
}

pub unsafe extern "win64" fn ExpungeConsoleCommandHistoryA(exe: LPCSTR) {
    if let Err(e) = history_limit(exe, false, None) {
        teb::set_last_error(e);
    }
}

pub unsafe extern "win64" fn ExpungeConsoleCommandHistoryW(exe: LPCWSTR) {
    if let Err(e) = history_limit(exe.cast(), true, None) {
        teb::set_last_error(e);
    }
}

type AliasTable = BTreeMap<Vec<u16>, Vec<u16>>;

// DOSKEY expansion produces guest input only. No command is executed here.
fn expand_alias(line: &[u16], aliases: &AliasTable) -> Result<Option<Vec<u16>>, u32> {
    let split = line.iter().position(|&ch| ch == 32).unwrap_or(line.len());
    let mut source = line[..split].to_vec();
    fold_key(&mut source);
    let Some(target) = aliases.get(&source) else {
        return Ok(None);
    };
    let rest = line.get(split + 1..).unwrap_or_default();
    let args: Vec<_> = rest
        .split(|&ch| ch == 32)
        .filter(|s| !s.is_empty())
        .take(9)
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < target.len() {
        let ch = target[i];
        i += 1;
        if ch != 36 || i == target.len() {
            out.push(ch);
        } else {
            let next = target[i];
            i += 1;
            match next {
                36 => out.push(36), // $$
                49..=57 => {
                    if let Some(arg) = args.get((next - 49) as usize) {
                        out.extend_from_slice(arg);
                    }
                }
                42 => out.extend_from_slice(rest),
                71 | 103 => out.push(62),         // $G
                76 | 108 => out.push(60),         // $L
                66 | 98 => out.push(124),         // $B
                84 | 116 => out.extend([13, 10]), // $T
                _ => out.extend([36, next]),
            }
        }
        // A short alias containing many $* tokens can amplify an entire
        // command line. Do not let that exhaust the host heap.
        if out.len() > MAX_RECORDS {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
    }
    out.extend([13, 10]);
    Ok(Some(out))
}

fn pop_key(state: &mut Input) -> Option<Record> {
    while let Some(mut rec) = state.records.pop_front() {
        if rec.down() {
            if rec.0[4] > 1 {
                rec.0[4] -= 1;
                state.records.push_front(rec);
            }
            return Some(rec);
        }
    }
    None
}

struct LineOptions {
    exe: Vec<u16>,
    aliases: AliasTable,
    screen: ScreenRef,
    mode: u32,
    control_mask: u32,
    initial: Vec<u16>,
    length: usize,
    encoding: Encoding,
}

// As in Microsoft Terminal src/host/readDataCooked.cpp, a temporary
// Insert toggle doubles the cursor while the line editor differs from
// the configured mode. Restore the indicator even on cancellation.
struct InsertCursor(Option<ScreenRef>);

impl InsertCursor {
    fn update(&mut self, output: &ScreenRef, double: bool) {
        let screen = self.0.get_or_insert_with(|| output.clone());
        screen.lock().unwrap().cursor_double = double;
    }
}

impl Drop for InsertCursor {
    fn drop(&mut self) {
        if let Some(screen) = &self.0 {
            screen.lock().unwrap().cursor_double = false;
        }
    }
}

impl InputQueue {
    fn edit_line<'a>(
        &'a self,
        file: &file::FileObj,
        mut state: MutexGuard<'a, Input>,
        opts: LineOptions,
    ) -> Result<(MutexGuard<'a, Input>, u32), u32> {
        let mut line = opts.initial;
        let initial_len = line.len();
        let mut cursor = line.len();
        let mut history_pos = state
            .history
            .get(&opts.exe)
            .map_or(0, |history| history.lines.len());
        let mut draft = Vec::new();
        let cooked = opts.mode & 2 != 0;
        let echo = opts.mode & 4 != 0 && cooked;
        let configured_insert = opts.mode & 0xa0 == 0xa0;
        let mut insert = configured_insert;
        let mut insert_cursor = InsertCursor(None);
        let mut raw_count = line.len();
        let mut entered = false;
        let mut control = 0;
        loop {
            self.refresh(&state);
            if state.records.is_empty() && !cooked && !line.is_empty() {
                break;
            }
            state = self.available(file, state, 0, true)?;
            if state.records.is_empty() {
                break;
            }
            let Some(key) = pop_key(&mut state) else {
                continue;
            };
            let ch = key.0[7];
            if cooked {
                if ch != 0 && ch < 32 && opts.control_mask & (1 << ch) != 0 {
                    control = key.flags();
                    line.insert(cursor, ch);
                    break;
                }
                if ch == 13 || (ch == 0 && key.0[5] == 13) {
                    entered = true;
                    break;
                }
                if ch == 8 && opts.mode & 1 != 0 {
                    if cursor != 0 {
                        cursor -= 1;
                        line.remove(cursor);
                    }
                    continue;
                }
                if ch == 27 {
                    line.clear();
                    cursor = 0;
                    continue;
                }
                if ch == 0 {
                    let ctrl = key.flags() & 12 != 0;
                    match key.0[5] {
                        0x1b => {
                            line.clear();
                            cursor = 0;
                        }
                        0x23 if ctrl => line.truncate(cursor),
                        0x24 if ctrl => {
                            line.drain(..cursor);
                            cursor = 0;
                        }
                        0x23 => cursor = line.len(), // End
                        0x24 => cursor = 0,          // Home
                        0x25 if ctrl => {
                            while cursor != 0 && line[cursor - 1] == 32 {
                                cursor -= 1;
                            }
                            while cursor != 0 && line[cursor - 1] != 32 {
                                cursor -= 1;
                            }
                        }
                        0x27 if ctrl => {
                            while cursor < line.len() && line[cursor] != 32 {
                                cursor += 1;
                            }
                            while cursor < line.len() && line[cursor] == 32 {
                                cursor += 1;
                            }
                        }
                        0x25 => cursor = cursor.saturating_sub(1),
                        0x27 => cursor = (cursor + 1).min(line.len()),
                        0x2d => {
                            insert = !insert;
                            insert_cursor.update(&opts.screen, insert != configured_insert);
                        }
                        0x2e if cursor < line.len() => {
                            line.remove(cursor);
                        }
                        // F1 copies one character and F3 copies the remaining
                        // suffix of the previous entry at the current column.
                        // See Wine conhost's edit_line_copy_from_history.
                        0x70 | 0x72 if echo && history_pos > 0 => {
                            if let Some(previous) = state
                                .history
                                .get(&opts.exe)
                                .and_then(|history| history.lines.get(history_pos - 1))
                                .filter(|entry| cursor < entry.len())
                            {
                                let end = if key.0[5] == 0x70 {
                                    cursor + 1
                                } else {
                                    previous.len()
                                };
                                if cursor == line.len() {
                                    line.extend_from_slice(&previous[cursor..end]);
                                }
                                cursor = end.min(line.len());
                            }
                        }
                        // F8 searches backwards for the text before the
                        // cursor. Repeated presses cycle through matches.
                        0x77 if echo => {
                            if let Some(history) = state.history.get(&opts.exe) {
                                let n = history.lines.len();
                                let position = history_pos.min(n);
                                if let Some(index) = (0..position)
                                    .rev()
                                    .chain((position..n).rev())
                                    .find(|&i| history.lines[i].starts_with(&line[..cursor]))
                                {
                                    if position == n {
                                        draft.clone_from(&line);
                                    }
                                    line.clone_from(&history.lines[index]);
                                    history_pos = index;
                                }
                            }
                        }
                        0x26 | 0x28 if echo => {
                            if let Some(history) = state.history.get(&opts.exe) {
                                let n = history.lines.len();
                                history_pos = history_pos.min(n);
                                let next = if key.0[5] == 0x26 {
                                    history_pos.saturating_sub(1)
                                } else {
                                    (history_pos + 1).min(n)
                                };
                                if next == history_pos {
                                    continue;
                                }
                                if history_pos == n {
                                    draft.clone_from(&line);
                                }
                                history_pos = next;
                                line.clone_from(history.lines.get(next).unwrap_or(&draft));
                                cursor = line.len();
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
            }
            if ch != 0 || (!cooked && key.0[5] == 0x20 && key.flags() & 12 != 0) {
                if cooked && !insert && cursor < line.len() {
                    line[cursor] = ch;
                } else {
                    line.insert(cursor, ch);
                }
                cursor += 1;
                if !cooked {
                    raw_count += match opts.encoding {
                        Encoding::Wide => 1,
                        Encoding::Ansi(cp) if cp == ACP => match ch {
                            0..=0x7f => 1,
                            0x80..=0x7ff => 2,
                            0xd800..=0xdbff => 0,
                            0xdc00..=0xdfff => 4,
                            _ => 3,
                        },
                        Encoding::Ansi(cp) => encode_utf16_to_cp(cp, &[ch], None)?.0.len(),
                    };
                    if raw_count >= opts.length {
                        break;
                    }
                }
            }
            if line.len() >= MAX_TEXT {
                break;
            }
        }
        if echo {
            let mut screen = opts.screen.lock().unwrap();
            screen.materialize()?;
            screen.write_units(&line[initial_len.min(line.len())..]);
            if entered {
                screen.write_units(&[13, 10]);
            }
        }
        if entered {
            let expanded = if echo {
                state.history.entry(opts.exe).or_default().push(&line);
                expand_alias(&line, &opts.aliases)?
            } else {
                None
            };
            if let Some(expanded) = expanded {
                line = expanded;
            } else {
                line.push(13);
                if opts.mode & 1 != 0 {
                    line.push(10);
                }
            }
        }
        state.pending.extend(line);
        self.refresh(&state);
        Ok((state, control))
    }
}

unsafe fn read_stream_inner(
    file: &file::FileObj,
    dst: *mut u8,
    length: u32,
    wide: bool,
    control: *mut u32,
    force_cooked: bool,
) -> Result<u32, u32> {
    if length > i32::MAX as u32 {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    if length != 0 && dst.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut control_mask = 0;
    let mut initial = Vec::new();
    if wide && !control.is_null() {
        let [size, count, mask, _] = read_value(control.cast::<[u32; 4]>())?;
        if size != 16 || count >= length || count as usize >= MAX_TEXT {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if !memory::guest_io_accessible(control.wrapping_add(3) as usize, 4, true) {
            return Err(err::ERROR_NOACCESS);
        }
        control_mask = mask;
        initial = read_values(dst.cast::<u16>(), count as usize)?;
    }
    let mut exe = input_exe();
    fold_key(&mut exe);
    let (queue, cp, options) = {
        let session = console_session().lock().unwrap();
        let queue = input_for(file, READ, &session)?;
        let aliases = session.data.aliases.get(&exe).cloned().unwrap_or_default();
        let options = LineOptions {
            aliases,
            exe,
            screen: session.data.active(),
            mode: if force_cooked {
                session.in_mode | 7 // PROCESSED_INPUT | LINE_INPUT | ECHO_INPUT
            } else {
                session.in_mode
            },
            control_mask,
            initial,
            length: length as usize,
            encoding: input_encoding(wide, &session),
        };
        (queue, session.in_cp, options)
    };
    if length == 0 {
        return Ok(0);
    }
    // Validate before the line editor consumes events, paints the echo
    // or commits history. The final copy rechecks the mapping after waits.
    let bytes = (length as usize) * if wide { 2 } else { 1 };
    if !memory::guest_io_accessible(dst as usize, bytes, true) {
        return Err(err::ERROR_NOACCESS);
    }
    // Serialize cooked readers, but allow input injection, flush and detach
    // while a reader is waiting. Never hold the process console lock here.
    let _reader = queue.reader.lock().unwrap();
    let mut state = queue.state.lock().unwrap();
    state.ansi_tail.clear();
    if state.closed {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let mut key_state = 0;
    if state.pending.is_empty() {
        (state, key_state) = queue.edit_line(file, state, options)?;
    }
    if wide && !control.is_null() {
        write_guest(control.wrapping_add(3), &[key_state])?;
    }
    // A DOSKEY $T separates cooked reads, even when the caller has space
    // for several lines in one buffer.
    let end = state
        .pending
        .iter()
        .position(|&ch| ch == 10)
        .map_or(state.pending.len(), |i| i + 1);
    let (consumed, done) = if wide {
        let n = end.min(length as usize);
        let units = &state.pending.make_contiguous()[..n];
        write_guest(dst.cast(), units)?;
        (n, n)
    } else {
        let (consumed, bytes) = encoded_prefix(
            cp,
            &state.pending.make_contiguous()[..end],
            length as usize,
            true,
        )?;
        write_guest(dst, &bytes)?;
        (consumed, bytes.len())
    };
    // _cgets and _cgetws strip a terminating CR. If the LF just missed
    // the caller's buffer, discard it atomically with that CR.
    let split_crlf = force_cooked
        && consumed > 0
        && state.pending[consumed - 1] == 13
        && state.pending.get(consumed) == Some(&10);
    state.pending.drain(..consumed + usize::from(split_crlf));
    queue.refresh(&state);
    Ok(done as u32)
}

pub(super) unsafe fn read_stream(
    file: &file::FileObj,
    dst: *mut u8,
    length: u32,
    read: *mut u32,
    wide: bool,
    control: *mut u32,
) -> BOOL {
    if !read.is_null() && store_dword(read, 0) == FALSE {
        return FALSE;
    }
    match read_stream_inner(file, dst, length, wide, control, false) {
        Ok(n) => {
            if !read.is_null() {
                return store_dword(read, n);
            }
            TRUE
        }
        Err(e) => fail(e),
    }
}

// UCRT line input is cooked for the duration of this call only. Avoid
// changing modes seen by concurrent users of the process console.
pub(crate) unsafe fn conio_line(
    file: &file::FileObj,
    dst: *mut u8,
    length: u32,
    wide: bool,
) -> Result<u32, u32> {
    read_stream_inner(file, dst, length, wide, ptr::null_mut(), true)
}

// UCRT character input consumes one repeat at a time, ignoring records it
// cannot translate. The predicate runs under the queue lock and must be pure.
// Peeking skips ignored records logically and leaves the whole queue intact.
pub(crate) fn conio_key(
    file: &file::FileObj,
    peek: bool,
    wait: bool,
    accept: fn(&[u16; 10]) -> bool,
) -> Result<Option<[u16; 10]>, u32> {
    let queue = input_for(file, READ, &console_session().lock().unwrap())?;
    let mut state = queue.state.lock().unwrap();
    let mut checked_host = false;
    loop {
        if state.closed {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        if let Some(index) = state.records.iter().position(|r| r.down() && accept(&r.0)) {
            let mut key = state.records[index];
            if !peek {
                state.ansi_tail.clear();
                state.records.drain(..index);
                pop_key(&mut state);
                queue.refresh(&state);
            }
            key.0[4] = 1;
            return Ok(Some(key.0));
        }
        if !peek {
            state.ansi_tail.clear();
            state.records.clear();
            queue.refresh(&state);
        }
        if !wait && checked_host {
            return Ok(None);
        }
        if state.records.is_empty() {
            state = queue.available(file, state, if wait { 0 } else { NOWAIT }, true)?;
            if state.records.is_empty() {
                return Ok(None); // no key or redirected EOF
            }
        } else {
            // A waiting peek must keep the untranslatable prefix, so the
            // ordinary nonempty-queue predicate is insufficient here.
            let (next, eof) = queue.collect_available(file, state)?;
            state = next;
            if !state.records.iter().any(|r| r.down() && accept(&r.0)) {
                if eof || !wait {
                    return Ok(None);
                }
                state = queue
                    .changed
                    .wait_timeout(state, std::time::Duration::from_millis(30))
                    .unwrap()
                    .0;
            }
        }
        checked_host = true;
    }
}

// Inspect an immediately available PTY suffix after ESC. Only a recognized
// scan sequence is consumed. Unknown sequences must remain visible to plain
// Win32 readers, including key-up and mouse records interspersed with text.
// As in conio_key, decode must be pure and never enter the console.
pub(crate) fn conio_escape(
    file: &file::FileObj,
    decode: fn(&[u8]) -> Option<(u8, u8)>,
) -> Result<Option<(u8, u8)>, u32> {
    let queue = input_for(file, READ, &console_session().lock().unwrap())?;
    let (mut state, _) = queue.collect_available(file, queue.state.lock().unwrap())?;
    let mut suffix = [0u8; 5];
    let mut len = 0;
    for record in state.records.iter().filter(|r| r.down()) {
        let unit = record.0[7];
        if !(1..=127).contains(&unit) {
            break;
        }
        for _ in 0..record.0[4].max(1) {
            suffix[len] = unit as u8;
            len += 1;
            if let Some(code) = decode(&suffix[..len]) {
                for _ in 0..len {
                    pop_key(&mut state);
                }
                state.ansi_tail.clear();
                queue.refresh(&state);
                return Ok(Some(code));
            }
            if len == suffix.len() {
                return Ok(None);
            }
        }
    }
    Ok(None)
}

// After a high surrogate, UCRT may consume its already-buffered partner.
// A failed match must leave even ignored events in place for console APIs.
pub(crate) fn conio_take_low(file: &file::FileObj) -> Result<Option<u16>, u32> {
    let queue = input_for(file, READ, &console_session().lock().unwrap())?;
    let mut state = queue.state.lock().unwrap();
    if state.closed {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let Some(index) = state.records.iter().position(|r| r.down()) else {
        return Ok(None);
    };
    let key = &mut state.records[index].0;
    let unit = key[7];
    if !(0xdc00..=0xdfff).contains(&unit) {
        return Ok(None);
    }
    if key[4] > 1 {
        key[4] -= 1;
    } else {
        state.records.remove(index);
    }
    state.ansi_tail.clear();
    queue.refresh(&state);
    Ok(Some(unit))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::strings::{read_wide_units_z, to_wide_z};
    use std::os::fd::AsRawFd;

    // Native tests use private, inert file objects. Do not rebind host stdio or
    // assume there is a PTY or keyboard in the test process.
    pub(crate) fn private_console(input: bool, access: u32) -> HANDLE {
        let null = std::fs::File::options()
            .read(true)
            .write(true)
            .open("/dev/null")
            .unwrap();
        file::wrap_owned_fd(
            null.into(),
            FileKind::Console,
            if input {
                "CONIN$".into()
            } else {
                "CONOUT$".into()
            },
            access,
        )
    }

    #[test]
    fn legacy_batch_and_icon_state_belong_to_the_attachment() {
        let _session = Session::new();
        unsafe {
            let icon = crate::user32::cursor::LoadIconW(ptr::null_mut(), 32512 as *const u16);
            assert_ne!(icon, 0);
            assert_eq!(SetConsoleIcon(icon), TRUE);
            assert!(attached().unwrap().data.icon.is_some());
            assert_eq!(SetConsoleIcon(usize::MAX), FALSE);
            assert_eq!(teb::last_error(), 1414);
            assert_eq!(CmdBatNotification(TRUE), TRUE);
            assert!(attached().unwrap().data.batch_running);
            assert_eq!(CmdBatNotification(FALSE), TRUE);
            assert!(!attached().unwrap().data.batch_running);
            assert_eq!(SetConsoleKeyShortcuts(TRUE, 1, ptr::null(), 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetConsoleKeyShortcuts(TRUE, 1, ptr::null(), 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            console_session().lock().unwrap().attached = false;
            teb::set_last_error(0xabc);
            assert_eq!(CmdBatNotification(TRUE), FALSE);
            assert_eq!(teb::last_error(), 0xabc);
            assert_eq!(SetConsoleIcon(0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn raw_characters_attributes_rectangles_and_scroll_are_shared() {
        let _session = Session::new();
        let handle = private_console(false, 0xc0000000);
        let mut scratch = [0x55u8; 128];
        unsafe {
            let buffer = scratch.as_mut_ptr().add(1).cast::<u16>();
            let count = scratch.as_mut_ptr().add(79).cast::<u32>();
            let region = scratch.as_mut_ptr().add(89).cast::<i16>();
            let limit = GetLargestConsoleWindowSize(handle);
            assert_eq!(limit, pack([120, 50]));
            assert_eq!(
                file::SetConsoleScreenBufferSize(handle, pack([6, 3])),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                file::SetConsoleWindowInfo(handle, TRUE, [0, 0, 5, 2].as_ptr()),
                TRUE
            );
            assert_eq!(file::SetConsoleScreenBufferSize(handle, pack([6, 3])), TRUE);
            assert_eq!(SetConsoleCursorPosition(handle, pack([-1, 0])), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetConsoleCursorPosition(handle, pack([0, 0])), TRUE);
            assert_eq!(file::SetConsoleTextAttribute(handle, 0x23), TRUE);
            assert_eq!(
                file::WriteConsoleA(handle, b"abc".as_ptr(), 3, count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(count.read_unaligned(), 3);
            assert_eq!(file::GetConsoleScreenBufferInfo(handle, buffer), TRUE);
            assert_eq!(
                buffer.cast::<[u16; 5]>().read_unaligned(),
                [6, 3, 3, 0, 0x23]
            );
            assert_eq!(
                FillConsoleOutputCharacterA(handle, b'd', 3, pack([3, 0]), count),
                TRUE
            );
            assert_eq!(
                FillConsoleOutputAttribute(handle, 9, 4, pack([4, 0]), count),
                TRUE
            );
            assert_eq!(
                ReadConsoleOutputAttribute(handle, buffer, 7, 0, count),
                TRUE
            );
            assert_eq!(
                buffer.cast::<[u16; 7]>().read_unaligned(),
                [0x23, 0x23, 0x23, 7, 9, 9, 9]
            );
            assert_eq!(
                ScrollConsoleScreenBufferW(
                    handle,
                    [0, 0, 4, 0].as_ptr(),
                    ptr::null(),
                    pack([1, 0]),
                    [95, 8].as_ptr()
                ),
                TRUE
            );
            assert_eq!(
                ReadConsoleOutputCharacterA(handle, buffer.cast(), 6, 0, count),
                TRUE
            );
            assert_eq!(&scratch[1..7], b"_abcdd");
            assert_eq!(
                FillConsoleOutputCharacterW(handle, 0x0567, u32::MAX, pack([4, 2]), count),
                TRUE
            );
            assert_eq!(count.read_unaligned(), 2);
            region.cast::<[i16; 4]>().write_unaligned([4, 2, 9, 7]);
            assert_eq!(
                ReadConsoleOutputW(handle, buffer, pack([4, 2]), pack([1, 1]), region),
                TRUE
            );
            assert_eq!(region.cast::<[i16; 4]>().read_unaligned(), [4, 2, 5, 2]);
            assert_eq!(
                buffer.add(10).cast::<[u16; 4]>().read_unaligned(),
                [0x0567, 7, 0x0567, 7]
            );
            region.cast::<[i16; 4]>().write_unaligned([2, 1, 5, 1]);
            assert_eq!(
                WriteConsoleOutputW(handle, buffer, pack([4, 2]), pack([1, 1]), region),
                TRUE
            );
            assert_eq!(region.cast::<[i16; 4]>().read_unaligned(), [2, 1, 4, 1]);
            assert_eq!(
                ReadConsoleOutputCharacterW(handle, buffer, 2, pack([2, 1]), count),
                TRUE
            );
            assert_eq!(buffer.cast::<[u16; 2]>().read_unaligned(), [0x0567, 0x0567]);
            assert_eq!(
                WriteConsoleOutputAttribute(handle, ptr::null(), 1, 0, count),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_ACCESS);
            assert_eq!(
                ReadConsoleOutputAttribute(handle, ptr::null_mut(), 0, 0, count),
                TRUE
            );
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(scratch[0], 0x55);
            assert_eq!(scratch[83], 0x55);
            assert_eq!(scratch[97], 0x55);
            assert_eq!(CloseConsoleHandle(handle), TRUE);
        }
    }

    #[test]
    fn alternate_screen_lifetime_cursor_and_handle_permissions() {
        let _session = Session::new();
        unsafe {
            let rw = 0xc0000000;
            let name = to_wide_z("conout$");
            let first = OpenConsoleW(name.as_ptr(), rw, TRUE, OPEN_EXISTING);
            assert_ne!(first, INVALID_HANDLE_VALUE);
            assert_eq!(
                crate::handles::get_flags(first),
                Some(crate::handles::HANDLE_FLAG_INHERIT)
            );
            assert_eq!(SetConsoleCursorPosition(first, pack([2, 1])), TRUE);
            assert_eq!(file::SetConsoleTextAttribute(first, 42), TRUE);
            let mut attrs = [0xa5u8; 26];
            let sec = attrs.as_mut_ptr().add(1);
            let fields = sec.cast::<[u32; 6]>();
            fields.write_unaligned([24, 0, 1, 0, 1, 0]);
            assert_eq!(
                CreateConsoleScreenBuffer(rw, 0, sec, 1, ptr::null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            fields.write_unaligned([24, 0, 0, 0, 1, 0]);
            let other = CreateConsoleScreenBuffer(rw, 0, sec, 1, ptr::null_mut());
            assert_ne!(other, INVALID_HANDLE_VALUE);
            assert_eq!(
                crate::handles::get_flags(other),
                Some(crate::handles::HANDLE_FLAG_INHERIT)
            );
            assert_eq!((attrs[0], attrs[25]), (0xa5, 0xa5));
            assert_eq!(SetConsoleActiveScreenBuffer(other), TRUE);
            let reopened = OpenConsoleW(name.as_ptr(), 0x80000000, FALSE, OPEN_EXISTING);
            assert_ne!(reopened, INVALID_HANDLE_VALUE);
            let mut info = [0u16; 11];
            assert_eq!(
                file::GetConsoleScreenBufferInfo(reopened, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(&info[..5], &[120, 50, 0, 0, 42]);
            let mut cursor = [0x5au8; 10];
            let unaligned = cursor.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(GetConsoleCursorInfo(reopened, unaligned), TRUE);
            assert_eq!(unaligned.cast::<[u32; 2]>().read_unaligned(), [25, 1]);
            assert_eq!(SetConsoleCursorInfo(other, [101, 0].as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetConsoleCursorInfo(other, [43, 0].as_ptr()), TRUE);
            assert_eq!(GetConsoleCursorInfo(reopened, unaligned), TRUE);
            assert_eq!(unaligned.cast::<[u32; 2]>().read_unaligned(), [43, 0]);
            assert_eq!(cursor[0], 0x5a);
            assert_eq!(cursor[9], 0x5a);
            let mut n = 7;
            assert_eq!(
                FillConsoleOutputCharacterW(reopened, 42, 1, 0, &mut n),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(n, 0);
            assert_eq!(CloseConsoleHandle(other), TRUE);
            assert_eq!(SetConsoleCursorPosition(reopened, pack([4, 4])), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(GetConsoleCursorInfo(reopened, unaligned), TRUE);
            assert_eq!(unaligned.cast::<[u32; 2]>().read_unaligned(), [43, 0]);
            assert_eq!(CloseConsoleHandle(reopened), TRUE);
            let restored = OpenConsoleW(name.as_ptr(), rw, FALSE, OPEN_EXISTING);
            assert_eq!(
                file::GetConsoleScreenBufferInfo(restored, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(&info[..5], &[120, 9000, 2, 1, 42]);
            assert_eq!(CloseConsoleHandle(restored), TRUE);
            let dup = DuplicateConsoleHandle(first, 0, FALSE, 2);
            assert_ne!(dup, INVALID_HANDLE_VALUE);
            console_session().lock().unwrap().data = Console::default();
            assert_eq!(VerifyConsoleIoHandle(dup), FALSE);
            assert_eq!(GetConsoleCursorInfo(dup, unaligned), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(CloseConsoleHandle(first), TRUE);
            assert_eq!(CloseConsoleHandle(dup), TRUE);
        }
    }

    #[test]
    fn input_records_share_wait_state_counts_cp_and_flush() {
        let _session = Session::new();
        let input = private_console(true, 0xc0000000);
        let output = private_console(false, 0xc0000000);
        let file = file::get_file(input).unwrap();
        console_session().lock().unwrap().data.bind(&file, None);
        let out = file::get_file(output).unwrap();
        console_session().lock().unwrap().data.bind(&out, None);
        let mut bytes = [0x55u8; 90];
        unsafe {
            let count = bytes.as_mut_ptr().add(81).cast::<u32>();
            let at = bytes.as_mut_ptr().add(1);
            let copy = at.add(40);
            let r = at.cast::<Record>();
            let mut key = Record::key(0xe9);
            key.0[7] = 0xaae9;
            let mouse = Record([2, 0, 2, 3, 4, 5, 6, 7, 1, 0]);
            r.write_unaligned(key);
            r.add(1).write_unaligned(mouse);
            assert_eq!(file::SetConsoleCP(1252), TRUE);
            assert_eq!(threads::WaitForSingleObject(input, 0), WAIT_TIMEOUT);
            assert_eq!(threads::WaitForSingleObject(output, 0), WAIT_TIMEOUT);
            assert_eq!(WriteConsoleInputA(input, at, 2, count), TRUE);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(threads::WaitForSingleObject(input, 0), WAIT_OBJECT_0);
            assert_eq!(threads::WaitForSingleObject(output, 0), WAIT_OBJECT_0);
            assert_eq!(PeekConsoleInputW(input, copy, 2, count), TRUE);
            assert_eq!(copy.cast::<Record>().read_unaligned().0[7], 0xe9);
            assert_eq!(copy.cast::<Record>().add(1).read_unaligned().0, mouse.0);
            assert_eq!(ReadConsoleInputExW(input, copy, 1, count, NOREMOVE), TRUE);
            assert_eq!(file::GetNumberOfConsoleInputEvents(input, count), TRUE);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(ReadConsoleInputExA(input, copy, 1, count, NOWAIT), TRUE);
            assert_eq!(copy.cast::<Record>().read_unaligned().0[7], 0xe9);
            assert_eq!(ReadConsoleInputW(input, copy, 2, count), TRUE);
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(copy.cast::<Record>().read_unaligned().0, mouse.0);
            assert_eq!(threads::WaitForSingleObject(input, 0), WAIT_TIMEOUT);
            assert_eq!(ReadConsoleInputExW(input, copy, 1, count, NOWAIT), TRUE);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(ReadConsoleInputExA(input, copy, 1, count, 4), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(WriteConsoleInputW(input, ptr::null(), 1, count), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_ACCESS);
            assert_eq!(WriteConsoleInputW(input, ptr::null(), 0, count), TRUE);
            assert_eq!(WriteConsoleInputW(input, at.add(20), 1, count), TRUE);
            assert_eq!(WriteConsoleInputA(input, at.add(20), 1, count), TRUE);
            assert_eq!(file::GetNumberOfConsoleInputEvents(input, count), TRUE);
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(file::FlushFileBuffers(input), TRUE);
            assert_eq!(PeekConsoleInputA(input, copy, 1, count), TRUE);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(FlushConsoleInputBuffer(output), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(bytes[0], 0x55);
            assert_eq!(bytes[85], 0x55);
            assert_eq!(CloseConsoleHandle(input), TRUE);
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
    }

    unsafe fn send_keys(handle: HANDLE, text: &str) {
        let records: Vec<_> = text.encode_utf16().map(Record::key).collect();
        let mut count = 0;
        assert_eq!(
            WriteConsoleInputW(
                handle,
                records.as_ptr().cast(),
                records.len() as u32,
                &mut count
            ),
            TRUE
        );
        assert_eq!(count as usize, records.len());
    }

    #[test]
    fn cooked_input_expands_aliases_and_retains_only_echoed_history() {
        let _session = Session::new();
        let input = private_console(true, 0xc0000000);
        let mut bytes = [0x55u8; 80];
        let name = to_wide_z("Tool.exe");
        let exe = b"TOOL.EXE\0".as_ptr();
        unsafe {
            let out = bytes.as_mut_ptr().add(1);
            let count = bytes.as_mut_ptr().add(69).cast::<u32>();
            assert_eq!(SetConsoleInputExeNameW(name.as_ptr()), TRUE);
            assert_eq!(
                AddConsoleAliasA(b"go\0".as_ptr(), b"echo $1$T$*\0".as_ptr(), exe),
                TRUE
            );
            assert_eq!(SetConsoleNumberOfCommandsA(1, exe), TRUE);
            send_keys(input, "GO a b\r");
            assert_eq!(
                file::ReadConsoleW(input, out.cast(), 32, count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(count.read_unaligned(), 8);
            assert_eq!(
                out.cast::<[u16; 8]>().read_unaligned(),
                [101, 99, 104, 111, 32, 97, 13, 10]
            );
            assert_eq!(
                file::ReadFile(input, out.cast(), 2, count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(&bytes[1..3], b"a ");
            assert_eq!(
                file::ReadConsoleA(input, out, 64, count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(count.read_unaligned(), 3);
            assert_eq!(&bytes[1..4], b"b\r\n");
            assert_eq!(GetConsoleCommandHistoryLengthW(name.as_ptr()), 14);
            assert_eq!(GetConsoleCommandHistoryA(out, 7, exe), 7);
            assert_eq!(&bytes[1..8], b"GO a b\0");
            send_keys(input, "tesz\u{8}t\r");
            assert_eq!(
                file::ReadConsoleA(input, out, 64, count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(&bytes[1..7], b"test\r\n");
            assert_eq!(GetConsoleCommandHistoryW(out.cast(), 9, name.as_ptr()), 0);
            assert_eq!(teb::last_error(), ERROR_BUFFER_OVERFLOW);
            assert_eq!(GetConsoleCommandHistoryW(out.cast(), 10, name.as_ptr()), 10);
            assert_eq!(
                out.cast::<[u16; 5]>().read_unaligned(),
                [116, 101, 115, 116, 0]
            );
            assert_eq!(file::SetConsoleMode(input, 3), TRUE);
            send_keys(input, "go\r");
            assert_eq!(
                file::ReadConsoleA(input, out, 64, count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(&bytes[1..5], b"go\r\n");
            assert_eq!(GetConsoleCommandHistoryLengthA(exe), 5);
            assert_eq!(GetConsoleCommandHistoryLengthA(b"other\0".as_ptr()), 0);
            ExpungeConsoleCommandHistoryW(name.as_ptr());
            assert_eq!(GetConsoleCommandHistoryLengthA(exe), 0);
            assert_eq!(bytes[0], 0x55);
            assert_eq!(bytes[73], 0x55);
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn stream_initial_chars_control_wake_and_unprocessed_repeats() {
        let _session = Session::new();
        let input = private_console(true, 0xc0000000);
        let mut bytes = [0u8; 64];
        unsafe {
            let out = bytes.as_mut_ptr().add(1).cast::<u16>();
            let control = bytes.as_mut_ptr().add(29).cast::<[u32; 4]>();
            control.write_unaligned([15, 1, 1 << 9, 0]);
            let mut n = 0;
            assert_eq!(
                file::ReadConsoleW(input, out, 8, &mut n, control.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            control.write_unaligned([16, 1, 1 << 9, 0]);
            out.write_unaligned(88);
            let mut tab = Record::key(9);
            tab.0[8] = 16;
            assert_eq!(
                WriteConsoleInputW(input, (&tab as *const Record).cast(), 1, &mut n),
                TRUE
            );
            assert_eq!(
                file::ReadConsoleW(input, out, 8, &mut n, control.cast()),
                TRUE
            );
            assert_eq!(n, 2);
            assert_eq!(out.cast::<[u16; 2]>().read_unaligned(), [88, 9]);
            assert_eq!(control.read_unaligned()[3], 16);
            assert_eq!(file::SetConsoleMode(input, 0), TRUE);
            let mut rec = Record::key(89);
            rec.0[4] = 3;
            assert_eq!(
                WriteConsoleInputW(input, (&rec as *const Record).cast(), 1, &mut n),
                TRUE
            );
            assert_eq!(
                file::ReadConsoleW(input, out, 2, &mut n, ptr::null_mut()),
                TRUE
            );
            assert_eq!(n, 2);
            assert_eq!(out.cast::<[u16; 2]>().read_unaligned(), [89, 89]);
            assert_eq!(
                file::ReadConsoleW(input, out, 2, &mut n, ptr::null_mut()),
                TRUE
            );
            assert_eq!(n, 1);
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn logical_console_font_and_window_metrics_use_distinct_units() {
        let _session = Session::new();
        let handle = private_console(false, 0xc0000000);
        let input = private_console(true, 0xc0000000);
        let mut bytes = [0x5au8; 86];
        unsafe {
            let info = bytes.as_mut_ptr().add(1);
            assert_eq!(GetCurrentConsoleFontEx(input, FALSE, info), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            info.cast::<u32>().write_unaligned(84);
            assert_eq!(GetCurrentConsoleFontEx(input, FALSE, info), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            let count = GetNumberOfConsoleFonts();
            assert_eq!(count, 2);
            let size = GetConsoleFontSize(handle, 0);
            assert!(unpack(size).into_iter().all(|v| v > 0));
            assert_eq!(GetConsoleFontSize(handle, count), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            teb::set_last_error(0xdeadcafe);
            assert_eq!(GetCurrentConsoleFontEx(handle, FALSE, info), TRUE);
            assert_eq!(teb::last_error(), 0xdeadcafe);
            let [cb, index, dimensions, family, weight] = info.cast::<[u32; 5]>().read_unaligned();
            assert_eq!([cb, index, dimensions], [84, 0, size]);
            assert_eq!(family & 3, 1);
            assert!(weight > 0);
            let face = read_wide_units_z(info.add(20).cast(), 32);
            assert!(!face.is_empty() && face.len() < 32);
            assert_eq!(bytes[0], 0x5a);
            assert_eq!(bytes[85], 0x5a);
            assert_eq!(GetCurrentConsoleFont(handle, FALSE, info), TRUE);
            assert_eq!(info.cast::<[u32; 2]>().read_unaligned(), [0, size]);
            assert_eq!(
                file::SetConsoleWindowInfo(handle, TRUE, [0, 0, 9, 4].as_ptr()),
                TRUE
            );
            assert_eq!(GetCurrentConsoleFont(handle, TRUE, info), TRUE);
            assert_eq!(
                info.cast::<[u32; 2]>().read_unaligned(),
                [0, pack([120, 50])]
            );
            assert_eq!(GetConsoleFontInfo(handle, FALSE, 0, info), 0);
            assert_eq!(teb::last_error(), 0xdeadcafe);
            assert_eq!(GetConsoleFontInfo(handle, FALSE, 1, info), 1);
            assert_eq!(info.cast::<[u32; 2]>().read_unaligned(), [0, pack([10, 5])]);
            assert_eq!(GetConsoleFontInfo(handle, TRUE, 1, info), 1);
            assert_eq!(
                info.cast::<[u32; 2]>().read_unaligned(),
                [0, pack([120, 50])]
            );
            assert_eq!(CloseConsoleHandle(handle), TRUE);
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn console_control_records_and_active_resize_notifications() {
        let _session = Session::new();
        let rw = 0xc0000000;
        let input = private_console(true, rw);
        let output = private_console(false, rw);
        let mut ctrl_c = Record::key(3);
        assert_eq!(ctrl_c.ctrl_event(1), Some(0));
        assert_eq!(ctrl_c.ctrl_event(0), None);
        ctrl_c.0[8] = 0x100;
        assert_eq!(ctrl_c.ctrl_event(1), None);
        let mut ctrl_break = Record::key(0);
        ctrl_break.0[5] = 3;
        ctrl_break.0[8] = 8;
        assert_eq!(ctrl_break.ctrl_event(0), Some(1));
        ctrl_break.0[2] = 0; // Key-up is consumed without signaling.
        let mut buf = [0xa5u8; 22];
        let mut count = 0;
        unsafe {
            let record = buf.as_mut_ptr().add(1);
            assert_eq!(
                WriteConsoleInputW(input, (&ctrl_break as *const Record).cast(), 1, &mut count),
                TRUE
            );
            assert_eq!(count, 1);
            assert_eq!(
                file::SetConsoleScreenBufferSize(output, pack([120, 60])),
                TRUE
            );
            assert_eq!(file::SetConsoleMode(input, DEFAULT_INPUT_MODE | 8), TRUE);
            let other = CreateConsoleScreenBuffer(rw, 0, ptr::null(), 1, ptr::null_mut());
            assert_ne!(other, INVALID_HANDLE_VALUE);
            assert_eq!(
                file::SetConsoleScreenBufferSize(other, pack([121, 51])),
                TRUE
            );
            assert_eq!(PeekConsoleInputW(input, record, 1, &mut count), TRUE);
            assert_eq!(count, 0);
            assert_eq!(
                file::SetConsoleScreenBufferSize(output, pack([125, 70])),
                TRUE
            );
            assert_eq!(
                ReadConsoleInputExW(input, record, 1, &mut count, NOWAIT),
                TRUE
            );
            assert_eq!(count, 1);
            assert_eq!(record.cast::<[u16; 4]>().read_unaligned(), [4, 0, 125, 70]);
            assert_eq!((buf[0], buf[21]), (0xa5, 0xa5));
            let dims = record.cast::<u32>();
            assert_eq!(SetConsoleDisplayMode(output, 2, dims), TRUE);
            assert_eq!(dims.read_unaligned(), pack([125, 70]));
            assert_eq!(SetConsoleDisplayMode(output, 1, dims), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(SetConsoleDisplayMode(output, 0, dims), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(CloseConsoleHandle(other), TRUE);
            assert_eq!(CloseConsoleHandle(output), TRUE);
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn history_modes_drive_insert_overstrike_and_transient_insert_key() {
        let _session = Session::new();
        let input = private_console(true, 0xc0000000);
        let mut n = 0;
        let mut result = [0u8; 16];
        unsafe {
            let mut home = Record::key(0);
            home.0[5] = 0x24;
            let mut insert = Record::key(0);
            insert.0[5] = 0x2d;
            assert_eq!(SetConsoleCommandHistoryMode(99), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for (mode, toggle, expected) in [
                (Some(0), false, &b"Xab\r\n"[..]),
                (Some(1), false, &b"Xb\r\n"[..]),
                (None, true, &b"Xab\r\n"[..]),
                (None, false, &b"Xb\r\n"[..]),
            ] {
                if let Some(mode) = mode {
                    assert_eq!(SetConsoleCommandHistoryMode(mode), TRUE);
                    let mut flags = 0;
                    assert_eq!(file::GetConsoleMode(input, &mut flags), TRUE);
                    assert_eq!(flags & 0x20 != 0, mode == 0);
                }
                send_keys(input, "ab");
                let keys = [home, insert];
                assert_eq!(
                    WriteConsoleInputW(
                        input,
                        keys.as_ptr().cast(),
                        if toggle { 2 } else { 1 },
                        &mut n
                    ),
                    TRUE
                );
                send_keys(input, "X\r");
                assert_eq!(
                    file::ReadConsoleA(input, result.as_mut_ptr(), 16, &mut n, ptr::null_mut()),
                    TRUE
                );
                assert_eq!(&result[..n as usize], expected);
            }
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn short_ansi_reads_preserve_wide_tail_and_raw_queue_boundaries() {
        let _session = Session::new();
        let input = private_console(true, 0xc0000000);
        let mut buf = [0x55u8; 48];
        let mut n = 0;
        unsafe {
            let dst = buf.as_mut_ptr().add(1);
            send_keys(input, "é😀z\r");
            assert_eq!(
                file::ReadConsoleA(input, dst, 2, &mut n, ptr::null_mut()),
                TRUE
            );
            assert_eq!(n, 2);
            assert_eq!(&buf[1..3], "é".as_bytes());
            assert_eq!(
                file::ReadConsoleW(input, dst.cast(), 9, &mut n, ptr::null_mut()),
                TRUE
            );
            assert_eq!(n, 5);
            assert_eq!(
                dst.cast::<[u16; 5]>().read_unaligned(),
                [0xd83d, 0xde00, 122, 13, 10]
            );
            assert_eq!(file::SetConsoleMode(input, 0), TRUE);
            send_keys(input, "ñXY");
            assert_eq!(
                file::ReadConsoleA(input, dst, 2, &mut n, ptr::null_mut()),
                TRUE
            );
            assert_eq!(&buf[1..3], "ñ".as_bytes());
            assert_eq!(file::GetNumberOfConsoleInputEvents(input, &mut n), TRUE);
            assert_eq!(n, 2);
            assert_eq!(
                file::ReadConsoleW(input, dst.cast(), 1, &mut n, ptr::null_mut()),
                TRUE
            );
            assert_eq!(dst.cast::<u16>().read_unaligned(), 88);
            assert_eq!(ReadConsoleInputExW(input, dst, 1, &mut n, NOWAIT), TRUE);
            assert_eq!(n, 1);
            assert_eq!(dst.cast::<Record>().read_unaligned().0[7], 89);
            assert_eq!((buf[0], buf[21]), (0x55, 0x55));
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn host_utf8_input_keeps_split_scalars_and_normalizes_crlf() {
        use std::io::Write;
        let _session = Session::new();
        let (source, mut writer) = std::io::pipe().unwrap();
        let input = file::wrap_owned_fd(
            source.into(),
            FileKind::Console,
            "CONIN$".into(),
            0xc0000000,
        );
        let mut count = 0;
        let mut raw = [0x55u8; 18];
        unsafe {
            let out = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(file::SetConsoleCP(1252), TRUE);
            writer.write_all(&[0xf0, 0x9f]).unwrap();
            assert_eq!(file::GetNumberOfConsoleInputEvents(input, &mut count), TRUE);
            assert_eq!(count, 0);
            writer.write_all(&[0x98, 0x80, b'\r']).unwrap();
            assert_eq!(file::GetNumberOfConsoleInputEvents(input, &mut count), TRUE);
            assert_eq!(count, 3);
            assert_eq!(
                file::ReadConsoleW(input, out, 8, &mut count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(count, 4);
            assert_eq!(
                out.cast::<[u16; 4]>().read_unaligned(),
                [0xd83d, 0xde00, 13, 10]
            );
            writer.write_all(b"\nX\n").unwrap();
            assert_eq!(file::GetNumberOfConsoleInputEvents(input, &mut count), TRUE);
            assert_eq!(count, 2);
            assert_eq!(
                file::ReadConsoleW(input, out, 8, &mut count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(count, 3);
            assert_eq!(out.cast::<[u16; 3]>().read_unaligned(), [88, 13, 10]);
            writer.write_all(&[0xe2, 0x82]).unwrap();
            assert_eq!(file::GetNumberOfConsoleInputEvents(input, &mut count), TRUE);
            assert_eq!(count, 0);
            drop(writer);
            assert_eq!(
                file::ReadConsoleW(input, out, 8, &mut count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(count, 1);
            assert_eq!(out.read_unaligned(), 0xfffd);
            assert_eq!((raw[0], raw[17]), (0x55, 0x55));
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn split_utf8_output_updates_cells_without_changing_host_bytes() {
        use std::io::Read;
        let _session = Session::new();
        let (mut reader, sink) = std::io::pipe().unwrap();
        let output =
            file::wrap_owned_fd(sink.into(), FileKind::Console, "CONOUT$".into(), 0xc0000000);
        let text = "aé😀".as_bytes();
        let mut count = 0;
        unsafe {
            assert_eq!(
                file::SetConsoleWindowInfo(output, TRUE, [0, 0, 3, 0].as_ptr()),
                TRUE
            );
            assert_eq!(file::SetConsoleScreenBufferSize(output, pack([4, 1])), TRUE);
            for byte in text {
                assert_eq!(
                    file::WriteConsoleA(output, byte, 1, &mut count, ptr::null_mut()),
                    TRUE
                );
                assert_eq!(count, 1);
            }
            let mut wide = [0u16; 4];
            assert_eq!(
                ReadConsoleOutputCharacterW(output, wide.as_mut_ptr(), 4, 0, &mut count),
                TRUE
            );
            assert_eq!(wide, [97, 233, 0xd83d, 0xde00]);
            let mut raw = [0x55u8; 8];
            assert_eq!(
                ReadConsoleOutputCharacterA(output, raw.as_mut_ptr(), 5, 0, &mut count),
                TRUE
            );
            assert_eq!(count, 0);
            assert_eq!(raw, [0x55; 8]);
            assert_eq!(
                ReadConsoleOutputCharacterA(output, raw.as_mut_ptr(), 7, 0, &mut count),
                TRUE
            );
            assert_eq!(count, 7);
            assert_eq!(&raw[..7], text);
            assert_eq!(raw[7], 0x55);
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
        let mut mirrored = Vec::new();
        reader.read_to_end(&mut mirrored).unwrap();
        assert_eq!(mirrored, text);
    }

    #[test]
    fn fixed_font_selection_rescales_window_and_is_inherited() {
        let _session = Session::new();
        let rw = 0xc0000000;
        let output = private_console(false, rw);
        let read_only = private_console(false, 0x80000000);
        let mut raw = [0x5a; 86];
        let mut list = [0xa5; 18];
        unsafe {
            let info = raw.as_mut_ptr().add(1);
            let fonts = list.as_mut_ptr().add(1);
            let original = GetConsoleFontSize(output, 0);
            let other = GetConsoleFontSize(output, 1);
            assert_ne!(original, other);
            let expected = {
                let [w, h] = unpack(original);
                let [w2, h2] = unpack(other);
                pack([120 * w / w2, 50 * h / h2])
            };
            assert_ne!(expected, pack([120, 50]));
            assert_eq!(GetConsoleFontInfo(output, FALSE, u32::MAX, fonts), 2);
            assert_eq!(
                fonts.cast::<[u32; 4]>().read_unaligned(),
                [0, pack([120, 50]), 1, expected]
            );
            assert_eq!((list[0], list[17]), (0xa5, 0xa5));
            info.cast::<u32>().write_unaligned(84);
            assert_eq!(GetCurrentConsoleFontEx(output, FALSE, info), TRUE);
            assert_eq!(SetConsoleFont(read_only, 1), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(SetConsoleFont(output, 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetConsoleFont(output, 1), TRUE);
            assert_eq!(GetLargestConsoleWindowSize(output), expected);
            let mut current = [0u32; 2];
            assert_eq!(
                GetCurrentConsoleFont(output, FALSE, current.as_mut_ptr().cast()),
                TRUE
            );
            assert_eq!(current, [1, other]);
            let child = CreateConsoleScreenBuffer(rw, 0, ptr::null(), 1, ptr::null_mut());
            assert_ne!(child, INVALID_HANDLE_VALUE);
            assert_eq!(file::SetCurrentConsoleFontEx(output, FALSE, info), TRUE);
            assert_eq!(GetLargestConsoleWindowSize(output), pack([120, 50]));
            assert_eq!(
                GetCurrentConsoleFont(output, FALSE, current.as_mut_ptr().cast()),
                TRUE
            );
            assert_eq!(current, [0, original]);
            assert_eq!(
                GetCurrentConsoleFont(child, FALSE, current.as_mut_ptr().cast()),
                TRUE
            );
            assert_eq!(current, [1, other]);
            assert_eq!(GetLargestConsoleWindowSize(child), expected);
            info.add(20).cast::<u16>().write_unaligned(0x2603);
            assert_eq!(file::SetCurrentConsoleFontEx(output, FALSE, info), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!((raw[0], raw[85]), (0x5a, 0x5a));
            assert_eq!(CloseConsoleHandle(child), TRUE);
            assert_eq!(CloseConsoleHandle(read_only), TRUE);
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
    }

    #[test]
    fn console_apis_reject_redirected_devices_and_oversized_reads() {
        let _session = Session::new();
        let null = std::fs::File::open("/dev/null").unwrap();
        let redirected = file::wrap_owned_fd(null.into(), FileKind::Null, "NUL".into(), 0xc0000000);
        let input = private_console(true, 0xc0000000);
        let mut raw = [0u8; 8];
        let mut n = 99;
        unsafe {
            assert_eq!(
                file::WriteConsoleA(redirected, raw.as_ptr(), 2, &mut n, ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(n, 0);
            assert_eq!(
                file::ReadConsoleA(redirected, raw.as_mut_ptr(), 2, &mut n, ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(file::GetConsoleMode(input, ptr::null_mut()), FALSE);
            n = 99;
            assert_eq!(
                file::ReadConsoleW(
                    input,
                    raw.as_mut_ptr().cast(),
                    u32::MAX,
                    &mut n,
                    ptr::null_mut()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(n, 99);
            assert_eq!(
                file::ReadConsoleA(input, raw.as_mut_ptr(), u32::MAX, &mut n, ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(n, 99);
            assert_eq!(CloseConsoleHandle(redirected), TRUE);
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn console_character_type_tracks_cell_attributes_per_buffer() {
        let _session = Session::new();
        let output = private_console(false, 0xc0000000);
        let mut raw = [0x55u8; 30];
        unsafe {
            let cells = raw.as_mut_ptr().add(1).cast::<Cell>();
            let region = raw.as_mut_ptr().add(15).cast::<[i16; 4]>();
            let kind = raw.as_mut_ptr().add(25).cast::<u32>();
            assert_eq!(GetConsoleCharType(output, 0, kind), TRUE);
            assert_eq!(kind.read_unaligned(), 0);
            cells.write_unaligned([0x65e5, 0x107]);
            cells.add(1).write_unaligned([0x65e5, 0x207]);
            region.write_unaligned([1, 0, 2, 0]);
            assert_eq!(
                WriteConsoleOutputW(output, cells.cast(), pack([2, 1]), 0, region.cast()),
                TRUE
            );
            for (x, expected) in [(1, 2), (2, 3), (3, 0)] {
                assert_eq!(GetConsoleCharType(output, pack([x, 0]), kind), TRUE);
                assert_eq!(kind.read_unaligned(), expected);
            }
            let mut n = 0;
            assert_eq!(
                FillConsoleOutputAttribute(output, 7, 2, pack([1, 0]), &mut n),
                TRUE
            );
            assert_eq!(GetConsoleCharType(output, pack([1, 0]), kind), TRUE);
            assert_eq!(kind.read_unaligned(), 0);
            assert_eq!(GetConsoleCharType(output, pack([-1, 0]), kind), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!((raw[24], raw[29]), (0x55, 0x55));
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
    }

    #[test]
    fn console_input_prepend_preserves_batch_order_and_input_cp() {
        let _session = Session::new();
        let input = private_console(true, 0xc0000000);
        let mut raw = [0xa5u8; 110];
        unsafe {
            let record = raw.as_mut_ptr().add(1).cast::<Record>();
            let count = raw.as_mut_ptr().add(103).cast::<u32>();
            assert_eq!(file::SetConsoleCP(1252), TRUE);
            send_keys(input, "D");
            record.write_unaligned(Record::key(66));
            record.add(1).write_unaligned(Record::key(67));
            assert_eq!(WriteConsoleInputVDMW(input, record.cast(), 2, count), TRUE);
            assert_eq!(count.read_unaligned(), 2);
            record.write_unaligned(Record::key(0xaae9));
            record.add(1).write_unaligned(Record::key(65));
            assert_eq!(WriteConsoleInputVDMA(input, record.cast(), 2, count), TRUE);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(
                ReadConsoleInputExW(input, record.cast(), 5, count, NOWAIT),
                TRUE
            );
            assert_eq!(count.read_unaligned(), 5);
            let keys = record
                .cast::<[Record; 5]>()
                .read_unaligned()
                .map(|r| r.0[7]);
            assert_eq!(keys, [0xe9, 65, 66, 67, 68]);
            assert_eq!(WriteConsoleInputVDMW(input, ptr::null(), 1, count), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_ACCESS);
            assert_eq!((raw[0], raw[101], raw[107]), (0xa5, 0xa5, 0xa5));
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn extended_screen_updates_are_atomic_and_alternate_palettes_are_isolated() {
        let _session = Session::new();
        let rw = 0xc0000000;
        let primary = private_console(false, rw);
        let mut raw = [0xa5u8; 98];
        let mut result = [0u8; 96];
        unsafe {
            let info = raw.as_mut_ptr().add(1);
            info.cast::<u32>().write_unaligned(96);
            assert_eq!(file::GetConsoleScreenBufferInfoEx(primary, info), TRUE);
            let old_color = info.add(32).cast::<u32>().read_unaligned();
            info.add(12).cast::<u16>().write_unaligned(42);
            info.add(32)
                .cast::<u32>()
                .write_unaligned(old_color ^ 0x004321);
            assert_eq!(file::SetConsoleScreenBufferInfoEx(primary, info), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(file::GetConsoleScreenBufferInfoEx(primary, info), TRUE);
            assert_eq!(info.add(12).cast::<u16>().read_unaligned(), 7);
            assert_eq!(info.add(32).cast::<u32>().read_unaligned(), old_color);
            info.add(26).cast::<u16>().write_unaligned(0x5f);
            assert_eq!(file::SetConsoleScreenBufferInfoEx(primary, info), TRUE);

            let alternate = CreateConsoleScreenBuffer(rw, 0, ptr::null(), 1, ptr::null_mut());
            assert_ne!(alternate, INVALID_HANDLE_VALUE);
            assert_eq!(file::GetConsoleScreenBufferInfoEx(alternate, info), TRUE);
            assert_eq!(info.add(26).cast::<u16>().read_unaligned(), 7);
            let fields = [12i16, 4, 2, 2, 0x4e, 1, 1, 10, 3, 12, 4, 0x6a];
            info.add(4).cast::<[i16; 12]>().write_unaligned(fields);
            info.add(32).cast::<u32>().write_unaligned(0x00123456);
            assert_eq!(file::SetConsoleScreenBufferInfoEx(alternate, info), TRUE);
            result.as_mut_ptr().cast::<u32>().write_unaligned(96);
            assert_eq!(
                file::GetConsoleScreenBufferInfoEx(alternate, result.as_mut_ptr()),
                TRUE
            );
            assert_eq!(&raw[1..97], &result);
            info.add(8).cast::<i16>().write_unaligned(12);
            info.add(32).cast::<u32>().write_unaligned(0x00000102);
            assert_eq!(file::SetConsoleScreenBufferInfoEx(alternate, info), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(file::GetConsoleScreenBufferInfoEx(alternate, info), TRUE);
            assert_eq!(&raw[1..97], &result);
            assert_eq!(file::GetConsoleScreenBufferInfoEx(primary, info), TRUE);
            assert_eq!(info.add(26).cast::<u16>().read_unaligned(), 0x5f);
            assert_eq!(info.add(32).cast::<u32>().read_unaligned(), old_color);
            assert_eq!((raw[0], raw[97]), (0xa5, 0xa5));
            assert_eq!(CloseConsoleHandle(alternate), TRUE);
            assert_eq!(CloseConsoleHandle(primary), TRUE);
        }
    }

    #[test]
    fn multibyte_input_records_keep_key_metadata_and_remainders() {
        let _session = Session::new();
        let input = private_console(true, 0xc0000000);
        let mut raw = [0x55u8; 44];
        let mut count = 0;
        unsafe {
            let data = raw.as_mut_ptr().add(1);
            let record = data.cast::<Record>();
            assert_eq!(file::SetConsoleCP(932), TRUE);
            let mut lead = Record::key(0x93);
            lead.0[5] = 66;
            lead.0[6] = 18;
            record.write_unaligned(lead);
            assert_eq!(WriteConsoleInputA(input, data, 1, &mut count), TRUE);
            assert_eq!(count, 0);
            record.write_unaligned(Record::key(0xfa));
            assert_eq!(WriteConsoleInputA(input, data, 1, &mut count), TRUE);
            assert_eq!(count, 1);
            assert_eq!(PeekConsoleInputW(input, data, 2, &mut count), TRUE);
            assert_eq!(count, 1);
            assert_eq!(&record.read_unaligned().0[5..8], &[66, 18, 0x65e5]);
            for _ in 0..2 {
                assert_eq!(PeekConsoleInputA(input, data, 1, &mut count), TRUE);
                assert_eq!(count, 1);
                assert_eq!(&record.read_unaligned().0[5..8], &[66, 18, 0x93]);
            }
            for byte in [0x93, 0xfa] {
                assert_eq!(
                    ReadConsoleInputExA(input, data, 1, &mut count, NOWAIT),
                    TRUE
                );
                assert_eq!(count, 1);
                assert_eq!(&record.read_unaligned().0[5..8], &[66, 18, byte]);
            }
            assert_eq!(file::SetConsoleCP(ACP), TRUE);
            send_keys(input, "é");
            assert_eq!(
                ReadConsoleInputExA(input, data, 2, &mut count, NOWAIT),
                TRUE
            );
            assert_eq!(count, 2);
            assert_eq!(record.read_unaligned().0[7], 0xc3);
            assert_eq!(record.add(1).read_unaligned().0[7], 0xa9);
            assert_eq!((raw[0], raw[41]), (0x55, 0x55));
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn dbcs_output_rectangles_keep_cell_colors_and_clip_pairs() {
        let _session = Session::new();
        let output = private_console(false, 0xc0000000);
        let mut data = [0xa5u8; 14];
        let mut rect = [1i16, 1, 3, 1];
        let dim = pack([3, 1]);
        unsafe {
            let cells = data.as_mut_ptr().add(1).cast::<[Cell; 3]>();
            cells.write_unaligned([[0x93, 7], [0xfa, 8], [0x93, 11]]);
            assert_eq!(file::SetConsoleOutputCP(932), TRUE);
            assert_eq!(
                WriteConsoleOutputA(output, cells.cast(), dim, 0, rect.as_mut_ptr()),
                TRUE
            );
            assert_eq!(rect, [1, 1, 3, 1]);
            assert_eq!(
                ReadConsoleOutputW(output, cells.cast(), dim, 0, rect.as_mut_ptr()),
                TRUE
            );
            assert_eq!(
                cells.read_unaligned(),
                [[0x65e5, LEADING | 7], [0x65e5, TRAILING | 8], [32, 11]]
            );
            for (x, kind) in [(1, 2), (2, 3), (3, 0)] {
                let mut got = u32::MAX;
                assert_eq!(GetConsoleCharType(output, pack([x, 1]), &mut got), TRUE);
                assert_eq!(got, kind);
            }
            let mut n = 0;
            let mut chars = [0xa5a5u16; 3];
            let mut bytes = [0xa5u8; 3];
            assert_eq!(
                ReadConsoleOutputCharacterW(output, chars.as_mut_ptr(), 2, pack([1, 1]), &mut n),
                TRUE
            );
            assert_eq!((n, chars), (1, [0x65e5, 0xa5a5, 0xa5a5]));
            for x in [1, 2] {
                assert_eq!(
                    ReadConsoleOutputCharacterW(
                        output,
                        chars.as_mut_ptr(),
                        1,
                        pack([x, 1]),
                        &mut n
                    ),
                    TRUE
                );
                assert_eq!((n, chars[0]), (1, 32));
            }
            assert_eq!(
                ReadConsoleOutputCharacterA(output, bytes.as_mut_ptr(), 2, pack([1, 1]), &mut n),
                TRUE
            );
            assert_eq!((n, bytes), (2, [0x93, 0xfa, 0xa5]));
            assert_eq!(
                ReadConsoleOutputA(output, cells.cast(), dim, 0, rect.as_mut_ptr()),
                TRUE
            );
            assert_eq!(
                cells.read_unaligned(),
                [[0x93, LEADING | 7], [0xfa, TRAILING | 8], [32, 11]]
            );
            rect = [2, 1, 2, 1];
            assert_eq!(
                ReadConsoleOutputA(output, cells.cast(), dim, 0, rect.as_mut_ptr()),
                TRUE
            );
            assert_eq!(cells.read_unaligned()[0], [32, 8]);
            assert_eq!((data[0], data[13]), (0xa5, 0xa5));
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
    }

    #[test]
    fn conio_consumes_one_repeat_and_keeps_cooked_mode_local() {
        fn text_key(record: &[u16; 10]) -> bool {
            record[7] != 0
        }
        let _session = Session::new();
        let input = private_console(true, 0xc0000000);
        let file = file::get_file(input).unwrap();
        let mut released = Record::key(97);
        released.0[2] = 0;
        let mut repeated = Record::key(98);
        repeated.0[4] = 2;
        let mut low = Record::key(0xde00);
        low.0[4] = 2;
        let keys = [
            released,
            Record::key(0),
            repeated,
            Record::key(0xd83d),
            released,
            low,
            Record::key(99),
        ];
        unsafe {
            let mut n = 0;
            assert_eq!(file::SetConsoleMode(input, 0), TRUE);
            assert_eq!(
                WriteConsoleInputW(input, keys.as_ptr().cast(), keys.len() as u32, &mut n),
                TRUE
            );
            assert_eq!(
                conio_key(&file, true, false, text_key),
                Ok(Some(Record::key(98).0))
            );
            assert_eq!(conio_take_low(&file), Ok(None));
            assert_eq!(file::GetNumberOfConsoleInputEvents(input, &mut n), TRUE);
            assert_eq!(n, 7);
            for unit in [98, 98, 0xd83d] {
                assert_eq!(
                    conio_key(&file, false, true, text_key),
                    Ok(Some(Record::key(unit).0))
                );
            }
            assert_eq!(conio_take_low(&file), Ok(Some(0xde00)));
            assert_eq!(conio_take_low(&file), Ok(Some(0xde00)));
            assert_eq!(conio_take_low(&file), Ok(None));
            assert_eq!(file::GetNumberOfConsoleInputEvents(input, &mut n), TRUE);
            assert_eq!(n, 2); // key-up before surrogate and the next 'c'
            assert_eq!(
                conio_key(&file, false, false, text_key),
                Ok(Some(Record::key(99).0))
            );
            assert_eq!(conio_key(&file, false, false, text_key), Ok(None));
            let line = [97, 8, 98, 13, 99, 13].map(Record::key);
            assert_eq!(
                WriteConsoleInputW(input, line.as_ptr().cast(), 6, &mut n),
                TRUE
            );
            let mut wide = [0xa5a5u16; 3];
            assert_eq!(conio_line(&file, wide.as_mut_ptr().cast(), 2, true), Ok(2));
            assert_eq!(wide, [98, 13, 0xa5a5]);
            let mut narrow = [0xa5u8; 4];
            assert_eq!(conio_line(&file, narrow.as_mut_ptr(), 3, false), Ok(3));
            assert_eq!(narrow, [99, 13, 10, 0xa5]);
            assert_eq!(file::GetConsoleMode(input, &mut n), TRUE);
            assert_eq!(n, 0);
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn history_function_keys_preserve_prefix_and_restore_drafts() {
        let _session = Session::new();
        let input = private_console(true, 0xc0000000);
        let mut count = 0;
        let mut line = [0x55u8; 16];
        unsafe {
            for (prefix, keys, expected) in [
                ("cat", &[][..], "cat\r\n"),
                ("", &[0x70][..], "c\r\n"), // F1
                ("camel", &[], "camel\r\n"),
                ("j", &[0x72], "jamel\r\n"),  // F3 from column 1
                ("ca", &[0x77], "camel\r\n"), // F8 prefix lookup
                ("ca", &[0x77, 0x77, 0x77], "cat\r\n"),
                ("draft", &[0x26, 0x28], "draft\r\n"), // Up then Down
            ] {
                send_keys(input, prefix);
                for &vk in keys {
                    let mut key = Record::key(0);
                    key.0[5] = vk;
                    assert_eq!(
                        WriteConsoleInputW(input, ptr::addr_of!(key).cast(), 1, &mut count),
                        TRUE
                    );
                }
                send_keys(input, "\r");
                assert_eq!(
                    file::ReadConsoleA(input, line.as_mut_ptr(), 16, &mut count, ptr::null_mut()),
                    TRUE
                );
                assert_eq!(&line[..count as usize], expected.as_bytes());
            }
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn split_dbcs_stream_counts_lead_and_preserves_screen_pair() {
        let _session = Session::new();
        let output = private_console(false, 0xc0000000);
        let mut count = 0;
        let mut text = [0xa5a5u16; 3];
        unsafe {
            assert_eq!(file::SetConsoleOutputCP(932), TRUE);
            assert_eq!(
                file::WriteConsoleA(output, [0x93].as_ptr(), 1, &mut count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(count, 1);
            assert_eq!(
                ReadConsoleOutputCharacterW(output, text.as_mut_ptr(), 2, 0, &mut count),
                TRUE
            );
            assert_eq!((count, text), (2, [32, 32, 0xa5a5]));
            assert_eq!(
                file::WriteConsoleA(output, [0xfa].as_ptr(), 1, &mut count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(count, 1);
            assert_eq!(
                ReadConsoleOutputCharacterW(output, text.as_mut_ptr(), 2, 0, &mut count),
                TRUE
            );
            assert_eq!((count, text), (1, [0x65e5, 32, 0xa5a5]));
            assert_eq!(GetConsoleCharType(output, 0, &mut count), TRUE);
            assert_eq!(count, 2);
            assert_eq!(GetConsoleCharType(output, 1, &mut count), TRUE);
            assert_eq!(count, 3);
            assert_eq!(SetConsoleCursorPosition(output, 1), TRUE);
            assert_eq!(
                file::WriteConsoleA(output, b"X".as_ptr(), 1, &mut count, ptr::null_mut()),
                TRUE
            );
            assert_eq!(
                ReadConsoleOutputCharacterW(output, text.as_mut_ptr(), 2, 0, &mut count),
                TRUE
            );
            assert_eq!((count, text), (2, [32, 88, 0xa5a5]));
            assert_eq!(GetConsoleCharType(output, 0, &mut count), TRUE);
            assert_eq!(count, 0);
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
    }

    #[test]
    fn inaccessible_guest_buffers_leave_screen_input_and_title_unchanged() {
        let _session = Session::new();
        let input = private_console(true, 0xc0000000);
        let output = private_console(false, 0xc0000000);
        let denied = usize::MAX as *mut u8;
        let mut count = 42;
        unsafe {
            assert_eq!(file::SetConsoleTitleW(denied.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            let mut name = [0u16; 9];
            assert_eq!(GetConsoleTitleW(name.as_mut_ptr(), 9), 7);
            assert_eq!(&name[..8], &to_wide_z("initial"));
            assert_eq!(GetConsoleTitleW(denied.cast(), 9), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(WriteConsoleInputW(input, denied, 1, &mut count), FALSE);
            assert_eq!((count, teb::last_error()), (0, err::ERROR_NOACCESS));
            send_keys(input, "Q");
            assert_eq!(
                file::ReadConsoleW(input, denied.cast(), 1, &mut count, ptr::null_mut()),
                FALSE
            );
            assert_eq!((count, teb::last_error()), (0, err::ERROR_NOACCESS));
            assert_eq!(
                file::ReadFile(input, denied.cast(), 1, &mut count, ptr::null_mut()),
                FALSE
            );
            assert_eq!((count, teb::last_error()), (0, err::ERROR_NOACCESS));
            assert_eq!(
                ReadConsoleInputExW(input, denied, 1, &mut count, NOWAIT),
                FALSE
            );
            assert_eq!((count, teb::last_error()), (0, err::ERROR_NOACCESS));
            let mut key = Record::default();
            assert_eq!(
                ReadConsoleInputExW(input, ptr::addr_of_mut!(key).cast(), 1, &mut count, NOWAIT),
                TRUE
            );
            assert_eq!((count, key.0[7]), (1, 81));
            assert_eq!(
                WriteConsoleOutputCharacterW(output, denied.cast(), 1, 0, &mut count),
                FALSE
            );
            assert_eq!((count, teb::last_error()), (0, err::ERROR_NOACCESS));
            let mut region = [0i16; 4];
            assert_eq!(
                WriteConsoleOutputW(
                    output,
                    denied.cast(),
                    pack([2, 1]),
                    pack([1, 0]),
                    region.as_mut_ptr()
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            let mut first = 0u16;
            assert_eq!(
                ReadConsoleOutputCharacterW(output, &mut first, 1, 0, &mut count),
                TRUE
            );
            assert_eq!((count, first), (1, 32));
            assert_eq!(
                file::GetConsoleScreenBufferInfo(output, denied.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(CloseConsoleHandle(output), TRUE);
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    unsafe fn vt_write(screen: HANDLE, bytes: &[u8]) {
        let mut count = 0;
        assert_eq!(
            file::WriteConsoleA(
                screen,
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut count,
                ptr::null_mut()
            ),
            TRUE
        );
        assert_eq!(count as usize, bytes.len());
    }

    #[test]
    fn vt_split_sequences_share_cursor_style_and_palette_across_handles() {
        let _session = Session::new();
        unsafe {
            // Keep all escape bytes on an inactive guest screen.
            let h = CreateConsoleScreenBuffer(0xc0000000, 0, ptr::null(), 1, ptr::null_mut());
            assert_ne!(h, INVALID_HANDLE_VALUE);
            let copy = DuplicateConsoleHandle(h, 0, FALSE, 2);
            assert_ne!(copy, INVALID_HANDLE_VALUE);
            assert_eq!(file::SetConsoleMode(h, 7), TRUE);
            vt_write(h, b"\x1b[2;");
            let wide: Vec<_> = "3H\x1b[31;104;4;7mA\x1b[24;27mB\x1b[0mC"
                .encode_utf16()
                .collect();
            let mut count = 0;
            assert_eq!(
                file::WriteConsoleW(
                    copy,
                    wide.as_ptr(),
                    wide.len() as u32,
                    &mut count,
                    ptr::null_mut()
                ),
                TRUE
            );
            assert_eq!(count as usize, wide.len());
            vt_write(h, b"\x1b[s\x1b[9999999B\x1b[9999999CZ\x1b[uR\x1b[?25l");
            let mut cursor = [0u32; 2];
            assert_eq!(GetConsoleCursorInfo(copy, cursor.as_mut_ptr()), TRUE);
            assert_eq!(cursor[1], 0);
            vt_write(copy, b"\x1b[?25h\x1b[38;2;255;0;0;48;5;21mT\x1b[39;49mN");
            assert_eq!(GetConsoleCursorInfo(h, cursor.as_mut_ptr()), TRUE);
            assert_eq!(cursor[1], 1);
            let mut region = [2, 1, 7, 1];
            let mut cells = [[0u16; 2]; 6];
            assert_eq!(
                ReadConsoleOutputW(
                    h,
                    cells.as_mut_ptr().cast(),
                    pack([6, 1]),
                    0,
                    region.as_mut_ptr()
                ),
                TRUE
            );
            assert_eq!(
                cells,
                [
                    [65, 0xc094],
                    [66, 0x94],
                    [67, 7],
                    [82, 7],
                    [84, 0x9c],
                    [78, 7]
                ]
            );
            let mut last = 0;
            assert_eq!(
                ReadConsoleOutputCharacterW(h, &mut last, 1, pack([119, 49]), &mut count),
                TRUE
            );
            assert_eq!((count, last), (1, 90));
            assert_eq!(CloseConsoleHandle(copy), TRUE);
            assert_eq!(CloseConsoleHandle(h), TRUE);
        }
    }

    #[test]
    fn vt_row_edits_erasure_and_reverse_index_are_viewport_bounded() {
        let _session = Session::new();
        unsafe {
            let h = CreateConsoleScreenBuffer(0xc0000000, 0, ptr::null(), 1, ptr::null_mut());
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(
                file::SetConsoleWindowInfo(h, TRUE, [0, 0, 4, 2].as_ptr()),
                TRUE
            );
            assert_eq!(file::SetConsoleScreenBufferSize(h, pack([5, 3])), TRUE);
            assert_eq!(file::SetConsoleMode(h, 7), TRUE);
            let mut n = 0;
            assert_eq!(
                WriteConsoleOutputCharacterW(
                    h,
                    to_wide_z("abcdefghijklmno").as_ptr(),
                    15,
                    0,
                    &mut n
                ),
                TRUE
            );
            let expect = |rows: [&str; 3]| {
                let mut chars = [0u16; 15];
                let mut done = 0;
                assert_eq!(
                    ReadConsoleOutputCharacterW(h, chars.as_mut_ptr(), 15, 0, &mut done),
                    TRUE
                );
                assert_eq!(done, 15);
                assert_eq!(String::from_utf16_lossy(&chars), rows.concat());
            };
            vt_write(h, b"\x1b[1;2H\x1b[2@");
            expect(["a  bc", "fghij", "klmno"]);
            vt_write(h, b"\x1b[P\x1b[2;3H\x1b[2X");
            expect(["a bc ", "fg  j", "klmno"]);
            vt_write(h, b"\x1b[2;1H\x1b[L");
            expect(["a bc ", "     ", "fg  j"]);
            vt_write(h, b"\x1b[M");
            expect(["a bc ", "fg  j", "     "]);
            vt_write(h, b"\x1b[H\x1bM");
            expect(["     ", "a bc ", "fg  j"]);
            vt_write(h, b"\x1b[2;3H\x1b[1K");
            expect(["     ", "   c ", "fg  j"]);
            vt_write(h, b"\x1b[J");
            expect(["     ", "     ", "     "]);
            assert_eq!(CloseConsoleHandle(h), TRUE);
        }
    }

    #[test]
    fn vt_mode_switch_cancels_pending_sequence_and_keeps_literal_output() {
        let _session = Session::new();
        unsafe {
            let h = CreateConsoleScreenBuffer(0xc0000000, 0, ptr::null(), 1, ptr::null_mut());
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(file::SetConsoleMode(h, 7), TRUE);
            vt_write(h, b"A\x1b[31");
            assert_eq!(file::SetConsoleMode(h, 3), TRUE);
            vt_write(h, b"m\x1b[2K");
            assert_eq!(file::SetConsoleMode(h, 7), TRUE);
            vt_write(h, b"\x1b[;;;;;;;;;;;;;;;;;;;;mB\x1b]payload");
            vt_write(h, b"\x1b\\C\x1b[2;1\x18D");
            let mut chars = [0u8; 9];
            let mut n = 0;
            assert_eq!(
                ReadConsoleOutputCharacterA(h, chars.as_mut_ptr(), 9, 0, &mut n),
                TRUE
            );
            assert_eq!(n, 9);
            assert_eq!(&chars, b"Am\x1b[2KBCD");
            let mut attr = [0u16; 9];
            assert_eq!(
                ReadConsoleOutputAttribute(h, attr.as_mut_ptr(), 9, 0, &mut n),
                TRUE
            );
            assert_eq!(attr, [7; 9]);
            assert_eq!(CloseConsoleHandle(h), TRUE);
        }
    }

    #[test]
    fn narrowed_console_grants_keep_original_identity_and_shared_screen() {
        use crate::misc::kernelbase::CompareObjectHandles;
        let _session = Session::new();
        let name = to_wide_z("CONOUT$");
        unsafe {
            let first = OpenConsoleW(name.as_ptr(), 0xc000_0000, FALSE, OPEN_EXISTING);
            let fresh = OpenConsoleW(name.as_ptr(), 0xc000_0000, FALSE, OPEN_EXISTING);
            assert_ne!(first, INVALID_HANDLE_VALUE);
            assert_ne!(fresh, INVALID_HANDLE_VALUE);
            assert_eq!(CompareObjectHandles(first, fresh), FALSE);
            let read = DuplicateConsoleHandle(first, 0x8000_0000, TRUE, 0);
            assert_ne!(read, INVALID_HANDLE_VALUE);
            assert_eq!(
                crate::handles::get_flags(read),
                Some(crate::handles::HANDLE_FLAG_INHERIT)
            );
            assert_eq!(CompareObjectHandles(first, read), TRUE);
            assert_eq!(CompareObjectHandles(fresh, read), FALSE);
            let write = DuplicateConsoleHandle(first, 0x4000_0000, FALSE, 0);
            assert_ne!(write, INVALID_HANDLE_VALUE);
            let mut mode = 0xa5a5;
            assert_eq!(file::GetConsoleMode(write, &mut mode), FALSE);
            assert_eq!(
                (teb::last_error(), mode),
                (err::ERROR_ACCESS_DENIED, 0xa5a5)
            );
            assert_eq!(file::SetConsoleMode(read, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(file::SetConsoleMode(write, 3), TRUE);
            assert_eq!(file::GetConsoleMode(read, &mut mode), TRUE);
            assert_eq!(mode, 3);
            assert_eq!(SetConsoleCursorInfo(read, [40, 0].as_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(SetConsoleCursorInfo(write, [40, 0].as_ptr()), TRUE);
            assert_eq!(file::SetConsoleTextAttribute(read, 51), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(file::SetConsoleTextAttribute(write, 51), TRUE);
            assert_eq!(SetConsoleCursorPosition(write, pack([5, 4])), TRUE);
            let mut info = [0u16; 11];
            assert_eq!(
                file::GetConsoleScreenBufferInfo(read, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(&info[2..5], &[5, 4, 51]);
            assert_eq!(CloseConsoleHandle(write), TRUE);
            let mut count = 0;
            assert_eq!(
                FillConsoleOutputCharacterW(read, 90, 1, 0, &mut count),
                FALSE
            );
            assert_eq!((teb::last_error(), count), (err::ERROR_ACCESS_DENIED, 0));
            assert_eq!(
                DuplicateConsoleHandle(read, 0x4000_0000, FALSE, 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            let specific = DuplicateConsoleHandle(read, 1, FALSE, 0); // FILE_READ_DATA
            assert_ne!(specific, INVALID_HANDLE_VALUE);
            assert_eq!(CompareObjectHandles(specific, first), TRUE);
            assert_eq!(CloseConsoleHandle(first), TRUE);
            assert_eq!(CompareObjectHandles(specific, read), TRUE);
            assert_eq!(CloseConsoleHandle(read), TRUE);
            assert_eq!(
                FillConsoleOutputCharacterW(fresh, 81, 1, 0, &mut count),
                TRUE
            );
            let mut ch = 0;
            assert_eq!(
                ReadConsoleOutputCharacterW(specific, &mut ch, 1, 0, &mut count),
                TRUE
            );
            assert_eq!((count, ch), (1, 81));
            assert_eq!(CloseConsoleHandle(specific), TRUE);
            assert_eq!(CloseConsoleHandle(fresh), TRUE);
        }
    }

    #[test]
    fn console_input_grants_share_queue_notifications_after_source_close() {
        use crate::misc::kernelbase::CompareObjectHandles;
        let _session = Session::new();
        let input = private_console(true, 0xc000_0000);
        let file = file::get_file(input).unwrap();
        console_session().lock().unwrap().data.bind(&file, None);
        drop(file);
        unsafe {
            let reader = DuplicateConsoleHandle(input, 0x8000_0000, FALSE, 0);
            let writer = DuplicateConsoleHandle(input, 0x4000_0000, FALSE, 1); // CLOSE_SOURCE
            assert_ne!(reader, INVALID_HANDLE_VALUE);
            assert_ne!(writer, INVALID_HANDLE_VALUE);
            assert_eq!(VerifyConsoleIoHandle(input), FALSE);
            assert_eq!(CompareObjectHandles(reader, writer), TRUE);
            let mut mode = 7;
            assert_eq!(file::GetConsoleMode(writer, &mut mode), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(file::SetConsoleMode(reader, 3), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(file::SetConsoleMode(writer, 0), TRUE);
            assert_eq!(file::GetConsoleMode(reader, &mut mode), TRUE);
            assert_eq!(mode, 0);
            assert_eq!(threads::WaitForSingleObject(reader, 0), WAIT_TIMEOUT);
            send_keys(writer, "K");
            assert_eq!(threads::WaitForSingleObject(reader, 0), WAIT_OBJECT_0);
            assert_eq!(FlushConsoleInputBuffer(reader), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            let mut record = Record::default();
            let dst = ptr::addr_of_mut!(record).cast();
            let mut count = 0;
            assert_eq!(PeekConsoleInputW(writer, dst, 1, &mut count), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                ReadConsoleInputExW(reader, dst, 1, &mut count, NOWAIT),
                TRUE
            );
            assert_eq!((count, record.0[7]), (1, 75));
            assert_eq!(threads::WaitForSingleObject(writer, 0), WAIT_TIMEOUT);
            assert_eq!(CloseConsoleHandle(writer), TRUE);
            assert_eq!(CloseConsoleHandle(reader), TRUE);
        }
    }

    #[test]
    fn console_queries_use_current_layout_mouse_metrics_and_attachment() {
        let _session = Session::new();
        let mut raw = [0xa5u8; 20];
        unsafe {
            let out = raw.as_mut_ptr().add(1);
            let mut expected_w = [0u16; 9];
            let mut expected_a = [0u8; 9];
            assert_eq!(
                crate::user32::input::GetKeyboardLayoutNameW(expected_w.as_mut_ptr()),
                TRUE
            );
            assert_eq!(
                crate::user32::input::GetKeyboardLayoutNameA(expected_a.as_mut_ptr()),
                TRUE
            );
            assert_eq!(GetConsoleKeyboardLayoutNameW(out.cast()), TRUE);
            assert_eq!(out.cast::<[u16; 9]>().read_unaligned(), expected_w);
            assert_eq!(GetConsoleKeyboardLayoutNameA(out), TRUE);
            assert_eq!(&raw[1..10], &expected_a);
            assert_eq!(GetConsoleKeyboardLayoutNameA(ptr::null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let word = out.cast::<u32>();
            assert_eq!(GetNumberOfConsoleMouseButtons(word), TRUE);
            assert_eq!(
                word.read_unaligned(),
                crate::user32::misc::GetSystemMetrics(43) as u32
            );
            assert_eq!(
                GetConsoleInputWaitHandle(),
                file::GetStdHandle(-10i32 as u32)
            );
            assert_eq!(GetConsoleDisplayMode(word), TRUE);
            assert_eq!(word.read_unaligned(), 0);
            console_session().lock().unwrap().attached = false;
            word.write_unaligned(42);
            assert_eq!(GetConsoleDisplayMode(word), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(word.read_unaligned(), 42);
            assert_eq!((raw[0], raw[19]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn ansi_character_scroll_and_keyboard_paths_cross_wide_state() {
        let _session = Session::new();
        let input = private_console(true, 0xc000_0000);
        let output = private_console(false, 0xc000_0000);
        let exe = to_wide_z("tool.exe");
        let exe_a = b"TOOL.EXE\0".as_ptr();
        let mut count = 0;
        unsafe {
            assert_eq!(file::SetConsoleOutputCP(1252), TRUE);
            assert_eq!(file::SetConsoleCP(1252), TRUE);
            assert_eq!(
                WriteConsoleOutputCharacterA(output, b"\xe9".as_ptr(), 1, 0, &mut count),
                TRUE
            );
            assert_eq!(count, 1);
            let fill = [0xa5e7u16, 0x31];
            assert_eq!(
                ScrollConsoleScreenBufferA(
                    output,
                    [0i16; 4].as_ptr(),
                    ptr::null(),
                    1,
                    fill.as_ptr()
                ),
                TRUE
            );
            let mut chars = [0u16; 8];
            assert_eq!(
                ReadConsoleOutputCharacterW(output, chars.as_mut_ptr(), 2, 0, &mut count),
                TRUE
            );
            assert_eq!(&chars[..2], &[0xe7, 0xe9]);
            assert_eq!(
                ReadConsoleOutputAttribute(output, chars.as_mut_ptr(), 1, 0, &mut count),
                TRUE
            );
            assert_eq!(chars[0], 0x31);
            send_keys(input, "ü");
            let mut record = Record::default();
            assert_eq!(
                ReadConsoleInputA(input, ptr::addr_of_mut!(record).cast(), 1, &mut count),
                TRUE
            );
            assert_eq!((count, record.0[7]), (1, 0xfc));
            assert_eq!(SetConsoleInputExeNameW(exe.as_ptr()), TRUE);
            assert_eq!(SetConsoleNumberOfCommandsW(1, exe.as_ptr()), TRUE);
            for line in ["old\r", "café\r"] {
                send_keys(input, line);
                assert_eq!(
                    file::ReadConsoleW(input, chars.as_mut_ptr(), 8, &mut count, ptr::null_mut()),
                    TRUE
                );
            }
            let mut result = [0x55u8; 6];
            assert_eq!(GetConsoleCommandHistoryA(result.as_mut_ptr(), 5, exe_a), 5);
            assert_eq!(&result, b"caf\xe9\0U");
            ExpungeConsoleCommandHistoryA(exe_a);
            assert_eq!(GetConsoleCommandHistoryLengthW(exe.as_ptr()), 0);
            assert_eq!(CloseConsoleHandle(output), TRUE);
            assert_eq!(CloseConsoleHandle(input), TRUE);
        }
    }

    #[test]
    fn dbcs_linear_writes_pad_last_column_and_keep_colors_without_moving_cursor() {
        let _session = Session::new();
        let output = private_console(false, 0xc000_0000);
        let mut count = 0;
        let mut chars = [0x5555u16; 4];
        let mut info = [0u16; 11];
        unsafe {
            assert_eq!(file::SetConsoleOutputCP(932), TRUE);
            assert_eq!(SetConsoleCursorPosition(output, pack([4, 2])), TRUE);
            assert_eq!(
                WriteConsoleOutputAttribute(
                    output,
                    [0x24u16, 0x51].as_ptr(),
                    2,
                    pack([0, 1]),
                    &mut count
                ),
                TRUE
            );
            assert_eq!(
                WriteConsoleOutputCharacterA(output, [0x93, 0xfa].as_ptr(), 2, 119, &mut count),
                TRUE
            );
            assert_eq!(count, 2);
            assert_eq!(
                ReadConsoleOutputCharacterW(output, chars.as_mut_ptr(), 3, 119, &mut count),
                TRUE
            );
            assert_eq!((count, chars), (2, [32, 0x65e5, 0x5555, 0x5555]));
            assert_eq!(
                ReadConsoleOutputAttribute(output, chars.as_mut_ptr(), 2, pack([0, 1]), &mut count),
                TRUE
            );
            assert_eq!(&chars[..2], &[LEADING | 0x24, TRAILING | 0x51]);
            assert_eq!(
                FillConsoleOutputCharacterW(output, 88, 1, pack([1, 1]), &mut count),
                TRUE
            );
            assert_eq!(
                ReadConsoleOutputCharacterW(
                    output,
                    chars.as_mut_ptr(),
                    2,
                    pack([0, 1]),
                    &mut count
                ),
                TRUE
            );
            assert_eq!((count, &chars[..2]), (2, &[32, 88][..]));
            assert_eq!(
                ReadConsoleOutputAttribute(output, chars.as_mut_ptr(), 2, pack([0, 1]), &mut count),
                TRUE
            );
            assert_eq!(&chars[..2], &[0x24, 0x51]);
            assert_eq!(
                file::GetConsoleScreenBufferInfo(output, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(&info[2..4], &[4, 2]);
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
    }

    #[test]
    fn vt_margins_preserve_viewport_edges_header_and_status_rows() {
        let _session = Session::new();
        unsafe {
            let h = CreateConsoleScreenBuffer(0xc000_0000, 0, ptr::null(), 1, ptr::null_mut());
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(
                file::SetConsoleWindowInfo(h, TRUE, [1, 1, 3, 5].as_ptr()),
                TRUE
            );
            assert_eq!(file::SetConsoleScreenBufferSize(h, pack([5, 7])), TRUE);
            assert_eq!(SetConsoleCursorPosition(h, pack([3, 3])), TRUE);
            assert_eq!(file::SetConsoleMode(h, 7), TRUE);
            let original = to_wide_z("00000111112222233333444445555566666");
            let mut done = 0;
            assert_eq!(
                WriteConsoleOutputCharacterW(h, original.as_ptr(), 35, 0, &mut done),
                TRUE
            );
            let expect = |body: [&str; 3], cursor: [u16; 2]| {
                let mut info = [0u16; 11];
                assert_eq!(file::GetConsoleScreenBufferInfo(h, info.as_mut_ptr()), TRUE);
                assert_eq!(&info[2..4], &cursor);
                assert_eq!(&info[5..9], &[1, 1, 3, 5]);
                let mut cells = [0u16; 35];
                let mut n = 0;
                assert_eq!(
                    ReadConsoleOutputCharacterW(h, cells.as_mut_ptr(), 35, 0, &mut n),
                    TRUE
                );
                assert_eq!(n, 35);
                assert_eq!(
                    String::from_utf16_lossy(&cells),
                    format!("0000011111{}5555566666", body.concat())
                );
            };
            vt_write(h, b"\x1b[2;");
            vt_write(h, b"4r\x1b[2S");
            expect(["24442", "3   3", "4   4"], [1, 1]);
            // Invalid bounds keep the previous margins. Insert and delete
            // outside that region cannot shift the header or status line.
            vt_write(h, b"\x1b[4;2r\x1b[L\x1b[5;3H\x1b[M\x1b[T");
            expect(["2   2", "34443", "4   4"], [3, 5]);
            vt_write(h, b"\x1b[2;2H\x1bM");
            expect(["2   2", "3   3", "44444"], [2, 2]);
            vt_write(h, b"\x1b[4;3H\nx");
            expect(["2   2", "34443", "4x  4"], [2, 4]);
            vt_write(h, b"\x1b[3;3H\x1b[L");
            expect(["2   2", "3   3", "44444"], [1, 3]);
            vt_write(h, b"\x1b[M");
            expect(["2   2", "34443", "4   4"], [1, 3]);
            // A viewport shrink invalidates the old lower margin.
            assert_eq!(
                file::SetConsoleWindowInfo(h, TRUE, [1, 1, 3, 2].as_ptr()),
                TRUE
            );
            assert_eq!(SetConsoleCursorPosition(h, pack([1, 1])), TRUE);
            vt_write(h, b"\x1b[100S");
            let mut first = [0u16; 20];
            assert_eq!(
                ReadConsoleOutputCharacterW(h, first.as_mut_ptr(), 20, 0, &mut done),
                TRUE
            );
            assert_eq!(String::from_utf16_lossy(&first), "000001   12   234443");
            assert_eq!(CloseConsoleHandle(h), TRUE);
        }
    }

    #[test]
    fn vt_reports_enter_guest_input_and_osc_sets_only_the_current_title() {
        use std::io::Read;
        let _session = Session::new();
        let (mut reader, sink) = std::io::pipe().unwrap();
        let output = file::wrap_owned_fd(
            sink.into(),
            FileKind::Console,
            "CONOUT$".into(),
            0xc000_0000,
        );
        let input = private_console(true, 0xc000_0000);
        console_session()
            .lock()
            .unwrap()
            .data
            .bind(&file::get_file(input).unwrap(), None);
        let mut bytes = Vec::new();
        unsafe {
            let mut write = |part: &[u8]| {
                vt_write(output, part);
                bytes.extend_from_slice(part);
            };
            let title = || {
                let mut text = [0u16; 32];
                let n = GetConsoleTitleW(text.as_mut_ptr(), text.len() as u32);
                String::from_utf16_lossy(&text[..n as usize])
            };
            let inactive =
                CreateConsoleScreenBuffer(0xc000_0000, 0, ptr::null(), 1, ptr::null_mut());
            assert_ne!(inactive, INVALID_HANDLE_VALUE);
            assert_eq!(file::SetConsoleMode(inactive, 7), TRUE);
            vt_write(inactive, b"\x1b]2;ignored\x07\x1b[6n");
            assert_eq!(title(), "initial");
            assert_eq!(threads::WaitForSingleObject(input, 0), WAIT_TIMEOUT);
            assert_eq!(CloseConsoleHandle(inactive), TRUE);

            // CPR is independent of ENABLE_VIRTUAL_TERMINAL_INPUT.
            assert_eq!(file::SetConsoleMode(input, 0), TRUE);
            assert_eq!(file::SetConsoleMode(output, 7), TRUE);
            assert_eq!(
                file::SetConsoleWindowInfo(output, TRUE, [1, 2, 5, 5].as_ptr()),
                TRUE
            );
            assert_eq!(SetConsoleCursorPosition(output, pack([1, 2])), TRUE);
            write(b"\x1b[2;3H\x1b[6");
            assert_eq!(threads::WaitForSingleObject(input, 0), WAIT_TIMEOUT);
            write(b"n\x1b[H\x1b[6n");
            assert_eq!(threads::WaitForSingleObject(input, 0), WAIT_OBJECT_0);
            let mut first = Record::default();
            let mut n = 0;
            assert_eq!(
                PeekConsoleInputW(input, ptr::addr_of_mut!(first).cast(), 1, &mut n),
                TRUE
            );
            assert_eq!(first.0, [KEY_EVENT, 0, 1, 0, 1, 0, 0, 27, 0, 0]);
            let mut text = [0u16; 12];
            assert_eq!(
                file::ReadConsoleW(input, text.as_mut_ptr(), 12, &mut n, ptr::null_mut()),
                TRUE
            );
            assert_eq!(n, 12);
            assert_eq!(String::from_utf16_lossy(&text), "\x1b[2;3R\x1b[1;1R");
            assert_eq!(threads::WaitForSingleObject(input, 0), WAIT_TIMEOUT);

            write(b"\x1b]0;one\x07\x1b]2;Caf\xc3");
            assert_eq!(title(), "one");
            write(b"\xa9\x1b");
            assert_eq!(title(), "one");
            write(b"\\");
            assert_eq!(title(), "Café");
            write(b"\x1b]4;ignored\x07\x1b]2;abort\x18\x1b]2;");
            // Continue the oversized sequence through a second handle to
            // the same screen, keeping writes to the unread pipe tiny.
            let null = private_console(false, 0xc000_0000);
            vt_write(null, &[b'x'; 1001]);
            vt_write(null, b"\x07");
            assert_eq!(CloseConsoleHandle(null), TRUE);
            assert_eq!(title(), "Café");
            assert_eq!(GetConsoleOriginalTitleW(text.as_mut_ptr(), 12), 7);
            assert_eq!(String::from_utf16_lossy(&text[..7]), "initial");
            assert_eq!(CloseConsoleHandle(input), TRUE);
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
        let mut mirrored = Vec::new();
        reader.read_to_end(&mut mirrored).unwrap();
        assert_eq!(mirrored, bytes);
    }

    #[test]
    fn vt_injected_keys_use_application_cursor_modifiers_and_soft_reset() {
        let _session = Session::new();
        let input = private_console(true, 0xc000_0000);
        let output = private_console(false, 0xc000_0000);
        unsafe {
            assert_eq!(file::SetConsoleMode(input, VT_INPUT), TRUE);
            assert_eq!(file::SetConsoleMode(output, 7), TRUE);
            let key = |vk, ch, flags| Record([KEY_EVENT, 0, 1, 0, 1, vk, 0, ch, flags, 0]);
            let inject = |records: &[Record]| {
                let mut n = 0;
                let count = records.len() as u32;
                assert_eq!(
                    WriteConsoleInputW(input, records.as_ptr().cast(), count, &mut n),
                    TRUE
                );
                assert_eq!(n, count);
            };
            let expect = |expected: &str| {
                let expected: Vec<_> = expected.encode_utf16().collect();
                let mut n = 0;
                assert_eq!(file::GetNumberOfConsoleInputEvents(input, &mut n), TRUE);
                assert_eq!(n as usize, expected.len());
                let mut text = [0u16; 128];
                assert_eq!(
                    file::ReadConsoleW(input, text.as_mut_ptr(), 128, &mut n, ptr::null_mut()),
                    TRUE
                );
                assert_eq!(&text[..n as usize], expected);
            };
            let mut release = key(0x26, 0, 0);
            release.0[2] = 0;
            inject(&[
                key(0x26, 0, 0),
                release,
                key(0x28, 0, 0),
                key(0x27, 0, 0),
                key(0x25, 0, 0),
                key(0x24, 0, 0),
                key(0x23, 0, 0),
                key(0x25, 0, 8),
            ]);
            expect("\x1b[A\x1b[B\x1b[C\x1b[D\x1b[H\x1b[F\x1b[1;5D");
            vt_write(output, b"\x1b[?1h\x1b[?25l\x1b[31m");
            inject(&[
                key(0x26, 0, 0),
                key(0x23, 0, 0),
                key(0x27, 0, 8),
                key(0x70, 0, 0),
                key(0x73, 0, 16),
                key(0x74, 0, 0),
                key(0x7b, 0, 0),
                key(0x21, 0, 0),
                key(0x22, 0, 0),
                key(0x2d, 0, 0),
                key(0x2e, 0, 0),
            ]);
            expect(
                "\x1bOA\x1bOF\x1b[1;5C\x1bOP\x1b[1;2S\x1b[15~\x1b[24~\x1b[5~\x1b[6~\x1b[2~\x1b[3~",
            );
            inject(&[
                key(8, 8, 0),
                key(9, 9, 16),
                key(0x20, 0, 8),
                key(0x13, 0, 0),
                key(0x58, 120, 2),
                key(0x45, 0x20ac, 9),
                key(0x10, 0, 16),
            ]);
            expect("\x7f\x1b[Z\0\x1a\x1bx€");
            vt_write(output, b"\x1b[!");
            vt_write(output, b"p");
            inject(&[key(0x26, 0, 0)]);
            expect("\x1b[A");
            let mut info = [0u16; 11];
            assert_eq!(
                file::GetConsoleScreenBufferInfo(output, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(info[4], 7);
            let mut cursor = [0u32; 2];
            assert_eq!(GetConsoleCursorInfo(output, cursor.as_mut_ptr()), TRUE);
            assert_eq!(cursor[1], 1);
            // Non-key records keep their payload. Leaving VT mode restores
            // full physical events, including key-up and modifier fields.
            let event = Record([WINDOW_BUFFER_SIZE_EVENT, 0, 63, 22, 0, 0, 0, 0, 0, 0]);
            inject(&[event]);
            assert_eq!(file::SetConsoleMode(input, 0), TRUE);
            inject(&[release]);
            let mut pair = [Record::default(); 2];
            let mut n = 0;
            assert_eq!(
                ReadConsoleInputExW(input, pair.as_mut_ptr().cast(), 2, &mut n, NOWAIT),
                TRUE
            );
            assert_eq!(n, 2);
            assert_eq!(pair[0].0, event.0);
            assert_eq!(pair[1].0, release.0);
            assert_eq!(CloseConsoleHandle(input), TRUE);
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
    }

    #[test]
    fn unicode_cell_width_is_independent_of_ansi_cp_and_clipped_pairs_are_erased() {
        let _session = Session::new();
        let output = private_console(false, 0xc000_0000);
        unsafe {
            assert_eq!(
                file::SetConsoleWindowInfo(output, TRUE, [0, 0, 5, 1].as_ptr()),
                TRUE
            );
            assert_eq!(file::SetConsoleScreenBufferSize(output, pack([8, 2])), TRUE);
            assert_eq!(file::SetConsoleMode(output, 7), TRUE);
            vt_write(output, "日Ａ｡Ω".as_bytes());
            let mut info = [0u16; 11];
            assert_eq!(
                file::GetConsoleScreenBufferInfo(output, info.as_mut_ptr()),
                TRUE
            );
            assert_eq!(&info[2..4], &[6, 0]);
            let mut n = 0;
            let mut attrs = [0u16; 6];
            assert_eq!(
                ReadConsoleOutputAttribute(output, attrs.as_mut_ptr(), 6, 0, &mut n),
                TRUE
            );
            assert_eq!(
                attrs,
                [LEADING | 7, TRAILING | 7, LEADING | 7, TRAILING | 7, 7, 7]
            );
            let mut chars = [0u16; 6];
            assert_eq!(
                ReadConsoleOutputCharacterW(output, chars.as_mut_ptr(), 6, 0, &mut n),
                TRUE
            );
            assert_eq!(n, 4);
            assert_eq!(String::from_utf16_lossy(&chars[..4]), "日Ａ｡Ω");
            assert_eq!(SetConsoleCursorPosition(output, 0), TRUE);
            vt_write(output, b"\x1b[X\x1b[1;4H\x1b[K");
            assert_eq!(
                ReadConsoleOutputAttribute(output, attrs.as_mut_ptr(), 6, 0, &mut n),
                TRUE
            );
            assert_eq!(attrs, [7; 6]);
            assert_eq!(
                ReadConsoleOutputCharacterW(output, chars.as_mut_ptr(), 6, 0, &mut n),
                TRUE
            );
            assert_eq!(chars, [32; 6]);

            assert_eq!(file::SetConsoleOutputCP(1252), TRUE);
            let at = pack([6, 1]);
            assert_eq!(
                FillConsoleOutputAttribute(output, 0x1e, 2, at, &mut n),
                TRUE
            );
            assert_eq!(
                FillConsoleOutputCharacterW(output, 0x3456, 1, at, &mut n),
                TRUE
            );
            assert_eq!(n, 1);
            assert_eq!(
                ReadConsoleOutputAttribute(output, attrs.as_mut_ptr(), 2, at, &mut n),
                TRUE
            );
            assert_eq!(&attrs[..2], &[LEADING | 0x1e, TRAILING | 0x1e]);
            assert_eq!(file::SetConsoleScreenBufferSize(output, pack([7, 2])), TRUE);
            assert_eq!(
                ReadConsoleOutputAttribute(output, attrs.as_mut_ptr(), 1, at, &mut n),
                TRUE
            );
            assert_eq!(attrs[0], 0x1e);
            assert_eq!(
                ReadConsoleOutputCharacterW(output, chars.as_mut_ptr(), 1, at, &mut n),
                TRUE
            );
            assert_eq!((n, chars[0]), (1, 32));
            assert_eq!(file::SetConsoleScreenBufferSize(output, pack([7, 3])), TRUE);
            assert_eq!(
                file::SetConsoleWindowInfo(output, TRUE, [6, 0, 6, 2].as_ptr()),
                TRUE
            );
            assert_eq!(SetConsoleCursorPosition(output, pack([6, 0])), TRUE);
            vt_write(output, b"\x1b[2;3r\x1b[3;1H");
            assert_eq!(
                file::WriteConsoleW(output, [0x65e5].as_ptr(), 1, &mut n, ptr::null_mut()),
                TRUE
            );
            assert_eq!(n, 1);
            assert_eq!(
                ReadConsoleOutputCharacterW(output, chars.as_mut_ptr(), 1, pack([6, 2]), &mut n),
                TRUE
            );
            assert_eq!((n, chars[0]), (1, 32));
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
    }

    #[test]
    fn console_file_transfer_preflights_counts_events_and_odd_overlapped_outputs() {
        let _session = Session::new();
        let input = private_console(true, 0xc000_0000);
        let output = private_console(false, 0xc000_0000);
        let denied = usize::MAX as *mut u8;
        let mut bytes = [0xa5u8; 34];
        let mut count = 91;
        unsafe {
            assert_eq!(file::SetConsoleMode(input, 0), TRUE);
            send_keys(input, "R");
            let mut wide = 0u16;
            assert_eq!(
                file::ReadConsoleW(input, &mut wide, 1, denied.cast(), ptr::null_mut()),
                FALSE
            );
            assert_eq!((teb::last_error(), wide), (err::ERROR_NOACCESS, 0));
            let mut ch = 0u8;
            let dst = ptr::addr_of_mut!(ch).cast();
            assert_eq!(
                file::ReadFile(input, dst, 1, denied.cast(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                file::ReadFile(input, dst, 1, &mut count, denied.cast()),
                FALSE
            );
            assert_eq!((teb::last_error(), count), (err::ERROR_NOACCESS, 0));
            let ov = bytes.as_mut_ptr().add(1);
            bytes[25..33].fill(0xff);
            assert_eq!(file::ReadFile(input, dst, 1, &mut count, ov.cast()), FALSE);
            assert_eq!((teb::last_error(), count), (err::ERROR_INVALID_HANDLE, 0));
            assert_eq!(file::GetNumberOfConsoleInputEvents(input, &mut count), TRUE);
            assert_eq!(count, 1);
            bytes[25..33].fill(0);
            assert_eq!(file::ReadFile(input, dst, 1, &mut count, ov.cast()), TRUE);
            assert_eq!((count, ch), (1, b'R'));
            assert_eq!(ov.cast::<[usize; 2]>().read_unaligned(), [0, 1]);
            assert_eq!(&bytes[17..25], &[0xa5; 8]);

            let data = b"QZ".as_ptr().cast();
            assert_eq!(
                file::WriteFile(output, data, 2, denied.cast(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                file::WriteFile(output, data, 2, &mut count, denied.cast()),
                FALSE
            );
            assert_eq!((teb::last_error(), count), (err::ERROR_NOACCESS, 0));
            assert_eq!(
                file::WriteFile(output, data, 2, &mut count, ov.cast()),
                TRUE
            );
            assert_eq!(count, 2);
            assert_eq!(ov.cast::<[usize; 2]>().read_unaligned(), [0, 2]);
            assert_eq!(&bytes[17..25], &[0xa5; 8]);
            assert_eq!((bytes[0], bytes[33]), (0xa5, 0xa5));
            let mut cells = [0u16; 3];
            assert_eq!(
                ReadConsoleOutputCharacterW(output, cells.as_mut_ptr(), 3, 0, &mut count),
                TRUE
            );
            assert_eq!(cells, [81, 90, 32]);
            assert_eq!(CloseConsoleHandle(input), TRUE);
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
    }

    #[test]
    fn cursor_mode_is_per_screen_and_tracks_vt_blink_separately_from_visibility() {
        let _session = Session::new();
        let output = private_console(false, 0xc000_0000);
        let input = private_console(true, 0xc000_0000);
        let mut raw = [0xa5u8; 11];
        unsafe {
            let get: unsafe extern "win64" fn(HANDLE, *mut BOOL, *mut BOOL) -> BOOL =
                GetConsoleCursorMode;
            let set: unsafe extern "win64" fn(HANDLE, BOOL, BOOL) -> BOOL = SetConsoleCursorMode;
            let blink = raw.as_mut_ptr().add(1).cast::<BOOL>();
            let double = raw.as_mut_ptr().add(6).cast::<BOOL>();
            let flags = || (blink.read_unaligned(), double.read_unaligned());
            let alt = CreateConsoleScreenBuffer(0xc000_0000, 0, ptr::null(), 1, ptr::null_mut());
            assert_ne!(alt, INVALID_HANDLE_VALUE);
            let reader = DuplicateConsoleHandle(alt, 0x8000_0000, FALSE, 0);
            assert_ne!(reader, INVALID_HANDLE_VALUE);
            assert_eq!(get(reader, blink, double), TRUE);
            assert_eq!(flags(), (TRUE, FALSE));
            assert_eq!(set(alt, FALSE, 42), TRUE);
            assert_eq!(get(reader, blink, double), TRUE);
            assert_eq!(flags(), (FALSE, TRUE));
            assert_eq!(set(reader, TRUE, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(get(output, blink, double), TRUE);
            assert_eq!(flags(), (TRUE, FALSE));
            assert_eq!(get(alt, blink, usize::MAX as *mut BOOL), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(flags(), (TRUE, FALSE)); // no half-written pair
            assert_eq!(get(alt, ptr::null_mut(), double), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_ACCESS);
            assert_eq!(get(input, blink, double), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(set(input, TRUE, FALSE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(file::SetConsoleMode(alt, 7), TRUE);
            assert_eq!(SetConsoleCursorInfo(alt, [31, TRUE as u32].as_ptr()), TRUE);
            vt_write(alt, b"\x1b[?12h\x1b[?25l");
            assert_eq!(get(reader, blink, double), TRUE);
            assert_eq!(flags(), (TRUE, TRUE));
            let mut info = [0u32; 2];
            assert_eq!(GetConsoleCursorInfo(reader, info.as_mut_ptr()), TRUE);
            assert_eq!(info, [31, 0]);
            vt_write(alt, b"\x1b[?12l");
            assert_eq!(get(reader, blink, double), TRUE);
            assert_eq!(flags(), (FALSE, TRUE));
            assert_eq!((raw[0], raw[5], raw[10]), (0xa5, 0xa5, 0xa5));
            for h in [alt, reader, input, output] {
                assert_eq!(CloseConsoleHandle(h), TRUE);
            }
        }
    }

    #[test]
    fn cursor_double_indicator_follows_the_live_insert_override() {
        observe_insert_cursor(false);
    }

    #[test]
    fn detaching_during_a_cooked_read_clears_the_insert_cursor() {
        observe_insert_cursor(true);
    }

    fn observe_insert_cursor(detach: bool) {
        let _session = Session::new();
        let output = private_console(false, 0xc000_0000);
        let (source, writer) = std::io::pipe().unwrap();
        let input = file::wrap_owned_fd(
            source.into(),
            FileKind::Console,
            "CONIN$".into(),
            0xc000_0000,
        );
        unsafe {
            assert_eq!(SetConsoleCursorMode(output, FALSE, FALSE), TRUE);
            assert_eq!(SetConsoleCommandHistoryMode(1), TRUE); // overwrite
            let left = Record([KEY_EVENT, 0, 1, 0, 1, 0x25, 0, 0, 0, 0]);
            let insert = Record([KEY_EVENT, 0, 1, 0, 1, 0x2d, 0, 0, 0, 0]);
            let records = [Record::key(97), Record::key(98), left, insert];
            let mut count = 0;
            assert_eq!(
                WriteConsoleInputW(input, records.as_ptr().cast(), 4, &mut count),
                TRUE
            );
            let id = input as usize;
            let reader = std::thread::spawn(move || {
                let mut chars = [0u16; 8];
                let mut n = 0;
                let ok = file::ReadConsoleW(
                    id as HANDLE,
                    chars.as_mut_ptr(),
                    8,
                    &mut n,
                    ptr::null_mut(),
                );
                if ok == FALSE {
                    assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
                }
                (ok, n, chars)
            });
            // The private pipe remains open while we observe the editor.
            // Finish the read before asserting, including on timeout.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            let (mut blink, mut double) = (TRUE, FALSE);
            let observed = loop {
                let ok = GetConsoleCursorMode(output, &mut blink, &mut double);
                if double == TRUE || reader.is_finished() || std::time::Instant::now() >= deadline {
                    break (ok, blink, double);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            };
            if detach {
                console_session().lock().unwrap().data.detach();
            } else {
                send_keys(input, "Z\r");
            }
            drop(writer);
            let (ok, n, chars) = reader.join().unwrap();
            assert_eq!(observed, (TRUE, FALSE, TRUE));
            if detach {
                assert_eq!((ok, n), (FALSE, 0));
            } else {
                assert_eq!((ok, n), (TRUE, 5));
                assert_eq!(String::from_utf16_lossy(&chars[..5]), "aZb\r\n");
            }
            assert_eq!(GetConsoleCursorMode(output, &mut blink, &mut double), TRUE);
            assert_eq!((blink, double), (FALSE, FALSE));
            assert_eq!(CloseConsoleHandle(input), TRUE);
            assert_eq!(CloseConsoleHandle(output), TRUE);
        }
    }

    #[test]
    fn vt_alternate_redirects_open_handles_and_preserves_active_buffer_state() {
        let _session = Session::new();
        let output = private_console(false, 0xc000_0000);
        let input = private_console(true, 0xc000_0000);
        for h in [output, input] {
            let f = file::get_file(h).unwrap();
            console_session().lock().unwrap().data.bind(&f, None);
        }
        unsafe {
            let copy = DuplicateConsoleHandle(output, 0, FALSE, 2);
            assert_ne!(copy, INVALID_HANDLE_VALUE);
            let cell = |handle, x, y| {
                let mut unit = 0;
                let mut n = 0;
                assert_eq!(
                    ReadConsoleOutputCharacterW(handle, &mut unit, 1, pack([x, y]), &mut n),
                    TRUE
                );
                assert_eq!(n, 1);
                unit
            };
            let info = |handle| {
                let mut fields = [0u16; 11];
                assert_eq!(
                    file::GetConsoleScreenBufferInfo(handle, fields.as_mut_ptr()),
                    TRUE
                );
                fields
            };
            let report = |expected: &[u8]| {
                let mut n = 0;
                let mut chars = [0u8; 20];
                assert_eq!(file::GetNumberOfConsoleInputEvents(input, &mut n), TRUE);
                assert_eq!(n as usize, expected.len());
                if n != 0 {
                    assert_eq!(
                        file::ReadConsoleA(input, chars.as_mut_ptr(), n, &mut n, ptr::null_mut()),
                        TRUE
                    );
                    assert_eq!(&chars[..n as usize], expected);
                }
            };
            assert_eq!(file::SetConsoleMode(input, 0), TRUE);
            assert_eq!(file::SetConsoleMode(output, 7), TRUE);
            assert_eq!(
                file::SetConsoleWindowInfo(output, TRUE, [2, 1, 6, 3].as_ptr()),
                TRUE
            );
            assert_eq!(file::SetConsoleScreenBufferSize(output, pack([9, 6])), TRUE);
            assert_eq!(file::SetConsoleTextAttribute(output, 0x1e), TRUE);
            assert_eq!(SetConsoleCursorPosition(output, pack([3, 2])), TRUE);
            assert_eq!(SetConsoleCursorInfo(output, [37, 1].as_ptr()), TRUE);
            assert_eq!(SetConsoleCursorMode(output, FALSE, FALSE), TRUE);
            let mut n = 0;
            assert_eq!(
                FillConsoleOutputCharacterW(output, 80, 1, pack([3, 2]), &mut n),
                TRUE
            );
            let original = info(output);
            vt_write(output, b"\x1b[?10");
            vt_write(copy, b"49h\x1b[6n");
            assert_eq!(&info(copy)[..9], &[5, 3, 1, 1, 0x1e, 0, 0, 4, 2]);
            report(b"\x1b[2;2R");
            let reopened = OpenConsoleW(
                to_wide_z("CONOUT$").as_ptr(),
                0x8000_0000,
                FALSE,
                OPEN_EXISTING,
            );
            assert_ne!(reopened, INVALID_HANDLE_VALUE);
            assert_eq!(info(reopened), info(copy));
            assert_eq!(cell(reopened, 1, 1), 32);
            vt_write(copy, b"X");
            assert_eq!(cell(reopened, 1, 1), 88);
            // Another entry discards only the prior alternate.
            vt_write(output, b"\x1b[?1049h");
            assert_eq!(cell(copy, 1, 1), 32);
            let other = CreateConsoleScreenBuffer(0xc000_0000, 0, ptr::null(), 1, ptr::null_mut());
            assert_ne!(other, INVALID_HANDLE_VALUE);
            assert_eq!(SetConsoleActiveScreenBuffer(other), TRUE);
            vt_write(copy, b"\x1b[H\x1b[6n");
            report(b""); // inactive streams cannot answer a query
            assert_eq!(SetConsoleActiveScreenBuffer(output), TRUE);
            vt_write(output, b"\x1b[6n\x1b[?12h\x1b[?25l\x1b[31mY");
            report(b"\x1b[1;1R");
            assert_eq!(cell(reopened, 0, 0), 89);
            vt_write(copy, b"\x1b[?1049l\x1b[6n");
            report(b"\x1b[2;2R");
            assert_eq!(info(reopened), original);
            assert_eq!(cell(output, 3, 2), 80);
            let mut cursor = [0u32; 2];
            let (mut blink, mut double) = (FALSE, TRUE);
            assert_eq!(GetConsoleCursorInfo(copy, cursor.as_mut_ptr()), TRUE);
            assert_eq!(cursor, [37, 0]);
            assert_eq!(GetConsoleCursorMode(copy, &mut blink, &mut double), TRUE);
            assert_eq!((blink, double), (TRUE, FALSE));
            // A single-row single-column buffer also supports repeated
            // entries, scrolling on wrap and an extra harmless restore.
            assert_eq!(
                file::SetConsoleWindowInfo(output, TRUE, [0; 4].as_ptr()),
                TRUE
            );
            assert_eq!(file::SetConsoleScreenBufferSize(output, pack([1, 1])), TRUE);
            assert_eq!(FillConsoleOutputCharacterW(output, 65, 1, 0, &mut n), TRUE);
            for _ in 0..4 {
                vt_write(copy, b"\x1b[?1049hXY");
                assert_eq!(cell(reopened, 0, 0), 89);
                vt_write(output, b"\x1b[?1049l\x1b[?1049l");
                assert_eq!(cell(copy, 0, 0), 65);
            }
            for h in [reopened, other, input, output, copy] {
                assert_eq!(CloseConsoleHandle(h), TRUE);
            }
        }
    }

    pub(crate) struct Session {
        old: Console,
        attached: bool,
        in_mode: u32,
        in_cp: u32,
        out_cp: u32,
        input_exe: Option<Vec<u16>>,
    }

    impl Session {
        pub(crate) fn new() -> Self {
            let mut s = console_session().lock().unwrap();
            let mut data = Console::default();
            data.original_title = "initial".encode_utf16().collect();
            Self {
                old: std::mem::replace(&mut s.data, data),
                attached: std::mem::replace(&mut s.attached, true),
                in_mode: std::mem::replace(&mut s.in_mode, 7),
                in_cp: std::mem::replace(&mut s.in_cp, ACP),
                out_cp: std::mem::replace(&mut s.out_cp, ACP),
                input_exe: INPUT_EXE.lock().unwrap().take(),
            }
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            let mut s = console_session().lock().unwrap();
            std::mem::swap(&mut s.data, &mut self.old);
            s.attached = self.attached;
            s.in_mode = self.in_mode;
            s.in_cp = self.in_cp;
            s.out_cp = self.out_cp;
            *INPUT_EXE.lock().unwrap() = self.input_exe.take();
        }
    }

    #[test]
    fn console_titles_exe_and_process_are_unaligned_safe() {
        let _session = Session::new();
        let mut raw = [0x55u8; 64];
        unsafe {
            let dst = raw.as_mut_ptr().add(1);
            let wide = dst.cast::<u16>();
            assert_eq!(GetConsoleInputExeNameA(0, ptr::null_mut()), TRUE);
            assert_eq!(teb::last_error(), ERROR_BUFFER_OVERFLOW);
            assert_eq!(SetConsoleInputExeNameW(ptr::null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetConsoleInputExeNameA(b"\0".as_ptr()), FALSE);
            assert_eq!(SetConsoleInputExeNameA(b"console.exe\0".as_ptr()), TRUE);
            assert_eq!(GetConsoleInputExeNameW(11, wide), TRUE);
            assert_eq!(teb::last_error(), ERROR_BUFFER_OVERFLOW);
            assert_eq!(raw[1], 0x55);
            assert_eq!(GetConsoleInputExeNameW(12, wide), TRUE);
            assert_eq!(
                read_wide_units_z(wide, 12),
                "console.exe".encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(raw[25], 0x55);
            assert_eq!(file::SetConsoleTitleW(wide), TRUE);
            assert_eq!(GetConsoleTitleW(wide, 3), 11);
            assert_eq!(wide.cast::<[u16; 3]>().read_unaligned(), [99, 111, 0]);
            assert_eq!(GetConsoleOriginalTitleA(dst, 12), 7);
            assert_eq!(&raw[1..9], b"initial\0");
            assert_eq!(GetConsoleOriginalTitleW(wide, 8), 7);
            assert_eq!(
                wide.cast::<[u16; 8]>().read_unaligned().as_slice(),
                &to_wide_z("initial")
            );
            assert_eq!(file::SetConsoleOutputCP(1252), TRUE);
            assert_eq!(file::SetConsoleTitleA(b"caf\xe9\0".as_ptr()), TRUE);
            assert_eq!(GetConsoleTitleW(wide, 6), 4);
            assert_eq!(wide.add(3).read_unaligned(), 0xe9);
            assert_eq!(GetConsoleTitleA(dst, 6), 4);
            assert_eq!(&raw[1..6], b"caf\xe9\0");
            assert_eq!(GetConsoleProcessList(dst.cast(), 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetConsoleProcessList(dst.cast(), 1), 1);
            assert_eq!(
                dst.cast::<u32>().read_unaligned(),
                process::GetCurrentProcessId()
            );
            console_session().lock().unwrap().attached = false;
            assert_eq!(GetConsoleTitleW(wide, 5), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(GetConsoleProcessList(dst.cast(), 1), 0);
            assert_eq!(
                dst.cast::<u32>().read_unaligned(),
                process::GetCurrentProcessId()
            );
            assert_eq!(raw[0], 0x55);
        }
    }

    #[test]
    fn aliases_share_code_pages_and_pack_exact_byte_lengths() {
        let _session = Session::new();
        let mut raw = [0x55u8; 48];
        let exe = to_wide_z("Tool.EXE");
        let source = to_wide_z("go");
        unsafe {
            let dst = raw.as_mut_ptr().add(1);
            let wide = dst.cast::<u16>();
            assert_eq!(file::SetConsoleCP(1252), TRUE);
            assert_eq!(
                AddConsoleAliasA(
                    b"GO\0".as_ptr(),
                    b"caf\xe9\0".as_ptr(),
                    b"TOOL.exe\0".as_ptr()
                ),
                TRUE
            );
            assert_eq!(
                GetConsoleAliasW(source.as_ptr(), wide, 10, exe.as_ptr()),
                10
            );
            assert_eq!(
                wide.cast::<[u16; 5]>().read_unaligned(),
                [99, 97, 102, 0xe9, 0]
            );
            assert_eq!(raw[11], 0x55);
            assert_eq!(GetConsoleAliasesLengthW(exe.as_ptr()), 16);
            assert_eq!(GetConsoleAliasesLengthA(b"tool.exe\0".as_ptr()), 8);
            assert_eq!(GetConsoleAliasesW(wide, 15, exe.as_ptr()), 0);
            assert_eq!(teb::last_error(), ERROR_BUFFER_OVERFLOW);
            assert_eq!(GetConsoleAliasesW(wide, 16, exe.as_ptr()), 16);
            assert_eq!(
                wide.cast::<[u16; 8]>().read_unaligned(),
                [103, 111, 61, 99, 97, 102, 0xe9, 0]
            );
            assert_eq!(raw[17], 0x55);
            assert_eq!(GetConsoleAliasExesLengthW(), 18);
            assert_eq!(GetConsoleAliasExesLengthA(), 9);
            assert_eq!(GetConsoleAliasExesW(wide, 18), 18);
            assert_eq!(
                &wide.cast::<[u16; 9]>().read_unaligned()[..],
                &to_wide_z("tool.exe")
            );
            assert_eq!(GetConsoleAliasesA(dst, 8, b"tool.exe\0".as_ptr()), 8);
            assert_eq!(&raw[1..9], b"go=caf\xe9\0");
            assert_eq!(GetConsoleAliasExesA(dst, 9), 9);
            assert_eq!(&raw[1..10], b"tool.exe\0");
            assert_eq!(
                GetConsoleAliasA(b"go\0".as_ptr(), dst, 10, b"other.exe\0".as_ptr()),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_GEN_FAILURE);
            assert_eq!(
                AddConsoleAliasW(source.as_ptr(), ptr::null(), exe.as_ptr()),
                TRUE
            );
            assert_eq!(GetConsoleAliasesLengthW(exe.as_ptr()), 0);
            assert_eq!(
                AddConsoleAliasA(ptr::null(), ptr::null(), b"x\0".as_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(raw[0], 0x55);
        }
    }

    #[test]
    fn console_handle_forwarding_and_registration() {
        unsafe {
            let backing = std::fs::File::open("/dev/null").unwrap();
            let handle = file::wrap_non_owned_fd(
                backing.as_raw_fd(),
                FileKind::Console,
                "CONOUT$".into(),
                0xc0000000,
            );
            assert_eq!(VerifyConsoleIoHandle(handle), TRUE);
            let duplicate = DuplicateConsoleHandle(handle, 0, TRUE, 2);
            assert_ne!(duplicate, INVALID_HANDLE_VALUE);
            assert_eq!(
                crate::handles::get_flags(duplicate),
                Some(crate::handles::HANDLE_FLAG_INHERIT)
            );
            assert_eq!(CloseConsoleHandle(handle), TRUE);
            assert_eq!(VerifyConsoleIoHandle(handle), FALSE);
            assert_eq!(VerifyConsoleIoHandle(duplicate), TRUE);
            assert_eq!(CloseConsoleHandle(duplicate), TRUE);
            assert_eq!(CloseConsoleHandle(duplicate), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                OpenConsoleW(to_wide_z("NUL").as_ptr(), 0, FALSE, OPEN_EXISTING),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
        for (name, entry) in [
            ("GetConsoleAliasW", GetConsoleAliasW as *const ()),
            ("GetConsoleProcessList", GetConsoleProcessList as *const ()),
            ("ReadConsoleInputExA", ReadConsoleInputExA as *const ()),
            ("WriteConsoleOutputW", WriteConsoleOutputW as *const ()),
            (
                "GetConsoleCommandHistoryLengthW",
                GetConsoleCommandHistoryLengthW as *const (),
            ),
            ("OpenConsoleW", OpenConsoleW as *const ()),
            ("GetConsoleFontSize", GetConsoleFontSize as *const ()),
            (
                "GetCurrentConsoleFontEx",
                GetCurrentConsoleFontEx as *const (),
            ),
            ("GetConsoleFontInfo", GetConsoleFontInfo as *const ()),
            ("SetConsoleFont", SetConsoleFont as *const ()),
            ("GetConsoleCharType", GetConsoleCharType as *const ()),
            ("GetConsoleCursorMode", GetConsoleCursorMode as *const ()),
            ("SetConsoleCursorMode", SetConsoleCursorMode as *const ()),
            ("WriteConsoleInputVDMW", WriteConsoleInputVDMW as *const ()),
            ("WriteConsoleInputVDMA", WriteConsoleInputVDMA as *const ()),
            (
                "SetConsoleCommandHistoryMode",
                SetConsoleCommandHistoryMode as *const (),
            ),
        ] {
            let e = crate::kernel32::EXPORTS
                .iter()
                .find(|e| e.name == name)
                .unwrap();
            assert_eq!(e.ptr.0, entry);
        }
    }
}
