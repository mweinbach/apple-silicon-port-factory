//! Framework CLR version selection and legacy host binding. Adapted from
//! Wine 12.0-rc2 dlls/mscoree/{mscoree_main.c,metahost.c,config.c,assembly.c,
//! corruntimehost.c,tests/mscoree.c}. Copyright 2006 Paul Chitescu,
//! 2008 James Hawkins, 2008 Alistair Leslie-Hughes, 2010 Vincent Povirk
//! for CodeWeavers, 2010 Louis Lenders, 2011 André Hentschel.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::{
    get_clr_runtime_host_instance, get_cor_runtime_host_instance, guid_eq, CreateConfigStream,
    CLSID_COR_RUNTIME_HOST, IID_ICLR_RUNTIME_HOST, IID_ICOR_RUNTIME_HOST, IID_IUNKNOWN,
};
use crate::com::{com_call_slot, guid, ComPtr};
use crate::kernel32::{
    file::{CreateFileMappingW, CreateFileW, GetFileSizeEx, MapViewOfFile, UnmapViewOfFile},
    memory::PAGE_READONLY,
    threads::CloseHandle,
};
use crate::misc::{clr, xmllite::CreateXmlReader};
use crate::strings::{from_wide, from_wide_opt, to_wide_z};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const CLR_E_SHIM_RUNTIME: HRESULT = 0x8013_1700u32 as i32;
const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;
const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007au32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const RUNTIME_INFO_UPGRADE_VERSION: u32 = 1;
const STARTUP_LOADER_SAFEMODE: u32 = 0x10;
const CLSID_CLR_RUNTIME_HOST: [u8; 16] = guid("90f1a06e-7712-4762-86b5-7a5eba6bdb02").to_bytes();

const CLSID_CLR_METAHOST: [u8; 16] = guid("9280188d-0e8e-4867-b30c-7fa83884e8de").to_bytes();
const IID_ICLR_METAHOST: [u8; 16] = guid("d332db9e-b9b3-4125-8207-a14884f53216").to_bytes();

// Wine forwards this export to CLRCreateInstance. Restrict the forward to
// the implemented class and interfaces before exposing the COM singleton.
pub unsafe extern "win64" fn CreateInterface(
    class: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if class.is_null() || iid.is_null() {
        return E_POINTER;
    }
    if !guid_eq(class, &CLSID_CLR_METAHOST) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if !guid_eq(iid, &IID_ICLR_METAHOST) && !guid_eq(iid, &IID_IUNKNOWN) {
        return E_NOINTERFACE;
    }
    super::CLRCreateInstance(class, iid, out)
}

pub(super) struct ReadHandle(pub(super) HANDLE);

impl ReadHandle {
    pub(super) unsafe fn open(filename: LPCWSTR) -> Result<Self, u32> {
        const GENERIC_READ: u32 = 0x8000_0000;
        const FILE_SHARE_READ: u32 = 1;
        const OPEN_EXISTING: u32 = 3;
        let h = CreateFileW(
            filename,
            GENERIC_READ,
            FILE_SHARE_READ,
            null_mut(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(crate::teb::last_error());
        }
        Ok(Self(h))
    }
}

impl Drop for ReadHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub(super) fn file_error(code: u32) -> HRESULT {
    if code == 0 {
        E_FAIL
    } else {
        (0x8007_0000 | (code & 0xffff)) as i32
    }
}

// Read through the guest filesystem so drive mounts and sharing violations
// apply. A read-only view avoids a second copy of a potentially large PE.
unsafe fn file_version(name: LPCWSTR) -> Result<String, HRESULT> {
    const FILE_MAP_READ: u32 = 4;
    let file = ReadHandle::open(name).map_err(file_error)?;
    let mut len = 0;
    if GetFileSizeEx(file.0, &mut len) == FALSE {
        return Err(file_error(crate::teb::last_error()));
    }
    if len <= 0 {
        return Err(E_FAIL);
    }
    let mapping = CreateFileMappingW(file.0, null_mut(), PAGE_READONLY, 0, 0, null());
    if mapping.is_null() {
        return Err(file_error(crate::teb::last_error()));
    }
    let section = ReadHandle(mapping);
    let view = MapViewOfFile(section.0, FILE_MAP_READ, 0, 0, len as usize);
    if view.is_null() {
        return Err(file_error(crate::teb::last_error()));
    }
    let bytes = std::slice::from_raw_parts(view.cast::<u8>(), len as usize);
    let result = clr::metadata::read_assembly_version_from_bytes(bytes).map_err(|_| E_FAIL);
    UnmapViewOfFile(view);
    result
}

// The size includes the NUL. Null destinations are sizing requests even if
// the caller omits the optional count in GetRequestedRuntimeInfo.
unsafe fn output(s: &str, buffer: LPWSTR, cap: u32, count: *mut u32) -> HRESULT {
    let wide = to_wide_z(s);
    if !count.is_null() {
        count.write_unaligned(wide.len() as u32);
    }
    if !buffer.is_null() {
        if (cap as usize) < wide.len() {
            return E_NOT_SUFFICIENT_BUFFER;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), buffer.cast(), wide.len() * 2);
    }
    S_OK
}

pub unsafe extern "win64" fn GetFileVersion(
    file: LPCWSTR,
    buffer: LPWSTR,
    cap: u32,
    count: *mut u32,
) -> HRESULT {
    if file.is_null() || count.is_null() {
        return E_POINTER;
    }
    count.write_unaligned(cap);
    match file_version(file) {
        Ok(version) => output(&version, buffer, cap, count),
        Err(hr) => hr,
    }
}

type Version = [u32; 3];

pub(super) fn parse_version(value: &str) -> Option<Version> {
    let mut version = [0; 3];
    let components = value.strip_prefix(['v', 'V'])?.split('.');
    for (i, component) in components.enumerate() {
        if !component.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *version.get_mut(i)? = component.parse().ok()?;
    }
    Some(version)
}

// LoadLibraryShim searches the requested Framework directory, never
// System32 or the calling executable's directory. Keep both components
// relative to that installation. A path in either parameter would bypass
// this restriction.
fn shim_path(name: &str, requested: Option<&str>) -> Option<String> {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
        || crate::path::device_name(name).is_some()
    {
        return None;
    }
    let extension = match name.rsplit_once('.') {
        None => ".dll",
        Some((stem, suffix)) if !stem.is_empty() && suffix.eq_ignore_ascii_case("dll") => "",
        _ => return None,
    };
    let (dir, installed) = clr::embedded_runtime_dir_and_version();
    let version = requested.unwrap_or(&installed);
    parse_version(version)?;
    let path = crate::path::to_win(&dir.with_file_name(version))
        .unwrap_or_else(|| format!(r"C:\Windows\Microsoft.NET\Framework64\{version}"));
    if !matches!(
        path.as_bytes(),
        [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..]
    ) {
        return None;
    }
    Some(format!(r"{path}\{name}{extension}"))
}

pub(super) fn load_framework_library(name: &str, requested: Option<&str>) -> Result<usize, u32> {
    let path = shim_path(name, requested).ok_or(err::ERROR_MOD_NOT_FOUND)?;
    // An explicit path alone may still resolve to a builtin through the
    // loader's routing policy. Require a real mounted file and verify the
    // returned module identity before transferring its reference.
    if !crate::path::to_host(&path).is_some_and(|file| file.is_file()) {
        return Err(err::ERROR_MOD_NOT_FOUND);
    }
    let loader = crate::try_loader().ok_or(err::ERROR_MOD_NOT_FOUND)?;
    let module = loader.load_library(&path, 0)?;
    if !loader.is_module_live(module) {
        return Err(err::ERROR_MOD_NOT_FOUND);
    }
    if loader.is_builtin_module(module)
        || !loader
            .module_path(Some(module))
            .is_some_and(|p| p.eq_ignore_ascii_case(&path))
    {
        loader.free_library(module);
        return Err(err::ERROR_MOD_NOT_FOUND);
    }
    Ok(module)
}

pub unsafe extern "win64" fn LoadLibraryShim(
    name: LPCWSTR,
    version: LPCWSTR,
    _reserved: *mut c_void,
    out: *mut HMODULE,
) -> HRESULT {
    if name.is_null() || out.is_null() {
        return E_POINTER;
    }
    match load_framework_library(&from_wide(name), from_wide_opt(version).as_deref()) {
        Ok(module) => {
            out.write_unaligned(module as HMODULE);
            S_OK
        }
        Err(error) => {
            out.write_unaligned(null_mut());
            crate::teb::set_last_error(error);
            E_HANDLE
        }
    }
}

// IXmlReader owns the text until the next read. Only the exact path
// configuration/startup/supportedRuntime and its version attribute count.
unsafe fn xml_text(reader: &ComPtr, slot: usize) -> Option<String> {
    let mut text: LPCWSTR = null();
    let hr = com_call_slot(
        reader.as_ptr(),
        slot,
        (&mut text as *mut LPCWSTR) as u64,
        0,
        0,
    );
    (hr == S_OK && !text.is_null()).then(|| from_wide(text))
}

unsafe fn config_matches(filename: &str, installed: Version) -> Option<bool> {
    let mut stream = null_mut();
    if CreateConfigStream(to_wide_z(filename).as_ptr(), &mut stream) != S_OK {
        return None;
    }
    let stream = ComPtr::from_raw(stream)?;
    config_stream_matches(stream.as_ptr(), installed)
}

unsafe fn config_stream_matches(stream: *mut c_void, installed: Version) -> Option<bool> {
    const IID_READER: [u8; 16] = guid("7279fc81-709d-4095-b63d-69fe4b0d9030").to_bytes();
    const ELEMENT: u32 = 1;
    const READER_DTD_PROCESSING: u64 = 4;
    const DTD_PROHIBIT: u64 = 0;
    let mut reader = null_mut();
    if CreateXmlReader(IID_READER.as_ptr(), &mut reader, null_mut()) != S_OK {
        return None;
    }
    let reader = ComPtr::from_raw(reader)?;
    let call = |slot, arg| com_call_slot(reader.as_ptr(), slot, arg, 0, 0);
    // A fresh reader has no resolver. Prohibit document type declarations
    // explicitly, before setting input, for both file and stream callers.
    if com_call_slot(reader.as_ptr(), 5, READER_DTD_PROCESSING, DTD_PROHIBIT, 0) != S_OK
        || call(3, stream as u64) != S_OK
    {
        return None;
    }
    let attr = to_wide_z("version");
    let mut startup = false;
    let mut matched = false;
    loop {
        let mut node = 0u32;
        match call(6, (&mut node as *mut u32) as u64) {
            // Read
            S_OK if node != ELEMENT => continue,
            S_OK => (),
            S_FALSE => return Some(matched),
            _ => return None, // Reject malformed XML even after a match.
        }
        let mut depth = 0u32;
        if call(24, (&mut depth as *mut u32) as u64) != S_OK {
            // GetDepth
            return None;
        }
        match depth {
            0 if xml_text(&reader, 14)? != "configuration" => return Some(false),
            1 => startup = xml_text(&reader, 14)? == "startup",
            2 if startup && xml_text(&reader, 14)? == "supportedRuntime" => {
                if call(10, attr.as_ptr() as u64) != S_OK {
                    // MoveToAttributeByName
                    continue;
                }
                let value = xml_text(&reader, 16)?; // GetValue
                if call(11, 0) != S_OK {
                    // MoveToElement
                    return None;
                }
                if let Some([major, minor, build]) = parse_version(&value) {
                    matched |= [major, minor] == installed[..2]
                        && (build == installed[2] || (major >= 4 && build == 0));
                }
            }
            _ => (),
        }
    }
}

// Legacy bootstrap APIs discover Framework runtimes. An installed modern
// libcoreclr has its own version and serves as a separate execution backend.
unsafe fn select_runtime(
    exe: LPCWSTR,
    requested: Option<&str>,
    config: LPCWSTR,
    flags: u32,
) -> Result<(String, String), HRESULT> {
    let (dir, version) = clr::embedded_runtime_dir_and_version();
    let installed = parse_version(&version).ok_or(CLR_E_SHIM_RUNTIME)?;
    let exe_name = from_wide_opt(exe).filter(|name| !name.is_empty());
    let config =
        from_wide_opt(config).or_else(|| exe_name.as_ref().map(|name| format!("{name}.config")));
    let by_config = config
        .as_deref()
        .and_then(|name| config_matches(name, installed));
    if by_config != Some(true) {
        let metadata;
        let candidate = if requested.is_none() && exe_name.is_some() {
            metadata = file_version(exe)?;
            Some(metadata.as_str())
        } else {
            requested
        };
        let upgrade = flags & RUNTIME_INFO_UPGRADE_VERSION != 0;
        match candidate {
            Some(value) => {
                let target = parse_version(value).ok_or(CLR_E_SHIM_RUNTIME)?;
                if target != installed && !(upgrade && target <= installed) {
                    return Err(CLR_E_SHIM_RUNTIME);
                }
            }
            None if !upgrade => return Err(CLR_E_SHIM_RUNTIME),
            None => (),
        }
    }
    let mut directory = crate::path::to_win(&dir)
        .unwrap_or_else(|| format!(r"C:\Windows\Microsoft.NET\Framework64\{version}"));
    if !directory.ends_with('\\') {
        directory.push('\\');
    }
    Ok((directory, version))
}

pub unsafe extern "win64" fn GetRequestedRuntimeInfo(
    exe: LPCWSTR,
    requested: LPCWSTR,
    config: LPCWSTR,
    _startup_flags: u32,
    runtime_flags: u32,
    directory: LPWSTR,
    dir_cap: u32,
    dir_len: *mut u32,
    version: LPWSTR,
    version_cap: u32,
    version_len: *mut u32,
) -> HRESULT {
    let requested = from_wide_opt(requested);
    let (path, mut selected) =
        match select_runtime(exe, requested.as_deref(), config, runtime_flags) {
            Ok(runtime) => runtime,
            Err(hr) => return hr,
        };
    if requested.as_deref().is_some_and(|v| v.starts_with('V')) {
        selected.replace_range(..1, "V");
    }
    let hr = output(&selected, version, version_cap, version_len);
    if hr < 0 {
        return hr;
    }
    output(&path, directory, dir_cap, dir_len)
}

pub unsafe extern "win64" fn GetRequestedRuntimeVersion(
    exe: LPCWSTR,
    buffer: LPWSTR,
    cap: u32,
    count: *mut u32,
) -> HRESULT {
    if count.is_null() {
        return E_POINTER;
    }
    GetRequestedRuntimeInfo(
        exe,
        null(),
        null(),
        0,
        0,
        null_mut(),
        0,
        null_mut(),
        buffer,
        cap,
        count,
    )
}

unsafe fn bind(
    version: LPCWSTR,
    config: LPCWSTR,
    flags: u32,
    class: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if class.is_null() || iid.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = select_runtime(null(), from_wide_opt(version).as_deref(), config, flags) {
        return hr;
    }
    let (host, interface) = if guid_eq(class, &CLSID_COR_RUNTIME_HOST) {
        (get_cor_runtime_host_instance(), &IID_ICOR_RUNTIME_HOST)
    } else if guid_eq(class, &CLSID_CLR_RUNTIME_HOST) {
        (get_clr_runtime_host_instance(), &IID_ICLR_RUNTIME_HOST)
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    if !guid_eq(iid, interface) && !guid_eq(iid, &IID_IUNKNOWN) {
        return E_NOINTERFACE;
    }
    if let Err(hr) = super::legacy::bind() {
        return hr;
    }
    // These runtime hosts are process-lifetime singletons.
    out.write_unaligned(host);
    S_OK
}

// Microsoft Learn, CorBindToRuntime and CorBindToRuntimeByCfg.
// Restrict bootstrap selection to the local Framework host. The embedded
// runtime has no independent server-GC build.
pub unsafe extern "win64" fn CorBindToRuntime(
    version: LPCWSTR,
    flavor: LPCWSTR,
    class: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if class.is_null() || iid.is_null() {
        return E_POINTER;
    }
    if let Some(name) = from_wide_opt(flavor) {
        if name.eq_ignore_ascii_case("svr") {
            log::warn!("mscoree!CorBindToRuntime: server CLR build unavailable");
            return CLR_E_SHIM_RUNTIME;
        }
        if !name.eq_ignore_ascii_case("wks") {
            return E_INVALIDARG;
        }
    }
    // A null version requests the newest available runtime. An explicit
    // version has to match the installed runtime without a policy redirect.
    let flags = if version.is_null() {
        RUNTIME_INFO_UPGRADE_VERSION
    } else {
        0
    };
    let hr = bind(version, null(), flags, class, iid, out);
    if hr == S_OK {
        super::DEFAULT_STARTUP_FLAGS.store(0, std::sync::atomic::Ordering::Release);
    }
    hr
}

pub unsafe extern "win64" fn CorBindToRuntimeByCfg(
    stream: *mut c_void,
    reserved: u32,
    startup_flags: u32,
    class: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if class.is_null() || iid.is_null() || stream.is_null() {
        return E_POINTER;
    }
    if reserved != 0 {
        return E_INVALIDARG;
    }
    // An exact local match needs no policy evaluation. The embedded CLR
    // cannot select a different garbage collector or loader profile.
    if startup_flags & !STARTUP_LOADER_SAFEMODE != 0 {
        log::warn!("mscoree!CorBindToRuntimeByCfg: unsupported startup flags {startup_flags:#x}");
        return CLR_E_SHIM_RUNTIME;
    }
    // Snapshot both identifiers before AddRef or Read can re-enter.
    let class = class.cast::<[u8; 16]>().read_unaligned();
    let iid = iid.cast::<[u8; 16]>().read_unaligned();
    let stream = match super::config::checked_input(stream) {
        Ok(stream) => stream,
        Err(hr) => return hr,
    };
    let (_, version) = clr::embedded_runtime_dir_and_version();
    let Some(installed) = parse_version(&version) else {
        return CLR_E_SHIM_RUNTIME;
    };
    if config_stream_matches(stream.as_ptr(), installed) != Some(true) {
        return CLR_E_SHIM_RUNTIME;
    }
    let hr = bind(
        to_wide_z(&version).as_ptr(),
        null(),
        0,
        class.as_ptr(),
        iid.as_ptr(),
        out,
    );
    if hr == S_OK {
        super::DEFAULT_STARTUP_FLAGS.store(startup_flags, std::sync::atomic::Ordering::Release);
    }
    hr
}

pub unsafe extern "win64" fn CorBindToCurrentRuntime(
    config: LPCWSTR,
    class: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    bind(
        null(),
        config,
        RUNTIME_INFO_UPGRADE_VERSION,
        class,
        iid,
        out,
    )
}

pub unsafe extern "win64" fn CorBindToRuntimeHost(
    version: LPCWSTR,
    _build_flavor: LPCWSTR,
    config: LPCWSTR,
    _reserved: *mut c_void,
    _startup_flags: u32,
    class: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    bind(version, config, 0, class, iid, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::clr::metadata::test_asm::TestAsmBuilder;

    type GetVersion = unsafe extern "win64" fn(LPCWSTR, LPWSTR, u32, *mut u32) -> HRESULT;
    type GetInfo = unsafe extern "win64" fn(
        LPCWSTR,
        LPCWSTR,
        LPCWSTR,
        u32,
        u32,
        LPWSTR,
        u32,
        *mut u32,
        LPWSTR,
        u32,
        *mut u32,
    ) -> HRESULT;
    type BindCurrent =
        unsafe extern "win64" fn(LPCWSTR, *const u8, *const u8, *mut *mut c_void) -> HRESULT;
    type BindHost = unsafe extern "win64" fn(
        LPCWSTR,
        LPCWSTR,
        LPCWSTR,
        *mut c_void,
        u32,
        *const u8,
        *const u8,
        *mut *mut c_void,
    ) -> HRESULT;

    macro_rules! registered {
        ($name:ident, $ty:ty) => {{
            let entry: $ty = $name;
            let ptr = crate::lookup("mscoree.dll", stringify!($name)).unwrap();
            assert_eq!(ptr, entry as *const ());
            std::mem::transmute::<*const (), $ty>(ptr)
        }};
    }

    #[test]
    fn library_shim_accepts_only_local_framework_names_and_real_files() {
        type Load =
            unsafe extern "win64" fn(LPCWSTR, LPCWSTR, *mut c_void, *mut HMODULE) -> HRESULT;
        let file = shim_path("fusion", None).unwrap();
        assert!(file.ends_with(r"\v4.0.30319\fusion.dll"));
        assert_eq!(shim_path("fusion.dll", Some("v4.0.30319")), Some(file));
        assert!(shim_path("fusion", Some("v2.0.50727"))
            .unwrap()
            .ends_with(r"\v2.0.50727\fusion.dll"));
        for bad in [
            "",
            "nul.dll",
            "a.exe",
            ".",
            "..",
            r"C:\foo",
            r"..\a.dll",
            "a/b",
            "a:stream",
        ] {
            assert!(shim_path(bad, None).is_none(), "{bad}");
        }
        unsafe {
            let load = registered!(LoadLibraryShim, Load);
            let mut raw = [0xa5u8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<HMODULE>();
            let name = to_wide_z("missing_framework_test_library.dll");
            assert_eq!(load(null(), null(), null_mut(), out), E_POINTER);
            assert_eq!(raw, [0xa5; 10]);
            assert_eq!(
                load(name.as_ptr(), null(), null_mut(), null_mut()),
                E_POINTER
            );
            for version in ["v4.0.30319", "../v4.0", "v4.0.1/", "v4.0..", ""] {
                let version = to_wide_z(version);
                out.write_unaligned(1usize as HMODULE);
                assert_eq!(
                    load(name.as_ptr(), version.as_ptr(), null_mut(), out),
                    E_HANDLE
                );
                assert!(out.read_unaligned().is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);
            }
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn reads_managed_metadata_and_honors_sidecar_runtime_selection() {
        let root = std::env::temp_dir().join(format!("clr_version_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!(r"C:\test_clr_version_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);
        let fixture = root.join("plugin.dll");
        let config = root.join("plugin.dll.config");
        let name = to_wide_z(&format!(r"{prefix}\plugin.dll"));
        let mut bytes = TestAsmBuilder::new("Plugin").build();
        std::fs::write(&fixture, &bytes).unwrap();

        unsafe {
            let file = registered!(GetFileVersion, GetVersion);
            let requested = registered!(GetRequestedRuntimeVersion, GetVersion);
            let mut data = [0xa5u8; 40];
            let value = data.as_mut_ptr().add(1).cast::<u16>();
            let count = data.as_mut_ptr().add(33).cast::<u32>();
            for get in [file, requested] {
                assert_eq!(get(name.as_ptr(), value, 16, null_mut()), E_POINTER);
                assert_eq!(get(name.as_ptr(), null_mut(), 0, count), S_OK);
                assert_eq!(count.read_unaligned(), 11);
                assert_eq!(
                    get(name.as_ptr(), value, 10, count),
                    E_NOT_SUFFICIENT_BUFFER
                );
                assert_eq!(count.read_unaligned(), 11);
                assert_eq!(value.read_unaligned(), 0xa5a5);
                assert_eq!(get(name.as_ptr(), value, 11, count), S_OK);
                assert_eq!(from_wide(value), "v4.0.30319");
                assert_eq!(
                    (data[0], data[23], data[32], data[37]),
                    (0xa5, 0xa5, 0xa5, 0xa5)
                );
                data[..32].fill(0xa5);
            }
            assert_eq!(file(null(), value, 16, count), E_POINTER);
            let old = b"v4.0.30319";
            let start = bytes.windows(old.len()).position(|w| w == old).unwrap();
            bytes[start..start + old.len()].copy_from_slice(b"v2.0.50727");
            std::fs::write(&fixture, bytes).unwrap();
            assert_eq!(file(name.as_ptr(), value, 16, count), S_OK);
            assert_eq!(from_wide(value), "v2.0.50727");
            assert_eq!(
                requested(name.as_ptr(), value, 16, count),
                CLR_E_SHIM_RUNTIME
            );
            // An identically named node under a different parent has no effect.
            std::fs::write(&config, br#"<configuration><other><supportedRuntime version="v4.0"/></other></configuration>"#).unwrap();
            assert_eq!(
                requested(name.as_ptr(), value, 16, count),
                CLR_E_SHIM_RUNTIME
            );
            std::fs::write(&config, br#"<configuration><startup><supportedRuntime version="v9.1"/><supportedRuntime version="v4.0"/></startup></configuration>"#).unwrap();
            assert_eq!(requested(name.as_ptr(), value, 16, count), S_OK);
            assert_eq!(from_wide(value), "v4.0.30319");
            assert_eq!(file(name.as_ptr(), value, 16, count), S_OK);
            assert_eq!(from_wide(value), "v2.0.50727");

            std::fs::remove_file(config).unwrap();
            std::fs::write(&fixture, b"missing CLR metadata").unwrap();
            assert_eq!(file(name.as_ptr(), value, 16, count), E_FAIL);
            assert_eq!(count.read_unaligned(), 16);
            std::fs::remove_file(fixture).unwrap();
            assert_eq!(
                file(name.as_ptr(), value, 16, count),
                clr::COR_E_FILENOTFOUND
            );
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn selection_checks_versions_and_independent_output_buffers() {
        unsafe {
            let get = registered!(GetRequestedRuntimeInfo, GetInfo);
            let mut value = [0u16; 16];
            let mut dir = [0xaaaa; 256];
            let mut dlen = 0u32;
            let query = |v: LPCWSTR, flags| {
                get(
                    null(),
                    v,
                    null(),
                    0,
                    flags,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    0,
                    null_mut(),
                )
            };
            assert_eq!(query(null(), 0), CLR_E_SHIM_RUNTIME);
            assert_eq!(query(null(), RUNTIME_INFO_UPGRADE_VERSION), S_OK);
            for v in [
                "",
                "4.0.30319",
                "v4.",
                "v+4",
                "v4.0.30319.1",
                "v4.0.30320",
                "v4294967300",
            ] {
                assert_eq!(query(to_wide_z(v).as_ptr(), 1), CLR_E_SHIM_RUNTIME, "{v}");
            }
            let requested = to_wide_z("V4.0.30319");
            let v = requested.as_ptr();
            assert_eq!(
                get(
                    null(),
                    v,
                    null(),
                    0,
                    0,
                    dir.as_mut_ptr(),
                    1,
                    &mut dlen,
                    value.as_mut_ptr(),
                    16,
                    null_mut()
                ),
                E_NOT_SUFFICIENT_BUFFER
            );
            assert_eq!(from_wide(value.as_ptr()), "V4.0.30319");
            assert_eq!(dir[0], 0xaaaa);
            assert!(dlen > 1);
            assert_eq!(
                get(
                    null(),
                    v,
                    null(),
                    0,
                    0,
                    dir.as_mut_ptr(),
                    256,
                    &mut dlen,
                    null_mut(),
                    0,
                    null_mut()
                ),
                S_OK
            );
            let directory = from_wide(dir.as_ptr());
            assert_eq!(directory.encode_utf16().count() + 1, dlen as usize);
            assert!(directory.ends_with(r"\v4.0.30319\"));
        }
    }

    #[test]
    fn create_interface_forwards_only_the_supported_metahost() {
        type Create = unsafe extern "win64" fn(*const u8, *const u8, *mut *mut c_void) -> HRESULT;
        unsafe {
            let create = registered!(CreateInterface, Create);
            let class = CLSID_CLR_METAHOST.as_ptr();
            let iid = IID_ICLR_METAHOST.as_ptr();
            let mut direct = null_mut();
            let mut out = null_mut();
            assert_eq!(create(class, iid, null_mut()), E_POINTER);
            assert_eq!(
                super::super::CLRCreateInstance(class, iid, &mut direct),
                S_OK
            );
            assert_eq!(create(class, iid, &mut out), S_OK);
            assert_eq!(out, direct);
            assert!(!out.is_null());
            assert_eq!(
                create(class, IID_ICLR_RUNTIME_HOST.as_ptr(), &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            assert_eq!(
                create(CLSID_COR_RUNTIME_HOST.as_ptr(), iid, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
        }
    }

    #[test]
    fn runtime_binding_checks_build_version_and_offline_configuration_streams() {
        type Direct = unsafe extern "win64" fn(
            LPCWSTR,
            LPCWSTR,
            *const u8,
            *const u8,
            *mut *mut c_void,
        ) -> HRESULT;
        type ByConfig = unsafe extern "win64" fn(
            *mut c_void,
            u32,
            u32,
            *const u8,
            *const u8,
            *mut *mut c_void,
        ) -> HRESULT;
        let root = std::env::temp_dir().join(format!("clr_bind_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!(r"C:\test_clr_bind_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);
        let config = root.join("input.config");
        let name = to_wide_z(&format!(r"{prefix}\input.config"));
        unsafe {
            let direct = registered!(CorBindToRuntime, Direct);
            let by_config = registered!(CorBindToRuntimeByCfg, ByConfig);
            let class = CLSID_CLR_RUNTIME_HOST.as_ptr();
            let iid = IID_ICLR_RUNTIME_HOST.as_ptr();
            let mut raw = [0xabu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            let flags = &super::super::DEFAULT_STARTUP_FLAGS;
            let initial = flags.load(std::sync::atomic::Ordering::Acquire);
            assert_eq!(direct(null(), null(), class, iid, out), S_OK);
            assert_eq!(out.read_unaligned(), get_clr_runtime_host_instance());
            let v4 = to_wide_z("v4.0.30319");
            let wks = to_wide_z("wks");
            assert_eq!(direct(v4.as_ptr(), wks.as_ptr(), class, iid, out), S_OK);
            assert_eq!(
                direct(to_wide_z("v9.0.0").as_ptr(), null(), class, iid, out),
                CLR_E_SHIM_RUNTIME
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                direct(v4.as_ptr(), to_wide_z("svr").as_ptr(), class, iid, out),
                CLR_E_SHIM_RUNTIME
            );
            assert_eq!(
                direct(v4.as_ptr(), to_wide_z("bad").as_ptr(), class, iid, out),
                E_INVALIDARG
            );
            assert_eq!(
                direct(null(), null(), class, IID_ICOR_RUNTIME_HOST.as_ptr(), out),
                E_NOINTERFACE
            );
            assert_eq!(direct(null(), null(), class, iid, null_mut()), E_POINTER);
            assert_eq!(by_config(null_mut(), 0, 0, class, iid, out), E_POINTER);
            for (xml, expected) in [
                (
                    r#"<configuration><startup><supportedRuntime version="v4.0"/></startup></configuration>"#,
                    S_OK,
                ),
                (
                    r#"<configuration><startup><supportedRuntime version="v2.0.50727"/></startup></configuration>"#,
                    CLR_E_SHIM_RUNTIME,
                ),
                (
                    r#"<configuration><startup><supportedRuntime version="v4.0"/></invalid>"#,
                    CLR_E_SHIM_RUNTIME,
                ),
                (
                    r#"<!DOCTYPE configuration SYSTEM "never-read.dtd"><configuration><startup><supportedRuntime version="v4.0"/></startup></configuration>"#,
                    CLR_E_SHIM_RUNTIME,
                ),
            ] {
                std::fs::write(&config, xml).unwrap();
                let mut stream = null_mut();
                assert_eq!(CreateConfigStream(name.as_ptr(), &mut stream), S_OK);
                assert_eq!(by_config(stream, 1, 0, class, iid, out), E_INVALIDARG);
                assert!(out.read_unaligned().is_null());
                assert_eq!(
                    by_config(stream, 0, 0x1000, class, iid, out),
                    CLR_E_SHIM_RUNTIME
                );
                assert!(out.read_unaligned().is_null());
                let request = if expected == S_OK {
                    STARTUP_LOADER_SAFEMODE
                } else {
                    0
                };
                assert_eq!(by_config(stream, 0, request, class, iid, out), expected);
                assert_eq!(flags.load(std::sync::atomic::Ordering::Acquire), 0x10);
                if expected == S_OK {
                    assert_eq!(out.read_unaligned(), get_clr_runtime_host_instance());
                } else {
                    assert!(out.read_unaligned().is_null());
                }
                assert_eq!(crate::com::com_call_release(stream), 0);
            }
            assert_eq!((raw[0], raw[9]), (0xab, 0xab));
            flags.store(initial, std::sync::atomic::Ordering::Release);
        }
        std::fs::remove_file(config).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn host_binding_validates_class_and_interface_before_returning_singleton() {
        unsafe {
            let current = registered!(CorBindToCurrentRuntime, BindCurrent);
            let host = registered!(CorBindToRuntimeHost, BindHost);
            let mut output = [0xa5u8; 10];
            let out = output.as_mut_ptr().add(1).cast::<*mut c_void>();
            let cor = CLSID_COR_RUNTIME_HOST.as_ptr();
            let clr = CLSID_CLR_RUNTIME_HOST.as_ptr();
            let icor = IID_ICOR_RUNTIME_HOST.as_ptr();
            let iclr = IID_ICLR_RUNTIME_HOST.as_ptr();
            assert_eq!(current(null(), cor, icor, null_mut()), E_POINTER);
            assert_eq!(current(null(), cor, icor, out), S_OK);
            assert_eq!(out.read_unaligned(), get_cor_runtime_host_instance());
            assert_eq!(current(null(), cor, iclr, out), E_NOINTERFACE);
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                current(null(), IID_IUNKNOWN.as_ptr(), iclr, out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.read_unaligned().is_null());
            let bind = |version: &str| {
                host(
                    to_wide_z(version).as_ptr(),
                    null(),
                    null(),
                    null_mut(),
                    0,
                    clr,
                    iclr,
                    out,
                )
            };
            assert_eq!(bind("v4.0.30319"), S_OK);
            assert_eq!(out.read_unaligned(), get_clr_runtime_host_instance());
            assert_eq!(bind("v8.0.1"), CLR_E_SHIM_RUNTIME);
            assert!(out.read_unaligned().is_null());
            assert_eq!((output[0], output[9]), (0xa5, 0xa5));
        }
    }
}
