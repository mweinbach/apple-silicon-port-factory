//! Dispatch only explicit Wine 12.0-rc2 `stub` declarations.
//!
//! Wine defines a noncontinuable exception with two ULONG_PTR parameters.
//! The generated thunks supply static strings so guest filters can read
//! them during and after the unwind. The helper never inspects arguments
//! intended for the unavailable API.
//!
//! Wine 12.0-rc2 references (LGPL-2.1-or-later)
//! * libs/winecrt0/stub.c, Copyright 2005 Alexandre Julliard
//! * tools/winebuild/import.c, Copyright 2000, 2004 Alexandre Julliard
//!   and Copyright 2000 Eric Pouech
//! * dlls/ntdll/exception.c, Copyright 1999 Turchanov Sergey and Alexandre Julliard
//! * dlls/ntdll/unix/syscall.c and dlls/win32u/syscall.c, Copyright 2025,
//!   2026 and 2021 respectively, Alexandre Julliard

use crate::stub_registry::{StubKind, StubSite};
use crate::unwind::{self, Context, EXCEPTION_NONCONTINUABLE, EXCEPTION_WINE_STUB};
use crate::ProcName;
use std::collections::BTreeMap;
use std::sync::Mutex;

fn record_hit(dll: &'static str, symbol: &'static str) {
    // A shared stub! expansion would attribute every hit to the first API.
    // StubSite requires process lifetime. Allocate once per invoked static
    // export key, with the DLL stem used by stub_registry::module_path_to_dll.
    type Key = (&'static str, &'static str);
    static SITES: Mutex<BTreeMap<Key, &'static StubSite>> = Mutex::new(BTreeMap::new());
    let site = {
        let mut sites = SITES.lock().unwrap_or_else(|e| e.into_inner());
        *sites.entry((dll, symbol)).or_insert_with(|| {
            let stem = dll.strip_suffix(".dll").unwrap_or(dll);
            Box::leak(Box::new(StubSite::new(
                StubKind::Failing,
                stem,
                file!(),
                line!(),
            )))
        })
    };
    let hits = site.record_hit(symbol, || {
        format!("{dll}!{symbol} raised EXCEPTION_WINE_STUB ({EXCEPTION_WINE_STUB:#x})")
    });
    if hits < 3 {
        log::warn!(target: "stub", "STUB {dll}!{symbol}: EXCEPTION_WINE_STUB ({EXCEPTION_WINE_STUB:#x})");
    } else {
        log::trace!(target: "stub", "STUB {dll}!{symbol}: EXCEPTION_WINE_STUB ({EXCEPTION_WINE_STUB:#x})");
    }
}

fn exception_export<'a>(symbol: &'a str, module_z: &[u8], ordinal: u16) -> Option<ProcName<'a>> {
    // Wine's stub_syscall uses extensionless module names and the saved
    // CONTEXT.Rip for -syscall.
    if matches!(module_z, b"ntdll\0" | b"win32u\0") {
        return None;
    }
    // Like other builtin exceptions, identify the guest-visible thunk.
    // An internal #N key is never a public GetProcAddress string.
    Some(if symbol.starts_with('#') {
        ProcName::Ordinal(ordinal)
    } else {
        ProcName::Name(symbol)
    })
}

fn parameters(module_z: &'static [u8], target: Option<&'static [u8]>, ordinal: u16) -> [u64; 2] {
    // output_stubs picks the declared name even for -noname. Only a
    // genuinely anonymous "stub @" embeds a zero-extended ordinal.
    [
        module_z.as_ptr() as u64,
        target.map_or(u64::from(ordinal), |name| name.as_ptr() as u64),
    ]
}

/// Raise from a generated export. `host` is the thunk's own host address.
/// `symbol` is its registry key, which can differ from its exception name.
///
/// # Safety
/// The thunk must provide static NUL-terminated module and function strings,
/// or a valid numeric ordinal for an anonymous export. Guest SEH may leave
/// this frame without running Rust destructors.
#[cold]
#[inline(never)]
pub(crate) unsafe fn raise(
    host: usize,
    dll: &'static str,
    symbol: &'static str,
    module_z: &'static [u8],
    target: Option<&'static [u8]>,
    ordinal: u16,
) -> ! {
    record_hit(dll, symbol);
    let args = parameters(module_z, target, ordinal);
    let mut caller = Context::zeroed();
    if let Some(cursor) = unwind::guest_caller_context(host, &mut caller) {
        // Calling RaiseException directly would capture the host frame. Use
        // the in-flight thunk's guest cursor for frame filters and landings.
        let pc = exception_export(symbol, module_z, ordinal).and_then(|proc| {
            let loader = crate::try_loader()?;
            let module = loader.get_module_handle(Some(dll))?;
            loader.get_proc_address(module, proc)
        });
        let address = pc.map_or(caller.rip, |entry| entry as u64);
        let mut record = unwind::export_exception_record(
            EXCEPTION_WINE_STUB,
            address,
            EXCEPTION_NONCONTINUABLE,
            &args,
        );
        unwind::dispatch_exception_at(&mut record, &mut caller, cursor);
    } else {
        // Native callers (including the x86_64 runtime) use host capture.
        unwind::raise_exception_raw(
            u64::from(EXCEPTION_WINE_STUB),
            u64::from(EXCEPTION_NONCONTINUABLE),
            args.len() as u64,
            args.as_ptr() as u64,
        );
    }
    // A noncontinuable dispatch must unwind to a handler or terminate.
    log::error!("noncontinuable exception for {dll}!{symbol} unexpectedly returned");
    crate::process::fail_fast_exit(EXCEPTION_WINE_STUB)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_payload_preserves_the_declared_name_even_on_noname_exports() {
        let module = b"shdocvw.dll\0";
        let target = b"CreateShortcutInDirA\0";
        let args = parameters(module, Some(target), 102);
        assert_eq!(args, [module.as_ptr() as u64, target.as_ptr() as u64]);
        let record = unwind::export_exception_record(
            EXCEPTION_WINE_STUB,
            0x1234,
            EXCEPTION_NONCONTINUABLE,
            &args,
        );
        assert_eq!(record.code, 0x8000_0100);
        assert_eq!(record.flags, 1);
        assert!(record.record.is_null());
        assert_eq!(record.number_parameters, 2);
        assert_eq!(&record.information[..2], &args);
        assert_eq!(&record.information[2..], &[0; 13]);
    }

    #[test]
    fn anonymous_payload_zero_extends_the_full_ordinal() {
        let module = b"gdi32.dll\0";
        for ordinal in [1, 1000, 0x8000, 0xffff] {
            assert_eq!(
                parameters(module, None, ordinal),
                [module.as_ptr() as u64, u64::from(ordinal)]
            );
        }
    }

    #[test]
    fn syscall_uses_saved_rip_and_ordinary_exports_use_the_public_lookup_form() {
        for module in [b"ntdll\0".as_slice(), b"win32u\0"] {
            assert!(exception_export("NtTest", module, 0).is_none());
        }
        assert!(matches!(
            exception_export("NtTest", b"ntdll.dll\0", 0),
            Some(ProcName::Name("NtTest"))
        ));
        assert!(matches!(
            exception_export("#102", b"shdocvw.dll\0", 102),
            Some(ProcName::Ordinal(102))
        ));
    }

    #[test]
    fn registry_separates_dlls_and_anonymous_keys() {
        record_hit("stubsite_a.dll", "#1");
        record_hit("stubsite_b.dll", "#1");
        record_hit("stubsite_a.dll", "#2");
        record_hit("stubsite_a.dll", "#1");
        let snapshot = crate::stub_registry::snapshot();
        for (dll, key, count) in [
            ("stubsite_a.dll", "#1", 2),
            ("stubsite_b.dll", "#1", 1),
            ("stubsite_a.dll", "#2", 1),
        ] {
            let row = snapshot
                .entries
                .iter()
                .find(|row| row.dll == dll && row.api == key)
                .unwrap();
            assert_eq!(row.kind, StubKind::Failing);
            assert_eq!(row.hits, count);
            assert!(row.first_detail.contains("EXCEPTION_WINE_STUB"));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn repeated_veh_resume_terminates_with_the_noncontinuable_status() {
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static SEEN: AtomicUsize = AtomicUsize::new(0);
        static MODULE: &[u8] = b"gdi32.dll\0";

        unsafe extern "win64" fn retry(ptrs: *mut [*mut c_void; 2]) -> i32 {
            let record = ptrs.read_unaligned()[0].cast::<unwind::ExceptionRecord>();
            let rec = record.read_unaligned();
            let valid = match SEEN.fetch_add(1, Ordering::Relaxed) {
                0 => {
                    rec.code == EXCEPTION_WINE_STUB
                        && rec.number_parameters == 2
                        && rec.information[0] == MODULE.as_ptr() as u64
                        && rec.information[1] == 1000
                        && crate::stub_registry::snapshot().entries.iter().any(|row| {
                            row.dll == "gdi32.dll" && row.api == "#1000" && row.hits == 1
                        })
                }
                1 => {
                    rec.code == unwind::STATUS_NONCONTINUABLE_EXCEPTION
                        && rec.number_parameters == 0
                }
                _ => false,
            };
            if !valid || rec.flags != EXCEPTION_NONCONTINUABLE {
                libc::_exit(0x66);
            }
            // Even a handler clearing the flag cannot turn either exception
            // into a normal return from the missing operation.
            std::ptr::addr_of_mut!((*record).flags).write_unaligned(0);
            eprintln!("VEH {:#010x}", rec.code);
            -1
        }

        unsafe extern "win64" fn native() -> ! {
            raise(
                native as *const () as usize,
                "gdi32.dll",
                "#1000",
                MODULE,
                None,
                1000,
            )
        }

        let thread = std::thread::current();
        let name = thread.name().unwrap();
        if std::env::var("PORT_EH_CHILD").as_deref() == Ok(name) {
            unsafe {
                libc::alarm(15);
                crate::process::init_exit_code_channel();
                crate::process::register_exit_hook(|| libc::_exit(0x67));
                assert!(!unwind::AddVectoredExceptionHandler(1, retry).is_null());
                native();
            }
        }
        // Capture the full 32-bit Windows code on the child's stderr pipe
        // as well as the POSIX status. A signal, timeout, or silent return
        // cannot pass either check.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--test-threads=1", "--nocapture"])
            .env("PORT_EH_CHILD", name)
            .env("PORT_EXIT_CODE_FD", "2")
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stderr);
        let code = unwind::STATUS_NONCONTINUABLE_EXCEPTION;
        assert_eq!(
            output.status.code(),
            Some(crate::process::posix_exit_code(code)),
            "{log}"
        );
        assert!(output.stderr.ends_with(&code.to_le_bytes()), "{log}");
        assert!(
            log.contains("VEH 0x80000100") && log.contains("VEH 0xc0000025"),
            "{log}"
        );
    }
}
