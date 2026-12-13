//! Guest profile directories and private Unicode environment blocks.
//!
//! Adapted from Wine 12.0-rc2, dlls/userenv/userenv_main.c, userenv.spec
//! and dlls/userenv/tests/userenv.c. Copyright 2006 Mike McCormack for
//! CodeWeavers and 2008 Google (Lei Zhang).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::{memory, sysinfo};
use crate::types::{err::*, BOOL, FALSE, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPVOID, LPWSTR, TRUE};
use crate::{advapi32 as reg, heap, ntdll, process, strings, teb, Export, Ptr};
use std::collections::BTreeMap;
use std::ptr::{copy_nonoverlapping, null_mut};

mod shortcut;
mod profile;
// @exports LoadUserProfileA LoadUserProfileW UnloadUserProfile CreateAppContainerProfile
// @exports RegisterGPNotification UnregisterGPNotification GetAppliedGPOListW
// @exports EnterCriticalPolicySection LeaveCriticalPolicySection
pub use self::profile::*;


#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "#138", ptr: Ptr(shortcut::create as *const ()) },
    Export { name: "GetUserProfileDirectoryA", ptr: Ptr(reg::GetUserProfileDirectoryA as *const ()) },
    Export { name: "GetUserProfileDirectoryW", ptr: Ptr(reg::GetUserProfileDirectoryW as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[(138, "#138")];

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const HKU: HANDLE = 0x8000_0003usize as HANDLE;
const MACHINE_ENV: &str = r"System\CurrentControlSet\Control\Session Manager\Environment";
const PROFILE_LIST: &str = r"Software\Microsoft\Windows NT\CurrentVersion\ProfileList";
const CURRENT_PROCESS_TOKEN: HANDLE = (-4isize) as HANDLE;
const KEY_READ: u32 = 0x20019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const MAX_CHARS: usize = 32768;

fn fail(error: u32) -> BOOL {
    teb::set_last_error(error);
    FALSE
}

// Compare individual WCHARs as in RtlQueryEnvironmentVariable. Preserve the
// latest spelling for enumeration, including inherited drive entries (=C:).
#[derive(Default)]
struct Environment(BTreeMap<Vec<u16>, (String, String)>);

impl Environment {
    fn key(name: &str) -> Vec<u16> {
        name.encode_utf16()
            .map(|c| unsafe { ntdll::RtlUpcaseUnicodeChar(c) })
            .collect()
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .get(&Self::key(name))
            .map(|(_, value)| value.as_str())
    }

    fn set(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        if name.is_empty()
            || name.contains('\0')
            || name.chars().skip(1).any(|c| c == '=')
            || value.contains('\0')
        {
            return;
        }
        self.0.insert(Self::key(name), (name.to_owned(), value));
    }

    fn block(&self) -> Vec<u16> {
        let mut data = Vec::new();
        for (name, value) in self.0.values() {
            data.extend(name.encode_utf16());
            data.push(b'=' as u16);
            data.extend(value.encode_utf16());
            data.push(0);
        }
        data.push(0);
        data
    }

    // Query first so neither the ANSI nor wide API exposes a partial result.
    fn expand(&self, src: &[u16]) -> Result<Vec<u16>, u32> {
        let block = self.block();
        let mut required = 0;
        let expand = |dst, capacity, count| unsafe {
            ntdll::RtlExpandEnvironmentStrings(
                block.as_ptr(),
                src.as_ptr(),
                src.len(),
                dst,
                capacity,
                count,
            )
        };
        let status = expand(null_mut(), 0, &mut required);
        if status != ntdll::STATUS_BUFFER_TOO_SMALL || required == 0 {
            return Err(ERROR_INVALID_DATA);
        }
        if required > MAX_CHARS {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        let mut result = vec![0; required];
        let status = expand(result.as_mut_ptr(), result.len(), null_mut());
        if status != ntdll::STATUS_SUCCESS {
            return Err(unsafe { ntdll::RtlNtStatusToDosError(status) });
        }
        Ok(result)
    }
}

// Registry values are optional overlays. A fresh guest can have a complete
// Windows environment without populated Session Manager or ProfileList keys.
struct Key(HANDLE);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            reg::RegCloseKey(self.0);
        }
    }
}

impl Key {
    fn open(root: HANDLE, path: &str) -> Option<Self> {
        let mut key = null_mut();
        let status = unsafe {
            reg::RegOpenKeyExW(
                root,
                strings::to_wide_z(path).as_ptr(),
                0,
                KEY_READ,
                &mut key,
            )
        };
        (status == ERROR_SUCCESS).then(|| Self(key))
    }

    fn string(&self, name: &str, env: &Environment) -> Option<String> {
        let name = strings::to_wide_z(name);
        let query = |ty, data, size| unsafe {
            reg::RegQueryValueExW(self.0, name.as_ptr(), null_mut(), ty, data, size)
        };
        let (mut ty, mut bytes) = (0, 0);
        if query(&mut ty, null_mut(), &mut bytes) != ERROR_SUCCESS
            || !matches!(ty, REG_SZ | REG_EXPAND_SZ)
            || bytes as usize > MAX_CHARS * 2
            || bytes % 2 != 0
        {
            return None;
        }
        let mut units = vec![0u16; bytes as usize / 2];
        if query(&mut ty, units.as_mut_ptr().cast(), &mut bytes) != ERROR_SUCCESS || bytes % 2 != 0
        {
            return None;
        }
        units.truncate(bytes as usize / 2);
        if let Some(nul) = units.iter().position(|&c| c == 0) {
            units.truncate(nul);
        }
        match ty {
            REG_SZ => (),
            REG_EXPAND_SZ => {
                units = env.expand(&units).ok()?;
                units.pop();
            }
            _ => return None,
        }
        String::from_utf16(&units).ok().filter(|s| !s.is_empty())
    }

    fn overlay(&self, env: &mut Environment, keep_path: bool) {
        let (mut count, mut max_name) = (0, 0);
        let status = unsafe {
            reg::RegQueryInfoKeyW(
                self.0,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut count,
                &mut max_name,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return;
        }
        let mut buf = vec![0u16; (max_name as usize + 1).min(MAX_CHARS)];
        let mut names = Vec::new();
        for index in 0..count {
            let mut len = buf.len() as u32;
            let mut ty = 0;
            let status = unsafe {
                reg::RegEnumValueW(
                    self.0,
                    index,
                    buf.as_mut_ptr(),
                    &mut len,
                    null_mut(),
                    &mut ty,
                    null_mut(),
                    null_mut(),
                )
            };
            if status == ERROR_SUCCESS && matches!(ty, REG_SZ | REG_EXPAND_SZ) {
                names.push((ty, String::from_utf16_lossy(&buf[..len as usize])));
            }
        }
        // Plain values must be visible to later REG_EXPAND_SZ values.
        names.sort_by_key(|&(ty, _)| ty);
        for (_, name) in names {
            if name.is_empty()
                || name.contains('=')
                || name.eq_ignore_ascii_case("SystemDrive")
                || name.eq_ignore_ascii_case("SystemRoot")
            {
                continue;
            }
            let Some(mut value) = self.string(&name, env) else {
                continue;
            };
            if name.eq_ignore_ascii_case("Path") {
                if let Some(path) = env.get("Path").filter(|s| !s.is_empty()) {
                    if keep_path {
                        continue;
                    }
                    value = format!("{path};{value}");
                }
            }
            env.set(&name, value);
        }
    }
}

struct Profiles {
    root: String,
    default: String,
    all: String,
    public: String,
}

fn child(dir: &str, name: &str) -> String {
    format!(r"{}\{name}", dir.trim_end_matches('\\'))
}

impl Profiles {
    fn load(env: &Environment) -> Self {
        Self::from_key(env, Key::open(HKLM, PROFILE_LIST).as_ref())
    }

    fn from_key(env: &Environment, key: Option<&Key>) -> Self {
        let read = |name: &str| key?.string(name, env);
        let drive = env.get("SystemDrive").unwrap_or("C:");
        let root = read("ProfilesDirectory").unwrap_or_else(|| child(drive, "users"));
        let legacy = |name: &str| read(name).map(|s| child(&root, &s));
        let default = read("Default")
            .or_else(|| legacy("DefaultUserProfile"))
            .unwrap_or_else(|| child(&root, "Default"));
        let public = read("Public").unwrap_or_else(|| child(&root, "Public"));
        let all = read("ProgramData")
            .or_else(|| legacy("AllUsersProfile"))
            .or_else(|| env.get("ALLUSERSPROFILE").map(str::to_owned))
            .unwrap_or_else(|| child(drive, "ProgramData"));
        Self {
            root,
            default,
            all,
            public,
        }
    }
}

fn machine_environment(inherit: bool) -> Environment {
    let mut env = Environment::default();
    if inherit {
        for (name, value) in process::env_vars() {
            env.set(&name, value);
        }
    }
    let keep_path = env.get("Path").is_some();
    let initial = process::initial_env_vars();
    let initial_value = |name: &str| {
        initial
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    let machine = Key::open(HKLM, MACHINE_ENV);
    // Wine gives the live guest SystemDrive and SystemRoot priority. For
    // non-inherited blocks no arbitrary process or launcher extras are copied.
    for (name, fallback) in [("SystemDrive", "C:"), ("SystemRoot", r"C:\Windows")] {
        let value = process::get_env(name)
            .filter(|s| !s.is_empty())
            .or_else(|| machine.as_ref()?.string(name, &env))
            .or_else(|| initial_value(name))
            .unwrap_or_else(|| fallback.to_owned());
        env.set(name, value);
    }
    let drive = env.get("SystemDrive").unwrap_or("C:").to_owned();
    let root = env.get("SystemRoot").unwrap_or(r"C:\Windows").to_owned();
    let mut info = unsafe { std::mem::zeroed() };
    sysinfo::fill_system_info(&mut info);
    env.set(
        "NUMBER_OF_PROCESSORS",
        info.dwNumberOfProcessors.to_string(),
    );
    env.set("PROCESSOR_LEVEL", info.wProcessorLevel.to_string());
    env.set(
        "PROCESSOR_REVISION",
        format!("{:04x}", info.wProcessorRevision),
    );
    if let Some(cpu) = Key::open(HKLM, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") {
        if let (Some(id), Some(vendor)) = (
            cpu.string("Identifier", &env),
            cpu.string("VendorIdentifier", &env),
        ) {
            env.set("PROCESSOR_IDENTIFIER", format!("{id}, {vendor}"));
        }
    }
    for (name, value) in [
        ("OS", "Windows_NT".to_owned()),
        ("PROCESSOR_ARCHITECTURE", "AMD64".to_owned()),
        ("ComSpec", child(&root, r"system32\cmd.exe")),
        ("windir", root.clone()),
        ("PATHEXT", ".COM;.EXE;.BAT;.CMD".to_owned()),
        ("ALLUSERSPROFILE", child(&drive, "ProgramData")),
    ] {
        env.set(name, initial_value(name).unwrap_or(value));
    }
    for name in ["TEMP", "TMP"] {
        if env.get(name).is_none() {
            env.set(name, child(&root, "Temp"));
        }
    }
    if let Some(key) = machine {
        key.overlay(&mut env, keep_path);
        for sub in ["Environment", "Volatile Environment"] {
            if let Some(subkey) = Key::open(key.0, sub) {
                subkey.overlay(&mut env, keep_path);
            }
        }
    }
    if env.get("Path").is_none() {
        env.set(
            "Path",
            initial_value("Path").unwrap_or_else(|| format!(r"{root}\system32;{root}")),
        );
    }
    env.set("COMPUTERNAME", crate::config::app_config().computer_name);
    let version = Key::open(HKLM, r"Software\Microsoft\Windows\CurrentVersion");
    for (value, name, fallback, alias) in [
        (
            "ProgramFilesDir",
            "ProgramFiles",
            "Program Files",
            Some("ProgramW6432"),
        ),
        (
            "ProgramFilesDir (x86)",
            "ProgramFiles(x86)",
            "Program Files (x86)",
            None,
        ),
        (
            "CommonFilesDir",
            "CommonProgramFiles",
            r"Program Files\Common Files",
            Some("CommonProgramW6432"),
        ),
        (
            "CommonFilesDir (x86)",
            "CommonProgramFiles(x86)",
            r"Program Files (x86)\Common Files",
            None,
        ),
    ] {
        let dir = version
            .as_ref()
            .and_then(|key| key.string(value, &env))
            .or_else(|| initial_value(name))
            .unwrap_or_else(|| child(&drive, fallback));
        if let Some(alias) = alias {
            env.set(alias, &dir);
        }
        env.set(name, dir);
    }
    env
}

unsafe fn user_profile(token: HANDLE) -> Result<String, u32> {
    let mut dir = vec![0u16; 260];
    let mut len = dir.len() as u32;
    if reg::GetUserProfileDirectoryW(token, dir.as_mut_ptr(), &mut len) == FALSE {
        if teb::last_error() != ERROR_INSUFFICIENT_BUFFER || len as usize > MAX_CHARS {
            return Err(teb::last_error());
        }
        dir.resize(len as usize, 0);
        if reg::GetUserProfileDirectoryW(token, dir.as_mut_ptr(), &mut len) == FALSE {
            return Err(teb::last_error());
        }
    }
    Ok(String::from_utf16_lossy(&dir[..len as usize - 1]))
}

unsafe fn token_sid(token: HANDLE) -> Result<String, u32> {
    // Win64 TOKEN_USER plus SECURITY_MAX_SID_SIZE. The token service checks
    // TOKEN_QUERY and returns a pointer into this caller-owned buffer.
    let mut user = [0u8; 16 + 68];
    let mut len = 0;
    if reg::GetTokenInformation(token, 1, user.as_mut_ptr(), user.len() as u32, &mut len) == FALSE {
        return Err(teb::last_error());
    }
    let sid = user.as_ptr().cast::<*const u8>().read_unaligned();
    let mut text = null_mut();
    if reg::ConvertSidToStringSidW(sid, &mut text) == FALSE {
        return Err(teb::last_error());
    }
    let result = strings::from_wide(text);
    heap::free(text.cast());
    Ok(result)
}

unsafe fn environment(token: HANDLE, inherit: bool) -> Result<Environment, u32> {
    let user = if token.is_null() {
        None
    } else {
        Some((token_sid(token)?, user_profile(token)?))
    };
    let mut env = machine_environment(inherit);
    let dirs = Profiles::load(&env);
    env.set("ALLUSERSPROFILE", &dirs.all);
    env.set("ProgramData", dirs.all);
    env.set("PUBLIC", dirs.public);
    let hive = if let Some((sid, dir)) = user {
        let name = process::get_env("USERNAME")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| dir.rsplit('\\').next().unwrap_or_default().to_owned());
        env.set("USERNAME", name);
        env.set("USERPROFILE", &dir);
        if dir.as_bytes().get(1) == Some(&b':') {
            env.set("HOMEDRIVE", &dir[..2]);
            env.set("HOMEPATH", &dir[2..]);
        }
        let local = child(&dir, r"AppData\Local");
        for (name, path) in [
            ("APPDATA", child(&dir, r"AppData\Roaming")),
            ("LOCALAPPDATA", local.clone()),
            ("TEMP", child(&local, "Temp")),
            ("TMP", child(&local, "Temp")),
        ] {
            if !inherit || process::get_env(name).is_none() {
                env.set(name, path);
            }
        }
        sid
    } else {
        env.set("USERPROFILE", dirs.default);
        ".Default".to_owned()
    };

    // The guest exposes HKCU separately from HKU. Prefer a loaded SID key,
    // and consult HKCU only for the runtime's single authenticated identity.
    for sub in ["Environment", "Volatile Environment"] {
        let key = Key::open(HKU, &child(&hive, sub)).or_else(|| {
            if token.is_null() {
                None
            } else {
                Key::open(HKCU, sub)
            }
        });
        if let Some(key) = key {
            key.overlay(&mut env, inherit);
        }
    }
    Ok(env)
}

pub unsafe extern "win64" fn CreateEnvironmentBlock(
    out: *mut LPVOID,
    token: HANDLE,
    inherit: BOOL,
) -> BOOL {
    if out.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(out as usize, std::mem::size_of::<LPVOID>(), true) {
        return fail(ERROR_NOACCESS);
    }
    let env = match environment(token, inherit != FALSE) {
        Ok(env) => env,
        Err(error) => return fail(error),
    };
    let block = env.block();
    let ptr = heap::alloc(std::mem::size_of_val(block.as_slice()), false);
    if ptr.is_null() {
        return fail(ERROR_NOT_ENOUGH_MEMORY);
    }
    copy_nonoverlapping(block.as_ptr(), ptr.cast::<u16>(), block.len());
    if memory::write_guest_io_bytes(out.cast(), &(ptr as usize).to_le_bytes()).is_err() {
        heap::free(ptr);
        return fail(ERROR_NOACCESS);
    }
    TRUE
}

pub unsafe extern "win64" fn DestroyEnvironmentBlock(block: LPVOID) -> BOOL {
    if block.is_null() || ntdll::RtlDestroyEnvironment(block.cast()) != ntdll::STATUS_SUCCESS {
        return fail(ERROR_INVALID_PARAMETER);
    }
    TRUE
}

unsafe fn copy_z<T: Copy>(dst: *mut T, capacity: u32, text: &[T]) -> BOOL {
    if dst.is_null() || (capacity as usize) < text.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER);
    }
    // Only byte and UTF-16 buffers constructed in this module reach here.
    // Copy the complete string including its terminator in one operation.
    let data = std::slice::from_raw_parts(text.as_ptr().cast(), std::mem::size_of_val(text));
    if !memory::guest_io_accessible(dst as usize, data.len(), true)
        || memory::write_guest_io_bytes(dst.cast(), data).is_err()
    {
        return fail(ERROR_NOACCESS);
    }
    TRUE
}

// Wine expands against the live process. Keep guest process variables and
// apply the selected guest user's registry values. Never read the host env.
unsafe fn expand_for_user(token: HANDLE, input: &[u16]) -> Result<Vec<u16>, u32> {
    let token = if token.is_null() {
        CURRENT_PROCESS_TOKEN
    } else {
        token
    };
    environment(token, true)?.expand(input)
}

pub unsafe extern "win64" fn ExpandEnvironmentStringsForUserW(
    token: HANDLE,
    src: LPCWSTR,
    dst: LPWSTR,
    size: u32,
) -> BOOL {
    if src.is_null() || dst.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let input = match memory::read_terminated_bytes::<2>(src as usize, MAX_CHARS) {
        Ok(bytes) => bytes.chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect::<Vec<_>>(),
        Err(error) => return fail(error),
    };
    match expand_for_user(token, &input) {
        Ok(text) => copy_z(dst, size, &text),
        Err(error) => fail(error),
    }
}

pub unsafe extern "win64" fn ExpandEnvironmentStringsForUserA(
    token: HANDLE,
    src: LPCSTR,
    dst: LPSTR,
    size: u32,
) -> BOOL {
    if src.is_null() || dst.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let input = match memory::read_terminated_text(src as usize, false, MAX_CHARS) {
        Ok(input) => input,
        Err(error) => return fail(error),
    };
    match expand_for_user(token, &strings::to_wide(&input)) {
        Ok(text) => copy_z(dst, size, String::from_utf16_lossy(&text).as_bytes()),
        Err(error) => fail(error),
    }
}

enum Directory {
    Root,
    Default,
    AllUsers,
}

impl Directory {
    unsafe fn write(self, dst: LPSTR, size: *mut u32, wide: bool) -> BOOL {
        if size.is_null() || (!wide && matches!(self, Self::Root) && dst.is_null()) {
            return fail(ERROR_INVALID_PARAMETER);
        }
        let mut raw = [0u8; 4];
        if !memory::guest_io_accessible(size as usize, 4, true)
            || (!dst.is_null()
                && (!memory::guest_io_accessible(size as usize, 4, false)
                    || memory::read_guest_io_bytes(size.cast(), &mut raw).is_err()))
        {
            return fail(ERROR_NOACCESS);
        }
        let dirs = Profiles::load(&machine_environment(true));
        let value = match self {
            Self::Root => dirs.root,
            Self::Default => dirs.default,
            Self::AllUsers => dirs.all,
        };
        // Include the terminator in the required capacity. Old userenv
        // versions can write one past the end on an exact-length buffer.
        let capacity = u32::from_le_bytes(raw);
        let needed = if wide { value.encode_utf16().count() } else { value.len() } + 1;
        let len = needed * if wide { 2 } else { 1 };
        if ((capacity as usize) >= needed && !memory::guest_io_accessible(dst as usize, len, true))
            || memory::write_guest_io_bytes(size.cast(), &(needed as u32).to_le_bytes()).is_err()
        {
            return fail(ERROR_NOACCESS);
        }
        if wide {
            let text = strings::to_wide_z(&value);
            copy_z(dst.cast(), capacity, &text)
        } else {
            let mut text = value.into_bytes();
            text.push(0);
            copy_z(dst, capacity, &text)
        }
    }
}

pub unsafe extern "win64" fn GetProfilesDirectoryA(dst: LPSTR, size: *mut u32) -> BOOL {
    Directory::Root.write(dst, size, false)
}

pub unsafe extern "win64" fn GetProfilesDirectoryW(dst: LPWSTR, size: *mut u32) -> BOOL {
    Directory::Root.write(dst.cast(), size, true)
}

pub unsafe extern "win64" fn GetDefaultUserProfileDirectoryA(dst: LPSTR, size: *mut u32) -> BOOL {
    Directory::Default.write(dst, size, false)
}

pub unsafe extern "win64" fn GetDefaultUserProfileDirectoryW(dst: LPWSTR, size: *mut u32) -> BOOL {
    Directory::Default.write(dst.cast(), size, true)
}

pub unsafe extern "win64" fn GetAllUsersProfileDirectoryA(dst: LPSTR, size: *mut u32) -> BOOL {
    Directory::AllUsers.write(dst, size, false)
}

pub unsafe extern "win64" fn GetAllUsersProfileDirectoryW(dst: LPWSTR, size: *mut u32) -> BOOL {
    Directory::AllUsers.write(dst.cast(), size, true)
}

pub unsafe extern "win64" fn GetProfileType(flags: *mut u32) -> BOOL {
    if flags.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let dir = match user_profile(CURRENT_PROCESS_TOKEN) {
        Ok(profile) => profile,
        Err(error) => return fail(error),
    };
    // The guest token model has a persistent local profile. It does not
    // model domain roaming, mandatory profiles, or temporary logons.
    if !matches!(dir.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..]) {
        return fail(ERROR_NOT_SUPPORTED);
    }
    if !memory::guest_io_accessible(flags as usize, 4, true)
        || memory::write_guest_io_bytes(flags.cast(), &[0; 4]).is_err()
    {
        return fail(ERROR_NOACCESS);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{handles, strings::to_wide_z};
    mod buffers;

    struct GuestVar(&'static str, Option<String>);

    impl GuestVar {
        fn set(name: &'static str, value: &str) -> Self {
            let old = process::get_env(name);
            process::set_env(name, Some(value));
            Self(name, old)
        }
    }

    impl Drop for GuestVar {
        fn drop(&mut self) {
            process::set_env(self.0, self.1.as_deref());
        }
    }

    fn odd<T>(buf: &mut [u8]) -> *mut T {
        assert!(buf.len() >= std::mem::size_of::<T>() + 3);
        let off = 1 + (buf.as_ptr() as usize & 1);
        buf[off..].as_mut_ptr().cast()
    }

    unsafe fn snapshot(block: LPVOID) -> Environment {
        let len = heap::size(block).unwrap() / 2;
        let raw = strings::read_wide_slice(block.cast(), len);
        assert!(raw.ends_with(&[0, 0]));
        let mut result = Environment::default();
        for row in raw[..len - 2].split(|&c| c == 0) {
            let sep = row.iter().skip(1).position(|&c| c == b'=' as u16).unwrap() + 1;
            let name = String::from_utf16(&row[..sep]).unwrap();
            let value = String::from_utf16(&row[sep + 1..]).unwrap();
            assert!(result.get(&name).is_none());
            result.set(&name, value);
        }
        assert!(
            result.block() == raw,
            "environment must be case-insensitively sorted"
        );
        result
    }

    #[test]
    fn dll_exports_only_its_profile_and_environment_surface() {
        for (name, target) in [
            (
                "GetUserProfileDirectoryA",
                reg::GetUserProfileDirectoryA as *const (),
            ),
            (
                "GetUserProfileDirectoryW",
                reg::GetUserProfileDirectoryW as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("userenv.dll", name), Some(target));
        }
        macro_rules! check {
            ($($name:ident),+ $(,)?) => {
                $(assert_eq!(crate::lookup("userenv.dll", stringify!($name)), Some($name as *const ()));)+
            }
        }
        check!(
            CreateEnvironmentBlock,
            DestroyEnvironmentBlock,
            ExpandEnvironmentStringsForUserA,
            ExpandEnvironmentStringsForUserW,
            GetAllUsersProfileDirectoryA,
            GetAllUsersProfileDirectoryW,
            GetDefaultUserProfileDirectoryA,
            GetDefaultUserProfileDirectoryW,
            GetProfilesDirectoryA,
            GetProfilesDirectoryW,
            GetProfileType,
            LoadUserProfileA,
            LoadUserProfileW,
            UnloadUserProfile,
            RegisterGPNotification,
            UnregisterGPNotification,
            EnterCriticalPolicySection,
            LeaveCriticalPolicySection,
            GetAppliedGPOListW,
            CreateAppContainerProfile,
        );
        assert_eq!(
            crate::lookup(
                "ext-ms-win-profile-extender-l1-1-0.dll",
                "GetUserProfileDirectoryW"
            ),
            Some(reg::GetUserProfileDirectoryW as *const ())
        );
        for name in ["OpenProcessToken", "RegOpenKeyExW"] {
            assert!(crate::lookup("userenv.dll", name).is_none());
        }
        assert!(crate::lookup_ordinal("userenv.dll", 138).is_some());
        assert!(crate::lookup("userenv.dll", "#138").is_none());
        assert!(crate::lookup("userenv.dll", "USERENV_138").is_none());
    }

    #[test]
    fn private_blocks_reflect_guest_inheritance_and_the_selected_profile() {
        let _extra = GuestVar::set("WineUserenv_TestExtra", "only when inherited");
        let _root = GuestVar::set("SystemRoot", r"G:\GuestWindows");
        let _data = GuestVar::set("ProgramData", r"Q:\overwritten");
        let _profile = GuestVar::set("USERPROFILE", r"C:\users\Guest Ω");
        let _name = GuestVar::set("USERNAME", "Guest Ω");
        let _drive = GuestVar::set("=C:", r"C:\games");
        unsafe {
            let mut token = null_mut();
            assert_eq!(
                reg::OpenProcessToken(handles::CURRENT_PROCESS, 0x000a, &mut token),
                TRUE
            );
            for selected in [null_mut(), token] {
                for inherit in [FALSE, TRUE] {
                    let mut holder = [0xa5; 12];
                    let out = odd::<LPVOID>(&mut holder);
                    assert_eq!(CreateEnvironmentBlock(out, selected, inherit), TRUE);
                    let block = out.read_unaligned();
                    assert_eq!((holder[0], holder[11]), (0xa5, 0xa5));
                    let env = snapshot(block);
                    assert_eq!(DestroyEnvironmentBlock(block), TRUE);
                    assert_eq!(env.get("SystemRoot"), Some(r"G:\GuestWindows"));
                    assert_ne!(env.get("ProgramData"), Some(r"Q:\overwritten"));
                    assert_eq!(env.get("ProgramData"), env.get("ALLUSERSPROFILE"));
                    assert_eq!(env.get("WineUserenv_TestExtra").is_some(), inherit != FALSE);
                    assert_eq!(env.get("=C:").is_some(), inherit != FALSE);
                    for key in [
                        "ComSpec",
                        "COMPUTERNAME",
                        "NUMBER_OF_PROCESSORS",
                        "OS",
                        "PROCESSOR_ARCHITECTURE",
                        "PROCESSOR_IDENTIFIER",
                        "PROCESSOR_LEVEL",
                        "PROCESSOR_REVISION",
                        "SystemDrive",
                        "windir",
                        "TEMP",
                        "TMP",
                        "PATH",
                        "ProgramData",
                        "USERPROFILE",
                        "ProgramFiles",
                        "CommonProgramFiles",
                        "ProgramFiles(x86)",
                        "CommonProgramFiles(x86)",
                        "ProgramW6432",
                        "CommonProgramW6432",
                    ] {
                        assert!(env.get(key).is_some_and(|v| !v.is_empty()), "missing {key}");
                    }
                    if !selected.is_null() {
                        assert_eq!(env.get("USERNAME"), Some("Guest Ω"));
                        assert_eq!(env.get("USERPROFILE"), Some(r"C:\users\Guest Ω"));
                    } else if inherit == FALSE {
                        assert!(env.get("USERNAME").is_none());
                        assert!(env.get("APPDATA").is_none());
                        assert_ne!(env.get("USERPROFILE"), Some(r"C:\users\Guest Ω"));
                    }
                }
            }
            assert!(handles::close(token));
        }
    }

    #[test]
    fn private_blocks_can_be_resized_by_ntdll_without_changing_the_process() {
        fn counted(units: &mut [u16]) -> ntdll::UNICODE_STRING {
            let bytes = (units.len() * 2) as u16;
            ntdll::UNICODE_STRING {
                len: bytes,
                max: bytes,
                buf: units.as_mut_ptr(),
            }
        }
        let key = "WineUserenv_PrivateBlockEdit";
        let before = process::get_env(key);
        let mut name = strings::to_wide(key);
        let mut value = strings::to_wide("private");
        unsafe {
            let mut raw = null_mut();
            assert_eq!(CreateEnvironmentBlock(&mut raw, null_mut(), FALSE), TRUE);
            let mut block = raw.cast::<u16>();
            assert_eq!(
                ntdll::RtlSetEnvironmentVariable(
                    &mut block,
                    &counted(&mut name),
                    &counted(&mut value)
                ),
                ntdll::STATUS_SUCCESS
            );
            let mut output = [0xa5a5; 8];
            let mut len = 0;
            assert_eq!(
                ntdll::RtlQueryEnvironmentVariable(
                    block,
                    name.as_ptr(),
                    name.len(),
                    output.as_mut_ptr(),
                    output.len(),
                    &mut len
                ),
                ntdll::STATUS_SUCCESS
            );
            assert_eq!(&output[..len], value);
            assert_eq!(output[len], 0);
            assert_eq!(DestroyEnvironmentBlock(block.cast()), TRUE);
        }
        assert_eq!(process::get_env(key), before);
    }

    #[test]
    fn invalid_or_unqueryable_tokens_leave_outputs_untouched() {
        unsafe {
            assert_eq!(CreateEnvironmentBlock(null_mut(), null_mut(), TRUE), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(DestroyEnvironmentBlock(null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            let mut restricted = null_mut();
            assert_eq!(
                reg::OpenProcessToken(handles::CURRENT_PROCESS, 0x10, &mut restricted),
                TRUE
            );
            for (token, error) in [
                (restricted, ERROR_ACCESS_DENIED),
                (handles::CURRENT_PROCESS, ERROR_INVALID_HANDLE),
            ] {
                let mut block = 0x1234usize as LPVOID;
                assert_eq!(CreateEnvironmentBlock(&mut block, token, TRUE), FALSE);
                assert_eq!(teb::last_error(), error);
                assert_eq!(block as usize, 0x1234);
                let mut bytes = [0xa5; 8];
                assert_eq!(
                    ExpandEnvironmentStringsForUserA(
                        token,
                        c"x".as_ptr().cast(),
                        bytes.as_mut_ptr(),
                        8
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), error);
                assert_eq!(bytes, [0xa5; 8]);
            }
            assert!(handles::close(restricted));
        }
    }

    #[test]
    fn expansion_is_case_insensitive_nonrecursive_and_safe_for_odd_in_place_buffers() {
        let _extra = GuestVar::set("WineUserenv_Word", "%SystemDrive% ✓");
        let src = "a%wineuserenv_word%:%WineUserenv_Absent%";
        let expanded = "a%SystemDrive% ✓:%WineUserenv_Absent%";
        unsafe {
            let mut buf = [0xa5; 200];
            let dst = odd::<u16>(&mut buf);
            strings::write_wide_z(dst, 98, src);
            let before = buf;
            let need = expanded.encode_utf16().count() as u32 + 1;
            assert_eq!(
                ExpandEnvironmentStringsForUserW(null_mut(), dst, dst, need - 1),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(buf, before);
            assert_eq!(
                ExpandEnvironmentStringsForUserW(null_mut(), dst, dst, need),
                TRUE
            );
            assert_eq!(strings::from_wide(dst), expanded);
            assert_eq!((buf[0], buf[199]), (0xa5, 0xa5));

            let ansi = std::ffi::CString::new(src).unwrap();
            let mut bytes = [0xa5; 100];
            let need = expanded.len() as u32 + 1;
            assert_eq!(
                ExpandEnvironmentStringsForUserA(
                    CURRENT_PROCESS_TOKEN,
                    ansi.as_ptr().cast(),
                    bytes.as_mut_ptr(),
                    need - 1
                ),
                FALSE
            );
            assert_eq!(bytes, [0xa5; 100]);
            assert_eq!(
                ExpandEnvironmentStringsForUserA(
                    CURRENT_PROCESS_TOKEN,
                    ansi.as_ptr().cast(),
                    bytes.as_mut_ptr(),
                    need
                ),
                TRUE
            );
            assert_eq!(strings::from_ansi(bytes.as_ptr()), expanded);
            assert_eq!(bytes[need as usize], 0xa5);
            assert_eq!(
                ExpandEnvironmentStringsForUserW(null_mut(), std::ptr::null(), dst, 10),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn registry_overlay_expands_plain_values_first_and_honors_path_policy() {
        struct Cleanup(Vec<u16>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe {
                    reg::RegDeleteKeyW(HKCU, self.0.as_ptr());
                }
            }
        }
        unsafe {
            let sub = to_wide_z("WineUserenv_OverlayTest");
            let mut raw = null_mut();
            let mut disposition = 0;
            assert_eq!(
                reg::RegCreateKeyExW(
                    HKCU,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x2001f,
                    null_mut(),
                    &mut raw,
                    &mut disposition
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disposition, 1);
            let _cleanup = Cleanup(sub);
            let key = Key(raw);
            for (name, ty, value) in [
                ("SystemDrive", REG_SZ, "Q:"),
                ("A", REG_EXPAND_SZ, r"%z%\child"),
                ("Z", REG_SZ, r"G:\parent"),
                ("Path", REG_EXPAND_SZ, r"%systemdrive%\tool"),
                ("Ignored", 3, "binary"),
                (
                    "ProfilesDirectory",
                    REG_EXPAND_SZ,
                    r"%SystemDrive%\Profiles Ω",
                ),
                ("DefaultUserProfile", REG_SZ, "Guest Default"),
                ("ProgramData", REG_EXPAND_SZ, r"%SystemDrive%\Shared"),
            ] {
                let data = to_wide_z(value);
                assert_eq!(
                    reg::RegSetValueExW(
                        key.0,
                        to_wide_z(name).as_ptr(),
                        0,
                        ty,
                        data.as_ptr().cast(),
                        (data.len() * 2) as u32
                    ),
                    ERROR_SUCCESS
                );
            }
            let mut env = Environment::default();
            env.set("SystemDrive", "G:");
            env.set("PATH", r"G:\bin");
            key.overlay(&mut env, true);
            assert_eq!(env.get("Path"), Some(r"G:\bin"));
            key.overlay(&mut env, false);
            assert_eq!(env.get("Path"), Some(r"G:\bin;G:\tool"));
            assert_eq!(env.get("A"), Some(r"G:\parent\child"));
            assert!(env.get("Ignored").is_none());
            let dirs = Profiles::from_key(&env, Some(&key));
            assert_eq!(dirs.default, r"G:\Profiles Ω\Guest Default");
            assert_eq!(dirs.all, r"G:\Shared");
        }
    }

    #[test]
    fn profile_directory_sizes_include_nul_and_preserve_short_odd_buffers() {
        unsafe {
            let mut size_storage = [0xa5; 8];
            let size = odd::<u32>(&mut size_storage);
            let funcs = [
                (
                    GetProfilesDirectoryA as unsafe extern "win64" fn(LPSTR, *mut u32) -> BOOL,
                    GetProfilesDirectoryW as unsafe extern "win64" fn(LPWSTR, *mut u32) -> BOOL,
                ),
                (
                    GetDefaultUserProfileDirectoryA,
                    GetDefaultUserProfileDirectoryW,
                ),
                (GetAllUsersProfileDirectoryA, GetAllUsersProfileDirectoryW),
            ];
            for (ansi, wide) in funcs {
                size.write_unaligned(0);
                assert_eq!(wide(null_mut(), size), FALSE);
                assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
                let need = size.read_unaligned();
                assert!(need > 1);
                let mut bytes = vec![0xa5; 2 * need as usize + 3];
                let dst = odd::<u16>(&mut bytes);
                size.write_unaligned(need - 1);
                assert_eq!(wide(dst, size), FALSE);
                assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(size.read_unaligned(), need);
                assert!(bytes.iter().all(|&b| b == 0xa5));
                assert_eq!(wide(dst, size), TRUE);
                let dir = strings::from_wide(dst);
                assert_eq!(dir.encode_utf16().count() + 1, need as usize);
                assert_eq!((bytes[0], *bytes.last().unwrap()), (0xa5, 0xa5));
                let mut buf = vec![0xa5; dir.len() + 2];
                size.write_unaligned(dir.len() as u32);
                assert_eq!(ansi(buf.as_mut_ptr(), size), FALSE);
                assert_eq!(size.read_unaligned() as usize, dir.len() + 1);
                assert!(buf.iter().all(|&b| b == 0xa5));
                assert_eq!(ansi(buf.as_mut_ptr(), size), TRUE);
                assert_eq!(strings::from_ansi(buf.as_ptr()), dir);
                assert_eq!(*buf.last().unwrap(), 0xa5);
                assert_eq!(wide(dst, null_mut()), FALSE);
                assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
            }
            assert_eq!((size_storage[0], size_storage[7]), (0xa5, 0xa5));
            assert_eq!(GetProfilesDirectoryA(null_mut(), size), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn local_profile_type_rejects_unsupported_network_profile() {
        unsafe {
            let mut bytes = [0xa5; 8];
            let flags = odd::<u32>(&mut bytes);
            let _local = GuestVar::set("USERPROFILE", r"C:\users\Guest");
            assert_eq!(GetProfileType(flags), TRUE);
            assert_eq!(flags.read_unaligned(), 0);
            assert_eq!((bytes[0], bytes[7]), (0xa5, 0xa5));
            let _network = GuestVar::set("USERPROFILE", r"\\guest\share\user");
            flags.write_unaligned(123);
            assert_eq!(GetProfileType(flags), FALSE);
            assert_eq!(teb::last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(flags.read_unaligned(), 123);
            assert_eq!(GetProfileType(null_mut()), FALSE);
            assert_eq!(teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }
}
