//! Generic host-side native module loader and Win64 <-> AAPCS64 forwarding facility.
//!
//! Lets a builtin guest DLL forward explicitly declared exports from a `game.toml`
//! manifest (`[native_modules."<guest.dll>"]`) to a user-supplied native macOS `.dylib`
//! without hardcoding game names, virtual addresses, or proprietary protocols in `crates/`.
//!
//! # Honest platform & error guarantees
//! * [`HostIdentity`] always reports the real host OS, CPU architecture, runtime version,
//!   and `translator = true`. It never spoofs Wine, Linux, or native Windows.
//! * Missing files, wrong-architecture binaries (e.g., `x86_64`-only Mach-O on `aarch64`,
//!   or Windows PE files), `dlopen` failures, and missing symbols return structured
//!   [`NativeModuleError`] values, set the documented Win32 last-error code, and log
//!   through the stub/failing telemetry pipeline.
//! * All forwarding thunk slots live in immutable compiled code (zero RWX/SMC writes)
//!   and read their dispatch targets from separate RW heap/data storage.
//! * Guest pointers and structs cross the Win64 <-> host boundary through unaligned-safe
//!   accessors ([`guest_rd`], [`guest_wr`], [`with_guest_in`], [`with_guest_out`],
//!   [`with_guest_inout`]) so misaligned x86-64 guest addresses never fault or trigger UB
//!   inside aligned native C libraries.

use crate::types::err;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

// ---------------------------------------------------------------------------
// Truthful host identity
// ---------------------------------------------------------------------------

/// Truthful description of the host platform running the translator.
///
/// Never reports Wine, Linux, or native Windows; callers and user-supplied
/// native host modules always observe the real host OS and CPU architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostIdentity {
    /// Real host operating system (from `std::env::consts::OS`, e.g. `"macos"` or `"ios"`).
    pub os: &'static str,
    /// Real host CPU architecture (from `std::env::consts::ARCH`, e.g. `"aarch64"`).
    pub arch: &'static str,
    /// Apple Silicon Port Factory runtime package version.
    pub runtime_version: &'static str,
    /// Always `true`: guest Windows x86-64 code is executing under a translator host.
    pub translator: bool,
}

/// C-ABI representation of [`HostIdentity`] for native host `.dylib` callers.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HostIdentityC {
    pub struct_size: u32,
    pub translator: u8,
    pub _reserved: [u8; 3],
    pub os: *const c_char,
    pub arch: *const c_char,
    pub runtime_version: *const c_char,
}

const HOST_OS_CSTR: &CStr = {
    #[cfg(target_os = "macos")]
    {
        c"macos"
    }
    #[cfg(target_os = "ios")]
    {
        c"ios"
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        c"unknown"
    }
};

const HOST_ARCH_CSTR: &CStr = {
    #[cfg(target_arch = "aarch64")]
    {
        c"aarch64"
    }
    #[cfg(target_arch = "x86_64")]
    {
        c"x86_64"
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        c"unknown"
    }
};

const RUNTIME_VERSION_CSTR: &CStr = {
    // Concatenate Cargo package version with trailing NUL at compile time.
    const VER_BYTES: &[u8] = concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes();
    match CStr::from_bytes_with_nul(VER_BYTES) {
        Ok(s) => s,
        Err(_) => c"0.0.0",
    }
};

impl HostIdentity {
    /// Return the truthful identity of the current host process.
    pub const fn current() -> Self {
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            runtime_version: env!("CARGO_PKG_VERSION"),
            translator: true,
        }
    }

    /// Return a C-ABI view with static NUL-terminated ASCII strings.
    pub const fn as_c(&self) -> HostIdentityC {
        HostIdentityC {
            struct_size: std::mem::size_of::<HostIdentityC>() as u32,
            translator: if self.translator { 1 } else { 0 },
            _reserved: [0; 3],
            os: HOST_OS_CSTR.as_ptr(),
            arch: HOST_ARCH_CSTR.as_ptr(),
            runtime_version: RUNTIME_VERSION_CSTR.as_ptr(),
        }
    }
}

// ---------------------------------------------------------------------------
// Honest errors + stub/failing telemetry reporting
// ---------------------------------------------------------------------------

/// Structured errors returned by [`NativeModule`] loading and symbol resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeModuleError {
    /// Empty path or interior NUL byte.
    InvalidPath { path: String, detail: String },
    /// Configured host `.dylib` does not exist on disk.
    MissingModule { path: PathBuf, detail: String },
    /// File exists on disk but does not contain a Mach-O slice matching the host CPU.
    WrongArchitecture {
        path: PathBuf,
        expected_arch: &'static str,
        found_arches: Vec<String>,
        detail: String,
    },
    /// `dlopen` failed for another reason (corrupt image, missing dependency, codesign error).
    LoadFailed { path: PathBuf, detail: String },
    /// `dlsym` could not find the requested C symbol in the loaded module.
    SymbolMissing {
        module: String,
        symbol: String,
        detail: String,
    },
    /// Export declares a calling convention (e.g. floating-point by-value params/return)
    /// not supported by the generic integer/pointer manifest forwarding thunk pool.
    UnsupportedAbi {
        module: String,
        symbol: String,
        abi: String,
        detail: String,
    },
    /// The static W^X-safe forwarding thunk pool is full.
    ThunkPoolExhausted { module: String, symbol: String },
}

impl NativeModuleError {
    /// Documented Win32 error code (`SetLastError`) corresponding to this failure.
    pub const fn win32_error(&self) -> u32 {
        match self {
            Self::InvalidPath { .. } => err::ERROR_INVALID_PARAMETER,
            Self::MissingModule { .. } => err::ERROR_MOD_NOT_FOUND,
            Self::WrongArchitecture { .. } => err::ERROR_BAD_EXE_FORMAT,
            Self::LoadFailed { .. } => err::ERROR_MOD_NOT_FOUND,
            Self::SymbolMissing { .. } => err::ERROR_PROC_NOT_FOUND,
            Self::UnsupportedAbi { .. } => err::ERROR_NOT_SUPPORTED,
            Self::ThunkPoolExhausted { .. } => err::ERROR_NOT_ENOUGH_MEMORY,
        }
    }
}

impl fmt::Display for NativeModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath { path, detail } => {
                write!(f, "invalid native module path {path:?}: {detail}")
            }
            Self::MissingModule { path, detail } => {
                write!(f, "native module missing at {}: {detail}", path.display())
            }
            Self::WrongArchitecture {
                path,
                expected_arch,
                found_arches,
                detail,
            } => write!(
                f,
                "native module {} has wrong architecture (expected {expected_arch}, found {:?}): {detail}",
                path.display(),
                found_arches
            ),
            Self::LoadFailed { path, detail } => {
                write!(f, "dlopen({}) failed: {detail}", path.display())
            }
            Self::SymbolMissing {
                module,
                symbol,
                detail,
            } => write!(f, "dlsym({module}!{symbol}) failed: {detail}"),
            Self::UnsupportedAbi {
                module,
                symbol,
                abi,
                detail,
            } => write!(
                f,
                "unsupported manifest forwarding ABI {abi:?} for {module}!{symbol}: {detail}"
            ),
            Self::ThunkPoolExhausted { module, symbol } => {
                write!(f, "native-module thunk pool exhausted binding {module}!{symbol}")
            }
        }
    }
}

impl std::error::Error for NativeModuleError {}

/// Record an honest native-module failure through `win32-rt`'s failing-stub telemetry
/// pipeline and set the calling thread's documented Win32 last-error code.
fn report_failure(api: &'static str, err_val: &NativeModuleError) {
    let win32_code = err_val.win32_error();
    crate::teb::set_last_error(win32_code);
    crate::__record_stub!(
        crate::stub_registry::StubKind::Failing,
        api,
        "{err_val} (last error {win32_code})"
    );
}

// ---------------------------------------------------------------------------
// Mach-O architecture pre-check (deterministic WrongArchitecture diagnosis)
// ---------------------------------------------------------------------------

const MH_MAGIC: u32 = 0xFEED_FACE;
const MH_MAGIC_64: u32 = 0xFEED_FACF;
const FAT_MAGIC: u32 = 0xCAFE_BABE;
const FAT_MAGIC_64: u32 = 0xCAFE_BABF;

const CPU_TYPE_X86: u32 = 7;
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM: u32 = 12;
const CPU_TYPE_ARM64: u32 = 0x0100_000C;

fn cpu_type_name(cputype: u32) -> String {
    match cputype {
        CPU_TYPE_ARM64 => "aarch64".to_string(),
        CPU_TYPE_X86_64 => "x86_64".to_string(),
        CPU_TYPE_X86 => "x86".to_string(),
        CPU_TYPE_ARM => "arm".to_string(),
        other => format!("cputype(0x{other:x})"),
    }
}

fn expected_macho_cputype() -> Option<u32> {
    #[cfg(target_arch = "aarch64")]
    {
        Some(CPU_TYPE_ARM64)
    }
    #[cfg(target_arch = "x86_64")]
    {
        Some(CPU_TYPE_X86_64)
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        None
    }
}

/// Inspect the leading bytes of `path` for Mach-O / Fat Mach-O / PE headers so
/// foreign-architecture binaries are classified deterministically before `dlopen`.
fn precheck_macho_arch(path: &Path) -> Result<(), NativeModuleError> {
    use std::io::Read;
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(NativeModuleError::MissingModule {
                path: path.to_path_buf(),
                detail: e.to_string(),
            });
        }
        Err(e) => {
            return Err(NativeModuleError::LoadFailed {
                path: path.to_path_buf(),
                detail: e.to_string(),
            });
        }
    };
    let mut hdr = [0u8; 4096];
    let n = f.read(&mut hdr).unwrap_or(0);
    if n < 8 {
        return Ok(());
    }
    let Some(expected_cpu) = expected_macho_cputype() else {
        return Ok(());
    };
    let expected_arch = std::env::consts::ARCH;

    // Catch Windows PE images accidentally configured as a native host `.dylib`.
    if hdr[0] == b'M' && hdr[1] == b'Z' {
        return Err(NativeModuleError::WrongArchitecture {
            path: path.to_path_buf(),
            expected_arch,
            found_arches: vec!["windows-pe".to_string()],
            detail: "file is a Windows PE binary, not a native host Mach-O dylib".to_string(),
        });
    }

    let magic_le = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let magic_be = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);

    if magic_le == MH_MAGIC_64 || magic_le == MH_MAGIC {
        let cputype = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        if cputype != expected_cpu {
            return Err(NativeModuleError::WrongArchitecture {
                path: path.to_path_buf(),
                expected_arch,
                found_arches: vec![cpu_type_name(cputype)],
                detail: format!(
                    "thin Mach-O slice is {}, host requires {expected_arch}",
                    cpu_type_name(cputype)
                ),
            });
        }
        return Ok(());
    }

    if magic_be == FAT_MAGIC || magic_be == FAT_MAGIC_64 {
        let entry_size = if magic_be == FAT_MAGIC { 20usize } else { 32usize };
        let nfat = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        // Guard against Java class files (also 0xCAFEBABE, where version > 64).
        if nfat > 0 && nfat <= 64 && 8 + nfat * entry_size <= n {
            let mut found = Vec::with_capacity(nfat);
            let mut has_expected = false;
            for i in 0..nfat {
                let off = 8 + i * entry_size;
                let cputype = u32::from_be_bytes([hdr[off], hdr[off + 1], hdr[off + 2], hdr[off + 3]]);
                if cputype == expected_cpu {
                    has_expected = true;
                }
                found.push(cpu_type_name(cputype));
            }
            if !has_expected {
                return Err(NativeModuleError::WrongArchitecture {
                    path: path.to_path_buf(),
                    expected_arch,
                    found_arches: found,
                    detail: format!(
                        "universal Mach-O contains no {expected_arch} slice"
                    ),
                });
            }
        }
    }

    Ok(())
}

const LC_LOAD_DYLIB: u32 = 0x0000_000C;
const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
const LC_RPATH: u32 = 0x8000_001C;
const LC_REEXPORT_DYLIB: u32 = 0x8000_001F;
const LC_LAZY_LOAD_DYLIB: u32 = 0x0000_0020;
const LC_LOAD_UPWARD_DYLIB: u32 = 0x8000_0023;

/// Extract `(deps, rpaths)` from the host-architecture 64-bit Mach-O slice of `path`.
fn read_macho_deps_and_rpaths(path: &Path) -> Option<(Vec<String>, Vec<String>)> {
    use std::io::{Read, Seek, SeekFrom};
    let expected_cpu = expected_macho_cputype()?;
    let mut f = std::fs::File::open(path).ok()?;
    let mut hdr = [0u8; 4096];
    let n = f.read(&mut hdr).ok()?;
    if n < 32 {
        return None;
    }

    let magic_le = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let magic_be = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);

    let slice_offset: u64 = if magic_le == MH_MAGIC_64 {
        let cputype = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        if cputype != expected_cpu {
            return None;
        }
        0
    } else if magic_be == FAT_MAGIC || magic_be == FAT_MAGIC_64 {
        let is_64 = magic_be == FAT_MAGIC_64;
        let entry_size = if is_64 { 32usize } else { 20usize };
        let nfat = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        if nfat == 0 || nfat > 64 || 8 + nfat * entry_size > n {
            return None;
        }
        let mut found_off = None;
        for i in 0..nfat {
            let off = 8 + i * entry_size;
            let cputype = u32::from_be_bytes([hdr[off], hdr[off + 1], hdr[off + 2], hdr[off + 3]]);
            if cputype == expected_cpu {
                found_off = Some(if is_64 {
                    u64::from_be_bytes([
                        hdr[off + 8],
                        hdr[off + 9],
                        hdr[off + 10],
                        hdr[off + 11],
                        hdr[off + 12],
                        hdr[off + 13],
                        hdr[off + 14],
                        hdr[off + 15],
                    ])
                } else {
                    u32::from_be_bytes([hdr[off + 8], hdr[off + 9], hdr[off + 10], hdr[off + 11]])
                        as u64
                });
                break;
            }
        }
        found_off?
    } else {
        return None;
    };

    f.seek(SeekFrom::Start(slice_offset)).ok()?;
    let mut mh = [0u8; 32];
    f.read_exact(&mut mh).ok()?;
    if u32::from_le_bytes([mh[0], mh[1], mh[2], mh[3]]) != MH_MAGIC_64 {
        return None;
    }
    let ncmds = u32::from_le_bytes([mh[16], mh[17], mh[18], mh[19]]) as usize;
    let sizeofcmds = u32::from_le_bytes([mh[20], mh[21], mh[22], mh[23]]) as usize;
    // Cap load-command buffer defensively at 4 MiB.
    if sizeofcmds == 0 {
        return Some((Vec::new(), Vec::new()));
    }
    if sizeofcmds > 4 * 1024 * 1024 {
        return None;
    }
    let mut cmds = vec![0u8; sizeofcmds];
    f.read_exact(&mut cmds).ok()?;

    let mut deps = Vec::new();
    let mut rpaths = Vec::new();
    let mut pos = 0usize;
    for _ in 0..ncmds {
        if pos + 8 > cmds.len() {
            break;
        }
        let cmd = u32::from_le_bytes([cmds[pos], cmds[pos + 1], cmds[pos + 2], cmds[pos + 3]]);
        let cmdsize =
            u32::from_le_bytes([cmds[pos + 4], cmds[pos + 5], cmds[pos + 6], cmds[pos + 7]])
                as usize;
        if cmdsize < 8 || pos + cmdsize > cmds.len() {
            break;
        }
        let is_dep = matches!(
            cmd,
            LC_LOAD_DYLIB
                | LC_LOAD_WEAK_DYLIB
                | LC_REEXPORT_DYLIB
                | LC_LAZY_LOAD_DYLIB
                | LC_LOAD_UPWARD_DYLIB
        );
        if (is_dep || cmd == LC_RPATH) && cmdsize >= 12 {
            let str_off = u32::from_le_bytes([
                cmds[pos + 8],
                cmds[pos + 9],
                cmds[pos + 10],
                cmds[pos + 11],
            ]) as usize;
            if str_off >= 12 && str_off < cmdsize {
                let slice = &cmds[pos + str_off..pos + cmdsize];
                let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
                if let Ok(s) = std::str::from_utf8(&slice[..end]) {
                    let s = s.trim();
                    if !s.is_empty() {
                        if cmd == LC_RPATH {
                            rpaths.push(s.to_string());
                        } else {
                            deps.push(s.to_string());
                        }
                    }
                }
            }
        }
        pos += cmdsize;
    }
    Some((deps, rpaths))
}

fn expand_dyld_token(raw: &str, loader_dir: Option<&Path>, exe_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(rest) = raw.strip_prefix("@loader_path") {
        let base = loader_dir?;
        let rel = rest.trim_start_matches('/');
        return Some(if rel.is_empty() { base.to_path_buf() } else { base.join(rel) });
    }
    if let Some(rest) = raw.strip_prefix("@executable_path") {
        let base = exe_dir?;
        let rel = rest.trim_start_matches('/');
        return Some(if rel.is_empty() { base.to_path_buf() } else { base.join(rel) });
    }
    Some(PathBuf::from(raw))
}

fn is_apple_system_dylib(dep: &str) -> bool {
    dep.starts_with("/usr/lib/") || dep.starts_with("/System/Library/")
}

const MAX_PROTECTED_MACHO_NODES: usize = 4096;

/// Protect a configured native host `.dylib` AND the complete graph of its transitive
/// non-system Mach-O dependencies (`LC_LOAD_DYLIB`, `LC_LOAD_WEAK_DYLIB`,
/// `LC_REEXPORT_DYLIB`, `LC_LAZY_LOAD_DYLIB`, `LC_LOAD_UPWARD_DYLIB`, including
/// `@loader_path`, `@executable_path`, and `@rpath` search candidates) against guest VFS
/// mutation before `dlopen` and before guest code executes.
///
/// Uses an iterative worklist with cycle detection (no arbitrary recursion depth cap).
/// Returns `Err(NativeModuleError::LoadFailed)` if the graph exceeds the defensive node
/// cap so callers fail closed instead of leaving dependencies unprotected.
pub fn protect_native_module_tree(root: &Path) -> Result<(), NativeModuleError> {
    let cur_exe = std::env::current_exe().ok();
    let exe_dir = cur_exe
        .as_deref()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let mut initial_rpaths = Vec::new();
    if let Some(ref exe_path) = cur_exe {
        if let Some((_deps, raw_rpaths)) = read_macho_deps_and_rpaths(exe_path) {
            for rp in raw_rpaths {
                if let Some(expanded) =
                    expand_dyld_token(&rp, exe_dir.as_deref(), exe_dir.as_deref())
                {
                    if !initial_rpaths.contains(&expanded) {
                        initial_rpaths.push(expanded);
                    }
                }
            }
        }
    }

    let mut queue: std::collections::VecDeque<(PathBuf, Vec<PathBuf>)> =
        std::collections::VecDeque::new();
    let mut visited_rpaths: std::collections::HashMap<PathBuf, Vec<PathBuf>> =
        std::collections::HashMap::new();
    queue.push_back((root.to_path_buf(), initial_rpaths));

    while let Some((path, inherited_rpaths)) = queue.pop_front() {
        crate::path::protect_native_file(&path);
        let visit_key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let loader_dir = visit_key.parent().or_else(|| path.parent());

        let Some((deps, raw_rpaths)) = read_macho_deps_and_rpaths(&path) else {
            continue;
        };

        let mut effective_rpaths = Vec::with_capacity(raw_rpaths.len() + inherited_rpaths.len());
        for rp in &raw_rpaths {
            if let Some(expanded) = expand_dyld_token(rp, loader_dir, exe_dir.as_deref()) {
                if !effective_rpaths.contains(&expanded) {
                    effective_rpaths.push(expanded);
                }
            }
        }
        for rp in &inherited_rpaths {
            if !effective_rpaths.contains(rp) {
                effective_rpaths.push(rp.clone());
            }
        }

        let is_first_visit = !visited_rpaths.contains_key(&visit_key);
        if is_first_visit && visited_rpaths.len() >= MAX_PROTECTED_MACHO_NODES {
            let e = NativeModuleError::LoadFailed {
                path: root.to_path_buf(),
                detail: format!(
                    "transitive Mach-O dependency graph exceeded defensive cap of {MAX_PROTECTED_MACHO_NODES} libraries"
                ),
            };
            report_failure("native_module::protect_native_module_tree", &e);
            return Err(e);
        }

        let seen = visited_rpaths.entry(visit_key.clone()).or_default();
        let mut added_new_rpath = false;
        for rp in &effective_rpaths {
            if !seen.contains(rp) {
                seen.push(rp.clone());
                added_new_rpath = true;
            }
        }
        if !is_first_visit && !added_new_rpath {
            continue;
        }
        let all_rpaths = seen.clone();

        for dep in deps {
            if is_apple_system_dylib(&dep) {
                continue;
            }
            if let Some(rest) = dep.strip_prefix("@rpath/") {
                // Protect every `@rpath` search candidate (including earlier non-existent slots so a
                // guest cannot drop a shadowing dylib ahead of the real dependency), and enqueue
                // every resolved candidate on disk.
                let mut candidates: Vec<PathBuf> =
                    all_rpaths.iter().map(|rp| rp.join(rest)).collect();
                if let Some(ld) = loader_dir {
                    let fallback = ld.join(rest);
                    if !candidates.contains(&fallback) {
                        candidates.push(fallback);
                    }
                }
                for cand in candidates {
                    crate::path::protect_native_file(&cand);
                    if cand.is_file() {
                        queue.push_back((cand, all_rpaths.clone()));
                    }
                }
            } else if let Some(resolved) = expand_dyld_token(&dep, loader_dir, exe_dir.as_deref()) {
                let full = if resolved.is_absolute() {
                    resolved
                } else if let Some(ld) = loader_dir {
                    ld.join(resolved)
                } else {
                    resolved
                };
                crate::path::protect_native_file(&full);
                if full.is_file() {
                    queue.push_back((full, all_rpaths.clone()));
                }
            }
        }
    }
    Ok(())
}

unsafe fn take_dlerror() -> String {
    let p = libc::dlerror();
    if p.is_null() {
        "unknown dynamic loader error".to_string()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

// ---------------------------------------------------------------------------
// RAII dlopen / dlsym wrapper
// ---------------------------------------------------------------------------

/// RAII handle to a user-supplied native macOS/iOS dynamic library loaded via `dlopen`.
pub struct NativeModule {
    path: PathBuf,
    display_name: String,
    handle: *mut c_void,
}

// SAFETY: Apple's dyld `dlopen` handles are process-global opaque pointers safe to
// query with `dlsym` across threads and close once on final `Drop`.
unsafe impl Send for NativeModule {}
unsafe impl Sync for NativeModule {}

impl fmt::Debug for NativeModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeModule")
            .field("path", &self.path)
            .field("display_name", &self.display_name)
            .finish_non_exhaustive()
    }
}

impl Drop for NativeModule {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                libc::dlclose(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

impl NativeModule {
    /// Open a user-supplied native dynamic library at `path` using `RTLD_NOW | RTLD_LOCAL`.
    ///
    /// Fails honestly on missing files, wrong-architecture binaries, or dyld load errors,
    /// recording the failure and setting the documented Win32 last-error code.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, NativeModuleError> {
        let path = path.as_ref();
        let path_str = path.to_string_lossy();
        if path_str.trim().is_empty() {
            let e = NativeModuleError::InvalidPath {
                path: path_str.into_owned(),
                detail: "path is empty".to_string(),
            };
            report_failure("native_module::open", &e);
            return Err(e);
        }

        let cpath = match CString::new(path_str.as_bytes()) {
            Ok(s) => s,
            Err(err_nul) => {
                let e = NativeModuleError::InvalidPath {
                    path: path_str.into_owned(),
                    detail: format!("path contains interior NUL byte: {err_nul}"),
                };
                report_failure("native_module::open", &e);
                return Err(e);
            }
        };

        if let Err(e) = precheck_macho_arch(path) {
            report_failure("native_module::open", &e);
            return Err(e);
        }

        // Clear any stale dlerror before dlopen.
        unsafe {
            let _ = libc::dlerror();
        }
        let handle = unsafe { libc::dlopen(cpath.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            let detail = unsafe { take_dlerror() };
            let lower = detail.to_ascii_lowercase();
            let e = if lower.contains("incompatible architecture")
                || lower.contains("wrong architecture")
                || lower.contains("no matching architecture")
            {
                NativeModuleError::WrongArchitecture {
                    path: path.to_path_buf(),
                    expected_arch: std::env::consts::ARCH,
                    found_arches: Vec::new(),
                    detail,
                }
            } else if !path.exists() {
                NativeModuleError::MissingModule {
                    path: path.to_path_buf(),
                    detail,
                }
            } else {
                NativeModuleError::LoadFailed {
                    path: path.to_path_buf(),
                    detail,
                }
            };
            report_failure("native_module::open", &e);
            return Err(e);
        }

        let display_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("native.dylib")
            .to_string();

        log::info!(
            "native_module: loaded {} (host={} {})",
            path.display(),
            HostIdentity::current().os,
            HostIdentity::current().arch
        );

        Ok(Self {
            path: path.to_path_buf(),
            display_name,
            handle,
        })
    }

    /// Filesystem path from which this module was loaded.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Basename of the loaded library.
    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    /// Look up a raw exported C symbol pointer via `dlsym`.
    pub fn symbol_raw(&self, symbol: &str) -> Result<*const c_void, NativeModuleError> {
        let cname = match CString::new(symbol) {
            Ok(s) => s,
            Err(err_nul) => {
                let e = NativeModuleError::SymbolMissing {
                    module: self.display_name.clone(),
                    symbol: symbol.to_string(),
                    detail: format!("symbol contains interior NUL byte: {err_nul}"),
                };
                report_failure("native_module::dlsym", &e);
                return Err(e);
            }
        };

        unsafe {
            let _ = libc::dlerror();
        }
        let ptr = unsafe { libc::dlsym(self.handle, cname.as_ptr()) };
        if ptr.is_null() {
            let detail = unsafe { take_dlerror() };
            let e = NativeModuleError::SymbolMissing {
                module: self.display_name.clone(),
                symbol: symbol.to_string(),
                detail,
            };
            report_failure("native_module::dlsym", &e);
            return Err(e);
        }
        Ok(ptr as *const c_void)
    }

    /// Look up a typed C function pointer (`extern "C" fn(...) -> ...`).
    ///
    /// # Safety
    /// Caller must ensure `F` matches the exact C ABI signature of `symbol` in the `.dylib`
    /// and must not invoke the returned function pointer after `self` is dropped.
    pub unsafe fn symbol<F: Copy>(&self, symbol: &str) -> Result<F, NativeModuleError> {
        assert_eq!(
            std::mem::size_of::<F>(),
            std::mem::size_of::<*const c_void>(),
            "NativeModule::symbol type parameter must be pointer-sized"
        );
        let raw = self.symbol_raw(symbol)?;
        Ok(std::mem::transmute_copy::<*const c_void, F>(&raw))
    }

    /// Invoke an exported C function taking up to 8 integer/pointer arguments and returning `u64`.
    ///
    /// # Safety
    /// Caller must ensure `symbol` has a compatible C ABI (up to 8 integer/pointer args).
    pub unsafe fn call_c8(&self, symbol: &str, args: [u64; 8]) -> Result<u64, NativeModuleError> {
        let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
            self.symbol(symbol)?;
        Ok(f(
            args[0], args[1], args[2], args[3], args[4], args[5], args[6], args[7],
        ))
    }
}

// ---------------------------------------------------------------------------
// Unaligned-safe guest memory marshaling helpers
// ---------------------------------------------------------------------------

/// Read a `T` from an arbitrary (possibly misaligned) guest address.
///
/// Mirrors `x86_runtime::exe::rd` using unaligned memory reads so x86-64 guest
/// pointers at odd or 4-byte offsets never fault or trigger UB on ARM64.
///
/// # Safety
/// `addr` must point to at least `size_of::<T>()` readable bytes.
#[inline]
pub unsafe fn guest_rd<T: Copy>(addr: usize) -> T {
    crate::strings::rd(addr as *const T)
}

/// Write a `T` to an arbitrary (possibly misaligned) guest address.
///
/// Mirrors `x86_runtime::exe::wr` using unaligned memory writes.
///
/// # Safety
/// `addr` must point to at least `size_of::<T>()` writable bytes.
#[inline]
pub unsafe fn guest_wr<T: Copy>(addr: usize, val: T) {
    crate::strings::wr(addr as *mut T, val);
}

/// Copy an input struct from a possibly misaligned guest pointer into an aligned host
/// stack temporary and pass `&T` to `f` (e.g., a native `.dylib` C call).
///
/// Returns `None` if `guest_ptr` is null.
///
/// # Safety
/// When non-null, `guest_ptr` must point to `size_of::<T>()` readable guest bytes.
#[inline]
pub unsafe fn with_guest_in<T: Copy, R>(
    guest_ptr: *const T,
    f: impl FnOnce(&T) -> R,
) -> Option<R> {
    if guest_ptr.is_null() {
        return None;
    }
    let aligned = guest_rd::<T>(guest_ptr as usize);
    Some(f(&aligned))
}

/// Provide a zeroed/default aligned host stack temporary `&mut T` to `f` and write the
/// result back to a possibly misaligned guest output pointer.
///
/// Returns `None` if `guest_ptr` is null.
///
/// # Safety
/// When non-null, `guest_ptr` must point to `size_of::<T>()` writable guest bytes.
#[inline]
pub unsafe fn with_guest_out<T: Copy + Default, R>(
    guest_ptr: *mut T,
    f: impl FnOnce(&mut T) -> R,
) -> Option<R> {
    if guest_ptr.is_null() {
        return None;
    }
    let mut aligned = T::default();
    let res = f(&mut aligned);
    guest_wr(guest_ptr as usize, aligned);
    Some(res)
}

/// Read an input/output struct from a possibly misaligned guest pointer into an aligned
/// host temporary, pass `&mut T` to `f`, and write the modified struct back unaligned.
///
/// Returns `None` if `guest_ptr` is null.
///
/// # Safety
/// When non-null, `guest_ptr` must point to `size_of::<T>()` readable and writable bytes.
#[inline]
pub unsafe fn with_guest_inout<T: Copy, R>(
    guest_ptr: *mut T,
    f: impl FnOnce(&mut T) -> R,
) -> Option<R> {
    if guest_ptr.is_null() {
        return None;
    }
    let mut aligned = guest_rd::<T>(guest_ptr as usize);
    let res = f(&mut aligned);
    guest_wr(guest_ptr as usize, aligned);
    Some(res)
}

// ---------------------------------------------------------------------------
// W^X-safe Win64 <-> AAPCS64 forwarding thunk pool (IntPtr8 C ABI)
// ---------------------------------------------------------------------------
//
// Manifest-forwarded thunks explicitly support the integer/pointer C ABI
// (`NativeExportAbi::IntPtr8`: up to 8 integer/pointer arguments, integer/pointer
// or void return). Native C exports with floating-point by-value parameters or
// returns must NOT be forwarded through these integer slots; use a typed wrapper
// combining `NativeModule::symbol` with `win64_bridge!` / `bridge_entry!`.
//
// Once a thunk slot is published for `(guest_dll, guest_export)`, its address is
// permanently associated with that export and is NEVER recycled for another export
// or DLL: re-registration updates its target in place, and removed exports are
// marked `Revoked` while being removed from `DllRegistry`.

#[derive(Clone)]
enum ThunkSlot {
    Free,
    Bound {
        /// Keeps the owning `NativeModule` alive while the export is registered.
        _module: Arc<NativeModule>,
        target: usize,
        /// Per-parameter integer normalization for Apple ARM64 / System V caller-extension
        /// of narrow integers (`i8`/`u8`/`i16`/`u16`/`bool`).
        param_norms: [port_manifest::NativeIntNorm; 8],
    },
    Revoked {
        err: NativeModuleError,
    },
}

const THUNK_POOL_SIZE: usize = 64;

fn thunk_slots() -> &'static RwLock<Vec<ThunkSlot>> {
    static SLOTS: OnceLock<RwLock<Vec<ThunkSlot>>> = OnceLock::new();
    SLOTS.get_or_init(|| RwLock::new(vec![ThunkSlot::Free; THUNK_POOL_SIZE]))
}

/// Permanent mapping `(norm_dll, guest_export) -> slot_idx`.
/// Published slot indices are never recycled to unrelated exports so existing IAT
/// entries and previously returned `GetProcAddress` pointers never alias another API.
fn published_slots() -> &'static RwLock<BTreeMap<(String, String), usize>> {
    static PUB: OnceLock<RwLock<BTreeMap<(String, String), usize>>> = OnceLock::new();
    PUB.get_or_init(|| RwLock::new(BTreeMap::new()))
}

#[inline]
unsafe fn dispatch_thunk_slot(
    slot_idx: usize,
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
    a7: u64,
) -> u64 {
    let slot = {
        let g = thunk_slots().read().unwrap_or_else(|e| e.into_inner());
        g.get(slot_idx).cloned().unwrap_or(ThunkSlot::Free)
    };
    match slot {
        ThunkSlot::Bound {
            target,
            param_norms,
            ..
        } => {
            let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                std::mem::transmute(target);
            f(
                param_norms[0].normalize(a0),
                param_norms[1].normalize(a1),
                param_norms[2].normalize(a2),
                param_norms[3].normalize(a3),
                param_norms[4].normalize(a4),
                param_norms[5].normalize(a5),
                param_norms[6].normalize(a6),
                param_norms[7].normalize(a7),
            )
        }
        ThunkSlot::Revoked { err } => {
            report_failure("native_module::thunk_call", &err);
            // Trap rather than fabricating a universal return value: `0` looks like
            // `S_OK`/`EOS_Success`, while `E_NOTIMPL` looks like `TRUE` or a non-null
            // pointer to `BOOL`- or pointer-returning callers.
            panic!("native_module: invoked revoked forwarding thunk slot {slot_idx}: {err}");
        }
        ThunkSlot::Free => {
            let e = NativeModuleError::SymbolMissing {
                module: "<unbound>".to_string(),
                symbol: format!("slot_{slot_idx}"),
                detail: "forwarding thunk slot is not bound".to_string(),
            };
            report_failure("native_module::thunk_call", &e);
            panic!("native_module: invoked unbound forwarding thunk slot {slot_idx}: {e}");
        }
    }
}

macro_rules! define_thunk_pool {
    ($($idx:literal => $fn_name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $fn_name(
                a0: u64,
                a1: u64,
                a2: u64,
                a3: u64,
                a4: u64,
                a5: u64,
                a6: u64,
                a7: u64,
            ) -> u64 {
                dispatch_thunk_slot($idx, a0, a1, a2, a3, a4, a5, a6, a7)
            }
        )*

        const THUNK_FNS: [*const (); THUNK_POOL_SIZE] = [
            $($fn_name as *const (),)*
        ];
    };
}

define_thunk_pool!(
    0 => native_thunk_00,   1 => native_thunk_01,   2 => native_thunk_02,   3 => native_thunk_03,
    4 => native_thunk_04,   5 => native_thunk_05,   6 => native_thunk_06,   7 => native_thunk_07,
    8 => native_thunk_08,   9 => native_thunk_09,  10 => native_thunk_10,  11 => native_thunk_11,
   12 => native_thunk_12,  13 => native_thunk_13,  14 => native_thunk_14,  15 => native_thunk_15,
   16 => native_thunk_16,  17 => native_thunk_17,  18 => native_thunk_18,  19 => native_thunk_19,
   20 => native_thunk_20,  21 => native_thunk_21,  22 => native_thunk_22,  23 => native_thunk_23,
   24 => native_thunk_24,  25 => native_thunk_25,  26 => native_thunk_26,  27 => native_thunk_27,
   28 => native_thunk_28,  29 => native_thunk_29,  30 => native_thunk_30,  31 => native_thunk_31,
   32 => native_thunk_32,  33 => native_thunk_33,  34 => native_thunk_34,  35 => native_thunk_35,
   36 => native_thunk_36,  37 => native_thunk_37,  38 => native_thunk_38,  39 => native_thunk_39,
   40 => native_thunk_40,  41 => native_thunk_41,  42 => native_thunk_42,  43 => native_thunk_43,
   44 => native_thunk_44,  45 => native_thunk_45,  46 => native_thunk_46,  47 => native_thunk_47,
   48 => native_thunk_48,  49 => native_thunk_49,  50 => native_thunk_50,  51 => native_thunk_51,
   52 => native_thunk_52,  53 => native_thunk_53,  54 => native_thunk_54,  55 => native_thunk_55,
   56 => native_thunk_56,  57 => native_thunk_57,  58 => native_thunk_58,  59 => native_thunk_59,
   60 => native_thunk_60,  61 => native_thunk_61,  62 => native_thunk_62,  63 => native_thunk_63,
);

/// Allocate a permanent thunk slot for `(norm_dll, guest_export)`, or update its
/// existing published slot in place if this `(norm_dll, guest_export)` was bound before.
fn bind_or_update_thunk_slot(
    norm_dll: &str,
    guest_export: &str,
    state: ThunkSlot,
) -> Result<(usize, *const ()), NativeModuleError> {
    let key = (norm_dll.to_string(), guest_export.to_string());
    let mut pub_map = published_slots().write().unwrap_or_else(|e| e.into_inner());
    let mut slots = thunk_slots().write().unwrap_or_else(|e| e.into_inner());

    let idx = if let Some(&existing_idx) = pub_map.get(&key) {
        existing_idx
    } else {
        let Some(free_idx) = slots.iter().position(|s| matches!(s, ThunkSlot::Free)) else {
            let e = NativeModuleError::ThunkPoolExhausted {
                module: norm_dll.to_string(),
                symbol: guest_export.to_string(),
            };
            report_failure("native_module::bind_or_update_thunk_slot", &e);
            return Err(e);
        };
        pub_map.insert(key, free_idx);
        free_idx
    };

    slots[idx] = state;
    let ptr = THUNK_FNS[idx];
    crate::register_native_va(ptr as usize as u64, ptr as usize);
    Ok((idx, ptr))
}

/// Mark previously published slots for `norm_dll` that are NOT in `kept_exports` as
/// `ThunkSlot::Revoked` without freeing or recycling them to unrelated exports.
fn revoke_removed_slots(
    norm_dll: &str,
    kept_exports: &std::collections::BTreeSet<String>,
    reason: &NativeModuleError,
) {
    let pub_map = published_slots().read().unwrap_or_else(|e| e.into_inner());
    let mut slots = thunk_slots().write().unwrap_or_else(|e| e.into_inner());
    for ((dll, export_name), &idx) in pub_map.iter() {
        if dll == norm_dll && !kept_exports.contains(export_name) {
            if let Some(slot) = slots.get_mut(idx) {
                if !matches!(slot, ThunkSlot::Free) {
                    *slot = ThunkSlot::Revoked {
                        err: reason.clone(),
                    };
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Manifest-driven binding & DllRegistry integration
// ---------------------------------------------------------------------------

/// Status of one guest export bound to a native host `.dylib`.
#[derive(Debug, Clone)]
pub struct ExportBindingStatus {
    pub guest_export: String,
    pub host_symbol: String,
    pub thunk_ptr: Option<*const ()>,
    pub error: Option<NativeModuleError>,
}

// SAFETY: `thunk_ptr` points to immutable compiled code in `THUNK_FNS`.
unsafe impl Send for ExportBindingStatus {}
unsafe impl Sync for ExportBindingStatus {}

/// Runtime record for a guest DLL bound to a user-supplied native host `.dylib`.
#[derive(Debug)]
pub struct NativeModuleBinding {
    pub guest_dll: String,
    pub resolved_path: PathBuf,
    pub module: Result<Arc<NativeModule>, NativeModuleError>,
    pub exports: Vec<ExportBindingStatus>,
}

impl NativeModuleBinding {
    /// Returns the loaded [`NativeModule`] handle when `dlopen` succeeded.
    pub fn loaded_module(&self) -> Option<&Arc<NativeModule>> {
        self.module.as_ref().ok()
    }

    /// Returns the load error if `dlopen` failed.
    pub fn load_error(&self) -> Option<&NativeModuleError> {
        self.module.as_ref().err()
    }

    /// Look up the binding status for a specific guest export name.
    pub fn export_status(&self, guest_export: &str) -> Option<&ExportBindingStatus> {
        self.exports.iter().find(|e| e.guest_export == guest_export)
    }
}

static REGISTERED_BINDINGS: OnceLock<RwLock<BTreeMap<String, Arc<NativeModuleBinding>>>> =
    OnceLock::new();

fn bindings_table() -> &'static RwLock<BTreeMap<String, Arc<NativeModuleBinding>>> {
    REGISTERED_BINDINGS.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// Resolve a configured native-module path (relative paths resolve against `base_dir`).
pub fn resolve_module_path(raw_path: &str, base_dir: &Path) -> PathBuf {
    let trimmed = raw_path.trim();
    let p = Path::new(trimmed);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    }
}

/// Bind one guest DLL to a user-supplied native `.dylib`, validate each export's
/// calling convention (`NativeExportAbi::IntPtr8`), allocate or update its permanent
/// Win64 <-> AAPCS64 forwarding thunk, and publish ONLY resolved exports in
/// [`crate::DllRegistry`].
///
/// # Honest failure propagation
/// * If `dlopen` fails (missing module, wrong architecture, load error), **nothing**
///   is published to `DllRegistry` (any stale registration for `guest_dll` is removed
///   and its prior slots are revoked without recycling), so `LoadLibrary` /
///   `DllRegistry::find_builtin` / `DllRegistry::lookup` fail honestly rather than
///   returning a callable stub that returns `0` (`S_OK` / `EOS_Success`).
/// * If an individual export fails ABI validation (`UnsupportedAbi`) or `dlsym`
///   (`SymbolMissing`), that export is NOT published to `DllRegistry` (`lookup` returns
///   `None`, matching `ERROR_PROC_NOT_FOUND` / trap thunk behavior).
pub fn register_native_module(
    guest_dll: &str,
    resolved_path: PathBuf,
    exports: &BTreeMap<String, port_manifest::NativeExportSpec>,
) -> Arc<NativeModuleBinding> {
    let norm_dll = crate::canonical_dll(guest_dll);
    // Protect/pin the configured native-module path, inode, and all transitive non-system
    // Mach-O dependencies (`@loader_path`/`@executable_path`/`@rpath`) against guest VFS
    // mutation before `dlopen` and before guest code executes. Fail closed if dependency
    // protection cannot complete.
    let open_res = match protect_native_module_tree(&resolved_path) {
        Ok(()) => NativeModule::open(&resolved_path).map(Arc::new),
        Err(prot_err) => Err(prot_err),
    };

    let mut statuses = Vec::with_capacity(exports.len());
    let mut builtin_exports: Vec<crate::Export> = Vec::new();
    let mut kept_exports = std::collections::BTreeSet::new();

    // Mark this DLL authoritative for native-module routing so failed loads and
    // missing/rejected exports NEVER fall back to compiled-in offline builtin tables.
    crate::mark_native_authoritative_dll(&norm_dll, true);
    // Clear stale DllRegistry overrides for this DLL before publishing the new set.
    crate::clear_export_overrides_for_dll(&norm_dll);

    match &open_res {
        Err(load_err) => {
            crate::replace_extra_builtin_dll(&norm_dll, None);
            revoke_removed_slots(&norm_dll, &kept_exports, load_err);
            for (guest_name, exp_spec) in exports {
                statuses.push(ExportBindingStatus {
                    guest_export: guest_name.clone(),
                    host_symbol: exp_spec.symbol.clone(),
                    thunk_ptr: None,
                    error: Some(load_err.clone()),
                });
            }
        }
        Ok(module) => {
            for (guest_name, exp_spec) in exports {
                let param_norms = match &exp_spec.abi {
                    port_manifest::NativeExportAbi::IntPtr8 { param_norms, .. } => *param_norms,
                    port_manifest::NativeExportAbi::Unsupported(abi) => {
                        let abi_err = NativeModuleError::UnsupportedAbi {
                            module: norm_dll.clone(),
                            symbol: exp_spec.symbol.clone(),
                            abi: abi.clone(),
                            detail: "manifest forwarding supports IntPtr8 (<= 8 integer/pointer args, int/ptr/void return) only; use NativeModule::symbol with win64_bridge! for floating-point ABIs".to_string(),
                        };
                        report_failure("native_module::validate_abi", &abi_err);
                        statuses.push(ExportBindingStatus {
                            guest_export: guest_name.clone(),
                            host_symbol: exp_spec.symbol.clone(),
                            thunk_ptr: None,
                            error: Some(abi_err),
                        });
                        continue;
                    }
                };

                match module.symbol_raw(&exp_spec.symbol) {
                    Ok(raw_ptr) => {
                        let state = ThunkSlot::Bound {
                            _module: Arc::clone(module),
                            target: raw_ptr as usize,
                            param_norms,
                        };
                        match bind_or_update_thunk_slot(&norm_dll, guest_name, state) {
                            Ok((_idx, thunk_ptr)) => {
                                kept_exports.insert(guest_name.clone());
                                let leaked_export_name: &'static str =
                                    Box::leak(guest_name.clone().into_boxed_str());
                                builtin_exports.push(crate::Export {
                                    name: leaked_export_name,
                                    ptr: crate::Ptr(thunk_ptr),
                                });
                                crate::DllRegistry::register_export_override(
                                    &norm_dll,
                                    guest_name.clone(),
                                    thunk_ptr,
                                );
                                statuses.push(ExportBindingStatus {
                                    guest_export: guest_name.clone(),
                                    host_symbol: exp_spec.symbol.clone(),
                                    thunk_ptr: Some(thunk_ptr),
                                    error: None,
                                });
                            }
                            Err(pool_err) => {
                                statuses.push(ExportBindingStatus {
                                    guest_export: guest_name.clone(),
                                    host_symbol: exp_spec.symbol.clone(),
                                    thunk_ptr: None,
                                    error: Some(pool_err),
                                });
                            }
                        }
                    }
                    Err(sym_err) => {
                        statuses.push(ExportBindingStatus {
                            guest_export: guest_name.clone(),
                            host_symbol: exp_spec.symbol.clone(),
                            thunk_ptr: None,
                            error: Some(sym_err),
                        });
                    }
                }
            }

            let revoked_reason = NativeModuleError::SymbolMissing {
                module: norm_dll.clone(),
                symbol: "<removed>".to_string(),
                detail: "export removed or failed during native module re-registration".to_string(),
            };
            revoke_removed_slots(&norm_dll, &kept_exports, &revoked_reason);

            if builtin_exports.is_empty() {
                crate::replace_extra_builtin_dll(&norm_dll, None);
            } else {
                let leaked_dll_name: &'static str =
                    Box::leak(norm_dll.clone().into_boxed_str());
                let leaked_exports: &'static [crate::Export] =
                    Box::leak(builtin_exports.into_boxed_slice());
                crate::replace_extra_builtin_dll(
                    &norm_dll,
                    Some(crate::BuiltinDll {
                        name: leaked_dll_name,
                        exports: leaked_exports,
                        ordinals: &[],
                    }),
                );
            }
        }
    }

    let binding = Arc::new(NativeModuleBinding {
        guest_dll: norm_dll.clone(),
        resolved_path,
        module: open_res,
        exports: statuses,
    });

    bindings_table()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(norm_dll, Arc::clone(&binding));

    binding
}

/// Configure and register all `[native_modules."<dll>"]` entries from a `GameManifest`.
pub fn configure_from_manifest(
    manifest: &port_manifest::GameManifest,
    base_dir: &Path,
) -> Vec<Arc<NativeModuleBinding>> {
    let mut out = Vec::with_capacity(manifest.native_modules.len());
    for (dll, spec) in &manifest.native_modules {
        let resolved = resolve_module_path(&spec.path, base_dir);
        let binding = register_native_module(dll, resolved, &spec.exports);
        out.push(binding);
    }
    out
}

/// Fail-closed handler for `[native_modules."<dll>"]` in `PORT_CHILD_PROCESS=1` mode:
/// never calls `dlopen`, protects every configured path against guest VFS writes/renames,
/// marks each declared guest DLL authoritative (preventing fallback to compiled-in offline
/// builtins), clears any stale overrides/slots, and records an honest load error.
pub fn disable_for_child_process(
    manifest: &port_manifest::GameManifest,
    base_dir: &Path,
) -> Vec<Arc<NativeModuleBinding>> {
    let mut out = Vec::with_capacity(manifest.native_modules.len());
    let empty_kept = std::collections::BTreeSet::new();
    for (dll, spec) in &manifest.native_modules {
        let norm_dll = crate::canonical_dll(dll);
        let resolved = resolve_module_path(&spec.path, base_dir);
        let _ = protect_native_module_tree(&resolved);
        crate::mark_native_authoritative_dll(&norm_dll, true);
        crate::clear_export_overrides_for_dll(&norm_dll);
        crate::replace_extra_builtin_dll(&norm_dll, None);

        let err_val = NativeModuleError::LoadFailed {
            path: resolved.clone(),
            detail: "disk-sourced native modules are disabled in PORT_CHILD_PROCESS=1 child mode"
                .to_string(),
        };
        report_failure("native_module::child_process_disabled", &err_val);
        revoke_removed_slots(&norm_dll, &empty_kept, &err_val);

        let statuses = spec
            .exports
            .iter()
            .map(|(guest_name, exp_spec)| ExportBindingStatus {
                guest_export: guest_name.clone(),
                host_symbol: exp_spec.symbol.clone(),
                thunk_ptr: None,
                error: Some(err_val.clone()),
            })
            .collect();

        let binding = Arc::new(NativeModuleBinding {
            guest_dll: norm_dll.clone(),
            resolved_path: resolved,
            module: Err(err_val),
            exports: statuses,
        });
        bindings_table()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(norm_dll, Arc::clone(&binding));
        out.push(binding);
    }
    out
}

/// Query a previously registered native module binding by guest DLL name.
pub fn get_binding(guest_dll: &str) -> Option<Arc<NativeModuleBinding>> {
    let norm = crate::canonical_dll(guest_dll);
    bindings_table()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&norm)
        .cloned()
}

/// Unregister a native module binding from `DllRegistry` and revoke its published slots
/// without recycling slot indices (for test isolation).
#[cfg(test)]
pub(crate) fn unregister_for_test(guest_dll: &str) {
    let norm = crate::canonical_dll(guest_dll);
    bindings_table()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&norm);
    crate::mark_native_authoritative_dll(&norm, false);
    crate::clear_export_overrides_for_dll(&norm);
    crate::replace_extra_builtin_dll(&norm, None);
    let empty = std::collections::BTreeSet::new();
    let reason = NativeModuleError::SymbolMissing {
        module: norm.clone(),
        symbol: "<unregistered>".to_string(),
        detail: "native module unregistered in test teardown".to_string(),
    };
    revoke_removed_slots(&norm, &empty, &reason);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "port-factory-native-mod-{prefix}-{}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Plain C test-double fixture for verifying dlopen/dlsym, Win64<->AAPCS64 forwarding,
    /// pointer/struct marshaling, and error paths. Never presented as anti-cheat.
    const FIXTURE_C_SRC: &str = r#"
#include <stdint.h>
#include <stddef.h>

typedef struct {
    uint32_t tag;
    uint64_t payload;
    int32_t  delta;
    uint8_t  flags;
    uint8_t  _pad[3];
} FixtureRecord;

int64_t fixture_add(int64_t a, int64_t b) {
    return a + b;
}

uint64_t fixture_sum8(
    uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7
) {
    return a0 * 1 + a1 * 2 + a2 * 3 + a3 * 4 + a4 * 5 + a5 * 6 + a6 * 7 + a7 * 8;
}

int32_t fixture_transform_record(const FixtureRecord *in_rec, FixtureRecord *out_rec) {
    if (!in_rec || !out_rec) {
        return -1;
    }
    out_rec->tag = in_rec->tag ^ 0xA5A50001u;
    out_rec->payload = in_rec->payload + (uint64_t)(int64_t)in_rec->delta;
    out_rec->delta = in_rec->delta * 2;
    out_rec->flags = (uint8_t)(in_rec->flags | 0x80u);
    out_rec->_pad[0] = 0;
    out_rec->_pad[1] = 0;
    out_rec->_pad[2] = 0;
    return 0;
}

double fixture_scale_f32(uint32_t id, float factor, double bias) {
    return ((double)id) * ((double)factor) + bias;
}

int32_t fixture_narrow_args(signed char x, unsigned short y, _Bool flag) {
    return (int32_t)x + (int32_t)y + (flag ? 100 : 0);
}
"#;

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    struct FixtureRecord {
        tag: u32,
        payload: u64,
        delta: i32,
        flags: u8,
        _pad: [u8; 3],
    }

    fn compile_fixture_dylib(dir: &Path, name: &str, arch_flag: Option<&str>) -> PathBuf {
        let src = dir.join(format!("{name}.c"));
        let out = dir.join(format!("lib{name}.dylib"));
        std::fs::write(&src, FIXTURE_C_SRC).expect("write fixture C source");

        let mut cmd = Command::new("cc");
        cmd.arg("-dynamiclib").arg("-O2");
        if let Some(arch) = arch_flag {
            cmd.arg("-arch").arg(arch);
        }
        cmd.arg(&src).arg("-o").arg(&out);
        let output = cmd.output().expect("invoke cc to build fixture dylib");
        assert!(
            output.status.success(),
            "cc failed building fixture dylib ({arch_flag:?}): {}",
            String::from_utf8_lossy(&output.stderr)
        );
        out
    }

    #[test]
    fn host_identity_reports_real_host_never_wine_or_linux() {
        let id = HostIdentity::current();
        assert!(id.translator, "translator must be true");
        assert!(!id.runtime_version.is_empty());
        #[cfg(target_os = "macos")]
        assert_eq!(id.os, "macos");
        #[cfg(target_arch = "aarch64")]
        assert_eq!(id.arch, "aarch64");

        let os_lower = id.os.to_ascii_lowercase();
        assert_ne!(os_lower, "linux");
        assert_ne!(os_lower, "windows");
        assert!(!os_lower.contains("wine"));

        let c_id = id.as_c();
        assert_eq!(c_id.struct_size as usize, std::mem::size_of::<HostIdentityC>());
        assert_eq!(c_id.translator, 1);
        unsafe {
            assert_eq!(CStr::from_ptr(c_id.os).to_str().unwrap(), id.os);
            assert_eq!(CStr::from_ptr(c_id.arch).to_str().unwrap(), id.arch);
            assert_eq!(
                CStr::from_ptr(c_id.runtime_version).to_str().unwrap(),
                id.runtime_version
            );
        }
    }

    #[test]
    fn dlopen_call_forwarding_unaligned_struct_marshaling_and_win64_bridge() {
        let _prot_guard = crate::path::tests::snapshot_protected_native_for_test();
        let tmp = TempDir::new("ok");
        let dylib_path = compile_fixture_dylib(&tmp.0, "fixture_ok", None);

        // 1. Direct NativeModule::open + call_c8
        let module = NativeModule::open(&dylib_path).expect("open host fixture dylib");
        unsafe {
            let sum = module
                .call_c8("fixture_add", [40, 2, 0, 0, 0, 0, 0, 0])
                .expect("call fixture_add");
            assert_eq!(sum as i64, 42);

            let weighted = module
                .call_c8("fixture_sum8", [1, 2, 3, 4, 5, 6, 7, 8])
                .expect("call fixture_sum8");
            // 1*1 + 2*2 + 3*3 + 4*4 + 5*5 + 6*6 + 7*7 + 8*8 = 204
            assert_eq!(weighted, 204);
        }

        // 2. Unaligned guest pointer & struct marshaling through with_guest_in / with_guest_out
        type TransformFn =
            unsafe extern "C" fn(*const FixtureRecord, *mut FixtureRecord) -> i32;
        let transform: TransformFn =
            unsafe { module.symbol("fixture_transform_record").expect("resolve transform") };

        // Deliberately place both input and output structs at odd, misaligned offsets (+1 and +3).
        let mut raw_in = [0u8; std::mem::size_of::<FixtureRecord>() + 8];
        let mut raw_out = [0xCCu8; std::mem::size_of::<FixtureRecord>() + 8];
        let unaligned_in = unsafe { raw_in.as_mut_ptr().add(1) as *mut FixtureRecord };
        let unaligned_out = unsafe { raw_out.as_mut_ptr().add(3) as *mut FixtureRecord };
        assert_ne!((unaligned_in as usize) % std::mem::align_of::<FixtureRecord>(), 0);
        assert_ne!((unaligned_out as usize) % std::mem::align_of::<FixtureRecord>(), 0);

        let input = FixtureRecord {
            tag: 0x1234_5678,
            payload: 1000,
            delta: -25,
            flags: 0x05,
            _pad: [0; 3],
        };
        unsafe {
            guest_wr(unaligned_in as usize, input);
            let rc = with_guest_in(unaligned_in, |in_aligned| {
                with_guest_out(unaligned_out, |out_aligned| {
                    transform(in_aligned as *const _, out_aligned as *mut _)
                })
                .unwrap()
            })
            .unwrap();
            assert_eq!(rc, 0);
            let got: FixtureRecord = guest_rd(unaligned_out as usize);
            assert_eq!(got.tag, 0x1234_5678 ^ 0xA5A5_0001);
            assert_eq!(got.payload, 975);
            assert_eq!(got.delta, -50);
            assert_eq!(got.flags, 0x85);
            // Null pointer check returns None cleanly.
            assert!(with_guest_in::<FixtureRecord, i32>(std::ptr::null(), |_| 1).is_none());
            assert!(with_guest_out::<FixtureRecord, i32>(std::ptr::null_mut(), |_| 1).is_none());
        }

        // 3. Mixed int + float Win64 <-> AAPCS64 bridge via Slots
        type ScaleFn = unsafe extern "C" fn(u32, f32, f64) -> f64;
        let scale: ScaleFn =
            unsafe { module.symbol("fixture_scale_f32").expect("resolve scale_f32") };
        let mut int_slots = [0u64; 16];
        int_slots[0] = 10; // slot 1: id = 10
        let xmm_slots = [0u64, 2.5f32.to_bits() as u64, 1.25f64.to_bits(), 0];
        let mut s = crate::bridge::Slots::new(int_slots, xmm_slots);
        let scaled = unsafe { scale(s.next::<u32>(), s.next::<f32>(), s.next::<f64>()) };
        assert!((scaled - 26.25).abs() < 1e-9, "expected 26.25, got {scaled}");

        // 4. Manifest -> DllRegistry -> Win64 forwarding thunk call
        // Includes valid IntPtr8 exports, a missing symbol, and an unsupported float ABI export.
        let manifest_src = format!(
            r#"
[app]
id = "fixture-test"

[native_modules."test_fixture_mod.dll"]
path = "{}"
exports = [
    "FixtureAdd -> fixture_add",
    "FixtureSum8 -> fixture_sum8",
    "FixtureNarrow -> fixture_narrow_args(i8, u16, bool) -> i32",
    "MissingExport -> does_not_exist_sym",
    "FloatExport -> fixture_scale_f32(u32, f32, f64) -> f64",
]
"#,
            dylib_path.file_name().unwrap().to_string_lossy()
        );
        let manifest = port_manifest::GameManifest::parse(&manifest_src);
        let bindings = crate::DllRegistry::register_native_modules_from_manifest(&manifest, &tmp.0);
        assert_eq!(bindings.len(), 1);
        assert!(bindings[0].loaded_module().is_some());
        assert!(crate::DllRegistry::find_builtin("test_fixture_mod.dll").is_some());

        let add_ptr = crate::DllRegistry::lookup("test_fixture_mod.dll", "FixtureAdd")
            .expect("FixtureAdd registered in DllRegistry");
        let sum8_ptr = crate::DllRegistry::lookup("test_fixture_mod.dll", "FixtureSum8")
            .expect("FixtureSum8 registered in DllRegistry");
        let narrow_ptr = crate::DllRegistry::lookup("test_fixture_mod.dll", "FixtureNarrow")
            .expect("FixtureNarrow registered in DllRegistry");

        // Missing symbols and unsupported floating-point ABIs must NOT be registered as callable
        // exports (never silently returning 0 / S_OK or dropping XMM args).
        assert!(
            crate::DllRegistry::lookup("test_fixture_mod.dll", "MissingExport").is_none(),
            "missing dlsym export must not be registered in DllRegistry"
        );
        assert!(matches!(
            bindings[0].export_status("MissingExport").and_then(|s| s.error.as_ref()),
            Some(NativeModuleError::SymbolMissing { .. })
        ));
        assert!(
            crate::DllRegistry::lookup("test_fixture_mod.dll", "FloatExport").is_none(),
            "unsupported float ABI export must not be registered in IntPtr8 thunk pool"
        );
        assert!(matches!(
            bindings[0].export_status("FloatExport").and_then(|s| s.error.as_ref()),
            Some(NativeModuleError::UnsupportedAbi { .. })
        ));

        unsafe {
            let add_fn: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                std::mem::transmute(add_ptr);
            assert_eq!(add_fn(100, 23, 0, 0, 0, 0, 0, 0) as i64, 123);

            let sum8_fn: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                std::mem::transmute(sum8_ptr);
            assert_eq!(sum8_fn(10, 20, 30, 40, 50, 60, 70, 80), 2040);

            // Narrow integer args with dirty upper Win64 register bits must be sign-/zero-extended
            // for Apple ARM64 caller-extension rules:
            //   x = 0xDEAD_BEEF_CAFE_00FF -> i8(-1)
            //   y = 0x1234_5678_9ABC_002A -> u16(42)
            //   flag = 0xDEAD_0000_0000_0000 -> bool(false, low byte is 0)
            //   expected: -1 + 42 + 0 = 41
            let narrow_fn: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                std::mem::transmute(narrow_ptr);
            let res_false = narrow_fn(
                0xDEAD_BEEF_CAFE_00FF,
                0x1234_5678_9ABC_002A,
                0xDEAD_0000_0000_0000,
                0,
                0,
                0,
                0,
                0,
            ) as i32;
            assert_eq!(res_false, 41);
            // With low byte non-zero (0x01) -> flag=true -> -1 + 42 + 100 = 141.
            let res_true = narrow_fn(
                0xDEAD_BEEF_CAFE_00FF,
                0x1234_5678_9ABC_002A,
                0xDEAD_0000_0000_0001,
                0,
                0,
                0,
                0,
                0,
            ) as i32;
            assert_eq!(res_true, 141);
        }

        // 5. Re-registering the same guest DLL updates published thunk slots in place
        // and revokes removed exports without recycling their thunk addresses.
        let v2_src = r#"
#include <stdint.h>
int64_t fixture_add(int64_t a, int64_t b) { return a + b + 1000; }
int64_t fixture_other(int64_t a, int64_t b) { return a * b; }
"#;
        let v2_c = tmp.0.join("fixture_v2.c");
        let v2_dylib = tmp.0.join("libfixture_v2.dylib");
        std::fs::write(&v2_c, v2_src).unwrap();
        let st = Command::new("cc")
            .args(["-dynamiclib", "-O2"])
            .arg(&v2_c)
            .arg("-o")
            .arg(&v2_dylib)
            .status()
            .unwrap();
        assert!(st.success(), "cc failed compiling v2 fixture");

        let mut v2_exports = BTreeMap::new();
        v2_exports.insert(
            "FixtureAdd".to_string(),
            port_manifest::NativeExportSpec::intptr8("fixture_add"),
        );
        // FixtureSum8 is intentionally removed in v2!
        let b2 = register_native_module("test_fixture_mod.dll", v2_dylib.clone(), &v2_exports);
        assert!(b2.loaded_module().is_some());

        let add_ptr_v2 = crate::DllRegistry::lookup("test_fixture_mod.dll", "FixtureAdd")
            .expect("FixtureAdd still registered after reload");
        assert_eq!(
            add_ptr_v2, add_ptr,
            "re-registering must keep published thunk address stable in place"
        );
        assert!(
            crate::DllRegistry::lookup("test_fixture_mod.dll", "FixtureSum8").is_none(),
            "removed export must be cleared from DllRegistry"
        );

        // Registering a brand-new DLL must NEVER recycle FixtureSum8's revoked slot address.
        let mut other_exports = BTreeMap::new();
        other_exports.insert(
            "OtherMul".to_string(),
            port_manifest::NativeExportSpec::intptr8("fixture_other"),
        );
        let b_other = register_native_module("test_other_mod.dll", v2_dylib, &other_exports);
        assert!(b_other.loaded_module().is_some());
        let other_ptr = crate::DllRegistry::lookup("test_other_mod.dll", "OtherMul")
            .expect("OtherMul registered");
        assert_ne!(
            other_ptr, sum8_ptr,
            "published slot from removed export must never be recycled to another export"
        );

        unsafe {
            // Existing IAT pointer `add_ptr` now dispatches to v2's implementation!
            let add_fn: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                std::mem::transmute(add_ptr);
            assert_eq!(add_fn(100, 23, 0, 0, 0, 0, 0, 0) as i64, 1123);

            // Stale pointer to removed `sum8_ptr` must trap rather than fabricate any
            // universal return value (`0` / `S_OK` or `E_NOTIMPL` / non-null pointer).
            crate::teb::set_last_error(0);
            let sum8_slot_idx = THUNK_FNS
                .iter()
                .position(|&p| p == sum8_ptr)
                .expect("sum8_ptr must be in THUNK_FNS");
            let trapped = std::panic::catch_unwind(|| {
                dispatch_thunk_slot(sum8_slot_idx, 1, 2, 3, 4, 5, 6, 7, 8)
            });
            assert!(
                trapped.is_err(),
                "invoking a revoked thunk slot must trap instead of returning a fabricated value"
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_PROC_NOT_FOUND);

            let mul_fn: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                std::mem::transmute(other_ptr);
            assert_eq!(mul_fn(6, 7, 0, 0, 0, 0, 0, 0), 42);
        }

        unregister_for_test("test_fixture_mod.dll");
        unregister_for_test("test_other_mod.dll");

        // 6. Aliased DLL names (e.g. `d3dcompiler_46.dll` -> canonical `d3dcompiler_47.dll`) publish
        // and resolve consistently through `find_builtin`, `lookup`, and `get_binding`.
        let mut alias_exps = BTreeMap::new();
        alias_exps.insert(
            "D3DCreateBlob".to_string(),
            port_manifest::NativeExportSpec::intptr8("fixture_add"),
        );
        let b_alias = register_native_module("d3dcompiler_46.dll", dylib_path, &alias_exps);
        assert!(b_alias.loaded_module().is_some());
        assert_eq!(b_alias.guest_dll, "d3dcompiler_47.dll");
        let found_alias = crate::DllRegistry::find_builtin("d3dcompiler_46.dll")
            .expect("aliased native module must be discoverable via find_builtin");
        assert_eq!(found_alias.name, "d3dcompiler_47.dll");
        assert!(crate::DllRegistry::find_builtin("d3dcompiler_47.dll").is_some());
        assert!(crate::DllRegistry::native_module("d3dcompiler_46.dll").is_some());
        assert!(crate::DllRegistry::native_module("d3dcompiler_47.dll").is_some());
        let alias_fn_ptr = crate::DllRegistry::lookup("d3dcompiler_46.dll", "D3DCreateBlob")
            .expect("aliased export lookup");
        assert_eq!(
            crate::DllRegistry::lookup("d3dcompiler_47.dll", "D3DCreateBlob"),
            Some(alias_fn_ptr)
        );
        // Unlisted exports on the aliased canonical DLL still fail closed (no builtin fallback).
        assert!(crate::DllRegistry::lookup("d3dcompiler_47.dll", "D3DReflect").is_none());
        unregister_for_test("d3dcompiler_46.dll");
        assert!(crate::DllRegistry::find_builtin("d3dcompiler_47.dll").is_some());
        assert!(crate::DllRegistry::lookup("d3dcompiler_47.dll", "D3DReflect").is_some());
    }

    #[test]
    fn missing_module_foreign_arch_and_missing_symbol_fail_honestly() {
        let _prot_guard = crate::path::tests::snapshot_protected_native_for_test();
        let tmp = TempDir::new("errs");

        // 1. Missing module path -> MissingModule + ERROR_MOD_NOT_FOUND
        crate::teb::set_last_error(0);
        let missing_path = tmp.0.join("does_not_exist.dylib");
        let err_missing = NativeModule::open(&missing_path).unwrap_err();
        assert!(
            matches!(err_missing, NativeModuleError::MissingModule { .. }),
            "expected MissingModule, got {err_missing:?}"
        );
        assert_eq!(err_missing.win32_error(), err::ERROR_MOD_NOT_FOUND);
        assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);

        // Missing module registered via DllRegistry must NOT publish a fake builtin or callable export.
        let mut missing_exps = BTreeMap::new();
        missing_exps.insert(
            "MissingModCall".to_string(),
            port_manifest::NativeExportSpec::intptr8("fixture_add"),
        );
        let missing_binding =
            register_native_module("test_missing_mod.dll", missing_path, &missing_exps);
        assert!(matches!(
            missing_binding.load_error(),
            Some(NativeModuleError::MissingModule { .. })
        ));
        assert!(crate::DllRegistry::find_builtin("test_missing_mod.dll").is_none());
        assert!(crate::DllRegistry::lookup("test_missing_mod.dll", "MissingModCall").is_none());
        unregister_for_test("test_missing_mod.dll");

        // 2. Foreign-architecture Mach-O dylib -> WrongArchitecture + ERROR_BAD_EXE_FORMAT
        #[cfg(target_os = "macos")]
        {
            let foreign_arch = if cfg!(target_arch = "aarch64") {
                "x86_64"
            } else {
                "arm64"
            };
            let foreign_dylib = compile_fixture_dylib(&tmp.0, "fixture_foreign", Some(foreign_arch));
            crate::teb::set_last_error(0);
            let err_arch = NativeModule::open(&foreign_dylib).unwrap_err();
            assert!(
                matches!(err_arch, NativeModuleError::WrongArchitecture { .. }),
                "expected WrongArchitecture for {foreign_arch} dylib, got {err_arch:?}"
            );
            assert_eq!(err_arch.win32_error(), err::ERROR_BAD_EXE_FORMAT);
            assert_eq!(crate::teb::last_error(), err::ERROR_BAD_EXE_FORMAT);

            // Wiring a foreign-arch module via manifest/DllRegistry rejects it honestly:
            // no builtin DLL and no callable exports are published.
            let mut exps = BTreeMap::new();
            exps.insert(
                "ForeignCall".to_string(),
                port_manifest::NativeExportSpec::intptr8("fixture_add"),
            );
            let binding = register_native_module("test_foreign_mod.dll", foreign_dylib, &exps);
            assert!(matches!(
                binding.load_error(),
                Some(NativeModuleError::WrongArchitecture { .. })
            ));
            assert!(crate::DllRegistry::find_builtin("test_foreign_mod.dll").is_none());
            assert!(crate::DllRegistry::lookup("test_foreign_mod.dll", "ForeignCall").is_none());
            unregister_for_test("test_foreign_mod.dll");
        }

        // 3. Windows PE file pointed to as a native host dylib -> WrongArchitecture
        let fake_pe = tmp.0.join("fake_win.dll");
        std::fs::write(&fake_pe, b"MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00").unwrap();
        let err_pe = NativeModule::open(&fake_pe).unwrap_err();
        assert!(
            matches!(err_pe, NativeModuleError::WrongArchitecture { .. }),
            "expected WrongArchitecture for PE file, got {err_pe:?}"
        );
        assert_eq!(err_pe.win32_error(), err::ERROR_BAD_EXE_FORMAT);

        // 4. Empty path -> InvalidPath + ERROR_INVALID_PARAMETER
        let err_empty = NativeModule::open("").unwrap_err();
        assert!(matches!(err_empty, NativeModuleError::InvalidPath { .. }));
        assert_eq!(err_empty.win32_error(), err::ERROR_INVALID_PARAMETER);

        // 5. Missing symbol in valid native dylib -> SymbolMissing + ERROR_PROC_NOT_FOUND
        let valid_dylib = compile_fixture_dylib(&tmp.0, "fixture_sym_err", None);
        let loaded = NativeModule::open(&valid_dylib).expect("open valid fixture");
        crate::teb::set_last_error(0);
        let err_sym = loaded.symbol_raw("definitely_missing_symbol_xyz").unwrap_err();
        assert!(
            matches!(err_sym, NativeModuleError::SymbolMissing { .. }),
            "expected SymbolMissing, got {err_sym:?}"
        );
        assert_eq!(err_sym.win32_error(), err::ERROR_PROC_NOT_FOUND);
        assert_eq!(crate::teb::last_error(), err::ERROR_PROC_NOT_FOUND);

        // 6. Native module replacing a compiled-in builtin DLL must fail closed (NEVER fall back
        // to the compiled-in offline builtin on load failure or for missing/unlisted exports).
        assert!(crate::DllRegistry::find_builtin("eossdk-win64-shipping.dll").is_some());
        assert!(crate::DllRegistry::lookup("eossdk-win64-shipping.dll", "EOS_Initialize").is_some());

        // 6a. Failed native load over compiled-in builtin -> find_builtin & lookup both None.
        let mut eos_fail_exps = BTreeMap::new();
        eos_fail_exps.insert(
            "EOS_Initialize".to_string(),
            port_manifest::NativeExportSpec::intptr8("fixture_add"),
        );
        let failed_override = register_native_module(
            "eossdk-win64-shipping.dll",
            tmp.0.join("missing_override.dylib"),
            &eos_fail_exps,
        );
        assert!(failed_override.load_error().is_some());
        assert!(
            crate::DllRegistry::find_builtin("eossdk-win64-shipping.dll").is_none(),
            "failed native binding over compiled-in builtin must not fall back to builtin DLL"
        );
        assert!(
            crate::DllRegistry::lookup("eossdk-win64-shipping.dll", "EOS_Initialize").is_none(),
            "failed native binding over compiled-in builtin must not fall back to offline EOS_Initialize"
        );

        // 6b. Partial native load over compiled-in builtin -> resolved native export works,
        // while missing/unlisted exports stay None instead of mixing native & offline handles.
        let mut eos_partial_exps = BTreeMap::new();
        eos_partial_exps.insert(
            "EOS_Shutdown".to_string(),
            port_manifest::NativeExportSpec::intptr8("fixture_add"),
        );
        eos_partial_exps.insert(
            "EOS_Initialize".to_string(),
            port_manifest::NativeExportSpec::intptr8("missing_init_symbol"),
        );
        let partial_override = register_native_module(
            "eossdk-win64-shipping.dll",
            valid_dylib,
            &eos_partial_exps,
        );
        assert!(partial_override.loaded_module().is_some());
        assert!(crate::DllRegistry::find_builtin("eossdk-win64-shipping.dll").is_some());
        assert!(crate::DllRegistry::lookup("eossdk-win64-shipping.dll", "EOS_Shutdown").is_some());
        assert!(
            crate::DllRegistry::lookup("eossdk-win64-shipping.dll", "EOS_Initialize").is_none(),
            "missing native export must not fall back to compiled-in EOS_Initialize"
        );
        assert!(
            crate::DllRegistry::lookup("eossdk-win64-shipping.dll", "EOS_Platform_Create").is_none(),
            "unlisted export on native-bound DLL must not fall back to compiled-in builtin"
        );

        // Restoring via test teardown brings back the compiled-in builtin cleanly.
        unregister_for_test("eossdk-win64-shipping.dll");
        assert!(crate::DllRegistry::find_builtin("eossdk-win64-shipping.dll").is_some());
        assert!(crate::DllRegistry::lookup("eossdk-win64-shipping.dll", "EOS_Initialize").is_some());
    }

    #[test]
    fn native_module_paths_are_protected_and_child_process_mode_disables_dlopen() {
        let _prot_guard = crate::path::tests::snapshot_protected_native_for_test();
        let tmp = TempDir::new("sec");
        let game_dir = tmp.0.join("Resources").join("Game");
        std::fs::create_dir_all(&game_dir).expect("create Resources/Game");

        // 1. Registering a native module placed inside a guest-writable directory protects
        // both the dylib file and its inode (and ancestor directory rename) while leaving
        // sibling guest files writable.
        let dylib_in_game = compile_fixture_dylib(&game_dir, "fixture_sec", None);
        let mut exps = BTreeMap::new();
        exps.insert(
            "FixtureAdd".to_string(),
            port_manifest::NativeExportSpec::intptr8("fixture_add"),
        );
        let b = register_native_module("test_sec_mod.dll", dylib_in_game.clone(), &exps);
        assert!(b.loaded_module().is_some());
        assert!(crate::path::is_protected_host_write(&dylib_in_game));
        assert!(crate::path::is_protected_host_remove_or_rename(&dylib_in_game));
        assert!(crate::path::is_protected_host_alias_target(&dylib_in_game));
        assert!(
            crate::path::is_protected_host_remove_or_rename(&game_dir),
            "renaming/replacing parent dir of a configured native module must be blocked"
        );
        assert!(
            !crate::path::is_protected_host_write(&game_dir.join("player_save.bin")),
            "ordinary sibling guest files in Resources/Game must remain writable"
        );

        // Even a configured path that does not exist yet on disk — including nonexistent
        // intermediate directories — must be protected so a guest cannot create a symlink
        // (`Native -> Uploads`) or drop a rogue dylib at that path later.
        let future_dir = game_dir.join("Native");
        let future_sub = future_dir.join("Sub");
        let future_dylib = future_sub.join("not_yet_present.dylib");
        let uploads_dir = game_dir.join("Uploads");
        std::fs::create_dir_all(&uploads_dir).expect("create Uploads dir");
        let b_missing =
            register_native_module("test_sec_future.dll", future_dylib.clone(), &exps);
        assert!(b_missing.load_error().is_some());
        assert!(crate::path::is_protected_host_write(&future_dylib));
        assert!(crate::path::is_protected_host_write(&future_sub));
        assert!(crate::path::is_protected_host_write(&future_dir));
        assert!(crate::path::is_protected_host_remove_or_rename(&future_dylib));
        assert!(!crate::path::is_protected_host_write(&game_dir.join("other_save.bin")));
        // Attempting to symlink the nonexistent ancestor via Win32 CreateSymbolicLinkW is denied.
        {
            let _mount_guard = crate::path::tests::protect_native_runner_scoped_for_test(
                "Q:\\",
                &game_dir,
                &dylib_in_game,
            );
            crate::path::protect_native_file(&future_dylib);
            let link_w = crate::strings::to_wide_z("Q:\\Native");
            let target_w = crate::strings::to_wide_z("Q:\\Uploads");
            crate::teb::set_last_error(0);
            let ok = unsafe {
                crate::kernel32::file::CreateSymbolicLinkW(
                    link_w.as_ptr(),
                    target_w.as_ptr(),
                    1,
                )
            };
            assert_eq!(ok, 0, "CreateSymbolicLinkW on missing protected ancestor must fail");
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert!(
                std::fs::symlink_metadata(&future_dir).is_err(),
                "symlink must not have been created at missing protected ancestor"
            );
        }
        unregister_for_test("test_sec_mod.dll");
        unregister_for_test("test_sec_future.dll");

        // 2. Child-process mode (PORT_CHILD_PROCESS=1) disables dlopen completely (no dylib
        // constructor execution), protects the path, and fails closed even over a compiled-in
        // builtin DLL like eossdk-win64-shipping.dll.
        let marker = tmp.0.join("child_ctor_should_not_exist.txt");
        let ctor_c = tmp.0.join("ctor_guard.c");
        let ctor_dylib = game_dir.join("libctor_guard.dylib");
        let ctor_src = format!(
            r#"
#include <stdio.h>
#include <stdint.h>
__attribute__((constructor)) static void on_load(void) {{
    FILE *f = fopen({:?}, "w");
    if (f) {{ fputs("loaded", f); fclose(f); }}
}}
int64_t fixture_add(int64_t a, int64_t b) {{ return a + b; }}
"#,
            marker.to_string_lossy()
        );
        std::fs::write(&ctor_c, ctor_src).unwrap();
        let st = Command::new("cc")
            .args(["-dynamiclib", "-O2"])
            .arg(&ctor_c)
            .arg("-o")
            .arg(&ctor_dylib)
            .status()
            .unwrap();
        assert!(st.success(), "cc failed compiling ctor_guard");

        let manifest_src = r#"
[app]
id = "sec-child-test"

[native_modules."eossdk-win64-shipping.dll"]
path = "Resources/Game/libctor_guard.dylib"
exports = ["EOS_Initialize -> fixture_add"]
"#;
        let manifest = port_manifest::GameManifest::parse(manifest_src);
        crate::teb::set_last_error(0);
        let disabled =
            crate::DllRegistry::disable_native_modules_for_child_process(&manifest, &tmp.0);
        assert_eq!(disabled.len(), 1);
        assert!(disabled[0].loaded_module().is_none());
        assert!(matches!(
            disabled[0].load_error(),
            Some(NativeModuleError::LoadFailed { .. })
        ));
        assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);
        assert!(
            !marker.exists(),
            "child-process mode must never dlopen or run dylib constructors"
        );
        assert!(crate::path::is_protected_host_write(&ctor_dylib));
        assert!(
            crate::DllRegistry::find_builtin("eossdk-win64-shipping.dll").is_none(),
            "child-process disabled native binding must fail closed (no builtin fallback)"
        );
        assert!(
            crate::DllRegistry::lookup("eossdk-win64-shipping.dll", "EOS_Initialize").is_none(),
            "child-process disabled native export must fail closed (no offline EOS fallback)"
        );

        unregister_for_test("eossdk-win64-shipping.dll");
        assert!(crate::DllRegistry::find_builtin("eossdk-win64-shipping.dll").is_some());

        // 3. Transitive non-system Mach-O dependencies (`@loader_path` and `@rpath`) in a
        // guest-writable game tree are recursively protected before dlopen, while sibling
        // guest data remains writable.
        #[cfg(target_os = "macos")]
        {
            let rpath_dir = game_dir.join("deps_rpath");
            std::fs::create_dir_all(&rpath_dir).expect("create deps_rpath");

            let leaf_c = tmp.0.join("dep_leaf.c");
            let leaf_dylib = rpath_dir.join("libdep_leaf.dylib");
            std::fs::write(
                &leaf_c,
                "#include <stdint.h>\nint64_t dep_leaf_val(void) { return 7; }\n",
            )
            .unwrap();
            let st_leaf = Command::new("cc")
                .args([
                    "-dynamiclib",
                    "-O2",
                    "-install_name",
                    "@rpath/libdep_leaf.dylib",
                ])
                .arg(&leaf_c)
                .arg("-o")
                .arg(&leaf_dylib)
                .status()
                .unwrap();
            assert!(st_leaf.success(), "cc failed building libdep_leaf.dylib");

            let mid_c = tmp.0.join("dep_mid.c");
            let mid_dylib = game_dir.join("libdep_mid.dylib");
            std::fs::write(
                &mid_c,
                "#include <stdint.h>\nextern int64_t dep_leaf_val(void);\nint64_t dep_mid_val(void) { return dep_leaf_val() * 6; }\n",
            )
            .unwrap();
            let st_mid = Command::new("cc")
                .args([
                    "-dynamiclib",
                    "-O2",
                    "-install_name",
                    "@loader_path/libdep_mid.dylib",
                    "-Wl,-rpath,@loader_path/deps_rpath",
                ])
                .arg(&mid_c)
                .arg(&leaf_dylib)
                .arg("-o")
                .arg(&mid_dylib)
                .status()
                .unwrap();
            assert!(st_mid.success(), "cc failed building libdep_mid.dylib");

            let top_c = tmp.0.join("dep_top.c");
            let top_dylib = game_dir.join("libdep_top.dylib");
            std::fs::write(
                &top_c,
                "#include <stdint.h>\nextern int64_t dep_mid_val(void);\nint64_t dep_top_val(void) { return dep_mid_val(); }\n",
            )
            .unwrap();
            let st_top = Command::new("cc")
                .args(["-dynamiclib", "-O2"])
                .arg(&top_c)
                .arg(&mid_dylib)
                .arg("-o")
                .arg(&top_dylib)
                .status()
                .unwrap();
            assert!(st_top.success(), "cc failed building libdep_top.dylib");

            let mut top_exps = BTreeMap::new();
            top_exps.insert(
                "DepTopVal".to_string(),
                port_manifest::NativeExportSpec::intptr8("dep_top_val"),
            );
            let b_top = register_native_module("test_dep_chain.dll", top_dylib.clone(), &top_exps);
            assert!(b_top.loaded_module().is_some());
            let top_ptr = crate::DllRegistry::lookup("test_dep_chain.dll", "DepTopVal")
                .expect("DepTopVal resolved");
            unsafe {
                let f: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                    std::mem::transmute(top_ptr);
                assert_eq!(f(0, 0, 0, 0, 0, 0, 0, 0), 42);
            }

            // Root, @loader_path direct dep, and @rpath transitive dep must all be protected.
            assert!(crate::path::is_protected_host_write(&top_dylib));
            assert!(crate::path::is_protected_host_write(&mid_dylib));
            assert!(crate::path::is_protected_host_write(&leaf_dylib));
            assert!(crate::path::is_protected_host_remove_or_rename(&mid_dylib));
            assert!(crate::path::is_protected_host_remove_or_rename(&leaf_dylib));
            // Unrelated sibling files remain writable.
            assert!(!crate::path::is_protected_host_write(&game_dir.join("sibling_data.pak")));
            assert!(!crate::path::is_protected_host_write(&rpath_dir.join("unrelated.dat")));

            unregister_for_test("test_dep_chain.dll");

            // 4. Deep dependency chains (> 16 hops) and cycles must traverse completely
            // without hitting an arbitrary recursion depth cap.
            let deep_dir = game_dir.join("deep_chain");
            std::fs::create_dir_all(&deep_dir).expect("create deep_chain");
            let expected_cpu = expected_macho_cputype().expect("host cputype");
            let write_synthetic_macho = |dst: &Path, dep_name: Option<&str>| {
                let mut cmd_bytes = Vec::new();
                let ncmds: u32 = if let Some(dep) = dep_name {
                    // dylib_command: cmd(4) + cmdsize(4) + name.offset(4) + timestamp(4)
                    // + current_version(4) + compat_version(4) + nul-terminated string, 8-byte aligned.
                    let name_off: u32 = 24;
                    let raw_len = 24 + dep.len() + 1;
                    let cmdsize = (raw_len + 7) & !7;
                    cmd_bytes.extend_from_slice(&LC_LOAD_DYLIB.to_le_bytes());
                    cmd_bytes.extend_from_slice(&(cmdsize as u32).to_le_bytes());
                    cmd_bytes.extend_from_slice(&name_off.to_le_bytes());
                    cmd_bytes.extend_from_slice(&0u32.to_le_bytes());
                    cmd_bytes.extend_from_slice(&0u32.to_le_bytes());
                    cmd_bytes.extend_from_slice(&0u32.to_le_bytes());
                    cmd_bytes.extend_from_slice(dep.as_bytes());
                    cmd_bytes.push(0);
                    while cmd_bytes.len() < cmdsize {
                        cmd_bytes.push(0);
                    }
                    1
                } else {
                    0
                };
                let mut buf = Vec::with_capacity(32 + cmd_bytes.len());
                buf.extend_from_slice(&MH_MAGIC_64.to_le_bytes());
                buf.extend_from_slice(&expected_cpu.to_le_bytes());
                buf.extend_from_slice(&0u32.to_le_bytes()); // cpusubtype
                buf.extend_from_slice(&6u32.to_le_bytes()); // MH_DYLIB
                buf.extend_from_slice(&ncmds.to_le_bytes());
                buf.extend_from_slice(&(cmd_bytes.len() as u32).to_le_bytes());
                buf.extend_from_slice(&0u32.to_le_bytes()); // flags
                buf.extend_from_slice(&0u32.to_le_bytes()); // reserved
                buf.extend_from_slice(&cmd_bytes);
                std::fs::write(dst, buf).unwrap();
            };

            // Create a 20-link chain (0 -> 1 -> ... -> 19 -> 0 cycle) exceeding depth 16.
            for i in 0..20usize {
                let p = deep_dir.join(format!("chain_{i}.dylib"));
                let next = format!("@loader_path/chain_{}.dylib", (i + 1) % 20);
                write_synthetic_macho(&p, Some(&next));
            }
            let root_deep = deep_dir.join("chain_0.dylib");
            protect_native_module_tree(&root_deep).expect("deep chain with cycle must succeed");
            for i in 0..20usize {
                let p = deep_dir.join(format!("chain_{i}.dylib"));
                assert!(
                    crate::path::is_protected_host_write(&p),
                    "chain_{i}.dylib at depth {i} must be protected"
                );
            }
        }
    }
}
