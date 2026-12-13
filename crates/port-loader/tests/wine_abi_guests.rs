//! Compiler-emitted Win64 exception, RTTI and C++ ABI records.
//!
//! Run this target with --ignored --test-threads=1. It requires Clang with
//! the Windows MSVC target and lld-link on PATH. Every library is an import
//! library generated in a private directory. No Windows SDK or CRT redistributable
//! is linked into these freestanding guests.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

mod guest_corpus_common;
use guest_corpus_common::{run_guest_both_modes, TempDir};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

type Library = (&'static str, &'static str);
const KERNEL: Library = ("kernel32", "CloseHandle CreateThread ExitProcess FreeLibrary GetCurrentThreadId
    GetExitCodeThread GetProcAddress GetProcessHeap GetStdHandle HeapAlloc HeapFree HeapValidate LoadLibraryA LoadLibraryW
    VirtualAlloc VirtualFree VirtualProtect WaitForSingleObject WriteFile");
const SEH: Library = ("vcruntime140", "__C_specific_handler");
const VCRT: Library = ("vcruntime140", "_CxxThrowException __CxxFrameHandler3 __std_terminate
    __uncaught_exception __current_exception __current_exception_context _IsExceptionObjectToBeDestroyed
    __RTtypeid __RTDynamicCast __RTCastToVoid");
const UCRT: Library = ("ucrtbase", "_CxxThrowException __CxxFrameHandler3 __std_terminate
    __uncaught_exception __current_exception __current_exception_context _IsExceptionObjectToBeDestroyed
    __std_exception_copy __std_exception_destroy __RTtypeid __RTDynamicCast __RTCastToVoid");
const CPP: Library = (
    "msvcp140",
    "?_Xbad_alloc@std@@YAXXZ ?_Xout_of_range@std@@YAXPEBD@Z",
);
// Keep the throw path in the exact generation being tested. Linking a
// second import library that also declares these symbols can hide errors.
const PRE80: Library = (
    "msvcrt",
    "_CxxThrowException __CxxFrameHandler3 __RTCastToVoid __RTDynamicCast __RTtypeid",
);
const UCRT_STATE: Library = ("ucrtbase", "__std_terminate __uncaught_exception __current_exception
    __current_exception_context _IsExceptionObjectToBeDestroyed __std_exception_copy __std_exception_destroy");
const VC12: Library = ("msvcr120", "_CxxThrowException __CxxFrameHandler3");

fn checked(cmd: &mut Command) {
    let output = cmd
        .output()
        .unwrap_or_else(|err| panic!("starting {cmd:?}: {err}"));
    assert!(
        output.status.success(),
        "{cmd:?} failed\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn add_imports(dir: &Path, link: &mut Command, (dll, symbols): Library) {
    let def = format!("{dll}.def");
    let lib = format!("{dll}.lib");
    let exports = symbols.split_whitespace().collect::<Vec<_>>().join("\n");
    std::fs::write(
        dir.join(&def),
        format!("LIBRARY {dll}.dll\nEXPORTS\n{exports}\n"),
    )
    .unwrap();
    checked(
        Command::new("lld-link")
            .current_dir(dir)
            .args(["/lib", "/machine:x64"])
            .arg(format!("/def:{def}"))
            .arg(format!("/out:{lib}")),
    );
    link.arg(lib);
}

#[derive(Clone, Copy)]
enum Build {
    C,
    CSeh,
    CppSeh,
    Cpp,
    CppNoExceptions,
    CppAnchor,
    CppAnchorNoRtti,
    LegacyAnchor,
}

use Build::*;

fn compile(dir: &Path, file: &str, build: Build, object: &str, flags: &[&str]) {
    let cpp = file.ends_with(".cpp");
    let mut cc = Command::new(if cpp { "clang++" } else { "clang" });
    cc.current_dir(dir).args([
        "--target=x86_64-pc-windows-msvc",
        "-fms-extensions",
        "-fno-stack-protector",
        "-ffreestanding",
        "-fno-builtin",
        "-O1",
        "-Wall",
        "-Wextra",
        "-Werror",
    ]);
    if cpp {
        cc.arg("-std=c++17");
    }
    match build {
        C => {}
        CSeh => {
            cc.arg("-fexceptions");
        }
        CppSeh => {
            cc.args(["-fexceptions", "-fno-cxx-exceptions"]);
        }
        CppNoExceptions => {
            cc.args(["-fno-exceptions", "-fno-rtti"]);
        }
        _ => {
            cc.args(["-fexceptions", "-fcxx-exceptions"]);
        }
    }
    checked(cc.args(flags).args(["-c", file, "-o", object]));
}

fn guest(file: &str, src: &str, marker: &str, build: Build, flags: &[&str], libs: &[Library]) {
    let name = file.split_once('.').unwrap().0;
    let tmp = TempDir::new(name);
    let dir = tmp.path();
    std::fs::write(dir.join(file), src).unwrap();
    compile(dir, file, build, "guest.obj", flags);
    let mut link = Command::new("lld-link");
    let exe = format!("{name}.exe");
    link.current_dir(dir)
        .args([
            "/machine:x64",
            "/subsystem:console",
            "/nodefaultlib",
            "/entry:entry",
        ])
        .arg(format!("/out:{exe}"))
        .arg("guest.obj");
    // Define type_info in a separate translation unit when the fixture
    // needs its own vtable, keeping the tested translation unit intact.
    let anchor: &[&str] = match build {
        CppAnchor => &["-DTYPE_INFO_ANCHOR"],
        CppAnchorNoRtti => &["-DTYPE_INFO_ANCHOR", "-fno-rtti"],
        LegacyAnchor => &["-DLEGACY_ANCHOR"],
        _ => &[],
    };
    if !anchor.is_empty() {
        compile(dir, file, build, "anchor.obj", anchor);
        link.arg("anchor.obj");
    }
    // Clang numbers implicit type_info vtables in some translation units.
    if matches!(build, Cpp | CppAnchor | LegacyAnchor) {
        for index in 1..=5 {
            link.arg(format!(
                "/alternatename:??_7type_info@@6B@.{index}=??_7type_info@@6B@"
            ));
        }
    }
    add_imports(dir, &mut link, KERNEL);
    for lib in libs {
        add_imports(dir, &mut link, *lib);
    }
    checked(&mut link);
    run_guest_both_modes(
        name,
        &dir.join(exe),
        dir,
        &[marker],
        Duration::from_secs(45),
    );
}

macro_rules! fixture {
    ($name:ident, $ext:literal, $marker:literal, $build:expr, $flags:expr, $libs:expr $(,)?) => {
        #[test]
        #[ignore = "requires Clang with MSVC target and lld-link"]
        fn $name() {
            guest(
                concat!(stringify!($name), $ext),
                include_str!(concat!("os_guests/wine_abi/msvc/", stringify!($name), $ext)),
                $marker,
                $build,
                $flags,
                $libs,
            );
        }
    };
}

fixture!(
    exception_resume_seh,
    ".c",
    "PASS exception_resume_seh",
    CSeh,
    &[],
    &[SEH]
);
fixture!(msvcp_ios_seh, ".c", "PASS msvcp_ios_seh", CSeh, &[], &[SEH]);
fixture!(
    msvcp_legacy_ios_seh,
    ".c",
    "PASS msvcp_legacy_ios_seh",
    CSeh,
    &[],
    &[SEH]
);
fixture!(
    msvcp_ostream_seh,
    ".c",
    "PASS msvcp_ostream_seh",
    CSeh,
    &[],
    &[SEH]
);
fixture!(
    msvcp_locale_seh,
    ".cpp",
    "PASS msvcp_locale_seh",
    CppSeh,
    &[],
    &[SEH]
);
fixture!(
    msvcp_locale_named_seh,
    ".cpp",
    "PASS msvcp_locale_named_seh",
    CppSeh,
    &[],
    &[SEH]
);
fixture!(
    msvcp_legacy_ostream,
    ".c",
    "PASS msvcp_legacy_ostream",
    C,
    &[],
    &[]
);
fixture!(msvcp_strstream, ".c", "PASS msvcp_strstream", C, &[], &[]);
fixture!(
    basic_string_errors,
    ".cpp",
    "PASS basic_string_errors",
    CppAnchorNoRtti,
    &[],
    &[UCRT]
);
fixture!(
    istream_failure,
    ".cpp",
    "PASS istream_failure",
    CppAnchorNoRtti,
    &[],
    &[UCRT]
);
fixture!(
    msvcp_errors,
    ".cpp",
    "PASS msvcp_errors",
    CppAnchorNoRtti,
    &[
        "-DCHECK_XINVARG",
        "-DCHECK_NOMEMORY",
        "-DCHECK_CONTEXT",
        "-DCHECK_INBOX_THROW"
    ],
    &[UCRT]
);
fixture!(
    legacy_new,
    ".cpp",
    "PASS legacy_new",
    LegacyAnchor,
    &[],
    &[VC12, UCRT_STATE]
);
fixture!(ucrt_fh3, ".cpp", "UCRT_FH3: PASS ALL", Cpp, &[], &[VCRT]);
fixture!(
    ucrt_fh3_native,
    ".cpp",
    "UCRT_FH3_NATIVE: PASS ALL",
    CppAnchor,
    &[],
    &[UCRT, CPP]
);
fixture!(
    ucrt_fh3_layout,
    ".cpp",
    "UCRT_FH3_LAYOUT: PASS ALL",
    CppAnchor,
    &[],
    &[UCRT]
);
fixture!(
    ucrt_fh3_ep,
    ".cpp",
    "UCRT_FH3_EP: PASS ALL",
    CppAnchor,
    &["-DLEGACY_EP", "-DTHREAD_EP", "-DMESSAGE_BOUNDARY"],
    &[UCRT, CPP]
);
fixture!(
    ucrt_fh3_tasks,
    ".cpp",
    "UCRT_FH3_TASKS: PASS ALL",
    CppAnchor,
    &[
        "-DLEGACY_DUPLICATES",
        "-DCONTAINERS",
        "-DLEGACY_CONTAINERS",
        "-DSCHEDULER",
        "-DALLOCATIONS",
        "-DUNSTRUCTURED_TASKS",
        "-DAGENTS",
        "-DTASK_RESOURCES",
        "-DCONTEXT_ERRORS"
    ],
    &[UCRT]
);
fixture!(
    vcrt_fh3_dynamic,
    ".cpp",
    "VCRT_FH3_LEGACY: PASS ALL",
    Cpp,
    &["-DINCLUDE_ALIASES", "-DINCLUDE_LEGACY"],
    &[VCRT]
);
fixture!(
    vcrt_fh3_nested,
    ".cpp",
    "VCRT_FH3_NESTED: PASS ALL",
    Cpp,
    &[],
    &[VCRT]
);
fixture!(
    vcrt_fh3_pre80,
    ".cpp",
    "VCRT_FH3_PRE80: PASS ALL",
    CppAnchor,
    &[],
    &[PRE80, UCRT_STATE]
);
fixture!(
    vcrt_jumps,
    ".cpp",
    "VCRT_JUMPS: PASS ALL",
    Cpp,
    &[],
    &[VCRT]
);
fixture!(
    vcrt_rtti_graph,
    ".cpp",
    "VCRT_RTTI_GRAPH: PASS ALL",
    CppAnchor,
    &[],
    &[VCRT]
);

// Compiler-decorated overloads are verified at static import time.
const CPP60: Library = (
    "msvcp60",
    include_str!("os_guests/wine_abi/msvc/msvcp60.exports"),
);
const CPP90: Library = (
    "msvcp90",
    include_str!("os_guests/wine_abi/msvc/msvcp90.exports"),
);
fixture!(
    complex,
    ".cpp",
    "PASS msvcp_complex",
    CppNoExceptions,
    &[],
    &[CPP90]
);
fixture!(
    unsigned_short,
    ".cpp",
    "PASS msvcp_unsigned_short",
    CppNoExceptions,
    &[],
    &[CPP60]
);

fixture!(multprec, ".c", "PASS msvcp_multprec", CSeh, &[], &[SEH]);
