//! Guest-local `msctf.dll!TF_CUASAppFix` implementation replacing the Wine 12 stub.
//!
//! # Static ABI & Retail Behavior Verification
//! Verified via read-only `llvm-objdump` against retail Windows x64 `msctf.dll`
//! (SHA-256 `c36731b8f82b34eea648282f9ea2dc5cd6662bb44daa5cecbbfa006ae7f4eee8`):
//!
//! - **Export**: `HRESULT WINAPI TF_CUASAppFix(LPCSTR pszAppFix)` (`msctf.dll`
//!   retail ord `#44`, RVA `0x950e0`):
//!   - Rejects `NULL` (`0x950e4..0x950ee`) with `E_INVALIDARG` (`0x80070057`).
//!   - Calls parser helper `0x941d8(pszAppFix)`. On any non-zero `HRESULT` from
//!     the parser (`0x950f5..0x950f7`), returns that `HRESULT` immediately.
//!   - If bit `0x0000_0200` (`EnableIMEonProtectedCode`) is set in
//!     `g_dwCuasAppCompatFlags` (`0x180128510`, tested at `0x950f9`), calls
//!     delay-loaded `imm32.dll!CtfImmAppCompatEnableIMEonProtectedCode`
//!     (delay-load IAT `0x1801371a8`, called at `0x95105`), then returns `S_OK`.
//! - **Parser (`0x941d8`) & 21-entry table (`0x100050`, 16-byte entries `{LPCSTR, DWORD len, DWORD flag}`)**:
//!   - Does not skip leading spaces; rejects empty strings and leading spaces
//!     with `E_INVALIDARG`.
//!   - Iteratively matches a prefix against the 21 ASCII entries using
//!     `CompareStringA(LOCALE_INVARIANT /* 0x7f */, NORM_IGNORECASE /* 1 */, ...)`
//!     over `entry.len` bytes (`0x94218..0x9425a`), ORs `entry.flag` into
//!     `g_dwCuasAppCompatFlags`, advances by `entry.len`, skips zero or more
//!     ASCII spaces (`0x20` only, `0x94274..0x9427c`), and loops until NUL.
//!     Any unmatched byte sequence returns `E_INVALIDARG`.
//! - **Real Guest Consumer (`imm32/compat314.rs`)**:
//!   - `imm32!CtfImmAppCompatEnableIMEonProtectedCode` (ord `#17`, RVA `0xc7e0`)
//!     sets per-thread bit 14 (`0x4000`) at `TEB + 0x800` (`Win32ClientInfo[0]`),
//!     which is actively consumed by `imm32!ImmGetIMEFileNameW` (`0x9599`),
//!     `imm32!ImmGetIMEFileNameA` (`0x10acb`), and `imm32!ImmIsIME` (`0x980e`).
//!
//! # Documented Limits
//! - Only `EnableIMEonProtectedCode` (`0x0000_0200`) has an active guest runtime
//!   consumer (`imm32/compat314`). The other 20 recognized retail table entries
//!   (including `COMLessCUAS`, which `imm32/flags273` does not currently read
//!   from `msctf`, and `TF_GetAppCompatFlags`, which is not exported here) have
//!   no runtime consumer in `win32-rt`. To avoid inert write-only success, any
//!   request containing those unsupported flags fails atomically with `E_NOTIMPL`
//!   without mutating process or per-thread state.
//! - Input strings are read via checked, page-aware bounded transfers
//!   (`MAX_APP_FIX_BYTES = 4096`, including NUL); invalid or unterminated guest
//!   pointers fail safely with `E_INVALIDARG`.

use crate::kernel32::memory::read_terminated_bytes;
use crate::misc::imm32::CtfImmAppCompatEnableIMEonProtectedCode;
use crate::types::{err, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, LPCSTR, S_OK};
use std::sync::atomic::{AtomicU32, Ordering};

const MAX_APP_FIX_BYTES: usize = 4096;

const CUAS_FLAG_ENABLE_IME_ON_PROTECTED_CODE: u32 = 0x0000_0200;
const SUPPORTED_CUAS_FLAGS: u32 = CUAS_FLAG_ENABLE_IME_ON_PROTECTED_CODE;

struct CuasFlagEntry {
    name: &'static [u8],
    flag: u32,
}

/// Retail 21-entry CUAS app-fix table (`msctf.dll` RVA `0x100050`).
/// Preserves the exact retail spelling of entry `[5]`
/// (`RecoverCoInitiailizeRefCountInImm32`).
const CUAS_FLAG_TABLE: [CuasFlagEntry; 21] = [
    CuasFlagEntry {
        name: b"DelayFirstActivateKeyboardLayout",
        flag: 0x0000_0002,
    },
    CuasFlagEntry {
        name: b"COMLessCUAS",
        flag: 0x0000_0004,
    },
    CuasFlagEntry {
        name: b"ConvertReadingString",
        flag: 0x0000_0008,
    },
    CuasFlagEntry {
        name: b"ReverseIMEMessageForKorean",
        flag: 0x0000_0010,
    },
    CuasFlagEntry {
        name: b"DisableFallbackDocumentMgr",
        flag: 0x0000_0020,
    },
    CuasFlagEntry {
        name: b"RecoverCoInitiailizeRefCountInImm32",
        flag: 0x0000_0040,
    },
    CuasFlagEntry {
        name: b"IgnoreSetContextLPARAM",
        flag: 0x0000_0080,
    },
    CuasFlagEntry {
        name: b"NoResetStartCompositionForKorean",
        flag: 0x0000_0100,
    },
    CuasFlagEntry {
        name: b"EnableIMEonProtectedCode",
        flag: CUAS_FLAG_ENABLE_IME_ON_PROTECTED_CODE,
    },
    CuasFlagEntry {
        name: b"AppendStringForSetComposition",
        flag: 0x0000_0400,
    },
    CuasFlagEntry {
        name: b"DisableDocFeedOnFallbackContext",
        flag: 0x0000_0800,
    },
    CuasFlagEntry {
        name: b"EnableCtfAssociateFocusAlways",
        flag: 0x0000_1000,
    },
    CuasFlagEntry {
        name: b"UseWMCHARForProgrammaticTextInsertion",
        flag: 0x0000_2000,
    },
    CuasFlagEntry {
        name: b"AllowContextToFocusIndirectRelation",
        flag: 0x0000_4000,
    },
    CuasFlagEntry {
        name: b"RetainCompositionOnFocusChange",
        flag: 0x0000_8000,
    },
    CuasFlagEntry {
        name: b"ModernChromeITextStoreACP",
        flag: 0x0001_0000,
    },
    CuasFlagEntry {
        name: b"MsctfApiCallLog",
        flag: 0x8000_0000,
    },
    CuasFlagEntry {
        name: b"Imm32ApiCallLog",
        flag: 0x4000_0000,
    },
    CuasFlagEntry {
        name: b"User32ApiCallLog",
        flag: 0x2000_0000,
    },
    CuasFlagEntry {
        name: b"CheckImmInputContext",
        flag: 0x0004_0000,
    },
    CuasFlagEntry {
        name: b"FallBackToTSF1IME",
        flag: 0x0002_0000,
    },
];

// Compile-time verification against retail `msctf.dll` RVA `0x100050` entry lengths and bitmask.
const _: () = {
    const EXPECTED_LENS: [usize; 21] = [
        0x20, 0x0b, 0x14, 0x1a, 0x1a, 0x23, 0x16, 0x20, 0x18, 0x1d, 0x1f, 0x1d, 0x25, 0x23, 0x1e,
        0x19, 0x0f, 0x0f, 0x10, 0x14, 0x11,
    ];
    let mut i = 0usize;
    let mut seen_bits = 0u32;
    while i < CUAS_FLAG_TABLE.len() {
        let entry = &CUAS_FLAG_TABLE[i];
        assert!(entry.name.len() == EXPECTED_LENS[i]);
        assert!(entry.flag != 0);
        assert!(entry.flag.is_power_of_two());
        assert!((seen_bits & entry.flag) == 0);
        seen_bits |= entry.flag;
        i += 1;
    }
    assert!(seen_bits == 0xE007_FFFE);
};

static CUAS_APP_COMPAT_FLAGS: AtomicU32 = AtomicU32::new(0);

/// Parses a retail `TF_CUASAppFix` (`0x941d8`) ANSI fix list without mutating global state.
fn parse_cuas_app_fix(input: &[u8]) -> Result<u32, HRESULT> {
    if input.is_empty() {
        return Err(E_INVALIDARG);
    }

    let mut flags = 0u32;
    let mut pos = 0usize;
    while pos < input.len() {
        let rem = &input[pos..];
        let Some(entry) = CUAS_FLAG_TABLE.iter().find(|entry| {
            rem.len() >= entry.name.len()
                && rem[..entry.name.len()].eq_ignore_ascii_case(entry.name)
        }) else {
            return Err(E_INVALIDARG);
        };
        flags |= entry.flag;
        pos += entry.name.len();
        // Retail `0x94274..0x9427c`: skips zero or more ASCII space (0x20) bytes only.
        while pos < input.len() && input[pos] == b' ' {
            pos += 1;
        }
    }
    Ok(flags)
}

/// Applies supported CUAS application-compatibility fixes (`msctf.dll` ord `#44`,
/// RVA `0x950e0`, parser `0x941d8`, table `0x100050`).
pub unsafe extern "win64" fn TF_CUASAppFix(psz_app_fix: LPCSTR) -> HRESULT {
    if psz_app_fix.is_null() {
        return E_INVALIDARG;
    }

    let bytes = match read_terminated_bytes::<1>(psz_app_fix as usize, MAX_APP_FIX_BYTES) {
        Ok(bytes) => bytes,
        Err(err::ERROR_NOT_ENOUGH_MEMORY) => return E_OUTOFMEMORY,
        Err(_) => return E_INVALIDARG,
    };

    let flags = match parse_cuas_app_fix(&bytes) {
        Ok(flags) => flags,
        Err(hr) => return hr,
    };

    let unsupported = flags & !SUPPORTED_CUAS_FLAGS;
    if unsupported != 0 {
        log::warn!("msctf!TF_CUASAppFix: unsupported CUAS app-compat flags {unsupported:#x}");
        return E_NOTIMPL;
    }

    let applied = CUAS_APP_COMPAT_FLAGS.fetch_or(flags, Ordering::AcqRel) | flags;
    if (applied & CUAS_FLAG_ENABLE_IME_ON_PROTECTED_CODE) != 0 {
        CtfImmAppCompatEnableIMEonProtectedCode();
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads::{TlsAlloc, TlsFree, TlsGetValue, TlsSetValue};
    use crate::misc::imm32::{ImmGetIMEFileNameA, ImmGetIMEFileNameW, ImmIsIME};
    use crate::strings::read_wide_z;
    use crate::teb::{current, field, last_error, set_field, set_last_error};
    use crate::types::{FALSE, TRUE};
    use std::ffi::c_void;
    use std::ptr;

    const TEB_WIN32_CLIENT_INFO_OFF: usize = 0x800;
    const CI_APPCOMPAT_PROTECTED_IME: u64 = 1u64 << 0x0e;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;

    const COMPAT_TIP_HKLS: [u32; 10] = [
        0xE008_0404,
        0xE001_0404,
        0xE009_0404,
        0xE002_0404,
        0xE003_0404,
        0xE00E_0804,
        0xE006_0404,
        0xE005_0404,
        0xE001_0411,
        0xE001_0412,
    ];

    #[inline]
    const fn sign_extend_hkl(hkl32: u32) -> usize {
        (hkl32 as i32) as isize as usize
    }

    #[test]
    fn cuas376_export_binds_and_is_not_wine_stub() {
        let ptr = crate::lookup("msctf.dll", "TF_CUASAppFix").expect("TF_CUASAppFix export");
        assert_eq!(ptr, TF_CUASAppFix as *const ());
        assert!(
            !crate::is_wine_stub(ptr),
            "TF_CUASAppFix must not be wine stub"
        );
    }

    #[test]
    fn parser_matches_retail_table_and_rejects_malformed_inputs() {
        // Every retail entry parses case-insensitively and maps to its exact bit.
        for entry in &CUAS_FLAG_TABLE {
            assert_eq!(parse_cuas_app_fix(entry.name), Ok(entry.flag));
            let lower: Vec<u8> = entry.name.iter().map(|b| b.to_ascii_lowercase()).collect();
            assert_eq!(parse_cuas_app_fix(&lower), Ok(entry.flag));
            let mut with_spaces = entry.name.to_vec();
            with_spaces.extend_from_slice(b"   ");
            assert_eq!(parse_cuas_app_fix(&with_spaces), Ok(entry.flag));
        }

        // Combined tokens: space-separated and adjacent (retail 0x94277 skips 0+ spaces).
        assert_eq!(
            parse_cuas_app_fix(b"EnableIMEonProtectedCode EnableIMEonProtectedCode  "),
            Ok(CUAS_FLAG_ENABLE_IME_ON_PROTECTED_CODE)
        );
        assert_eq!(
            parse_cuas_app_fix(b"EnableIMEonProtectedCodeEnableIMEonProtectedCode"),
            Ok(CUAS_FLAG_ENABLE_IME_ON_PROTECTED_CODE)
        );
        assert_eq!(
            parse_cuas_app_fix(b"COMLessCUAS EnableIMEonProtectedCode"),
            Ok(0x0000_0004 | CUAS_FLAG_ENABLE_IME_ON_PROTECTED_CODE)
        );

        // Retail spelling of entry [5] has the typo "Initiailize"; corrected spelling is invalid.
        assert_eq!(
            parse_cuas_app_fix(b"RecoverCoInitiailizeRefCountInImm32"),
            Ok(0x0000_0040)
        );
        assert_eq!(
            parse_cuas_app_fix(b"RecoverCoInitializeRefCountInImm32"),
            Err(E_INVALIDARG)
        );

        // Empty, leading spaces, non-space whitespace, trailing junk, and unknown names fail.
        for bad in [
            b"".as_slice(),
            b" ",
            b"   ",
            b" EnableIMEonProtectedCode",
            b"EnableIMEonProtectedCode\t",
            b"EnableIMEonProtectedCode\n",
            b"EnableIMEonProtectedCode\r",
            b"EnableIMEonProtectedCodeX",
            b"EnableIMEonProtectedCode UnknownFix",
            b"COMLessCUAS UnknownFix",
            b"UnknownFix",
            b"EnableIMEonProtectedCod",
        ] {
            assert_eq!(parse_cuas_app_fix(bad), Err(E_INVALIDARG));
        }
    }

    #[test]
    fn unsupported_and_invalid_inputs_fail_atomically_without_enabling_protected_ime() {
        let hkl_bopo = sign_extend_hkl(0xE008_0404);
        std::thread::spawn(move || unsafe {
            let teb = current();
            assert!(!teb.is_null());
            assert_eq!(
                field::<u64>(teb, TEB_WIN32_CLIENT_INFO_OFF) & CI_APPCOMPAT_PROTECTED_IME,
                0
            );
            set_last_error(0x3760_1234);

            // NULL and low unmapped pointers fail with E_INVALIDARG.
            assert_eq!(TF_CUASAppFix(ptr::null()), E_INVALIDARG);
            assert_eq!(TF_CUASAppFix(0x1000usize as LPCSTR), E_INVALIDARG);
            assert_eq!(last_error(), 0x3760_1234);

            // Syntax errors fail with E_INVALIDARG.
            for bad in [
                b"\0".as_slice(),
                b" EnableIMEonProtectedCode\0",
                b"EnableIMEonProtectedCode\t\0",
                b"EnableIMEonProtectedCode Unknown\0",
                b"COMLessCUAS Unknown\0",
                b"RecoverCoInitializeRefCountInImm32\0",
            ] {
                assert_eq!(TF_CUASAppFix(bad.as_ptr()), E_INVALIDARG);
            }

            // All 20 unsupported retail flags fail honestly with E_NOTIMPL.
            for entry in &CUAS_FLAG_TABLE {
                if (entry.flag & SUPPORTED_CUAS_FLAGS) != 0 {
                    continue;
                }
                let mut z = entry.name.to_vec();
                z.push(0);
                assert_eq!(
                    TF_CUASAppFix(z.as_ptr()),
                    E_NOTIMPL,
                    "flag {:#x} must fail with E_NOTIMPL",
                    entry.flag
                );
            }

            // Mixed supported + unsupported (both orders) and case-insensitive unsupported fail atomically.
            assert_eq!(
                TF_CUASAppFix(b"EnableIMEonProtectedCode COMLessCUAS\0".as_ptr()),
                E_NOTIMPL
            );
            assert_eq!(
                TF_CUASAppFix(b"COMLessCUAS EnableIMEonProtectedCode\0".as_ptr()),
                E_NOTIMPL
            );
            assert_eq!(TF_CUASAppFix(b"comlesscuas   \0".as_ptr()), E_NOTIMPL);

            // Guard-page and oversized unterminated buffer checks.
            let pages = VirtualAlloc(ptr::null_mut(), 0x8000, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!pages.is_null());
            let base = pages.cast::<u8>();
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    base.add(0x4000).cast(),
                    0x4000,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );
            assert_eq!(TF_CUASAppFix(base.add(0x4000)), E_INVALIDARG);
            // Unterminated valid token ending right on the NOACCESS boundary.
            let token = b"EnableIMEonProtectedCode";
            ptr::copy_nonoverlapping(token.as_ptr(), base.add(0x4000 - token.len()), token.len());
            assert_eq!(TF_CUASAppFix(base.add(0x4000 - token.len())), E_INVALIDARG);
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);

            // Oversized unterminated string exceeding MAX_APP_FIX_BYTES.
            let mut huge = vec![b' '; MAX_APP_FIX_BYTES + 64];
            huge[..token.len()].copy_from_slice(token);
            huge[MAX_APP_FIX_BYTES + 63] = 0;
            assert_eq!(TF_CUASAppFix(huge.as_ptr()), E_INVALIDARG);

            // None of the failing calls enabled protected-code IME or touched LastError.
            assert_eq!(
                field::<u64>(teb, TEB_WIN32_CLIENT_INFO_OFF) & CI_APPCOMPAT_PROTECTED_IME,
                0
            );
            assert_eq!(ImmIsIME(hkl_bopo), FALSE);
            assert_eq!(ImmGetIMEFileNameW(hkl_bopo, ptr::null_mut(), 0), 0);
            assert_eq!(ImmGetIMEFileNameA(hkl_bopo, ptr::null_mut(), 0), 0);
            assert_eq!(last_error(), 0x3760_1234);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn enable_ime_on_protected_code_reaches_imm32_consumers_with_thread_isolation() {
        let hkl_bopo = sign_extend_hkl(0xE008_0404);
        let hkl_quick = sign_extend_hkl(0xE009_0404);
        let hkl_pinyin = sign_extend_hkl(0xE00E_0804);
        let hkl_jpn = sign_extend_hkl(0xE001_0411);

        // Worker 1 enables protected-code IME via unaligned mixed-case input and verifies consumers.
        std::thread::spawn(move || unsafe {
            let teb = current();
            assert!(!teb.is_null());
            assert_eq!(
                field::<u64>(teb, TEB_WIN32_CLIENT_INFO_OFF) & CI_APPCOMPAT_PROTECTED_IME,
                0
            );
            assert_eq!(ImmIsIME(hkl_bopo), FALSE);
            assert_eq!(ImmGetIMEFileNameW(hkl_bopo, ptr::null_mut(), 0), 0);
            assert_eq!(ImmGetIMEFileNameA(hkl_bopo, ptr::null_mut(), 0), 0);

            const SENTINEL_BIT: u64 = 1u64 << 41;
            let before_ci: u64 = field(teb, TEB_WIN32_CLIENT_INFO_OFF);
            set_field(teb, TEB_WIN32_CLIENT_INFO_OFF, before_ci | SENTINEL_BIT);
            let tls_slot = TlsAlloc();
            assert_ne!(tls_slot, u32::MAX);
            let tls_marker = 0x3760_BEEFusize as *mut c_void;
            assert_eq!(TlsSetValue(tls_slot, tls_marker), TRUE);
            set_last_error(0x1357_3760);

            // Unaligned buffer surrounded by sentinel guard bytes.
            let text = b"eNaBlEiMeOnPrOtEcTeDcOdE   \0";
            let mut raw = [0xA5u8; 40];
            raw[1..1 + text.len()].copy_from_slice(text);
            assert_eq!(TF_CUASAppFix(raw.as_ptr().add(1)), S_OK);
            assert_eq!(raw[0], 0xA5);
            assert_eq!(raw[1 + text.len()], 0xA5);

            // TEB+0x800 bit 0x4000 is set without clobbering unrelated bits, TLS, or LastError.
            let after_ci: u64 = field(teb, TEB_WIN32_CLIENT_INFO_OFF);
            assert_eq!(
                after_ci,
                before_ci | SENTINEL_BIT | CI_APPCOMPAT_PROTECTED_IME
            );
            assert_eq!(last_error(), 0x1357_3760);
            assert_eq!(TlsGetValue(tls_slot), tls_marker);
            assert_eq!(TlsFree(tls_slot), TRUE);
            set_field(teb, TEB_WIN32_CLIENT_INFO_OFF, after_ci & !SENTINEL_BIT);

            // Real imm32/compat314 consumers observe the enabled state.
            for hkl32 in COMPAT_TIP_HKLS {
                assert_eq!(ImmIsIME(sign_extend_hkl(hkl32)), TRUE);
            }
            assert_eq!(ImmIsIME(0), FALSE);
            assert_eq!(ImmIsIME(0x0409_0409), FALSE);
            assert_eq!(ImmIsIME(sign_extend_hkl(0xE099_0404)), FALSE);

            for hkl in [hkl_bopo, hkl_quick, hkl_pinyin] {
                assert_eq!(ImmGetIMEFileNameW(hkl, ptr::null_mut(), 0), 23);
                assert_eq!(ImmGetIMEFileNameA(hkl, ptr::null_mut(), 0), 23);
            }
            assert_eq!(
                ImmGetIMEFileNameW(0x0000_0000_E008_0404, ptr::null_mut(), 0),
                0
            );
            assert_eq!(
                ImmGetIMEFileNameA(0x0000_0000_E008_0404, ptr::null_mut(), 0),
                0
            );
            assert_eq!(ImmGetIMEFileNameW(hkl_jpn, ptr::null_mut(), 0), 0);

            let mut wbuf = [0u16; 32];
            assert_eq!(ImmGetIMEFileNameW(hkl_bopo, wbuf.as_mut_ptr(), 32), 23);
            assert_eq!(read_wide_z(wbuf.as_ptr(), 32), "CHxReadingStringIME.dll");
            let mut abuf = [0u8; 32];
            assert_eq!(ImmGetIMEFileNameA(hkl_pinyin, abuf.as_mut_ptr(), 32), 23);
            assert_eq!(&abuf[..24], b"CHxReadingStringIME.dll\0");

            // Repeated and concatenated supported tokens remain idempotent.
            assert_eq!(
                TF_CUASAppFix(b"EnableIMEonProtectedCodeEnableIMEonProtectedCode\0".as_ptr()),
                S_OK
            );
            assert_eq!(
                TF_CUASAppFix(b"EnableIMEonProtectedCode  enableimeonprotectedcode\0".as_ptr()),
                S_OK
            );
        })
        .join()
        .unwrap();

        // Worker 2 starts clean (per-thread isolation), still rejects unsupported flags even after
        // process-global bit 0x200 was set by Worker 1, and succeeds on a guard-adjacent buffer.
        std::thread::spawn(move || unsafe {
            let teb = current();
            assert!(!teb.is_null());
            assert_eq!(
                field::<u64>(teb, TEB_WIN32_CLIENT_INFO_OFF) & CI_APPCOMPAT_PROTECTED_IME,
                0
            );
            assert_eq!(ImmIsIME(hkl_bopo), FALSE);
            assert_eq!(ImmGetIMEFileNameW(hkl_bopo, ptr::null_mut(), 0), 0);

            // Unsupported flag must still return E_NOTIMPL and NOT leak Worker 1's global bit
            // into Worker 2's TEB.
            assert_eq!(TF_CUASAppFix(b"COMLessCUAS\0".as_ptr()), E_NOTIMPL);
            assert_eq!(
                field::<u64>(teb, TEB_WIN32_CLIENT_INFO_OFF) & CI_APPCOMPAT_PROTECTED_IME,
                0
            );
            assert_eq!(ImmIsIME(hkl_bopo), FALSE);

            // Valid NUL-terminated string flush against a PAGE_NOACCESS guard page succeeds.
            let pages = VirtualAlloc(ptr::null_mut(), 0x8000, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!pages.is_null());
            let base = pages.cast::<u8>();
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    base.add(0x4000).cast(),
                    0x4000,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );
            let token_z = b"EnableIMEonProtectedCode\0";
            let dst = base.add(0x4000 - token_z.len());
            ptr::copy_nonoverlapping(token_z.as_ptr(), dst, token_z.len());
            assert_eq!(TF_CUASAppFix(dst), S_OK);
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);

            assert_ne!(
                field::<u64>(teb, TEB_WIN32_CLIENT_INFO_OFF) & CI_APPCOMPAT_PROTECTED_IME,
                0
            );
            assert_eq!(ImmIsIME(hkl_bopo), TRUE);
            assert_eq!(ImmGetIMEFileNameA(hkl_bopo, ptr::null_mut(), 0), 23);
        })
        .join()
        .unwrap();
    }
}
