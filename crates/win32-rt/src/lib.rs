//! Universal Rust implementations of Windows OS, CRT, COM, and middleware APIs
//! for Apple Silicon (`aarch64-apple-darwin`, `aarch64-apple-ios`) and the
//! legacy Rosetta 2 (`x86_64-apple-darwin`) runtime.
//!
//! * Every exported function is written as `extern "win64"` with the exact
//!   Windows ABI (`LONG`/`DWORD`/`BOOL` = 32 bit, `WCHAR` = UTF-16 `u16`,
//!   HANDLE = pointer); on `aarch64`, [`win64_abi::win64_mods!`] lowers those
//!   signatures to AAPCS64 `extern "C"`.
//! * [`lookup`] resolves `dll!name` with API-set normalization
//!   (`api-ms-win-crt-*` -> ucrtbase, `api-ms-win-core-*` -> kernel32, ...).
//! * Things that are not (yet) implemented faithfully go through [`stub!`] so
//!   they can be grepped for (`STUB` in the log).
//! * The per-thread `TEB` lives at `gs:[0x30]` (see [`teb`]); last-error is
//!   stored in the real TEB field `LastErrorValue` (+0x68).
//!
//! Supports `aarch64-apple-darwin` (default), `aarch64-apple-ios` (host-surface
//! backend), and legacy `x86_64-apple-darwin` builds.
#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]
#![allow(
    clippy::missing_safety_doc,
    clippy::too_many_arguments,
)]

#[macro_use]
pub mod macros;

win64_abi::win64_mods! {
    pub mod bridge;
    pub mod types;
    pub mod strings;
    pub(crate) mod com;
    pub(crate) mod net_tls;
    pub mod teb;
    pub mod handles;
    pub mod park;
    pub mod heap;
    pub mod sync;
    pub mod path;
    pub mod process;
    pub mod thread;
    pub mod crash;
    pub mod hitch;
    pub mod wait_trace;
    pub mod unwind;
    pub mod va;
    mod wine_unavailable;
    #[cfg(feature = "wine-extensions")]
    mod wine_extensions;

    pub mod kernel32;
    pub mod ntdll;
    pub mod ntsyscall;
    pub mod ucrt;
    pub mod msvcrt;
    pub mod user32;
    pub mod advapi32;
    pub mod middleware;
    pub mod misc;
    pub mod macos;
    pub mod audio;
    pub mod d3d12;
    pub mod dxgi;
    pub mod d3d11;
    pub mod slstub;
    pub mod dlssg_host;
    pub mod eossdk;
    pub mod native_module;
}

pub mod config;
pub mod det_entropy;
pub mod present;
pub mod shadow;
pub mod stub_registry;
mod wine_bindings;
pub use wine_bindings::is_wine_stub;
/// Cross-Apple platform backend alias (`AppKit` on macOS, `UIKit`/host-surface on iOS).
pub use macos as platform;
/// Re-exported for `aw2-game` (`shadow`), which has no direct `libc` dependency.
pub use libc;

pub(crate) use audio::com::com_iunknown;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

static EXTRA_DLLS: RwLock<Vec<&'static BuiltinDll>> = RwLock::new(Vec::new());
static EXTRA_ALIASES: RwLock<Vec<(String, String)>> = RwLock::new(Vec::new());
static EXPORT_OVERRIDES: RwLock<Vec<(String, String, Ptr)>> = RwLock::new(Vec::new());
/// DLLs explicitly claimed by native-module host bindings. When a canonical DLL name
/// is in this set, `find_builtin` and `lookup` MUST NOT fall back to compiled-in
/// offline builtin tables (so failed loads or missing exports fail closed instead of
/// silently executing offline builtin stubs or mixing native/builtin handles).
static NATIVE_AUTHORITATIVE_DLLS: OnceLock<RwLock<std::collections::HashSet<String>>> =
    OnceLock::new();

fn native_authoritative_dlls() -> &'static RwLock<std::collections::HashSet<String>> {
    NATIVE_AUTHORITATIVE_DLLS.get_or_init(|| RwLock::new(std::collections::HashSet::new()))
}

pub(crate) fn mark_native_authoritative_dll(dll_name: &str, authoritative: bool) {
    let c = canonical_dll(dll_name);
    let mut set = native_authoritative_dlls()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    if authoritative {
        set.insert(c);
    } else {
        set.remove(&c);
    }
}

fn is_native_authoritative_canonical(canonical_name: &str) -> bool {
    native_authoritative_dlls()
        .read()
        .map_or(false, |s| s.contains(canonical_name))
}

/// True when `dll_name` (canonicalized) is claimed by a native-module binding and must
/// never fall back to compiled-in offline builtins or guest PEs when unavailable.
pub fn is_native_authoritative_dll(dll_name: &str) -> bool {
    let c = canonical_dll(dll_name);
    is_native_authoritative_canonical(&c)
}

/// Return a sorted snapshot of all canonical DLL names currently claimed by native-module
/// bindings (for propagating fail-closed tombstones to guest-spawned child runners).
pub fn native_authoritative_dlls_snapshot() -> Vec<String> {
    let mut out: Vec<String> = native_authoritative_dlls()
        .read()
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();
    out.sort();
    out
}

#[cfg(test)]
pub(crate) fn snapshot_native_authoritative_dlls_for_test() -> std::collections::HashSet<String> {
    native_authoritative_dlls()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

#[cfg(test)]
pub(crate) fn restore_native_authoritative_dlls_for_test(
    prev: std::collections::HashSet<String>,
) {
    *native_authoritative_dlls()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = prev;
}

/// Process-wide dynamic registry for builtin DLLs, DLL aliases, export overrides,
/// and user-supplied native host module bindings.
///
/// Allows runtime wiring from `game.toml` manifests or optional crates without
/// touching `win32-rt` call sites.
pub struct DllRegistry;

impl DllRegistry {
    /// Register an additional builtin DLL (visible immediately to [`find_builtin`] and [`lookup`]).
    pub fn register_builtin(dll: BuiltinDll) {
        register_builtin_dll(dll);
    }

    /// Register a dynamic DLL alias (`from` -> `to`, normalized to lowercase with `.dll`).
    pub fn register_alias(from: impl AsRef<str>, to: impl AsRef<str>) {
        register_dll_alias(from, to);
    }

    /// Override a specific `dll!name` export at runtime (takes precedence over builtin tables).
    pub fn register_export_override(dll: impl AsRef<str>, name: impl Into<String>, ptr: *const ()) {
        register_export_override(dll, name, ptr);
    }

    /// Bind a guest DLL to a user-supplied native host `.dylib` and register its forwarded exports.
    pub fn register_native_module(
        guest_dll: &str,
        resolved_path: std::path::PathBuf,
        exports: &std::collections::BTreeMap<String, port_manifest::NativeExportSpec>,
    ) -> std::sync::Arc<native_module::NativeModuleBinding> {
        native_module::register_native_module(guest_dll, resolved_path, exports)
    }

    /// Bind and register all `[native_modules."<dll>"]` declarations from a `GameManifest`.
    pub fn register_native_modules_from_manifest(
        manifest: &port_manifest::GameManifest,
        base_dir: &std::path::Path,
    ) -> Vec<std::sync::Arc<native_module::NativeModuleBinding>> {
        native_module::configure_from_manifest(manifest, base_dir)
    }

    /// Disable all `[native_modules."<dll>"]` declarations in `PORT_CHILD_PROCESS=1` mode
    /// without calling `dlopen`, while protecting their paths and failing closed (no builtin fallback).
    pub fn disable_native_modules_for_child_process(
        manifest: &port_manifest::GameManifest,
        base_dir: &std::path::Path,
    ) -> Vec<std::sync::Arc<native_module::NativeModuleBinding>> {
        native_module::disable_for_child_process(manifest, base_dir)
    }

    /// Look up a registered native module binding by guest DLL name.
    pub fn native_module(guest_dll: &str) -> Option<std::sync::Arc<native_module::NativeModuleBinding>> {
        native_module::get_binding(guest_dll)
    }

    /// Find a builtin DLL (compiled-in or dynamically registered).
    pub fn find_builtin(dll: &str) -> Option<&'static BuiltinDll> {
        find_builtin(dll)
    }

    /// Resolve `dll!name` across overrides, dynamic builtins, and compiled-in tables.
    pub fn lookup(dll: &str, name: &str) -> Option<*const ()> {
        lookup(dll, name)
    }
}

/// Register an additional builtin DLL at startup (or dynamically via [`DllRegistry`]).
/// Allows game targets, manifests, and optional middleware crates to plug in DLLs without editing `win32-rt`.
pub fn register_builtin_dll(dll: BuiltinDll) {
    let leaked: &'static BuiltinDll = Box::leak(Box::new(dll));
    EXTRA_DLLS.write().unwrap().push(leaked);
}

/// Replace or remove any dynamically registered builtin DLL matching `dll_name`.
pub(crate) fn replace_extra_builtin_dll(dll_name: &str, replacement: Option<BuiltinDll>) {
    let c = canonical_dll(dll_name);
    let mut extra = EXTRA_DLLS.write().unwrap();
    extra.retain(|d| d.name != c);
    if let Some(dll) = replacement {
        let leaked: &'static BuiltinDll = Box::leak(Box::new(dll));
        extra.push(leaked);
    }
}

/// Remove all dynamic export overrides previously registered for `dll_name`.
pub(crate) fn clear_export_overrides_for_dll(dll_name: &str) {
    let c = canonical_dll(dll_name);
    EXPORT_OVERRIDES.write().unwrap().retain(|(d, _, _)| d != &c);
}

/// Register a dynamic DLL alias (`from` -> `to`, both normalized to lowercase with `.dll`).
pub fn register_dll_alias(from: impl AsRef<str>, to: impl AsRef<str>) {
    let f = pe_image::normalize_dll_name(from.as_ref());
    let t = pe_image::normalize_dll_name(to.as_ref());
    EXTRA_ALIASES.write().unwrap().push((f, t));
}

/// Override a specific `dll!name` export at runtime (takes precedence over builtin tables).
pub fn register_export_override(dll: impl AsRef<str>, name: impl Into<String>, ptr: *const ()) {
    let d = canonical_dll(dll.as_ref());
    EXPORT_OVERRIDES.write().unwrap().push((d, name.into(), Ptr(ptr)));
}

/// Enter the x64 emulator on a new managed guest thread, using the supplied
/// guest register file and stack bounds. The host pthread keeps its own stack.
pub type GuestContextRunner = unsafe fn(&unwind::Context, u64, u64, u64) -> u64;
static GUEST_CONTEXT_RUNNER: std::sync::OnceLock<GuestContextRunner> = std::sync::OnceLock::new();

pub fn set_guest_context_runner(run: GuestContextRunner) {
    let _ = GUEST_CONTEXT_RUNNER.set(run);
}

type GuestDispatcherFn = unsafe fn(u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64;
type GuestWideDispatcherFn<const WIDTH: usize> = unsafe fn(u64, [u64; WIDTH]) -> u64;
type GuestXmmDispatcherFn =
    unsafe fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, [u128; 4]) -> (u64, u128);
type NativeVaRegistrarFn = fn(u64, usize);
type IncomingRspReaderFn = fn() -> (u64, u64);
type UnregisteredHostTextCheckerFn = fn(usize) -> bool;
type BoundaryNanHookFn = fn(&str, usize, usize, &str);

static GUEST_DISPATCHER: AtomicUsize = AtomicUsize::new(0);
static GUEST_WIDE_DISPATCHER: AtomicUsize = AtomicUsize::new(0);
static GUEST13_DISPATCHER: AtomicUsize = AtomicUsize::new(0);
static GUEST_XMM_DISPATCHER: AtomicUsize = AtomicUsize::new(0);
static NATIVE_VA_REGISTRAR: AtomicUsize = AtomicUsize::new(0);
static INCOMING_RSP_READER: AtomicUsize = AtomicUsize::new(0);
static UNREGISTERED_HOST_TEXT_CHECKER: AtomicUsize = AtomicUsize::new(0);
static BOUNDARY_NAN_HOOK: AtomicUsize = AtomicUsize::new(0);

/// Register a universal diagnostic hook called when a Win32/middleware boundary receives
/// non-finite floating-point inputs (`PORT_NAN_BOUNDARY=1`). Implemented by `x86-runtime::diag`
/// to unwind and log the exact guest call stack at zero cost when disabled.
pub fn set_boundary_nan_hook(f: BoundaryNanHookFn) {
    BOUNDARY_NAN_HOOK.store(f as usize, Ordering::Release);
}

/// Notify the registered diagnostic hook (if any) that non-finite floating-point data
/// arrived at a Win32/middleware boundary.
#[inline]
pub fn report_boundary_nan(tag: &str, ptr: usize, len: usize, detail: &str) {
    let h = BOUNDARY_NAN_HOOK.load(Ordering::Acquire);
    if h != 0 {
        let f: BoundaryNanHookFn = unsafe { std::mem::transmute(h) };
        f(tag, ptr, len, detail);
    }
}

/// Register the guest callback dispatcher (`aw2_game::exe::call_va8`) so `win32-rt`
/// can invoke guest function pointers (`_initterm`, `CreateThread`, `_beginthreadex`,
/// `InitOnceExecuteOnce`, `qsort`, `WNDPROC`, etc.) on both `x86_64` and `aarch64`.
pub fn set_guest_dispatcher(f: GuestDispatcherFn) {
    GUEST_DISPATCHER.store(f as usize, Ordering::Release);
}

/// Install the wide callback path for integer-only methods such as
/// IDispatch::Invoke. Its ninth argument lives beyond the eight registers
/// passed directly to the ARM64 dispatcher.
pub fn set_guest_wide_dispatcher(f: GuestWideDispatcherFn<12>) {
    GUEST_WIDE_DISPATCHER.store(f as usize, Ordering::Release);
}

/// Install a separate callback path for USER32's thirteen-slot scrollbar
/// hook. Existing embedders can keep their twelve-slot dispatcher.
pub fn set_guest13_dispatcher(f: GuestWideDispatcherFn<13>) {
    GUEST13_DISPATCHER.store(f as usize, Ordering::Release);
}

/// Whether the translator can pass all thirteen callback arguments.
pub fn has_guest13_dispatcher() -> bool {
    GUEST13_DISPATCHER.load(Ordering::Acquire) != 0
}

/// Returns `true` when a guest x86-64 translator dispatcher has been installed via
/// [`set_guest_dispatcher`].
#[inline]
pub fn has_guest_dispatcher() -> bool {
    GUEST_DISPATCHER.load(Ordering::Acquire) != 0
}

/// Register the XMM-aware guest callback dispatcher (`x86_runtime::simd_ops::call_va8_xmm`)
/// so `win32-rt` can invoke guest callbacks that take floating-point arguments in `xmm0..3`
/// (e.g. `IMFClockStateSink::OnClockSetRate`) on Apple Silicon.
pub fn set_guest_xmm_dispatcher(f: GuestXmmDispatcherFn) {
    GUEST_XMM_DISPATCHER.store(f as usize, Ordering::Release);
}

/// Returns `true` when an XMM-aware guest dispatcher has been installed via
/// [`set_guest_xmm_dispatcher`].
#[inline]
pub fn has_guest_xmm_dispatcher() -> bool {
    GUEST_XMM_DISPATCHER.load(Ordering::Acquire) != 0
}

/// Register the `VA_DISPATCH` registrar (`x86_runtime::exe::register_native_va`) so COM
/// vtable method pointers, internal host thunks, and dynamically resolved builtins are known
/// to `emu_run` / `call_va8`.
pub fn set_native_va_registrar(f: NativeVaRegistrarFn) {
    NATIVE_VA_REGISTRAR.store(f as usize, Ordering::Release);
    register_internal_host_thunks();
}

/// Returns `true` when a `VA_DISPATCH` registrar has been installed via
/// [`set_native_va_registrar`].
#[inline]
pub fn has_native_va_registrar() -> bool {
    NATIVE_VA_REGISTRAR.load(Ordering::Acquire) != 0
}

/// Register internal Rust host thunks and static data-exported vtables with `VA_DISPATCH`.
///
/// Called automatically by [`set_native_va_registrar`], and each site also registers lazily
/// when invoked, so host pointers returned through static data exports (`msvcp140`
/// `cout`/`cerr`, `MediaDecoders` base vtables) or passed through Win32 callback APIs
/// (`_beginthread`'s trampoline) are never refused as unregistered host `__TEXT`.
pub fn register_internal_host_thunks() {
    ucrt::runtime::register_host_thunks();
    slstub::register_host_thunks();
    misc::msvcp140::register_static_vtables();
    misc::msvcr120::register_static_vtables();
    misc::mfc140u::register_static_vtables();
    misc::mediadecoders_windowsdesktop::register_static_vtables();
    #[cfg(feature = "wwise-bridge")]
    audio::akrec::register_static_vtables();
}

/// Register a native host function pointer `ptr` in `VA_DISPATCH`.
#[inline]
pub fn register_native_va(va: u64, ptr: usize) {
    let r = NATIVE_VA_REGISTRAR.load(Ordering::Acquire);
    if r != 0 {
        let f: NativeVaRegistrarFn = unsafe { std::mem::transmute(r) };
        f(va, ptr);
    }
}

/// Register the per-thread incoming guest Win64 RSP window reader
/// (`x86_runtime::emu::peek_incoming_rsp`) so native COM/Win32 entry thunks with >16
/// parameters can read Win64 stack slots beyond the 16 forwarded by `host_call_asm`.
pub fn set_incoming_rsp_reader(f: IncomingRspReaderFn) {
    INCOMING_RSP_READER.store(f as usize, Ordering::Release);
}

/// Read the active guest call's Win64 stack window `(rsp_lo, rsp_hi)` on the current thread,
/// or `(0, 0)` when no guest-to-host call is active or no reader is registered.
#[inline]
pub fn incoming_rsp() -> (u64, u64) {
    let r = INCOMING_RSP_READER.load(Ordering::Acquire);
    if r != 0 {
        let f: IncomingRspReaderFn = unsafe { std::mem::transmute(r) };
        f()
    } else {
        (0, 0)
    }
}

/// Install a diagnostic predicate returning `true` when `addr` lies inside host `__TEXT`
/// and is NOT registered in `VA_DISPATCH` (e.g. `x86_runtime::exe::is_unregistered_host_text`).
pub fn set_unregistered_host_text_checker(f: UnregisteredHostTextCheckerFn) {
    UNREGISTERED_HOST_TEXT_CHECKER.store(f as usize, Ordering::Release);
}

/// Clear the diagnostic unregistered host `__TEXT` checker (for tests).
pub fn clear_unregistered_host_text_checker() {
    UNREGISTERED_HOST_TEXT_CHECKER.store(0, Ordering::Release);
}

/// Returns `true` if the installed host-text checker reports `addr` as an unregistered host
/// `__TEXT` address.
#[inline]
pub fn is_unregistered_host_text(addr: usize) -> bool {
    if addr == 0 {
        return false;
    }
    let f = UNREGISTERED_HOST_TEXT_CHECKER.load(Ordering::Acquire);
    if f != 0 {
        let checker: UnregisteredHostTextCheckerFn = unsafe { std::mem::transmute(f) };
        return checker(addr);
    }
    false
}

/// Audit helper: returns `Err` when `addr` is an unregistered host `__TEXT` address about to
/// escape to guest code or guest callback dispatch (`call_guest8`).
#[inline]
pub fn audit_guest_callable(addr: usize, context: &str) -> Result<(), String> {
    if is_unregistered_host_text(addr) {
        return Err(format!(
            "unregistered host __TEXT address {addr:#x} escaped via {context} ({})",
            symbolize(addr)
        ));
    }
    Ok(())
}

/// Debug-mode guard verifying that a host function pointer handed out to guest code or
/// callback dispatch is registered in `VA_DISPATCH` (never raw unregistered host `__TEXT`).
#[inline]
pub fn debug_assert_guest_callable(addr: usize, context: &str) {
    if let Err(msg) = audit_guest_callable(addr, context) {
        log::error!("win32-rt: {msg}");
        debug_assert!(false, "win32-rt: {msg}");
    }
}

/// Call a guest or native function pointer `addr` with up to 8 Win64 arguments.
///
/// The Rust caller is a frame without unwind info: a C++ exception thrown by the callback
/// and not caught inside it must not be caught by a frame beyond this call (that would
/// discard the Rust frames, as `longjmp` would). The call is therefore wrapped in an opaque
/// EH barrier record ([`unwind::EhBarrier`]); a dispatch walk reaching it stops, as Windows
/// stops at a frame without unwind info.
#[inline]
pub unsafe fn call_guest8(
    addr: usize,
    rcx: u64,
    rdx: u64,
    r8: u64,
    r9: u64,
    arg5: u64,
    arg6: u64,
    arg7: u64,
    arg8: u64,
) -> u64 {
    let mut b = crate::unwind::EhBarrier::new(addr);
    let _g = b.push();
    call_guest8_seh(addr, rcx, rdx, r8, r9, arg5, arg6, arg7, arg8)
}

/// Call a nine-slot Win64 callback, including an explicit ninth argument
/// even when it is NULL. Never inherit it from the caller's stack window.
/// An embedder with only an eight-slot dispatcher cannot make this call.
///
/// # Safety
/// The callback address and all arguments must be valid for the target's
/// integer/pointer signature. Without a dispatcher the target must be native.
#[inline]
pub unsafe fn call_guest9(addr: usize, args: [u64; 9]) -> Option<u64> {
    call_guest_wide(addr, args)
}

/// Like [`call_guest9`] for a ten-slot integer/pointer callback.
///
/// # Safety
/// The target and arguments must be valid for the full callback signature.
#[inline]
pub unsafe fn call_guest10(addr: usize, args: [u64; 10]) -> Option<u64> {
    call_guest_wide(addr, args)
}

/// Like [`call_guest9`] for an eleven-slot integer/pointer callback.
///
/// # Safety
/// The target and arguments must be valid for the full callback signature.
#[inline]
pub unsafe fn call_guest11(addr: usize, args: [u64; 11]) -> Option<u64> {
    call_guest_wide(addr, args)
}

/// Like [`call_guest9`] for a twelve-slot integer/pointer callback.
///
/// # Safety
/// The target and arguments must be valid for the full callback signature.
#[inline]
pub unsafe fn call_guest12(addr: usize, args: [u64; 12]) -> Option<u64> {
    call_guest_wide(addr, args)
}

#[inline]
unsafe fn call_guest_wide<const N: usize>(addr: usize, args: [u64; N]) -> Option<u64> {
    call_guest_slots::<N, 12>(addr, args, &GUEST_WIDE_DISPATCHER)
}

/// Call an integer/pointer callback with thirteen Win64 argument slots.
///
/// # Safety
/// The target must accept the entire signature. With no guest dispatcher
/// installed it must be a native function using the platform callback ABI.
#[inline]
pub unsafe fn call_guest13(addr: usize, args: [u64; 13]) -> Option<u64> {
    call_guest_slots::<13, 13>(addr, args, &GUEST13_DISPATCHER)
}

#[inline]
unsafe fn call_guest_slots<const N: usize, const WIDTH: usize>(
    addr: usize,
    args: [u64; N],
    route: &AtomicUsize,
) -> Option<u64> {
    if addr == 0 {
        return None;
    }
    let mut barrier = crate::unwind::EhBarrier::new(addr);
    let _guard = barrier.push();
    let dispatcher = route.load(Ordering::Acquire);
    if dispatcher != 0 {
        let f: GuestWideDispatcherFn<WIDTH> = std::mem::transmute(dispatcher);
        let mut slots = [0; WIDTH];
        slots[..N].copy_from_slice(&args);
        return Some(f(addr as u64, slots));
    }
    if has_guest_dispatcher()
        || has_guest_xmm_dispatcher()
        || GUEST_WIDE_DISPATCHER.load(Ordering::Acquire) != 0
        || has_guest13_dispatcher()
    {
        return None;
    }
    // Native test/embedding callbacks use the actual arity, even though
    // the x86 dispatcher itself accepts a padded argument window.
    macro_rules! native_call {
        ($abi:literal) => {{
            type Nine = unsafe extern $abi fn(u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64;
            type Ten = unsafe extern $abi fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64;
            type Eleven = unsafe extern $abi fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64;
            type Twelve = unsafe extern $abi fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64;
            match args.as_slice() {
                &[a, b, c, d, e, f, g, h, i] => {
                    let call: Nine = std::mem::transmute(addr);
                    Some(call(a, b, c, d, e, f, g, h, i))
                }
                &[a, b, c, d, e, f, g, h, i, j] => {
                    let call: Ten = std::mem::transmute(addr);
                    Some(call(a, b, c, d, e, f, g, h, i, j))
                }
                &[a, b, c, d, e, f, g, h, i, j, k] => {
                    let call: Eleven = std::mem::transmute(addr);
                    Some(call(a, b, c, d, e, f, g, h, i, j, k))
                }
                &[a, b, c, d, e, f, g, h, i, j, k, l] => {
                    let call: Twelve = std::mem::transmute(addr);
                    Some(call(a, b, c, d, e, f, g, h, i, j, k, l))
                }
                &[a, b, c, d, e, f, g, h, i, j, k, l, m] => {
                    type Thirteen = unsafe extern $abi fn(
                        u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64,
                    ) -> u64;
                    let call: Thirteen = std::mem::transmute(addr);
                    Some(call(a, b, c, d, e, f, g, h, i, j, k, l, m))
                }
                _ => None,
            }
        }};
    }
    #[cfg(target_arch = "x86_64")]
    return native_call!("win64");
    #[cfg(not(target_arch = "x86_64"))]
    return native_call!("C");
}

/// [`call_guest8`] without the EH barrier: for the exception machinery itself
/// (language handlers, consolidate callbacks, vectored handlers), whose crossing record
/// links the callback's frames to the raise site.
#[inline]
pub unsafe fn call_guest8_seh(
    addr: usize,
    rcx: u64,
    rdx: u64,
    r8: u64,
    r9: u64,
    arg5: u64,
    arg6: u64,
    arg7: u64,
    arg8: u64,
) -> u64 {
    let d = GUEST_DISPATCHER.load(Ordering::Acquire);
    if d != 0 {
        let f: GuestDispatcherFn = std::mem::transmute(d);
        return f(addr as u64, rcx, rdx, r8, r9, arg5, arg6, arg7, arg8);
    }
    #[cfg(target_arch = "x86_64")]
    {
        let f: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
            std::mem::transmute(addr);
        f(rcx, rdx, r8, r9, arg5, arg6, arg7, arg8)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
            std::mem::transmute(addr);
        f(rcx, rdx, r8, r9, arg5, arg6, arg7, arg8)
    }
}

/// Call a guest or bridged host function pointer `addr` with up to 8 Win64 integer/stack
/// arguments plus `xmm0..3` (for callbacks taking floating-point parameters in Win64 XMM slots).
#[inline]
pub unsafe fn call_guest8_xmm(
    addr: usize,
    rcx: u64,
    rdx: u64,
    r8: u64,
    r9: u64,
    arg5: u64,
    arg6: u64,
    arg7: u64,
    arg8: u64,
    xmm: [u128; 4],
) -> (u64, u128) {
    let mut b = crate::unwind::EhBarrier::new(addr);
    let _g = b.push();
    let d = GUEST_XMM_DISPATCHER.load(Ordering::Acquire);
    if d != 0 {
        let f: GuestXmmDispatcherFn = std::mem::transmute(d);
        return f(addr as u64, rcx, rdx, r8, r9, arg5, arg6, arg7, arg8, xmm);
    }
    #[cfg(target_arch = "x86_64")]
    {
        let f: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
            std::mem::transmute(addr);
        let mut out_x0 = 0u128;
        std::arch::asm!(
            "movups xmm0, [{xin} + 0x00]",
            "movups xmm1, [{xin} + 0x10]",
            "movups xmm2, [{xin} + 0x20]",
            "movups xmm3, [{xin} + 0x30]",
            xin = in(reg) xmm.as_ptr(),
            options(nostack, preserves_flags),
        );
        let r = f(rcx, rdx, r8, r9, arg5, arg6, arg7, arg8);
        std::arch::asm!(
            "movups [{xout}], xmm0",
            xout = in(reg) &mut out_x0,
            options(nostack, preserves_flags),
        );
        (r, out_x0)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let f: unsafe extern "C" fn(
            u64, u64, u64, u64, u64, u64, u64, u64,
            u64, u64, u64, u64, u64, u64, u64, u64,
            f64, f64, f64, f64,
        ) -> u64 = std::mem::transmute(addr);
        let r = f(
            rcx,
            rdx,
            r8,
            r9,
            arg5,
            arg6,
            arg7,
            arg8,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            f64::from_bits(xmm[0] as u64),
            f64::from_bits(xmm[1] as u64),
            f64::from_bits(xmm[2] as u64),
            f64::from_bits(xmm[3] as u64),
        );
        (r, 0)
    }
}

/// Pointer wrapper so export tables can live in `static`s.
#[derive(Clone, Copy, Debug)]
pub struct Ptr(pub *const ());
unsafe impl Sync for Ptr {}
unsafe impl Send for Ptr {}

/// One exported symbol (function or data) of a builtin DLL.
#[derive(Clone, Copy, Debug)]
pub struct Export {
    pub name: &'static str,
    pub ptr: Ptr,
}

/// Append decorated and ordinal-only entries to a generated core DLL
/// table at compile time. Both sets must appear in the registry and PE.
pub(crate) const fn combine_exports<const N: usize>(auto: &[Export], extra: &[Export]) -> [Export; N] {
    assert!(N == auto.len() + extra.len() && !auto.is_empty());
    let mut all = [auto[0]; N];
    let mut i = 0;
    while i < N {
        all[i] = if i < auto.len() { auto[i] } else { extra[i - auto.len()] };
        i += 1;
    }
    all
}

/// A builtin (Rust-implemented) DLL.
#[derive(Clone, Copy)]
pub struct BuiltinDll {
    /// Canonical lowercase name, e.g. `"kernel32.dll"`.
    pub name: &'static str,
    pub exports: &'static [Export],
    /// Ordinal -> name (for DLLs commonly imported by ordinal, e.g. ws2_32).
    pub ordinals: &'static [(u16, &'static str)],
}

impl BuiltinDll {
    /// Include documented provider forwards when materializing the PE.
    /// Compatibility-only lookups stay out of the export directory.
    pub fn image_exports(&self) -> impl Iterator<Item = Export> {
        let forwards = port_manifest::crt_forwards::names(self.name).filter_map(|name| {
            let ptr = *tables().get(port_manifest::crt_forwards::TARGET)?.get(name)?;
            Some(Export { name, ptr })
        });
        let d3dx = port_manifest::d3dx_forwards::names(self.name).filter_map(|(target, name)| {
            let ptr = *tables().get(target)?.get(name)?;
            Some(Export { name, ptr })
        });
        // Mirror only explicit image forwards, never the general compatibility
        // fallback. Wine 12 kernel32.spec marks the x64 unwind forwards private:
        // they are present in the PE but absent from the public import library.
        let direct = self.exports;
        let shared: &'static [(&str, &str)] = match self.name {
            "ntdll.dll" => &[("kernel32.dll", "RtlPcToFileHeader")],
            "kernel32.dll" => &[
                ("ntdll.dll", "__C_specific_handler"),
                ("ntdll.dll", "_local_unwind"),
            ],
            _ => &[],
        };
        let shared = shared.iter().filter_map(move |&(provider, name)| {
            if direct.iter().any(|entry| entry.name == name) {
                return None;
            }
            let ptr = *tables().get(provider)?.get(name)?;
            Some(Export { name, ptr })
        });
        self.exports.iter().copied().chain(forwards).chain(d3dx).chain(shared)
    }

    /// Populate data that can be read through the PE without a lookup call.
    pub fn initialize_data_exports(&self) {
        initialize_crt_descriptors(self.name);
    }

    /// An ordinal-only slot has an internal key for the catalog and no
    /// public spelling for GetProcAddress or the PE name pointer table.
    pub fn is_ordinal_only(&self, name: &str) -> bool {
        name.starts_with('#') && self.ordinals.iter().any(|&(slot, key)| {
            key == name && port_manifest::dll_map::ordinal_only_key(key, Some(slot))
        })
    }
}

/// All builtin DLLs. A DLL listed here is "known" even if it exports nothing
/// yet; imports from it that are missing become trap thunks in the loader.
pub fn builtin_dlls() -> &'static [BuiltinDll] {
    static DLLS: OnceLock<Vec<BuiltinDll>> = OnceLock::new();
    DLLS.get_or_init(|| {
        let mut v = vec![
            BuiltinDll { name: "kernel32.dll", exports: kernel32::EXPORTS, ordinals: &[] },
            BuiltinDll { name: "ntdll.dll", exports: ntdll::EXPORTS, ordinals: &[] },
            BuiltinDll { name: "ucrtbase.dll", exports: ucrt::EXPORTS, ordinals: &[] },
            BuiltinDll { name: "msvcrt.dll", exports: msvcrt::EXPORTS, ordinals: &[] },
            BuiltinDll {
                name: "user32.dll",
                exports: user32::EXPORTS,
                ordinals: user32::ORDINALS,
            },
            BuiltinDll { name: "advapi32.dll", exports: advapi32::EXPORTS, ordinals: &[] },
            BuiltinDll { name: "dxgi.dll", exports: dxgi::EXPORTS, ordinals: dxgi::ORDINALS },
            BuiltinDll { name: "d3d12.dll", exports: d3d12::EXPORTS, ordinals: d3d12::ORDINALS },
            BuiltinDll { name: "d3d11.dll", exports: d3d11::EXPORTS, ordinals: &[] },
            BuiltinDll { name: "sl.interposer.dll", exports: slstub::EXPORTS, ordinals: &[] },
            BuiltinDll { name: "eossdk-win64-shipping.dll", exports: eossdk::EXPORTS, ordinals: &[] },
        ];
        v.extend(misc::dlls());
        wine_bindings::install(&mut v);
        #[cfg(feature = "wine-extensions")]
        for (dll, extra) in [
            ("ntdll.dll", wine_extensions::NTDLL),
            ("kernel32.dll", wine_extensions::KERNEL32),
        ] {
            let module = v.iter_mut().find(|d| d.name == dll).expect("core DLL");
            let mut exports = module.exports.to_vec();
            exports.extend_from_slice(extra);
            module.exports = exports.leak();
        }
        v
    })
}

/// Map API-set and alias DLL names to the canonical builtin module that implements them.
/// Input may be any case, with or without directory / `.dll`.
pub fn canonical_dll(dll: &str) -> String {
    let n = pe_image::normalize_dll_name(dll);
    if let Ok(aliases) = EXTRA_ALIASES.read() {
        for (from, to) in aliases.iter().rev() {
            if *from == n {
                return to.clone();
            }
        }
    }
    port_manifest::canonical_dll(&n)
}

pub fn find_builtin(dll: &str) -> Option<&'static BuiltinDll> {
    let c = canonical_dll(dll);
    if let Ok(extra) = EXTRA_DLLS.read() {
        if let Some(d) = extra.iter().rev().find(|d| d.name == c) {
            return Some(*d);
        }
    }
    if is_native_authoritative_canonical(&c) {
        return None;
    }
    builtin_dlls().iter().find(|d| d.name == c)
}

fn tables() -> &'static HashMap<&'static str, HashMap<&'static str, Ptr>> {
    static T: OnceLock<HashMap<&'static str, HashMap<&'static str, Ptr>>> = OnceLock::new();
    T.get_or_init(|| {
        builtin_dlls()
            .iter()
            .map(|d| {
                // The same map serves cross-DLL and UCRT wrapper lookups.
                // Internal ordinal keys cannot be visible through either.
                let named = d.exports.iter().filter(|e| !d.is_ordinal_only(e.name));
                (d.name, named.map(|e| (e.name, e.ptr)).collect())
            })
            .collect()
    })
}

fn initialize_crt_descriptors(dll: &str) {
    if matches!(dll, "msvcrt.dll" | "msvcr80.dll" | "msvcr90.dll" | "msvcr100.dll" | "msvcr110.dll" | "msvcr120.dll" | "msvcr120_app.dll") {
        ucrt::stdio::init_descriptor_exports();
    }
}

/// Resolve `dll!name` to a Rust implementation.
pub fn lookup(dll: &str, name: &str) -> Option<*const ()> {
    if name.starts_with('#') && find_builtin(dll).is_some_and(|b| b.is_ordinal_only(name)) {
        return None;
    }
    let c = canonical_dll(dll);
    if let Ok(ov) = EXPORT_OVERRIDES.read() {
        for (od, on, op) in ov.iter().rev() {
            if od == &c && on == name {
                return Some(op.0);
            }
        }
    }
    if let Ok(extra) = EXTRA_DLLS.read() {
        for d in extra.iter().rev() {
            if d.name == c {
                if let Some(e) = d.exports.iter().find(|e| e.name == name) {
                    return Some(e.ptr.0);
                }
            }
        }
    }
    if is_native_authoritative_canonical(&c) {
        return None;
    }
    if matches!(name, "__pioinfo" | "__badioinfo") {
        initialize_crt_descriptors(&c);
    }
    let t = tables();
    if let Some(p) = t.get(c.as_str()).and_then(|m| m.get(name)) {
        return Some(p.0);
    }
    // Keep CRT compatibility forwards finite and consistent with the scanner.
    let fallback = match c.as_str() {
        "kernel32.dll" | "ntdll.dll" if port_manifest::wine::is_marker(name) => None,
        "kernel32.dll" => Some("ntdll.dll"),
        "ntdll.dll" => Some("kernel32.dll"),
        _ => port_manifest::crt_forwards::provider(&c, name)
            .or_else(|| port_manifest::d3dx_forwards::provider(&c, name)),
    };
    // An exception names its own DLL. Never import one through the
    // broad kernel32/ntdll compatibility fallback.
    fallback
        .and_then(|f| t.get(f))
        .and_then(|m| m.get(name))
        .filter(|p| !matches!(c.as_str(), "kernel32.dll" | "ntdll.dll") || !is_wine_stub(p.0))
        .map(|p| p.0)
}

/// Resolve by ordinal (only for DLLs with an ordinal table).
pub fn lookup_ordinal(dll: &str, ordinal: u16) -> Option<*const ()> {
    let b = find_builtin(dll)?;
    let name = b.ordinals.iter().find(|(o, _)| *o == ordinal)?.1;
    if port_manifest::dll_map::ordinal_only_key(name, Some(ordinal)) {
        return b.exports.iter().find(|e| e.name == name).map(|e| e.ptr.0);
    }
    lookup(dll, name)
}

/// Name of the builtin export at exactly `addr`, if any (for symbolization).
pub fn builtin_name_for(addr: usize) -> Option<(&'static str, &'static str)> {
    if let Ok(extra) = EXTRA_DLLS.read() {
        for d in extra.iter().rev() {
            for e in d.exports {
                if e.ptr.0 as usize == addr {
                    return Some((d.name, e.name));
                }
            }
        }
    }
    for d in builtin_dlls() {
        for e in d.exports {
            if e.ptr.0 as usize == addr {
                return Some((d.name, e.name));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Loader interface (implemented by aw2-loader, used by LoadLibrary & co.)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub enum ProcName<'a> {
    Name(&'a str),
    Ordinal(u16),
}

impl std::fmt::Display for ProcName<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProcName::Name(n) => f.write_str(n),
            ProcName::Ordinal(o) => write!(f, "#{o}"),
        }
    }
}

/// Closed set of verified Winsock2 `WSAIoctl(SIO_GET_EXTENSION_FUNCTION_POINTER)` extensions.
///
/// Only these fixed extensions can be provisioned as guest-visible, guest-callable thunks;
/// this intentionally never forms a generic arbitrary-target host trampoline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum WsaExtension {
    AcceptEx = 0,
    ConnectEx = 1,
    DisconnectEx = 2,
    TransmitFile = 3,
    GetAcceptExSockaddrs = 4,
    RecvMsg = 5,
    SendMsg = 6,
}

impl WsaExtension {
    pub const ALL: [WsaExtension; 7] = [
        WsaExtension::AcceptEx,
        WsaExtension::ConnectEx,
        WsaExtension::DisconnectEx,
        WsaExtension::TransmitFile,
        WsaExtension::GetAcceptExSockaddrs,
        WsaExtension::RecvMsg,
        WsaExtension::SendMsg,
    ];

    pub const fn symbol_name(self) -> &'static str {
        match self {
            WsaExtension::AcceptEx => "ws2_32!AcceptEx",
            WsaExtension::ConnectEx => "ws2_32!ConnectEx",
            WsaExtension::DisconnectEx => "ws2_32!DisconnectEx",
            WsaExtension::TransmitFile => "ws2_32!TransmitFile",
            WsaExtension::GetAcceptExSockaddrs => "ws2_32!GetAcceptExSockaddrs",
            WsaExtension::RecvMsg => "ws2_32!WSARecvMsg",
            WsaExtension::SendMsg => "ws2_32!WSASendMsg",
        }
    }
}

/// Services the PE loader provides to the Win32 layer.
pub trait LoaderOps: Send + Sync {
    /// `LoadLibraryExW` semantics. Returns the HMODULE or a Win32 error code.
    fn load_library(&self, name: &str, flags: u32) -> Result<usize, u32>;
    /// `LdrLoadDll` semantics with an optional semicolon-separated search path hint (`PathToFile`).
    fn load_library_with_search_path(
        &self,
        name: &str,
        flags: u32,
        search_path: Option<&str>,
    ) -> Result<usize, u32> {
        let _ = search_path;
        self.load_library(name, flags)
    }
    /// Map and initialize an explicit absolute guest path from an already-opened
    /// regular file and its inspected bytes without reopening the path for mapping
    /// or falling back to builtins or DLL search order.
    fn load_verified_library(
        &self,
        name: &str,
        file: &std::fs::File,
        bytes: Vec<u8>,
    ) -> Result<usize, u32> {
        let _ = (name, file, bytes);
        Err(types::err::ERROR_NOT_SUPPORTED)
    }
    /// Map and initialize a host-filesystem PE DLL directly, bypassing builtin
    /// routing overrides (used by opt-in middleware hosts such as DLSS-G).
    fn load_host_library(&self, host_path: &std::path::Path) -> Result<usize, u32> {
        let _ = host_path;
        Err(types::err::ERROR_NOT_SUPPORTED)
    }
    fn free_library(&self, hmod: usize) -> bool;
    /// Increment a live image reference, or pin it for the process lifetime.
    /// Embedders without reference tracking must reject the request.
    fn add_ref_module(&self, _base: usize, _pin: bool) -> bool {
        false
    }
    /// Check an image handle without acquiring a reference. Embedders
    /// that retain unloaded mappings must distinguish them from live ones.
    fn is_module_live(&self, base: usize) -> bool {
        base != 0 && base & 3 == 0
    }
    /// True only for an exact, live builtin image (never a path match).
    fn is_builtin_module(&self, _base: usize) -> bool {
        false
    }
    /// Exact tagged datafile handle lookup. Both tag kinds are mapped at
    /// section RVAs. Hold the returned guard for the entire read, since the
    /// final FreeLibrary may retire the handle concurrently.
    fn datafile_mapping(&self, _handle: usize) -> Option<(usize, usize, std::sync::Arc<dyn Send + Sync>)> {
        None
    }
    /// `None` = the main executable.
    fn get_module_handle(&self, name: Option<&str>) -> Option<usize>;
    fn get_proc_address(&self, hmod: usize, name: ProcName<'_>) -> Option<usize>;
    /// Provision and return a stable, guest-visible, guest-callable thunk VA for one of the
    /// fixed verified Winsock2 extensions (never a raw host code pointer). Returns `None` if
    /// thunk provisioning is unavailable.
    fn wsa_extension_thunk(&self, _ext: WsaExtension) -> Option<usize> {
        None
    }
    /// Windows-style full path of a module (`None` = main exe).
    fn module_path(&self, hmod: Option<usize>) -> Option<String>;
    /// HMODULE of the image containing `addr`.
    fn module_from_address(&self, addr: usize) -> Option<usize>;
    /// Device and inode of the file actually read for a mapped guest image.
    /// Synthetic DLLs and non-image datafiles have no backing image identity.
    fn mapped_image_identity(&self, _addr: usize) -> Option<(u64, u64)> {
        None
    }
    /// Returns `true` strictly if `addr` lies within an executable code section of a real
    /// mapped guest PE image (excluding synthetic builtin DLLs, PE headers, and data sections).
    fn is_guest_pe_code(&self, _addr: usize) -> bool {
        false
    }
    /// Image size and entry point of an exact live module. No PE header
    /// dereference is needed on an arbitrary guest-supplied address.
    fn module_image_info(&self, _base: usize) -> Option<(u32, usize)> {
        None
    }
    /// Snapshot of live modules in load order as (image base, guest loader
    /// entry, load count). A pinned image has a count of 0xffff.
    fn loaded_module_entries(&self) -> Vec<(usize, usize, u16)> {
        Vec::new()
    }
    /// All currently loaded modules as `(image_base, image_size, win_path)`.
    fn loaded_modules(&self) -> Vec<(usize, u32, String)> {
        Vec::new()
    }
    /// Allocate static TLS for a new thread (fills TEB+0x58) and, unless
    /// `is_initial`, run TLS callbacks / DllMain(DLL_THREAD_ATTACH).
    fn thread_attach(&self, teb: *mut u8, is_initial: bool);
    /// Run DLL_THREAD_DETACH notifications and free static TLS.
    fn thread_detach(&self, teb: *mut u8);
    /// Explicit guest LdrShutdownProcess. Keep the ordinary host exit
    /// path independent. A loader without PE detach support reports false.
    fn guest_process_detach(&self) -> bool {
        false
    }
    /// `RtlLookupFunctionEntry`: (image base, RUNTIME_FUNCTION*).
    fn lookup_function_entry(&self, pc: u64) -> Option<(u64, *const pe_image::RuntimeFunction)>;
    fn disable_thread_library_calls(&self, hmod: usize) -> bool;
    /// Human-readable symbolization (`module+0xrva (nearest export)`).
    fn symbolize(&self, addr: usize) -> String;
    /// Block until symbol tables (fndb `.syms` files) are loaded, so that
    /// [`symbolize`](Self::symbolize) names exe functions (crash reports).
    fn wait_symbols(&self) {}
    /// Disassemble up to `max` instructions of `bytes` (located at `addr`),
    /// one formatted line each (crash reports).
    fn disassemble(&self, _addr: u64, _bytes: &[u8], _max: usize) -> Vec<String> {
        Vec::new()
    }
}

static LOADER: OnceLock<&'static dyn LoaderOps> = OnceLock::new();

pub fn set_loader(l: &'static dyn LoaderOps) {
    if LOADER.set(l).is_err() {
        panic!("win32_rt::set_loader called twice");
    }
}

pub fn loader() -> &'static dyn LoaderOps {
    *LOADER.get().expect("win32-rt used before the loader registered itself")
}

pub fn try_loader() -> Option<&'static dyn LoaderOps> {
    LOADER.get().copied()
}

/// Resolve a stable guest-visible thunk VA for `ext` via the registered loader (or a
/// `#[cfg(test)]`-only scoped test provider). Never returns 0 or a raw host code pointer.
pub(crate) fn resolve_wsa_extension_thunk(ext: WsaExtension, raw_host: usize) -> Option<usize> {
    #[cfg(test)]
    let thunk = tests::test_wsa_extension_thunk(ext)
        .or_else(|| try_loader().and_then(|l| l.wsa_extension_thunk(ext)));
    #[cfg(not(test))]
    let thunk = try_loader().and_then(|l| l.wsa_extension_thunk(ext));
    thunk.filter(|&va| va != 0 && va != raw_host)
}

/// Symbolize an address via the loader if available.
pub fn symbolize(addr: usize) -> String {
    match try_loader() {
        Some(l) => l.symbolize(addr),
        None => format!("0x{addr:x}"),
    }
}

/// Append canonical export-table pointers from `tables()` for each named
/// `(dlls, names)` group. Even inside `win32-rt`, multi-CGU + ThinLTO builds
/// can emit distinct local copies of a `pub` function in the defining DLL's
/// `EXPORTS` CGU versus `lib.rs`, so relying solely on `fn_path as *const ()`
/// can miss the exact pointer stored in `EXPORTS` (disabling `DF_PLAIN` or
/// rejecting static AOT direct GOT plain-calls after a rebuild reshuffles CGUs).
/// Reads `tables()` directly (bypassing overrides and cross-DLL fallbacks) so
/// only explicitly listed exports on the listed builtin DLLs are included.
fn append_builtin_export_ptrs(
    out: &mut Vec<usize>,
    groups: &[(&[&str], &[&str])],
    include_ucrt_o_aliases: bool,
) {
    let t = tables();
    for &(dlls, names) in groups {
        for &dll in dlls {
            let Some(m) = t.get(dll) else {
                continue;
            };
            let check_o = include_ucrt_o_aliases && dll == "ucrtbase.dll";
            for &name in names {
                if let Some(p) = m.get(name) {
                    out.push(p.0 as usize);
                }
                if check_o && !name.starts_with("_o_") {
                    let alias = format!("_o_{name}");
                    if let Some(p) = m.get(alias.as_str()) {
                        out.push(p.0 as usize);
                    }
                }
            }
        }
    }
}

/// Pure-integer leaf Win32/CRT builtins (<= 8 integer args, no XMM args/ret, never call
/// back into guest code) eligible for `DF_PLAIN` direct calls. Combines direct item
/// addresses with canonical `tables()` export pointers so CGU cloning under ThinLTO
/// cannot split an export from its `DF_PLAIN` registration.
pub fn plain_builtin_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        let mut v = vec![
            msvcrt::memcmp as *const () as usize,
            misc::vcruntime140::memcmp as *const () as usize,
            msvcrt::memcpy as *const () as usize,
            msvcrt::memmove as *const () as usize,
            msvcrt::memset as *const () as usize,
            msvcrt::memchr as *const () as usize,
            misc::vcruntime140::memcpy as *const () as usize,
            misc::vcruntime140::memmove as *const () as usize,
            misc::vcruntime140::memset as *const () as usize,
            misc::vcruntime140::memchr as *const () as usize,
            misc::vcruntime140::strchr as *const () as usize,
            misc::vcruntime140::strrchr as *const () as usize,
            misc::vcruntime140::strstr as *const () as usize,
            misc::vcruntime140::wcschr as *const () as usize,
            misc::vcruntime140::wcsrchr as *const () as usize,
            misc::vcruntime140::wcsstr as *const () as usize,
            misc::vcruntime140::__std_type_info_compare as *const () as usize,
            misc::vcruntime140::__std_type_info_hash as *const () as usize,
            misc::vcruntime140::__std_type_info_name as *const () as usize,
            misc::vcruntime140::__AdjustPointer as *const () as usize,
            // Kernel32 / sync / ntdll pure-host leaf primitives
            kernel32::threads::GetCurrentThread as *const () as usize,
            kernel32::threads::GetCurrentThreadId as *const () as usize,
            kernel32::threads::GetCurrentProcessorNumber as *const () as usize,
            kernel32::threads::TlsGetValue as *const () as usize,
            kernel32::threads::TlsSetValue as *const () as usize,
            kernel32::threads::FlsGetValue as *const () as usize,
            kernel32::threads::FlsGetValue2 as *const () as usize,
            kernel32::threads::FlsSetValue as *const () as usize,
            kernel32::threads::SetEvent as *const () as usize,
            kernel32::threads::ResetEvent as *const () as usize,
            kernel32::threads::ReleaseSemaphore as *const () as usize,
            kernel32::threads::ReleaseMutex as *const () as usize,
            kernel32::memory::GetProcessHeap as *const () as usize,
            kernel32::memory::HeapAlloc as *const () as usize,
            kernel32::memory::HeapFree as *const () as usize,
            kernel32::memory::HeapReAlloc as *const () as usize,
            kernel32::memory::HeapSize as *const () as usize,
            ntdll::RtlAllocateHeap as *const () as usize,
            ntdll::RtlFreeHeap as *const () as usize,
            ntdll::RtlReAllocateHeap as *const () as usize,
            ntdll::RtlSizeHeap as *const () as usize,
            kernel32::process::GetCurrentProcess as *const () as usize,
            kernel32::process::GetCurrentProcessId as *const () as usize,
            kernel32::process::GetLastError as *const () as usize,
            kernel32::process::SetLastError as *const () as usize,
            kernel32::time::SwitchToThread as *const () as usize,
            kernel32::time::Sleep as *const () as usize,
            misc::msvcp140::_Thrd_yield as *const () as usize,
            misc::msvcp140::_Mtx_lock as *const () as usize,
            misc::msvcp140::_Mtx_trylock as *const () as usize,
            misc::msvcp140::_Mtx_unlock as *const () as usize,
            misc::msvcp140::_Mtx_current_owns as *const () as usize,
            sync::InitializeSListHead as *const () as usize,
            sync::InterlockedPushEntrySList as *const () as usize,
            sync::InterlockedPushListSListEx as *const () as usize,
            sync::InterlockedPopEntrySList as *const () as usize,
            sync::InterlockedFlushSList as *const () as usize,
            sync::QueryDepthSList as *const () as usize,
            kernel32::time::QueryPerformanceCounter as *const () as usize,
            kernel32::time::QueryPerformanceFrequency as *const () as usize,
            kernel32::time::GetTickCount as *const () as usize,
            kernel32::time::GetTickCount64 as *const () as usize,
            kernel32::time::QueryInterruptTime as *const () as usize,
            kernel32::time::QueryUnbiasedInterruptTime as *const () as usize,
            kernel32::time::GetSystemTimeAsFileTime as *const () as usize,
            kernel32::time::GetSystemTimePreciseAsFileTime as *const () as usize,
            misc::winmm::timeGetTime as *const () as usize,
            misc::xinput1_4::XInputGetState as *const () as usize,
            misc::xinput1_4::XInputGetStateEx as *const () as usize,
            sync::AcquireSRWLockExclusive as *const () as usize,
            sync::ReleaseSRWLockExclusive as *const () as usize,
            sync::TryAcquireSRWLockExclusive as *const () as usize,
            sync::AcquireSRWLockShared as *const () as usize,
            sync::ReleaseSRWLockShared as *const () as usize,
            sync::TryAcquireSRWLockShared as *const () as usize,
            sync::InitializeSRWLock as *const () as usize,
            sync::EnterCriticalSection as *const () as usize,
            sync::TryEnterCriticalSection as *const () as usize,
            sync::LeaveCriticalSection as *const () as usize,
            sync::DeleteCriticalSection as *const () as usize,
            sync::WakeConditionVariable as *const () as usize,
            sync::WakeAllConditionVariable as *const () as usize,
            sync::SleepConditionVariableCS as *const () as usize,
            sync::SleepConditionVariableSRW as *const () as usize,
            sync::WaitOnAddress as *const () as usize,
            sync::WakeByAddressSingle as *const () as usize,
            sync::WakeByAddressAll as *const () as usize,
            ntdll::RtlZeroMemory as *const () as usize,
            ntdll::RtlFillMemory as *const () as usize,
            ntdll::RtlMoveMemory as *const () as usize,
            ntdll::RtlCopyMemory as *const () as usize,
            ntdll::RtlCompareMemory as *const () as usize,
            ntdll::RtlInitializeCriticalSection as *const () as usize,
            ntdll::RtlInitializeCriticalSectionAndSpinCount as *const () as usize,
            ntdll::RtlEnterCriticalSection as *const () as usize,
            ntdll::RtlTryEnterCriticalSection as *const () as usize,
            ntdll::RtlLeaveCriticalSection as *const () as usize,
            ntdll::RtlDeleteCriticalSection as *const () as usize,
            ntdll::RtlIsCriticalSectionLockedByThread as *const () as usize,
            ntdll::RtlAcquireSRWLockExclusive as *const () as usize,
            ntdll::RtlReleaseSRWLockExclusive as *const () as usize,
            ntdll::RtlTryAcquireSRWLockExclusive as *const () as usize,
            ntdll::RtlAcquireSRWLockShared as *const () as usize,
            ntdll::RtlReleaseSRWLockShared as *const () as usize,
            ntdll::RtlTryAcquireSRWLockShared as *const () as usize,
            ntdll::RtlInitializeSRWLock as *const () as usize,
            ntdll::RtlQueryPerformanceCounter as *const () as usize,
            ntdll::RtlQueryPerformanceFrequency as *const () as usize,
            ntdll::NtQueryPerformanceCounter as *const () as usize,
            // UCRT pure-host leaves. Checked strings, collation and secure
            // conversion paths may invoke a guest invalid-parameter handler.
            ucrt::heap::free as *const () as usize,
            ucrt::heap::_free_base as *const () as usize,
            ucrt::locale::_lock_locales as *const () as usize,
            ucrt::locale::_unlock_locales as *const () as usize,
            ucrt::string::__pctype_func as *const () as usize,
            ucrt::string::__pwctype_func as *const () as usize,
            ucrt::string::tolower as *const () as usize,
            ucrt::string::toupper as *const () as usize,
            ucrt::string::_tolower as *const () as usize,
            ucrt::string::_toupper as *const () as usize,
            ucrt::string::_tolower_l as *const () as usize,
            ucrt::string::_toupper_l as *const () as usize,
            ucrt::string::towlower as *const () as usize,
            ucrt::string::towupper as *const () as usize,
            ucrt::string::_towlower_l as *const () as usize,
            ucrt::string::_towupper_l as *const () as usize,
            ucrt::string::isalpha as *const () as usize,
            ucrt::string::_isalpha_l as *const () as usize,
            ucrt::string::isupper as *const () as usize,
            ucrt::string::_isupper_l as *const () as usize,
            ucrt::string::islower as *const () as usize,
            ucrt::string::_islower_l as *const () as usize,
            ucrt::string::isdigit as *const () as usize,
            ucrt::string::_isdigit_l as *const () as usize,
            ucrt::string::isxdigit as *const () as usize,
            ucrt::string::_isxdigit_l as *const () as usize,
            ucrt::string::isspace as *const () as usize,
            ucrt::string::_isspace_l as *const () as usize,
            ucrt::string::ispunct as *const () as usize,
            ucrt::string::_ispunct_l as *const () as usize,
            ucrt::string::isalnum as *const () as usize,
            ucrt::string::_isalnum_l as *const () as usize,
            ucrt::string::isprint as *const () as usize,
            ucrt::string::_isprint_l as *const () as usize,
            ucrt::string::isgraph as *const () as usize,
            ucrt::string::_isgraph_l as *const () as usize,
            ucrt::string::iscntrl as *const () as usize,
            ucrt::string::_iscntrl_l as *const () as usize,
            ucrt::string::isblank as *const () as usize,
            ucrt::string::__isascii as *const () as usize,
            ucrt::string::__toascii as *const () as usize,
            ucrt::string::__iscsym as *const () as usize,
            ucrt::string::__iscsymf as *const () as usize,
            ucrt::string::_isctype as *const () as usize,
            ucrt::string::_isctype_l as *const () as usize,
            ucrt::string::iswalpha as *const () as usize,
            ucrt::string::iswupper as *const () as usize,
            ucrt::string::iswlower as *const () as usize,
            ucrt::string::iswdigit as *const () as usize,
            ucrt::string::iswxdigit as *const () as usize,
            ucrt::string::iswspace as *const () as usize,
            ucrt::string::iswpunct as *const () as usize,
            ucrt::string::iswalnum as *const () as usize,
            ucrt::string::iswprint as *const () as usize,
            ucrt::string::iswgraph as *const () as usize,
            ucrt::string::iswcntrl as *const () as usize,
            ucrt::string::iswblank as *const () as usize,
            ucrt::string::iswctype as *const () as usize,
            ucrt::string::iswascii as *const () as usize,
            ucrt::string::_iswctype_l as *const () as usize,
            ucrt::string::strlen as *const () as usize,
            ucrt::string::strnlen as *const () as usize,
            ucrt::string::strcmp as *const () as usize,
            ucrt::string::strncmp as *const () as usize,
            ucrt::string::strcpy as *const () as usize,
            ucrt::string::strncpy as *const () as usize,
            ucrt::string::strcat as *const () as usize,
            ucrt::string::strncat as *const () as usize,
            ucrt::string::_strdup as *const () as usize,
            ucrt::string::strspn as *const () as usize,
            ucrt::string::strcspn as *const () as usize,
            ucrt::string::strpbrk as *const () as usize,
            ucrt::string::__strncnt as *const () as usize,
            ucrt::string::_strrev as *const () as usize,
            ucrt::string::_strset as *const () as usize,
            ucrt::string::_strnset as *const () as usize,
            ucrt::string::memcpy as *const () as usize,
            ucrt::string::memmove as *const () as usize,
            ucrt::string::memset as *const () as usize,
            ucrt::string::memcmp as *const () as usize,
            ucrt::string::memchr as *const () as usize,
            ucrt::string::strchr as *const () as usize,
            ucrt::string::strrchr as *const () as usize,
            ucrt::string::strstr as *const () as usize,
            ucrt::string::_memccpy as *const () as usize,
            ucrt::string::wcslen as *const () as usize,
            ucrt::string::wcsnlen as *const () as usize,
            ucrt::string::wcscmp as *const () as usize,
            ucrt::string::wcsncmp as *const () as usize,
            ucrt::string::wcschr as *const () as usize,
            ucrt::string::wcsrchr as *const () as usize,
            ucrt::string::wcsstr as *const () as usize,
            ucrt::string::wcscpy as *const () as usize,
            ucrt::string::wcsncpy as *const () as usize,
            ucrt::string::wcscat as *const () as usize,
            ucrt::string::wcsncat as *const () as usize,
            ucrt::string::_wcsdup as *const () as usize,
            ucrt::string::wcsspn as *const () as usize,
            ucrt::string::wcscspn as *const () as usize,
            ucrt::string::wcspbrk as *const () as usize,
            ucrt::string::_wcsrev as *const () as usize,
            ucrt::string::_wcsset as *const () as usize,
            ucrt::string::_wcsnset as *const () as usize,
            ucrt::string::wmemset as *const () as usize,
            // UCRT pure-host leaf multibyte/wide & integer utility functions (<= 5 int args,
            // zero XMM args, never invoke guest comparator callbacks).
            ucrt::convert::mbstowcs as *const () as usize,
            ucrt::convert::wcstombs as *const () as usize,
            ucrt::convert::mbtowc as *const () as usize,
            ucrt::convert::mbrtowc as *const () as usize,
            ucrt::convert::mblen as *const () as usize,
            ucrt::convert::mbrlen as *const () as usize,
            ucrt::convert::wctomb as *const () as usize,
            ucrt::convert::wcrtomb as *const () as usize,
            ucrt::convert::btowc as *const () as usize,
            ucrt::convert::wctob as *const () as usize,
            ucrt::convert::mbsinit as *const () as usize,
            ucrt::convert::rand as *const () as usize,
            ucrt::convert::srand as *const () as usize,
            ucrt::convert::abs as *const () as usize,
            ucrt::convert::labs as *const () as usize,
            ucrt::convert::llabs as *const () as usize,
            ucrt::convert::_abs64 as *const () as usize,
            ucrt::convert::imaxabs as *const () as usize,
            ucrt::convert::_rotl as *const () as usize,
            ucrt::convert::_rotr as *const () as usize,
            ucrt::convert::_rotl64 as *const () as usize,
            ucrt::convert::_rotr64 as *const () as usize,
            ucrt::convert::_lrotl as *const () as usize,
            ucrt::convert::_lrotr as *const () as usize,
            ucrt::convert::_byteswap_ushort as *const () as usize,
            ucrt::convert::_byteswap_ulong as *const () as usize,
            ucrt::convert::_byteswap_uint64 as *const () as usize,
            // Pointer-taking float classification helpers (1 pointer arg, i16 return, no XMM args)
            ucrt::math::_dtest as *const () as usize,
            ucrt::math::_ldtest as *const () as usize,
            ucrt::math::_fdtest as *const () as usize,
        ];
        append_builtin_export_ptrs(
            &mut v,
            &[
                (
                    &["vcruntime140.dll", "vcruntime140_1.dll", "msvcrt.dll", "ucrtbase.dll"],
                    &[
                        "memcmp", "memcpy", "memmove", "memset", "memchr", "strchr", "strrchr",
                        "strstr", "wcschr", "wcsrchr", "wcsstr", "__std_type_info_compare",
                        "__std_type_info_hash", "__std_type_info_name", "__AdjustPointer",
                    ],
                ),
                (
                    &["kernel32.dll", "kernelbase.dll"],
                    &[
                        "GetCurrentThread", "GetCurrentThreadId", "GetCurrentProcessorNumber",
                        "TlsGetValue", "TlsSetValue", "FlsGetValue", "FlsGetValue2",
                        "FlsSetValue", "SetEvent", "ResetEvent", "ReleaseSemaphore",
                        "ReleaseMutex",
                        "GetProcessHeap", "HeapAlloc", "HeapFree", "HeapReAlloc", "HeapSize",
                        "GetCurrentProcess", "GetCurrentProcessId", "GetLastError",
                        "SetLastError", "SwitchToThread", "Sleep", "InitializeSListHead",
                        "InterlockedPushEntrySList", "InterlockedPushListSListEx",
                        "InterlockedPopEntrySList", "InterlockedFlushSList", "QueryDepthSList",
                        "QueryPerformanceCounter", "QueryPerformanceFrequency", "GetTickCount",
                        "GetTickCount64", "QueryInterruptTime", "QueryUnbiasedInterruptTime",
                        "GetSystemTimeAsFileTime", "GetSystemTimePreciseAsFileTime",
                        "AcquireSRWLockExclusive", "ReleaseSRWLockExclusive",
                        "TryAcquireSRWLockExclusive", "AcquireSRWLockShared",
                        "ReleaseSRWLockShared", "TryAcquireSRWLockShared", "InitializeSRWLock",
                        "EnterCriticalSection", "TryEnterCriticalSection",
                        "LeaveCriticalSection", "DeleteCriticalSection",
                        "WakeConditionVariable", "WakeAllConditionVariable",
                        "SleepConditionVariableCS", "SleepConditionVariableSRW",
                        "WaitOnAddress", "WakeByAddressSingle", "WakeByAddressAll",
                    ],
                ),
                (
                    &["ntdll.dll", "kernel32.dll", "kernelbase.dll"],
                    &[
                        "RtlAllocateHeap", "RtlFreeHeap", "RtlReAllocateHeap", "RtlSizeHeap",
                        "RtlZeroMemory", "RtlFillMemory", "RtlMoveMemory", "RtlCopyMemory",
                        "RtlCompareMemory", "RtlInitializeCriticalSection",
                        "RtlInitializeCriticalSectionAndSpinCount", "RtlEnterCriticalSection",
                        "RtlTryEnterCriticalSection", "RtlLeaveCriticalSection",
                        "RtlDeleteCriticalSection", "RtlIsCriticalSectionLockedByThread",
                        "RtlAcquireSRWLockExclusive", "RtlReleaseSRWLockExclusive",
                        "RtlTryAcquireSRWLockExclusive",
                        "RtlAcquireSRWLockShared", "RtlReleaseSRWLockShared",
                        "RtlTryAcquireSRWLockShared",
                        "RtlInitializeSRWLock", "RtlQueryPerformanceCounter",
                        "RtlQueryPerformanceFrequency", "NtQueryPerformanceCounter",
                    ],
                ),
                (
                    &["msvcp140.dll", "msvcp140_1.dll"],
                    &["_Thrd_yield", "_Mtx_lock", "_Mtx_trylock", "_Mtx_unlock", "_Mtx_current_owns"],
                ),
                (&["winmm.dll"], &["timeGetTime"]),
                (
                    &["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"],
                    &["XInputGetState", "XInputGetStateEx"],
                ),
                (
                    &["ucrtbase.dll", "msvcrt.dll"],
                    &[
                        "free", "_free_base", "_lock_locales", "_unlock_locales",
                        "__pctype_func", "__pwctype_func", "tolower", "toupper", "_tolower",
                        "_toupper", "_tolower_l", "_toupper_l", "towlower", "towupper",
                        "_towlower_l", "_towupper_l", "isalpha", "_isalpha_l", "isupper",
                        "_isupper_l", "islower", "_islower_l", "isdigit", "_isdigit_l",
                        "isxdigit", "_isxdigit_l", "isspace", "_isspace_l", "ispunct",
                        "_ispunct_l", "isalnum", "_isalnum_l", "isprint", "_isprint_l",
                        "isgraph", "_isgraph_l", "iscntrl", "_iscntrl_l", "isblank",
                        "__isascii", "__toascii", "__iscsym", "__iscsymf", "_isctype",
                        "_isctype_l", "iswalpha", "iswupper", "iswlower", "iswdigit",
                        "iswxdigit", "iswspace", "iswpunct", "iswalnum", "iswprint",
                        "iswgraph", "iswcntrl", "iswblank", "iswctype", "iswascii",
                        "_iswctype_l", "strlen", "strnlen", "strcmp", "strncmp", "strcpy",
                        "strncpy", "strcat", "strncat", "_strdup", "strspn", "strcspn",
                        "strpbrk", "__strncnt", "_strrev", "_strset", "_strnset", "memcpy",
                        "memmove", "memset", "memcmp", "memchr", "strchr", "strrchr", "strstr",
                        "_memccpy", "wcslen", "wcsnlen", "wcscmp", "wcsncmp", "wcschr",
                        "wcsrchr", "wcsstr", "wcscpy", "wcsncpy", "wcscat", "wcsncat",
                        "_wcsdup", "wcsspn", "wcscspn", "wcspbrk", "_wcsrev", "_wcsset",
                        "_wcsnset", "wmemset", "mbstowcs", "wcstombs", "mbtowc", "mbrtowc",
                        "mblen", "mbrlen", "wctomb", "wcrtomb", "btowc", "wctob", "mbsinit",
                        "rand", "srand", "abs", "labs", "llabs", "_abs64", "imaxabs", "_rotl",
                        "_rotr", "_rotl64", "_rotr64", "_lrotl", "_lrotr", "_byteswap_ushort",
                        "_byteswap_ulong", "_byteswap_uint64", "_dtest", "_ldtest", "_fdtest",
                    ],
                ),
            ],
            true,
        );
        v.extend_from_slice(d3d12::plain_com_fns());
        v.extend_from_slice(dxgi::plain_com_fns());
        v.extend_from_slice(d3d11::plain_com_fns());
        v.sort_unstable();
        v.dedup();
        v.into_boxed_slice()
    })
}

/// Pure-integer leaf Win32/COM builtins taking 9..16 args (`DF_PLAIN | DF_PLAIN_STACK`),
/// with zero XMM args and never calling back into guest code.
///
/// Invariant: every stack argument from arg 9 onward must be 8-byte sized/aligned
/// (or a single 9th argument) so Apple AAPCS64 stack argument packing matches Win64
/// 8-byte qword slots.
pub fn plain_stack_builtin_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        let mut v = vec![
            advapi32::RegCreateKeyExA as *const () as usize,
            advapi32::RegCreateKeyExW as *const () as usize,
        ];
        append_builtin_export_ptrs(
            &mut v,
            &[(&["advapi32.dll", "kernelbase.dll"], &["RegCreateKeyExA", "RegCreateKeyExW"])],
            false,
        );
        v.extend_from_slice(d3d12::plain_com_stack_fns());
        v.sort_unstable();
        v.dedup();
        v.into_boxed_slice()
    })
}

/// Pure-host leaf builtins routed through `win64_bridge!` (16 raw `u64` slots + 4 `f64`
/// XMM slots on aarch64, never calling back into guest code) eligible for
/// `DF_PLAIN | DF_PLAIN_XMM | DF_PLAIN_STACK`.
pub fn plain_xmm_stack_builtin_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        let mut v = Vec::new();
        v.extend_from_slice(d3d12::plain_com_xmm_stack_fns());
        v.into_boxed_slice()
    })
}

/// Pure float math builtins (float args in `xmm0..2`, float or integer result, no guest
/// callbacks) eligible for inline `plain_call` with XMM arg/ret marshalling.
/// Functions that observe guest MXCSR rounding or exception state must stay
/// on the full dispatcher. Inline XMM calls use the host's default FPCR.
pub fn pure_float_math_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        use ucrt::math;
        let mut v = vec![
            math::acos as *const () as usize,
            math::asin as *const () as usize,
            math::atan as *const () as usize,
            math::cos as *const () as usize,
            math::sin as *const () as usize,
            math::tan as *const () as usize,
            math::cosh as *const () as usize,
            math::sinh as *const () as usize,
            math::tanh as *const () as usize,
            math::acosh as *const () as usize,
            math::asinh as *const () as usize,
            math::atanh as *const () as usize,
            math::exp as *const () as usize,
            math::exp2 as *const () as usize,
            math::expm1 as *const () as usize,
            math::log as *const () as usize,
            math::log10 as *const () as usize,
            math::log2 as *const () as usize,
            math::log1p as *const () as usize,
            math::sqrt as *const () as usize,
            math::cbrt as *const () as usize,
            math::ceil as *const () as usize,
            math::floor as *const () as usize,
            math::round as *const () as usize,
            math::trunc as *const () as usize,
            math::fabs as *const () as usize,
            math::atan2 as *const () as usize,
            math::pow as *const () as usize,
            math::fmod as *const () as usize,
            math::copysign as *const () as usize,
            math::hypot as *const () as usize,
            math::fmax as *const () as usize,
            math::fmin as *const () as usize,
            math::fdim as *const () as usize,
            math::_hypot as *const () as usize,
            math::_copysign as *const () as usize,
            math::fma as *const () as usize,
            math::frexp as *const () as usize,
            math::ldexp as *const () as usize,
            math::scalbn as *const () as usize,
            math::_scalb as *const () as usize,
            math::modf as *const () as usize,
            math::lround as *const () as usize,
            math::llround as *const () as usize,
            math::ilogb as *const () as usize,
            math::logb as *const () as usize,
            math::_logb as *const () as usize,
            math::remainder as *const () as usize,
            math::nextafter as *const () as usize,
            math::erf as *const () as usize,
            math::erfc as *const () as usize,
            math::tgamma as *const () as usize,
            math::lgamma as *const () as usize,
            math::nan as *const () as usize,
            math::_dclass as *const () as usize,
            math::_ldclass as *const () as usize,
            math::_dsign as *const () as usize,
            math::_ldsign as *const () as usize,
            math::_dpcomp as *const () as usize,
            math::_ldpcomp as *const () as usize,
            math::_finite as *const () as usize,
            math::_isnan as *const () as usize,
            math::isnan as *const () as usize,
            math::_fpclass as *const () as usize,
            math::_chgsign as *const () as usize,
            math::acosf as *const () as usize,
            math::asinf as *const () as usize,
            math::atanf as *const () as usize,
            math::cosf as *const () as usize,
            math::sinf as *const () as usize,
            math::tanf as *const () as usize,
            math::coshf as *const () as usize,
            math::sinhf as *const () as usize,
            math::tanhf as *const () as usize,
            math::expf as *const () as usize,
            math::exp2f as *const () as usize,
            math::expm1f as *const () as usize,
            math::logf as *const () as usize,
            math::log10f as *const () as usize,
            math::log2f as *const () as usize,
            math::log1pf as *const () as usize,
            math::sqrtf as *const () as usize,
            math::cbrtf as *const () as usize,
            math::ceilf as *const () as usize,
            math::floorf as *const () as usize,
            math::roundf as *const () as usize,
            math::truncf as *const () as usize,
            math::fabsf as *const () as usize,
            math::atan2f as *const () as usize,
            math::powf as *const () as usize,
            math::fmodf as *const () as usize,
            math::copysignf as *const () as usize,
            math::hypotf as *const () as usize,
            math::fmaxf as *const () as usize,
            math::fminf as *const () as usize,
            math::_hypotf as *const () as usize,
            math::_copysignf as *const () as usize,
            math::fmaf as *const () as usize,
            math::frexpf as *const () as usize,
            math::ldexpf as *const () as usize,
            math::scalbnf as *const () as usize,
            math::modff as *const () as usize,
            math::lroundf as *const () as usize,
            math::llroundf as *const () as usize,
            math::ilogbf as *const () as usize,
            math::remainderf as *const () as usize,
            math::nextafterf as *const () as usize,
            math::nanf as *const () as usize,
            math::_fdclass as *const () as usize,
            math::_fdsign as *const () as usize,
            math::_fdpcomp as *const () as usize,
            math::_finitef as *const () as usize,
            math::_isnanf as *const () as usize,
            math::_fpclassf as *const () as usize,
        ];
        append_builtin_export_ptrs(
            &mut v,
            &[
                (
                    &["ucrtbase.dll", "msvcrt.dll"],
                    &[
                        "acos", "asin", "atan", "cos", "sin", "tan", "cosh", "sinh", "tanh",
                        "acosh", "asinh", "atanh", "exp", "exp2", "expm1", "log", "log10",
                        "log2", "log1p", "sqrt", "cbrt", "ceil", "floor", "round", "trunc",
                        "fabs", "atan2", "pow", "fmod", "copysign", "hypot", "fmax", "fmin",
                        "fdim", "_hypot", "_copysign", "fma", "frexp", "ldexp", "scalbn",
                        "_scalb", "modf", "lround", "llround", "ilogb", "logb", "_logb",
                        "remainder", "nextafter", "erf", "erfc", "tgamma", "lgamma", "nan",
                        "_dclass", "_ldclass", "_dsign", "_ldsign", "_dpcomp", "_ldpcomp",
                        "_finite", "_isnan", "isnan", "_fpclass", "_chgsign", "acosf", "asinf",
                        "atanf", "cosf", "sinf", "tanf", "coshf", "sinhf", "tanhf", "expf",
                        "exp2f", "expm1f", "logf", "log10f", "log2f", "log1pf", "sqrtf",
                        "cbrtf", "ceilf", "floorf", "roundf", "truncf", "fabsf", "atan2f",
                        "powf", "fmodf", "copysignf", "hypotf", "fmaxf", "fminf", "_hypotf",
                        "_copysignf", "fmaf", "frexpf", "ldexpf", "scalbnf", "modff", "lroundf",
                        "llroundf", "ilogbf", "remainderf", "nextafterf", "nanf", "_fdclass",
                        "_fdsign", "_fdpcomp", "_finitef", "_isnanf", "_fpclassf",
                    ],
                ),
                (
                    &["ntdll.dll"],
                    &[
                        "atan", "atan2", "ceil", "cos", "fabs", "floor", "log", "pow", "sin",
                        "sqrt", "tan",
                    ],
                ),
            ],
            true,
        );
        v.sort_unstable();
        v.dedup();
        v.into_boxed_slice()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest9_preserves_the_stack_argument_and_requires_a_capable_dispatcher() {
        macro_rules! native_callback {
            ($abi:literal) => {
                unsafe extern $abi fn ninth(
                    a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64, i: u64,
                ) -> u64 {
                    (a + b + c + d + e + f + g + h) ^ i
                }

                unsafe extern $abi fn thirteenth(
                    a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64,
                    i: u64, j: u64, k: u64, l: u64, m: u64,
                ) -> u64 {
                    (a + b + c + d + e + f + g + h + i + j + k + l) ^ m
                }
            };
        }
        #[cfg(target_arch = "x86_64")]
        native_callback!("win64");
        #[cfg(not(target_arch = "x86_64"))]
        native_callback!("C");
        unsafe fn wide(va: u64, args: [u64; 12]) -> u64 {
            assert_eq!(va, 0x1234);
            assert_eq!(&args[..8], &[1, 2, 3, 4, 5, 6, 7, 8]);
            args[8] ^ args[9] ^ args[10].rotate_left(9) ^ args[11].rotate_left(17)
        }
        struct Restore(usize, usize);
        impl Drop for Restore {
            fn drop(&mut self) {
                GUEST_WIDE_DISPATCHER.store(self.0, Ordering::Release);
                GUEST13_DISPATCHER.store(self.1, Ordering::Release);
            }
        }
        let _reset = Restore(
            GUEST_WIDE_DISPATCHER.swap(0, Ordering::AcqRel),
            GUEST13_DISPATCHER.swap(0, Ordering::AcqRel),
        );
        let _native = install_test_guest_dispatcher(None);
        let _xmm = install_test_guest_xmm_dispatcher(None);
        let mut args = [1, 2, 3, 4, 5, 6, 7, 8, 0xdead_beef_cafe_f00d];
        unsafe {
            let last = 0xdead_beef_cafe_f00d;
            let mut full = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, last];
            assert!(!has_guest13_dispatcher());
            assert_eq!(call_guest13(0, full), None);
            let native13 = thirteenth as *const () as usize;
            assert_eq!(call_guest13(native13, full), Some(78 ^ last));
            assert_eq!(call_guest9(0, args), None);
            let native = ninth as *const () as usize;
            assert_eq!(call_guest9(native, args), Some(36 ^ args[8]));
            let _narrow = install_test_guest_dispatcher(Some(|_, _, _, _, _, _, _, _, _| 0));
            assert_eq!(call_guest9(native, args), None);
            set_guest_wide_dispatcher(wide);
            assert_eq!(call_guest13(0x1234, full), None);
            set_guest13_dispatcher(|addr, args| {
                assert_eq!(addr, 0x1234);
                assert_eq!(&args[..12], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
                args[12]
            });
            assert!(has_guest13_dispatcher());
            assert_eq!(call_guest13(0x1234, full), Some(last));
            full[12] = 0;
            assert_eq!(call_guest13(0x1234, full), Some(0));
            assert_eq!(call_guest9(0x1234, args), Some(args[8]));
            args[8] = 0;
            assert_eq!(call_guest9(0x1234, args), Some(0));
            let ten = [1, 2, 3, 4, 5, 6, 7, 8, 0xbeef, 0x1000_0000_0000_0000];
            assert_eq!(call_guest10(0x1234, ten), Some(ten[8] ^ ten[9]));
            let mut twelve = [0; 12];
            twelve[..10].copy_from_slice(&ten);
            twelve[10] = 0x1234_0000_5678_0000u64;
            let eleven = twelve[..11].try_into().unwrap();
            assert_eq!(call_guest11(0x1234, eleven), Some(wide(0x1234, twelve)));
            twelve[11] = 0x8000_1111_2222_3333;
            assert_eq!(call_guest12(0x1234, twelve), Some(wide(0x1234, twelve)));
        }
    }

    #[test]
    fn apiset_normalization() {
        assert_eq!(canonical_dll("api-ms-win-crt-runtime-l1-1-0.dll"), "ucrtbase.dll");
        assert_eq!(canonical_dll("API-MS-WIN-CORE-SYNCH-L1-2-0.DLL"), "kernel32.dll");
        assert_eq!(canonical_dll("KERNEL32.dll"), "kernel32.dll");
        assert_eq!(canonical_dll("KernelBase"), "kernelbase.dll");
    }

    #[test]
    fn lookup_case_insensitive_dll() {
        assert!(lookup("KERNEL32.DLL", "GetLastError").is_some());
        assert!(lookup("api-ms-win-crt-heap-l1-1-0.dll", "malloc").is_some());
        assert!(lookup("kernel32.dll", "DefinitelyNotAFunction").is_none());
        // Names are case-sensitive, like GetProcAddress.
        assert!(lookup("kernel32.dll", "getlasterror").is_none());
    }

    #[test]
    fn vcruntime_exports_and_primitives() {
        assert!(lookup("VCRUNTIME140_1.dll", "__CxxFrameHandler4").is_some());
        for sym in [
            "memcpy",
            "memmove",
            "memset",
            "memcmp",
            "memchr",
            "strchr",
            "strstr",
            "wcsrchr",
            "wcsstr",
            "__std_type_info_compare",
            "__std_type_info_name",
            "__std_type_info_destroy_list",
            "__RTDynamicCast",
            "__AdjustPointer",
            "__current_exception",
            "__current_exception_context",
            "_CxxThrowException",
            "__C_specific_handler",
            "__CxxFrameHandler3",
            "__std_exception_copy",
            "__std_exception_destroy",
            "__std_terminate",
            "_purecall",
            "__uncaught_exception",
            "__uncaught_exceptions",
        ] {
            assert!(
                lookup("VCRUNTIME140.dll", sym).is_some(),
                "missing export {sym} in vcruntime140.dll"
            );
        }

        unsafe {
            // Test wcsrchr and wcsstr.
            let s: [u16; 6] = [b'a' as u16, b'b' as u16, b'c' as u16, b'b' as u16, b'd' as u16, 0];
            let needle: [u16; 3] = [b'b' as u16, b'd' as u16, 0];
            let rchr = misc::vcruntime140::wcsrchr(s.as_ptr(), b'b' as u16);
            assert_eq!(rchr, s.as_ptr().add(3) as *mut u16);
            let sstr = misc::vcruntime140::wcsstr(s.as_ptr(), needle.as_ptr());
            assert_eq!(sstr, s.as_ptr().add(3) as *mut u16);

            // Test __std_exception_copy and __std_exception_destroy.
            let msg = c"test error";
            let src = misc::vcruntime140::StdExceptionData {
                what: msg.as_ptr(),
                do_free: 1,
            };
            let mut dst = misc::vcruntime140::StdExceptionData {
                what: std::ptr::null(),
                do_free: 0,
            };
            misc::vcruntime140::__std_exception_copy(&src, &mut dst);
            assert!(!dst.what.is_null());
            assert_ne!(dst.what, src.what);
            assert_eq!(dst.do_free, 1);
            assert_eq!(std::ffi::CStr::from_ptr(dst.what), msg);
            misc::vcruntime140::__std_exception_destroy(&mut dst);
            assert!(dst.what.is_null());
            assert_eq!(dst.do_free, 0);
        }
    }

    #[test]
    fn msvcp140_exports_and_primitives() {
        for sym in [
            "_Mtx_init_in_situ",
            "_Mtx_lock",
            "_Mtx_unlock",
            "_Cnd_init_in_situ",
            "_Cnd_signal",
            "_Cnd_broadcast",
            "_Query_perf_counter",
            "_Query_perf_frequency",
            "_Xtime_get_ticks",
            "?_Syserror_map@std@@YAPEBDH@Z",
            "?_Winerror_map@std@@YAHH@Z",
            "?cout@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A",
            "?cerr@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A",
            "??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@XZ",
            "??1?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAA@XZ",
        ] {
            assert!(
                lookup("MSVCP140.dll", sym).is_some(),
                "missing export {sym} in msvcp140.dll"
            );
        }

        unsafe {
            let mut mtx: misc::msvcp140::MtxInternal = std::mem::zeroed();
            misc::msvcp140::_Mtx_init_in_situ(&mut mtx, 0x101); // recursive
            assert_eq!(misc::msvcp140::_Mtx_current_owns(&mtx), 0);
            assert_eq!(misc::msvcp140::_Mtx_lock(&mut mtx), 0);
            assert_eq!(misc::msvcp140::_Mtx_current_owns(&mtx), 1);
            assert_eq!(misc::msvcp140::_Mtx_trylock(&mut mtx), 0);
            assert_eq!(mtx.count, 2);
            assert_eq!(misc::msvcp140::_Mtx_unlock(&mut mtx), 0);
            assert_eq!(misc::msvcp140::_Mtx_unlock(&mut mtx), 0);
            assert_eq!(misc::msvcp140::_Mtx_current_owns(&mtx), 0);
            misc::msvcp140::_Mtx_destroy_in_situ(&mut mtx);

            assert!(_Query_perf_Check());
        }
    }

    unsafe fn _Query_perf_Check() -> bool {
        let f = misc::msvcp140::_Query_perf_frequency();
        let c = misc::msvcp140::_Query_perf_counter();
        let t = misc::msvcp140::_Xtime_get_ticks();
        f > 0 && c > 0 && t > 0
    }

    #[test]
    fn dotnet_and_mono_runtime_bridges() {
        assert!(lookup("mscoree.dll", "_CorExeMain").is_some());
        assert!(lookup("mscoree.dll", "_CorDllMain").is_some());
        assert!(lookup("mscoree.dll", "CLRCreateInstance").is_some());
        assert!(lookup("mscoree.dll", "CorBindToRuntimeEx").is_some());
        assert!(lookup("hostfxr.dll", "hostfxr_initialize_for_runtime_config").is_some());
        assert!(lookup("hostfxr.dll", "hostfxr_get_runtime_delegate").is_some());
        assert!(lookup("coreclr.dll", "coreclr_initialize").is_some());
        assert!(lookup("coreclr.dll", "coreclr_create_delegate").is_some());
        assert!(lookup("mono-2.0-bdwgc.dll", "mono_jit_init").is_some());
        assert!(lookup("mono.dll", "mono_domain_assembly_open").is_some());
        assert!(lookup("mono-2.0-bdwgc.dll", "mono_gchandle_new").is_some());

        unsafe {
            // Both native host CoreCLR and our embedded CLR provide real ICLRMetaHost.
            let mut metahost: *mut std::ffi::c_void = std::ptr::null_mut();
            let clr_hr =
                misc::mscoree::CLRCreateInstance(std::ptr::null(), std::ptr::null(), &mut metahost);
            assert_eq!(clr_hr, 0);
            assert!(!metahost.is_null());

            // Nonexistent runtimeconfig.json must still fail honestly.
            let cfg = strings::to_wide_z("C:\\App\\NonExistentGame.runtimeconfig.json");
            let mut ctx: *mut std::ffi::c_void = 0xdeadusize as *mut std::ffi::c_void;
            let hfx_rc = misc::hostfxr::hostfxr_initialize_for_runtime_config(
                cfg.as_ptr(),
                std::ptr::null(),
                &mut ctx,
            );
            assert_ne!(hfx_rc, 0);
            assert!(ctx.is_null());

            // Mono works natively (via host libmono or embedded CLR) with real UTF-16/UTF-8 strings.
            let dom = misc::mono_2_0_bdwgc::mono_jit_init(b"TestDomain\0".as_ptr());
            assert!(!dom.is_null());
            let s = misc::mono_2_0_bdwgc::mono_string_new(dom, b"HelloMono\0".as_ptr());
            assert!(!s.is_null());
            let utf8 = misc::mono_2_0_bdwgc::mono_string_to_utf8(s);
            assert!(!utf8.is_null());
            assert_eq!(std::ffi::CStr::from_ptr(utf8), c"HelloMono");
            misc::mono_2_0_bdwgc::mono_free(utf8 as *mut std::ffi::c_void);
        }
    }

    #[test]
    fn plain_and_pure_math_tables_cover_crt_exports() {
        let plain: std::collections::HashSet<usize> = plain_builtin_fns().iter().copied().collect();
        let math: std::collections::HashSet<usize> = pure_float_math_fns().iter().copied().collect();

        for (dll, sym) in [
            ("ucrtbase.dll", "memcpy"),
            ("ucrtbase.dll", "memmove"),
            ("ucrtbase.dll", "memset"),
            ("ucrtbase.dll", "memcmp"),
            ("ucrtbase.dll", "memchr"),
            ("ucrtbase.dll", "strchr"),
            ("ucrtbase.dll", "strrchr"),
            ("ucrtbase.dll", "strstr"),
            ("ucrtbase.dll", "wcschr"),
            ("ucrtbase.dll", "wcsrchr"),
            ("ucrtbase.dll", "wcsstr"),
            ("api-ms-win-crt-string-l1-1-0.dll", "memset"),
            ("msvcrt.dll", "strlen"),
            ("msvcrt.dll", "strcmp"),
            ("msvcrt.dll", "strncmp"),
            ("msvcrt.dll", "strcpy"),
            ("msvcrt.dll", "strncpy"),
            ("msvcrt.dll", "wcslen"),
            ("msvcrt.dll", "memcpy"),
            ("msvcrt.dll", "memmove"),
            ("msvcrt.dll", "memset"),
            ("msvcrt.dll", "memcmp"),
            ("msvcrt.dll", "memchr"),
            ("kernel32.dll", "WaitOnAddress"),
            ("kernel32.dll", "WakeByAddressSingle"),
            ("kernel32.dll", "WakeByAddressAll"),
            ("kernel32.dll", "SleepConditionVariableCS"),
            ("kernel32.dll", "SleepConditionVariableSRW"),
            ("kernel32.dll", "EnterCriticalSection"),
            ("kernel32.dll", "LeaveCriticalSection"),
            ("kernel32.dll", "TryEnterCriticalSection"),
            ("kernel32.dll", "SwitchToThread"),
            ("kernel32.dll", "GetTickCount"),
            ("kernel32.dll", "GetTickCount64"),
            ("ntdll.dll", "RtlEnterCriticalSection"),
            ("ntdll.dll", "RtlLeaveCriticalSection"),
            ("ntdll.dll", "RtlTryEnterCriticalSection"),
            ("winmm.dll", "timeGetTime"),
            ("xinput1_4.dll", "XInputGetState"),
            ("xinput1_4.dll", "XInputGetStateEx"),
            ("msvcp140.dll", "_Thrd_yield"),
            ("api-ms-win-crt-private-l1-1-0.dll", "_o_free"),
            ("ucrtbase.dll", "mbstowcs"),
            ("ucrtbase.dll", "wcstombs"),
            ("ucrtbase.dll", "mbrtowc"),
            ("ucrtbase.dll", "wcrtomb"),
            ("ucrtbase.dll", "wcsnlen"),
            ("ucrtbase.dll", "strnlen"),
            ("vcruntime140.dll", "wcsstr"),
            ("vcruntime140.dll", "wcschr"),
            ("vcruntime140.dll", "wcsrchr"),
            ("vcruntime140.dll", "__std_type_info_hash"),
            ("msvcrt.dll", "wcsstr"),
            ("kernel32.dll", "GetProcessHeap"),
            ("kernel32.dll", "GetCurrentProcess"),
            ("ntdll.dll", "RtlCopyMemory"),
            ("ntdll.dll", "RtlFillMemory"),
            ("ntdll.dll", "RtlZeroMemory"),
            ("ntdll.dll", "RtlMoveMemory"),
        ] {
            let p = lookup(dll, sym).unwrap_or_else(|| panic!("missing {dll}!{sym}")) as usize;
            assert!(plain.contains(&p), "{dll}!{sym} missing from plain_builtin_fns");
        }

        // A failing CRT validation can re-enter guest code through either
        // invalid-parameter handler. That requires the full callback bridge.
        for sym in [
            // Bounded copies, concatenation and memory operations validate buffers and sizes.
            "strcpy_s", "strncpy_s", "strcat_s", "strncat_s", "wcscpy_s", "wcsncpy_s", "wcscat_s",
            "wcsncat_s", "memcpy_s", "memmove_s", "wmemcpy_s", "wmemmove_s",
            // Case conversion and tokenization delegate to checked helpers, including the legacy wrappers.
            "_strlwr", "_strupr", "_strlwr_s", "_strupr_s", "_wcslwr", "_wcsupr", "_wcslwr_s",
            "_wcsupr_s", "strtok_s", "strtok", "wcstok_s", "wcstok", "_wcstok",
            // Comparisons and sort keys validate string pointers and result lengths.
            "_stricmp", "_strnicmp", "_stricmp_l", "_strnicmp_l", "_strcmpi", "strcoll", "_stricoll",
            "_strncoll", "_strnicoll", "strxfrm", "_memicmp", "_wcsicmp", "_wcsnicmp", "_wcsicmp_l",
            "_wcsnicmp_l", "wcscoll", "_wcsicoll", "_wcsncoll", "_wcsnicoll", "wcsxfrm",
            // Secure conversions reject invalid destinations and sizes. Restartable
            // conversions also validate the source pointer-to-pointer through the CRT.
            "mbstowcs_s", "wcstombs_s", "wctomb_s", "wcrtomb_s", "mbsrtowcs", "wcsrtombs",
            "mbsrtowcs_s", "wcsrtombs_s",
            // Environment copies validate caller-owned output slots. Search paths can also
            // invoke the handler if the matching filename exceeds the supplied buffer.
            "getenv_s", "_wgetenv_s", "_dupenv_s", "_wdupenv_s",
            "_searchenv", "_searchenv_s", "_wsearchenv", "_wsearchenv_s",
            // The wide error formatting routines validate caller-provided storage.
            "_wcserror_s", "__wcserror_s", "rand_s",
        ] {
            let p = lookup("ucrtbase.dll", sym).unwrap_or_else(|| panic!("missing {sym}")) as usize;
            assert!(!plain.contains(&p), "{sym} can call an invalid-parameter handler");
        }

        // Functions with guest comparator callbacks must stay strictly excluded from DF_PLAIN.
        for sym in ["qsort", "qsort_s", "bsearch", "bsearch_s", "_lfind", "_lfind_s", "_lsearch"] {
            let p = lookup("ucrtbase.dll", sym).unwrap() as usize;
            assert!(!plain.contains(&p), "ucrtbase.dll!{sym} must NOT be in plain_builtin_fns");
        }

        let plain_stack: std::collections::HashSet<usize> =
            plain_stack_builtin_fns().iter().copied().collect();
        let plain_xmm_stack: std::collections::HashSet<usize> =
            plain_xmm_stack_builtin_fns().iter().copied().collect();
        for (dll, sym) in [
            ("advapi32.dll", "RegCreateKeyExA"),
            ("advapi32.dll", "RegCreateKeyExW"),
        ] {
            let p = lookup(dll, sym).unwrap_or_else(|| panic!("missing {dll}!{sym}")) as usize;
            assert!(plain_stack.contains(&p), "{dll}!{sym} missing from plain_stack_builtin_fns");
            assert!(!plain.contains(&p), "{dll}!{sym} must NOT be in 8-arg plain_builtin_fns");
        }
        for p in &plain_stack {
            assert!(!plain.contains(p), "function {p:#x} present in both plain and plain_stack");
            assert!(!math.contains(p), "function {p:#x} present in both pure_float_math and plain_stack");
        }
        for p in &plain_xmm_stack {
            assert!(!plain.contains(p), "function {p:#x} present in both plain and plain_xmm_stack");
            assert!(!plain_stack.contains(p), "function {p:#x} present in both plain_stack and plain_xmm_stack");
        }

        // OS-mode `_o_*` aliases resolve on api-ms-win-crt-private-l1-1-0.dll / ucrtbase.dll
        // to the exact underlying UCRT function pointer, rejecting double prefixes and msvcrt `_o_*`.
        assert_eq!(
            lookup("api-ms-win-crt-private-l1-1-0.dll", "_o_free"),
            lookup("ucrtbase.dll", "free")
        );
        for sym in [
            "_o_malloc",
            "_o__mbscmp",
            "_o__mbstrlen",
            "_o__wmakepath_s",
            "_o__purecall",
            "_o___std_type_info_destroy_list",
            "_CxxThrowException",
            "__C_specific_handler",
            "__CxxFrameHandler3",
            "__unDName",
        ] {
            assert!(
                lookup("api-ms-win-crt-private-l1-1-0.dll", sym).is_some(),
                "missing api-ms-win-crt-private-l1-1-0.dll!{sym}"
            );
        }
        assert!(lookup("api-ms-win-crt-private-l1-1-0.dll", "_o_").is_none());
        assert!(lookup("api-ms-win-crt-private-l1-1-0.dll", "_o__o_malloc").is_none());
        assert!(lookup("api-ms-win-crt-private-l1-1-0.dll", "_o__o__purecall").is_none());
        assert!(lookup("msvcrt.dll", "_o_malloc").is_none());

        for (dll, sym) in [
            ("ucrtbase.dll", "sinf"),
            ("api-ms-win-crt-private-l1-1-0.dll", "_o_sin"),
            ("api-ms-win-crt-private-l1-1-0.dll", "_o_sqrt"),
            ("ucrtbase.dll", "cosf"),
            ("ucrtbase.dll", "tanf"),
            ("ucrtbase.dll", "sqrtf"),
            ("ucrtbase.dll", "log2f"),
            ("ucrtbase.dll", "acosf"),
            ("ucrtbase.dll", "ceilf"),
            ("ucrtbase.dll", "floorf"),
            ("ucrtbase.dll", "powf"),
            ("ucrtbase.dll", "fmodf"),
            ("ucrtbase.dll", "fmaxf"),
            ("ucrtbase.dll", "fminf"),
            ("ucrtbase.dll", "_isnan"),
            ("ucrtbase.dll", "_isnanf"),
            ("ucrtbase.dll", "ldexp"),
            ("ucrtbase.dll", "ldexpf"),
            ("ucrtbase.dll", "lroundf"),
            ("ucrtbase.dll", "_finite"),
            ("ucrtbase.dll", "_finitef"),
            ("ucrtbase.dll", "_dclass"),
            ("ucrtbase.dll", "_fdclass"),
            ("msvcrt.dll", "sinf"),
            ("msvcrt.dll", "cosf"),
            ("msvcrt.dll", "sqrtf"),
            ("msvcrt.dll", "powf"),
            ("msvcrt.dll", "ldexp"),
        ] {
            let p = lookup(dll, sym).unwrap_or_else(|| panic!("missing {dll}!{sym}")) as usize;
            assert!(math.contains(&p), "{dll}!{sym} missing from pure_float_math_fns");
        }

        for sym in ["nearbyint", "rint", "lrint", "llrint", "nearbyintf", "rintf", "lrintf", "llrintf"] {
            let p = lookup("ucrtbase.dll", sym).unwrap_or_else(|| panic!("missing {sym}")) as usize;
            assert!(!math.contains(&p) && !plain.contains(&p), "{sym} needs guest MXCSR");
        }

        for p in &math {
            assert!(!plain.contains(p), "function {p:#x} present in both plain and pure_float_math tables");
        }
    }

    pub(crate) struct ScopedGuestDispatcherGuard {
        prev: usize,
    }

    impl Drop for ScopedGuestDispatcherGuard {
        fn drop(&mut self) {
            GUEST_DISPATCHER.store(self.prev, Ordering::Release);
        }
    }

    /// Test-only harness to install a scoped guest callback dispatcher and restore the prior
    /// value on drop. Never available in production builds.
    pub(crate) fn install_test_guest_dispatcher(
        f: Option<GuestDispatcherFn>,
    ) -> ScopedGuestDispatcherGuard {
        let next = f.map_or(0, |func| func as usize);
        let prev = GUEST_DISPATCHER.swap(next, Ordering::AcqRel);
        ScopedGuestDispatcherGuard { prev }
    }

    pub(crate) struct ScopedGuestXmmDispatcherGuard {
        prev: usize,
    }

    impl Drop for ScopedGuestXmmDispatcherGuard {
        fn drop(&mut self) {
            GUEST_XMM_DISPATCHER.store(self.prev, Ordering::Release);
        }
    }

    /// Test-only harness to install a scoped XMM-aware guest callback dispatcher and restore
    /// the prior value on drop. Never available in production builds.
    pub(crate) fn install_test_guest_xmm_dispatcher(
        f: Option<GuestXmmDispatcherFn>,
    ) -> ScopedGuestXmmDispatcherGuard {
        let next = f.map_or(0, |func| func as usize);
        let prev = GUEST_XMM_DISPATCHER.swap(next, Ordering::AcqRel);
        ScopedGuestXmmDispatcherGuard { prev }
    }

    pub(crate) const TEST_WSA_EXT_THUNK_BASE: usize = 0x7FFF_E000;
    pub(crate) const TEST_WSA_EXT_THUNK_STRIDE: usize = 16;
    static TEST_WSA_EXT_ENABLED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    pub(crate) fn test_wsa_extension_thunk(ext: WsaExtension) -> Option<usize> {
        if !TEST_WSA_EXT_ENABLED.load(Ordering::Acquire) {
            return None;
        }
        Some(TEST_WSA_EXT_THUNK_BASE + (ext as usize) * TEST_WSA_EXT_THUNK_STRIDE)
    }

    pub(crate) struct ScopedTestWsaExtGuard {
        prev: bool,
    }

    impl Drop for ScopedTestWsaExtGuard {
        fn drop(&mut self) {
            TEST_WSA_EXT_ENABLED.store(self.prev, Ordering::Release);
        }
    }

    pub(crate) fn enable_test_wsa_ext_thunks() -> ScopedTestWsaExtGuard {
        let prev = TEST_WSA_EXT_ENABLED.swap(true, Ordering::AcqRel);
        ScopedTestWsaExtGuard { prev }
    }

    #[test]
    fn audit_guest_callable_detects_unregistered_and_accepts_registered_host_thunks() {
        use std::collections::HashSet;
        use std::sync::Mutex;
        static REG: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
        fn test_register(va: u64, ptr: usize) {
            assert_eq!(va as usize, ptr);
            let mut g = REG.lock().unwrap_or_else(|e| e.into_inner());
            g.get_or_insert_with(HashSet::new).insert(ptr);
        }
        fn test_is_unregistered(addr: usize) -> bool {
            let g = REG.lock().unwrap_or_else(|e| e.into_inner());
            !g.as_ref().is_some_and(|s| s.contains(&addr))
        }

        let prev_reg = NATIVE_VA_REGISTRAR.load(Ordering::Acquire);
        let prev_chk = UNREGISTERED_HOST_TEXT_CHECKER.load(Ordering::Acquire);
        set_native_va_registrar(test_register);
        set_unregistered_host_text_checker(test_is_unregistered);

        // An unregistered address fails the audit helper cleanly.
        let fake_unregistered = 0x0000_0001_0000_BEEFusize;
        assert!(audit_guest_callable(fake_unregistered, "unit_test").is_err());

        // Static data-exported vtable slots (msvcp140::COUT) are registered by set_native_va_registrar.
        let cout_slot0 = unsafe { *(*misc::msvcp140::COUT.get()).ios.vtable }.0 as usize;
        assert!(
            audit_guest_callable(cout_slot0, "msvcp140::COUT").is_ok(),
            "COUT vtable slot must be registered by set_native_va_registrar"
        );

        // nvapi_QueryInterface registers every function pointer it returns.
        let nvapi_unload = misc::nvapi64::nvapi_QueryInterface(misc::nvapi64::ID_NVAPI_UNLOAD);
        assert_ne!(nvapi_unload, 0);
        assert!(audit_guest_callable(nvapi_unload, "nvapi_QueryInterface").is_ok());

        // Streamline DLSS feature functions returned by slGetFeatureFunction are registered
        // both on startup and lazily when queried, so ARM64 guests can call them directly.
        unsafe {
            assert_eq!(slstub::slInit(std::ptr::null(), 0), slstub::result::OK);
            // Clear the test registry to verify slGetFeatureFunction itself registers on demand.
            REG.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(HashSet::clear);
            for (feature, name) in [
                (slstub::K_FEATURE_DLSS, c"slDLSSGetOptimalSettings"),
                (slstub::K_FEATURE_DLSS, c"slDLSSSetOptions"),
                (slstub::K_FEATURE_DLSS, c"slDLSSGetState"),
                (slstub::K_FEATURE_DLSS_RR, c"slDLSSDGetOptimalSettings"),
                (slstub::K_FEATURE_DLSS_RR, c"slDLSSDSetOptions"),
                (slstub::K_FEATURE_DLSS_RR, c"slDLSSDGetState"),
                (slstub::K_FEATURE_DLSS_G, c"slDLSSGSetOptions"),
                (slstub::K_FEATURE_DLSS_G, c"slDLSSGGetState"),
            ] {
                let mut fn_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
                assert_eq!(
                    slstub::slGetFeatureFunction(feature, name.as_ptr(), &mut fn_ptr),
                    slstub::result::OK
                );
                assert!(!fn_ptr.is_null());
                assert!(
                    audit_guest_callable(fn_ptr as usize, "slGetFeatureFunction").is_ok(),
                    "slGetFeatureFunction({name:?}) must register its returned host pointer"
                );
            }
            assert_eq!(slstub::slShutdown(), slstub::result::OK);
        }

        // Restore previous globals so other serial tests stay isolated.
        UNREGISTERED_HOST_TEXT_CHECKER.store(prev_chk, Ordering::Release);
        NATIVE_VA_REGISTRAR.store(prev_reg, Ordering::Release);
    }

    #[test]
    fn wine_extensions_are_scoped_to_their_declaring_module_and_feature() {
        for &(dll, marker) in port_manifest::wine::EXTENSIONS {
            let other = if dll == "ntdll.dll" { "kernel32.dll" } else { "ntdll.dll" };
            assert_eq!(
                lookup(dll, marker).is_some(),
                cfg!(feature = "wine-extensions"),
                "{dll}!{marker}"
            );
            assert_eq!(lookup(other, marker), None, "{other}!{marker}");
        }
    }

    #[cfg(not(feature = "wine-extensions"))]
    #[test]
    fn ntdll_and_kernel32_never_export_wine_markers() {
        const WINE_MARKERS: &[&str] = &[
            "wine_get_version",
            "wine_get_host_version",
            "wine_get_build_id",
            "wine_nt_to_unix_file_name",
            "wine_unix_to_nt_file_name",
            "wine_get_unix_file_name",
            "wine_get_dos_file_name",
            "wine_server_call",
            "wine_server_fd_to_handle",
            "wine_server_handle_to_fd",
            "__wine_dbg_output",
            "__wine_get_main_args",
        ];

        for dll in ["ntdll.dll", "kernel32.dll"] {
            for marker in WINE_MARKERS {
                assert!(
                    lookup(dll, marker).is_none(),
                    "{dll} must never export Wine marker {marker:?}"
                );
            }
            let builtin = find_builtin(dll).unwrap_or_else(|| panic!("missing builtin {dll}"));
            for exp in builtin.exports {
                let lower = exp.name.to_ascii_lowercase();
                assert!(
                    !lower.starts_with("wine_") && !lower.starts_with("__wine_"),
                    "{dll} must never export Wine-prefixed symbol {:?}",
                    exp.name
                );
            }
        }
    }
}
