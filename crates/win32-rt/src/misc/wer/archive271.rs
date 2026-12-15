//! Guest-local `wer.dll` user report store openers (`WerpOpenUserArchive`,
//! `WerpOpenUserQueue`).
//!
//! # Static ABI & behavioral evidence
//! Verified via read-only PE export inspection, PDB public symbol mapping, and
//! `llvm-objdump -d --no-show-raw-insn --print-imm-hex` against official
//! Microsoft x64 retail `wer.dll` binaries and RSDS-matched PDBs:
//!
//! 1. **Windows 7 (`6.1.7600.16385`) x64 `wer.dll`** (MSDL key `4A5BE0817c000`,
//!    SHA-256 `914ad22d98975578bc14d821f72e8dfce24f2092f9c299d24ebbaf5408fe8b8b`;
//!    RSDS `wer.pdb` `73B967D92AC143868AFF9F21BDFA12A22`):
//!    - `WerpOpenUserArchive` (ord `#59`, RVA `0x3940`,
//!      `?WerpOpenUserArchive@@YAJPEAPEAX@Z`) -> `WerpOpenArchive(phStore, 0)`
//!      -> `CReportArchive::InitUserStore` (`0x1ff4`, sets `store_type = 0` /
//!      `E_STORE_USER_ARCHIVE`) -> `CReportStore::GetUserStoreDir` (`0x20ac`).
//!    - `WerpOpenUserQueue` (ord `#86`, RVA `0x392c`, `WerpOpenUserQueue`) ->
//!      `WerpOpenQueue(phStore, 0)` -> `CReportQueue::InitUserStore` (sets
//!      `store_type = 1` / `E_STORE_USER_QUEUE`) -> `CReportStore::GetUserStoreDir`.
//!
//! 2. **Windows 8 (`6.2.9200.16384`) x64 `wer.dll`** (MSDL key `501081CC6e000`,
//!    SHA-256 `88956fda549da91bfe914955450aae973460bc72870ea3c76b0a0c370b2d3d83`;
//!    RSDS `wer.pdb` `78387D764F934E009F06708FEB413F182`):
//!    - `WerpOpenUserArchive` (ord `#59`, RVA `0x97bc`,
//!      `?WerpOpenUserArchive@@YAJPEAPEAX@Z`) -> `WerpOpenArchive(phStore, 0)`
//!      (`0x9538`) -> `CReportArchive::InitUserStore` (`0x4b28`, sets
//!      `m_StoreType = 0`).
//!    - `WerpOpenUserQueue` (ord `#94`, RVA `0x9518`, `WerpOpenUserQueue`) ->
//!      `WerpOpenQueue(phStore, 0)` (`0x92c0`) -> `CReportQueue::InitUserStore`
//!      (`0x1604`, sets `m_StoreType = 1`).
//!    - `CReportStore::GetUserStoreDir` (`0x4be0`) calls
//!      `SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0x14000, NULL, &base)`
//!      (`KF_FLAG_NO_APPCONTAINER_REDIRECTION | KF_FLAG_DONT_VERIFY`), formats
//!      `%s\%s` with `CReportArchive::GetSubDirectory` (`0x4b18`,
//!      `Microsoft\Windows\WER\ReportArchive`) or
//!      `CReportQueue::GetSubDirectory` (`0x4c80`,
//!      `Microsoft\Windows\WER\ReportQueue`), returns `E_FAIL` if `base` is
//!      `NULL`, and releases `base` via `CoTaskMemFree`.
//!    - `CReportQueue::GetReportFromStore` (`0x1a8a0`) populates both
//!      `store_location` and `m_StoreType` (`E_STORE_USER_QUEUE = 1` or
//!      `E_STORE_MACHINE_QUEUE = 3`), whereas
//!      `CReportArchive::GetReportFromStore` (`0x1a5f0`) leaves
//!      `store_location` empty (`WerpGetStoreLocation` -> `S_FALSE`,
//!      `WerpGetStoreType` -> `HRESULT_FROM_WIN32(ERROR_INVALID_STATE)`).
//!
//! 3. **Windows 8.1 (`6.3.9600.17415`) x64 `wer.dll`** (MSDL key
//!    `54503B1284000`):
//!    - `WerpOpenUserArchive` (ord `#59`, RVA `0x8e40`) and
//!      `WerpOpenUserQueue` (ord `#118`, RVA `0x7010`) preserve identical
//!      1-argument `HANDLE *` ABI and user-store initialization.
//!
//! 4. **Windows 10 (`10.0.10240.16384` / `10.0.10240.18519`)** retired both
//!    exports to `E_NOTIMPL`; **Windows 11 (`c1c0dfb4...`)** removed both.
//!
//! # Withheld export
//! - `WerpCreateMachineStore` is intentionally withheld due to a breaking
//!   Win64 ABI divergence across retail Windows versions:
//!   - Win7 (`6.1.7600.16385` ord `#16` RVA `0x89f0`), Win8 (`6.2.9200.16384`
//!     ord `#16` RVA `0x91c0`), Win8.1 (`6.3.9600.17415` ord `#12` RVA
//!     `0x27310`), Win10 RTM (`10.0.10240.16384` ord `#12` RVA `0x5910`), and
//!     Win10 (`10.0.10240.18519` ord `#12` RVA `0x5970`):
//!     `?WerpCreateMachineStore@@YAJXZ` -> 0 arguments
//!     (`HRESULT WerpCreateMachineStore(void)`), creating only `ReportQueue`.
//!   - Win11 (`wer.dll` SHA-256
//!     `c1c0dfb490790a1dd40af49c757cdb36a18a7b3cfaeaf1598267ecae84f60456`,
//!     ord `#57` RVA `0x52640`; `Wer.pdb` `3AC55CE2441D7EDF58D0DC5BB29D06881`):
//!     unmangled `WerpCreateMachineStore` -> 1 mandatory out-pointer argument
//!     (`HRESULT WerpCreateMachineStore(HANDLE *phDirectory)`): returns
//!     `E_INVALIDARG` if `rcx == NULL`, writes `NULL` then an opened directory
//!     `HANDLE` to `*rcx`, and creates both `ReportQueue` and `ReportArchive`.
//!   - Implementing either signature risks corrupting guest memory for 0-arg
//!     callers (`*rcx = NULL` on scratch `%rcx`) or returning an uninitialized
//!     handle to 1-arg Win11 callers.
//!
//! # Scope and limits
//! - Strictly guest-local: resolves `FOLDERID_LocalAppData` via guest
//!   `shell32::SHGetKnownFolderPath` and registers `HREPORTSTORE` handles in
//!   the shared `store58` store table for enumeration, loading, querying,
//!   deletion, and closing.
//! - Does not create host directories on open, mutate host ACLs, access host
//!   credentials, or perform network/upload operations.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ptr;

use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::ole32::CoTaskMemFree;
use crate::misc::shell32::SHGetKnownFolderPath;
use crate::types::{E_FAIL, E_INVALIDARG, HANDLE, HRESULT};

pub const E_STORE_USER_ARCHIVE: u32 = 0;
pub const E_STORE_USER_QUEUE: u32 = 1;

// FOLDERID_LocalAppData = {F1B32785-6FBA-4FCF-9D55-7B8E7F157091}
// Verified byte-for-byte at Win8 wer.dll RVA 0x6288.
const FOLDERID_LOCAL_APPDATA: [u8; 16] = [
    0x85, 0x27, 0xB3, 0xF1, 0xBA, 0x6F, 0xCF, 0x4F,
    0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91,
];

// KF_FLAG_NO_APPCONTAINER_REDIRECTION (0x10000) | KF_FLAG_DONT_VERIFY (0x4000)
// Matches Win8 wer.dll 0x4c13 (`movl $0x14000, %edx`).
const USER_STORE_KF_FLAGS: u32 = 0x0001_4000;

const MAX_WIDE_SCAN: usize = 32768;

struct CoTaskWideGuard(*mut u16);

impl Drop for CoTaskWideGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(self.0.cast());
            }
        }
    }
}

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, std::mem::size_of::<T>(), true).is_none()
}

fn trim_trailing_seps(units: &[u16]) -> &[u16] {
    let mut end = units.len();
    while end > 0 && matches!(units[end - 1], 0x005C | 0x002F) {
        end -= 1;
    }
    &units[..end]
}

fn join_path_units(dir: &[u16], child: &[u16]) -> Vec<u16> {
    let dir = trim_trailing_seps(dir);
    let mut out = Vec::with_capacity(dir.len() + 1 + child.len());
    out.extend_from_slice(dir);
    out.push(b'\\' as u16);
    out.extend_from_slice(child);
    out
}

unsafe fn resolve_user_store_root(subdir: &str) -> Result<Vec<u16>, HRESULT> {
    let mut raw: *mut u16 = ptr::null_mut();
    let hr = SHGetKnownFolderPath(
        FOLDERID_LOCAL_APPDATA.as_ptr(),
        USER_STORE_KF_FLAGS,
        ptr::null_mut(),
        &mut raw,
    );
    let _guard = CoTaskWideGuard(raw);
    if hr < 0 {
        return Err(hr);
    }
    if raw.is_null() {
        return Err(E_FAIL);
    }
    let bytes = read_terminated_bytes::<2>(raw as usize, MAX_WIDE_SCAN).map_err(|_| E_FAIL)?;
    let base_units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let trimmed = trim_trailing_seps(&base_units);
    if trimmed.is_empty() || trimmed.contains(&(b'%' as u16)) {
        return Err(E_INVALIDARG);
    }
    let rel = format!("Microsoft\\Windows\\WER\\{subdir}");
    let rel_units: Vec<u16> = rel.encode_utf16().collect();
    Ok(join_path_units(trimmed, &rel_units))
}

unsafe fn open_user_store(
    subdir: &str,
    store_type: u32,
    ph_store: *mut HANDLE,
) -> HRESULT {
    if !writable(ph_store) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(ph_store, ptr::null_mut());

    let root_path = match resolve_user_store_root(subdir) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    super::store58::register_store(store_type, root_path, ph_store)
}

/// `WerpOpenUserArchive` (Win7/Win8/Win8.1 `wer.dll` ord `#59`,
/// `?WerpOpenUserArchive@@YAJPEAPEAX@Z`).
///
/// Opens a handle to the guest-local per-user archive store
/// (`<LocalAppData>\Microsoft\Windows\WER\ReportArchive`, store type
/// `E_STORE_USER_ARCHIVE = 0`).
pub unsafe extern "win64" fn WerpOpenUserArchive(phReportStore: *mut HANDLE) -> HRESULT {
    open_user_store("ReportArchive", E_STORE_USER_ARCHIVE, phReportStore)
}

/// `WerpOpenUserQueue` (Win7 ord `#86`, Win8 ord `#94`, Win8.1 ord `#118`).
///
/// Opens a handle to the guest-local per-user queue store
/// (`<LocalAppData>\Microsoft\Windows\WER\ReportQueue`, store type
/// `E_STORE_USER_QUEUE = 1`).
pub unsafe extern "win64" fn WerpOpenUserQueue(phReportStore: *mut HANDLE) -> HRESULT {
    open_user_store("ReportQueue", E_STORE_USER_QUEUE, phReportStore)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::super::{
        hresult_from_win32, WerReportCloseHandle, WerpCloseStore, WerpDeleteReport,
        WerpDestroyWerString, WerpEnumerateStoreNext, WerpEnumerateStoreStart, WerpGetBucketId,
        WerpGetDynamicParameter, WerpGetEventType, WerpGetFileByIndex, WerpGetNumFiles,
        WerpGetNumSigParams, WerpGetReportFinalConsent, WerpGetReportFlags,
        WerpGetReportInformation, WerpGetReportTime, WerpGetReportType, WerpGetSigParamByIndex,
        WerpGetStoreLocation, WerpGetStoreType, WerpGetTextFromReport, WerpGetUIParamByIndex,
        WerpGetUploadTime, WerpGetWerStringData, WerpLoadReport, WerpOpenMachineArchive,
        WerpOpenMachineQueue, E_STORE_MACHINE_QUEUE, WER_REPORT_APPLICATION_CRASH,
        WER_REPORT_INFORMATION,
    };
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOverridePredefKey, RegSetValueExW,
    };
    use crate::com::Guid;
    use crate::kernel32::file::{
        CreateDirectoryW, CreateFileW, GetFileAttributesW, WriteFile, INVALID_FILE_ATTRIBUTES,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::shell32::wine_storage::SHSetKnownFolderPath;
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::err::{
        ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_FOUND, ERROR_NO_MORE_FILES, ERROR_PATH_NOT_FOUND,
        ERROR_SUCCESS,
    };
    use crate::types::{
        FALSE, FILETIME, INVALID_HANDLE_VALUE, LPCWSTR, S_FALSE, S_OK, TRUE,
    };

    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;
    const KF_FLAG_DONT_UNEXPAND: u32 = 0x2000;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

    const ERROR_DIRECTORY: u32 = 267;
    const ERROR_INVALID_STATE: u32 = 5023;
    const LOADED_REPORT_FLAGS_MASK: u32 = 0x2008_3100;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_READONLY: u32 = 0x02;

    const USER_SHELL_FOLDERS_KEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";

    const FOLDERID_LOCAL_APPDATA_GUID: Guid = Guid {
        d1: 0xF1B3_2785,
        d2: 0x6FBA,
        d3: 0x4FCF,
        d4: [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91],
    };

    struct AllUsersEnvGuard(Option<String>);

    impl AllUsersEnvGuard {
        fn set(val: &str) -> Self {
            let prev = crate::process::get_env("ALLUSERSPROFILE");
            crate::process::set_env("ALLUSERSPROFILE", Some(val));
            Self(prev)
        }
    }

    impl Drop for AllUsersEnvGuard {
        fn drop(&mut self) {
            crate::process::set_env("ALLUSERSPROFILE", self.0.as_deref());
        }
    }

    struct IsolatedHive {
        root: HANDLE,
        name: Vec<u16>,
    }

    impl IsolatedHive {
        unsafe fn new(root: HANDLE) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let name = to_wide_z(&format!("WerArchive271Hive_{:x}_{pid}_{seq}", root as usize));
            let mut key: HANDLE = ptr::null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_USERS,
                    name.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    ptr::null_mut(),
                    &mut key,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, 1);
            let guard = Self { root, name };
            assert_eq!(RegOverridePredefKey(root, key), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            guard
        }
    }

    impl Drop for IsolatedHive {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(self.root, ptr::null_mut());
                let _ = RegDeleteTreeW(HKEY_USERS, self.name.as_ptr());
            }
        }
    }

    fn utf16le_bytes(text: &str, with_bom: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if with_bom {
            out.extend_from_slice(&0xFEFFu16.to_le_bytes());
        }
        for u in text.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    unsafe fn mkdir_p(base: &str, rel_parts: &[&str]) -> String {
        let mut cur = base.trim_end_matches('\\').to_string();
        let cur_z = to_wide_z(&cur);
        let _ = CreateDirectoryW(cur_z.as_ptr(), ptr::null_mut());
        for part in rel_parts {
            cur.push('\\');
            cur.push_str(part);
            let z = to_wide_z(&cur);
            let _ = CreateDirectoryW(z.as_ptr(), ptr::null_mut());
        }
        cur
    }

    unsafe fn write_bytes_file(path: &str, data: &[u8]) {
        let z = to_wide_z(path);
        let fh = CreateFileW(
            z.as_ptr(),
            GENERIC_WRITE,
            0,
            ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        assert_ne!(fh, INVALID_HANDLE_VALUE);
        let mut written = 0u32;
        assert_eq!(
            WriteFile(
                fh,
                data.as_ptr().cast(),
                data.len() as u32,
                &mut written,
                ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(written as usize, data.len());
        assert_eq!(CloseHandle(fh), TRUE);
    }

    unsafe fn set_reg_sz(root: HANDLE, subkey: &str, value: &str, data: &str) {
        let sub_z = to_wide_z(subkey);
        let val_z = to_wide_z(value);
        let data_z = to_wide_z(data);
        let mut hkey: HANDLE = ptr::null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_z.as_ptr(),
                0,
                ptr::null_mut(),
                0,
                KEY_ALL_ACCESS,
                ptr::null_mut(),
                &mut hkey,
                ptr::null_mut(),
            ),
            ERROR_SUCCESS
        );
        let bytes = (data_z.len() * 2) as u32;
        assert_eq!(
            RegSetValueExW(hkey, val_z.as_ptr(), 0, REG_SZ, data_z.as_ptr().cast(), bytes),
            ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);
    }

    #[test]
    fn exports_present_in_wer_table_archive271() {
        for sym in ["WerpOpenUserArchive", "WerpOpenUserQueue"] {
            assert!(
                crate::lookup("wer.dll", sym).is_some(),
                "missing wer.dll!{sym}"
            );
        }
    }

    #[test]
    fn user_queue_and_archive_enum_load_query_delete_and_isolation() {
        unsafe {
            let _hive = IsolatedHive::new(HKEY_CURRENT_USER);
            let _mount = crate::path::tests::temp_mount(r"Q:\WerArchive271Unit");
            let user_root = mkdir_p(r"Q:\WerArchive271Unit", &["UserLocal"]);
            let mach_root = mkdir_p(r"Q:\WerArchive271Unit", &["MachineData"]);
            let _env = AllUsersEnvGuard::set(&mach_root);

            let user_root_z = to_wide_z(&user_root);
            assert_eq!(
                SHSetKnownFolderPath(
                    &FOLDERID_LOCAL_APPDATA_GUID,
                    KF_FLAG_DONT_UNEXPAND,
                    ptr::null_mut(),
                    user_root_z.as_ptr(),
                ),
                S_OK
            );

            let uq_rep1 = mkdir_p(
                &user_root,
                &[
                    "Microsoft",
                    "Windows",
                    "WER",
                    "ReportQueue",
                    "AppCrash_uapp.exe_1111_2222_3333",
                ],
            );
            let uq_rep2 = mkdir_p(
                &user_root,
                &[
                    "Microsoft",
                    "Windows",
                    "WER",
                    "ReportQueue",
                    "AppCrash_uapp.exe_4444_5555_6666",
                ],
            );
            let _uq_skip = mkdir_p(
                &user_root,
                &["Microsoft", "Windows", "WER", "ReportQueue", "ignored_dir"],
            );
            let ua_rep1 = mkdir_p(
                &user_root,
                &[
                    "Microsoft",
                    "Windows",
                    "WER",
                    "ReportArchive",
                    "AppHang_uarch.exe_aa_bb_cc",
                ],
            );
            let mq_rep1 = mkdir_p(
                &mach_root,
                &[
                    "Microsoft",
                    "Windows",
                    "WER",
                    "ReportQueue",
                    "AppCrash_mach.exe_9999_8888_7777",
                ],
            );

            let uq1_wer = concat!(
                "Version=1\r\n",
                "EventType=APPCRASH\r\n",
                "EventTime=133500000000000000\r\n",
                "ReportType=2\r\n",
                "Consent=2\r\n",
                "UploadTime=133500000001234567\r\n",
                "ReportFlags=537407744\r\n",
                "FriendlyEventName=User app stopped working\r\n",
                "ConsentKey=APPCRASH\r\n",
                "AppName=uapp.exe\r\n",
                "AppPath=C:\\Users\\demo\\uapp.exe\r\n",
                "ReportDescription=Guest user queue crash\r\n",
                "Response.BucketId=bucket_user_271\r\n",
                "Sig[0].Name=Application Name\r\n",
                "Sig[0].Value=uapp.exe\r\n",
                "Sig[1].Name=Fault Module\r\n",
                "Sig[1].Value=ucore.dll\r\n",
                "DynamicSig[22].Name=UserTag\r\n",
                "DynamicSig[22].Value=UserVal271\r\n",
                "UI[1]=User Header\r\n",
                "File[0].Type=5\r\n",
                "File[0].Flags=0\r\n",
                "File[0].Path=C:\\orig\\diag_u.log\r\n",
                "State[0].Key=UserNote\r\n",
                "State[0].Value=LocalUserState271\r\n",
            );
            write_bytes_file(&format!("{uq_rep1}\\Report.wer"), &utf16le_bytes(uq1_wer, true));
            write_bytes_file(&format!("{uq_rep1}\\diag_u.log"), b"USER-LOG-271");

            let uq2_wer = "Version=1\r\nEventType=BEX64\r\nReportType=2\r\n";
            write_bytes_file(&format!("{uq_rep2}\\Report.wer"), &utf16le_bytes(uq2_wer, false));

            let ua1_wer = concat!(
                "Version=1\r\n",
                "EventType=AppHangB1\r\n",
                "ReportType=3\r\n",
                "State[0].Key=UserArchKey\r\n",
                "State[0].Value=UserArchVal271\r\n",
            );
            write_bytes_file(&format!("{ua_rep1}\\Report.wer"), &utf16le_bytes(ua1_wer, true));

            let mq1_wer = "Version=1\r\nEventType=APPCRASH\r\nReportType=2\r\nAppName=mach.exe\r\n";
            write_bytes_file(&format!("{mq_rep1}\\Report.wer"), &utf16le_bytes(mq1_wer, true));

            // 1. Open UserQueue with an unaligned out-pointer + canaries.
            let mut huq_raw = [0xCCu8; std::mem::size_of::<HANDLE>() + 2];
            assert_eq!(
                WerpOpenUserQueue(huq_raw.as_mut_ptr().add(1).cast()),
                S_OK
            );
            assert_eq!(huq_raw[0], 0xCC);
            assert_eq!(huq_raw[1 + std::mem::size_of::<HANDLE>()], 0xCC);
            let huq = ptr::read_unaligned(huq_raw.as_ptr().add(1).cast::<HANDLE>());
            assert!(!huq.is_null());

            assert_eq!(WerpEnumerateStoreStart(huq), S_OK);
            let mut hkey: HANDLE = ptr::null_mut();
            let mut found = Vec::new();
            loop {
                let hr = WerpEnumerateStoreNext(huq, &mut hkey);
                if hr == hresult_from_win32(ERROR_NO_MORE_FILES) {
                    break;
                }
                assert_eq!(hr, S_OK);
                assert!(!hkey.is_null());
                let ks = WerpGetWerStringData(hkey);
                assert!(!ks.is_null());
                found.push(from_wide(ks));
            }
            assert_eq!(found.len(), 2);
            assert!(found.iter().any(|k| k.ends_with("AppCrash_uapp.exe_1111_2222_3333")));
            assert!(found.iter().any(|k| k.ends_with("AppCrash_uapp.exe_4444_5555_6666")));
            assert!(!found.iter().any(|k| k.contains("AppCrash_mach.exe")));
            WerpDestroyWerString(&mut hkey);
            assert!(hkey.is_null());

            // Verify MachineQueue is isolated from UserQueue.
            let mut hmq: HANDLE = ptr::null_mut();
            assert_eq!(WerpOpenMachineQueue(&mut hmq), S_OK);
            let mut hm_key: HANDLE = ptr::null_mut();
            assert_eq!(WerpEnumerateStoreNext(hmq, &mut hm_key), S_OK);
            assert!(from_wide(WerpGetWerStringData(hm_key))
                .ends_with("AppCrash_mach.exe_9999_8888_7777"));
            assert_eq!(
                WerpEnumerateStoreNext(hmq, &mut hm_key),
                hresult_from_win32(ERROR_NO_MORE_FILES)
            );
            WerpDestroyWerString(&mut hm_key);

            let mut hma: HANDLE = ptr::null_mut();
            assert_eq!(WerpOpenMachineArchive(&mut hma), S_OK);
            assert_eq!(
                WerpEnumerateStoreNext(hma, ptr::null_mut()),
                // The machine WER directory exists. Only the leaf is missing.
                hresult_from_win32(2) // ERROR_FILE_NOT_FOUND
            );
            WerpCloseStore(hma);

            // Load user queue report 1 and verify all metadata, store location, and E_STORE_USER_QUEUE.
            let uq1_z = to_wide_z(&uq_rep1);
            let mut hrep: HANDLE = ptr::null_mut();
            assert_eq!(WerpLoadReport(huq, uq1_z.as_ptr(), &mut hrep, 0, FALSE), S_OK);
            assert!(!hrep.is_null());

            let mut ev: LPCWSTR = ptr::null();
            assert_eq!(WerpGetEventType(hrep, &mut ev), S_OK);
            assert_eq!(from_wide(ev), "APPCRASH");

            let mut rtype = 0u32;
            assert_eq!(WerpGetReportType(hrep, &mut rtype), S_OK);
            assert_eq!(rtype, WER_REPORT_APPLICATION_CRASH);

            let mut rflags = 0u32;
            assert_eq!(WerpGetReportFlags(hrep, &mut rflags), S_OK);
            assert_eq!(rflags, LOADED_REPORT_FLAGS_MASK);

            let mut rtime = FILETIME::default();
            assert_eq!(WerpGetReportTime(hrep, &mut rtime), S_OK);
            assert_eq!(rtime.to_u64(), 133_500_000_000_000_000);

            let mut consent = 0u32;
            assert_eq!(WerpGetReportFinalConsent(hrep, &mut consent), S_OK);
            assert_eq!(consent, 2);

            let mut utime = FILETIME::default();
            assert_eq!(WerpGetUploadTime(hrep, &mut utime), S_OK);
            assert_eq!(utime.to_u64(), 133_500_000_001_234_567);

            let mut hbucket: HANDLE = ptr::null_mut();
            assert_eq!(WerpGetBucketId(hrep, &mut hbucket), S_OK);
            assert_eq!(from_wide(WerpGetWerStringData(hbucket)), "bucket_user_271");
            WerpDestroyWerString(&mut hbucket);

            let mut info: *mut WER_REPORT_INFORMATION = ptr::null_mut();
            assert_eq!(WerpGetReportInformation(hrep, &mut info), S_OK);
            assert!(!info.is_null());
            assert_eq!(from_wide((*info).wzApplicationName.as_ptr()), "uapp.exe");
            assert_eq!(
                from_wide((*info).wzFriendlyEventName.as_ptr()),
                "User app stopped working"
            );

            let mut nsig = 0u32;
            assert_eq!(WerpGetNumSigParams(hrep, &mut nsig), S_OK);
            assert_eq!(nsig, 2);
            let mut sval: LPCWSTR = ptr::null();
            let mut sname: LPCWSTR = ptr::null();
            assert_eq!(WerpGetSigParamByIndex(hrep, 1, &mut sval, &mut sname), S_OK);
            assert_eq!(from_wide(sname), "Fault Module");
            assert_eq!(from_wide(sval), "ucore.dll");

            let mut dname: LPCWSTR = ptr::null();
            let mut dval: LPCWSTR = ptr::null();
            assert_eq!(WerpGetDynamicParameter(hrep, 22, &mut dname, &mut dval), S_OK);
            assert_eq!(from_wide(dname), "UserTag");
            assert_eq!(from_wide(dval), "UserVal271");

            let mut uival: LPCWSTR = ptr::null();
            assert_eq!(WerpGetUIParamByIndex(hrep, 1, &mut uival), S_OK);
            assert_eq!(from_wide(uival), "User Header");

            let mut nfiles = 0u32;
            assert_eq!(WerpGetNumFiles(hrep, &mut nfiles), S_OK);
            assert_eq!(nfiles, 1);
            let mut fpath: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetFileByIndex(
                    hrep,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut fpath,
                    ptr::null_mut(),
                ),
                S_OK
            );
            assert_eq!(from_wide(fpath), format!("{uq_rep1}\\diag_u.log"));

            let mut cch = 0u32;
            assert_eq!(
                WerpGetStoreLocation(hrep, ptr::null_mut(), &mut cch),
                hresult_from_win32(ERROR_INSUFFICIENT_BUFFER)
            );
            assert_eq!(cch as usize, uq_rep1.encode_utf16().count() + 1);
            let mut loc_buf = vec![0u16; cch as usize];
            assert_eq!(WerpGetStoreLocation(hrep, loc_buf.as_mut_ptr(), &mut cch), S_OK);
            assert_eq!(from_wide(loc_buf.as_ptr()), uq_rep1);

            let mut stype = 99u32;
            assert_eq!(WerpGetStoreType(hrep, &mut stype), S_OK);
            assert_eq!(stype, E_STORE_USER_QUEUE);

            let note_k = to_wide_z("usernote");
            let mut note_v: LPCWSTR = ptr::null();
            assert_eq!(WerpGetTextFromReport(hrep, note_k.as_ptr(), &mut note_v), S_OK);
            assert_eq!(from_wide(note_v), "LocalUserState271");
            assert_eq!(
                WerpGetTextFromReport(hrep, to_wide_z("MissingKey").as_ptr(), &mut note_v),
                hresult_from_win32(ERROR_NOT_FOUND)
            );
            assert_eq!(WerReportCloseHandle(hrep), S_OK);

            // Confirm machine queue report reports E_STORE_MACHINE_QUEUE (3), distinct from user queue (1).
            let mut hm_rep: HANDLE = ptr::null_mut();
            assert_eq!(
                WerpLoadReport(hmq, to_wide_z(&mq_rep1).as_ptr(), &mut hm_rep, 0, FALSE),
                S_OK
            );
            let mut mtype = 0u32;
            assert_eq!(WerpGetStoreType(hm_rep, &mut mtype), S_OK);
            assert_eq!(mtype, E_STORE_MACHINE_QUEUE);
            assert_eq!(WerReportCloseHandle(hm_rep), S_OK);
            WerpCloseStore(hmq);

            // 2. Open UserArchive with an unaligned out-pointer, enumerate, load, verify archive semantics.
            let mut hua_raw = [0xA5u8; std::mem::size_of::<HANDLE>() + 2];
            assert_eq!(
                WerpOpenUserArchive(hua_raw.as_mut_ptr().add(1).cast()),
                S_OK
            );
            assert_eq!(hua_raw[0], 0xA5);
            assert_eq!(hua_raw[1 + std::mem::size_of::<HANDLE>()], 0xA5);
            let hua = ptr::read_unaligned(hua_raw.as_ptr().add(1).cast::<HANDLE>());
            assert!(!hua.is_null());

            let mut ha_key: HANDLE = ptr::null_mut();
            assert_eq!(WerpEnumerateStoreNext(hua, &mut ha_key), S_OK);
            let ak_str = from_wide(WerpGetWerStringData(ha_key));
            assert!(ak_str.ends_with("AppHang_uarch.exe_aa_bb_cc"));
            assert_eq!(
                WerpEnumerateStoreNext(hua, &mut ha_key),
                hresult_from_win32(ERROR_NO_MORE_FILES)
            );
            WerpDestroyWerString(&mut ha_key);

            let mut harch: HANDLE = ptr::null_mut();
            assert_eq!(
                WerpLoadReport(hua, to_wide_z(&ak_str).as_ptr(), &mut harch, 0, FALSE),
                S_OK
            );
            assert_eq!(WerpGetStoreLocation(harch, ptr::null_mut(), &mut cch), S_FALSE);
            assert_eq!(
                WerpGetStoreType(harch, &mut stype),
                hresult_from_win32(ERROR_INVALID_STATE)
            );
            let mut arch_v: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetTextFromReport(harch, to_wide_z("USERARCHKEY").as_ptr(), &mut arch_v),
                S_OK
            );
            assert_eq!(from_wide(arch_v), "UserArchVal271");
            assert_eq!(WerReportCloseHandle(harch), S_OK);

            // 3. Delete report 1 from user queue and confirm re-enumeration sees only 1 report.
            assert_eq!(WerpDeleteReport(huq, to_wide_z("short").as_ptr()), E_INVALIDARG);
            assert_eq!(
                WerpDeleteReport(huq, to_wide_z("AppCrash_bad*key_1234").as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(WerpDeleteReport(huq, uq1_z.as_ptr()), S_OK);
            assert_eq!(GetFileAttributesW(uq1_z.as_ptr()), INVALID_FILE_ATTRIBUTES);

            assert_eq!(WerpEnumerateStoreStart(huq), S_OK);
            assert_eq!(WerpEnumerateStoreNext(huq, ptr::null_mut()), S_OK);
            assert_eq!(
                WerpEnumerateStoreNext(huq, ptr::null_mut()),
                hresult_from_win32(ERROR_NO_MORE_FILES)
            );

            // 4. Close user store handles and confirm post-close rejection.
            WerpCloseStore(hua);
            WerpCloseStore(huq);
            WerpCloseStore(huq);
            assert_eq!(WerpEnumerateStoreStart(huq), E_INVALIDARG);
            assert_eq!(WerpEnumerateStoreNext(hua, ptr::null_mut()), E_INVALIDARG);
        }
    }

    #[test]
    fn negative_pointers_missing_dirs_and_invalid_redirect() {
        unsafe {
            assert_eq!(WerpOpenUserArchive(ptr::null_mut()), E_INVALIDARG);
            assert_eq!(WerpOpenUserQueue(ptr::null_mut()), E_INVALIDARG);

            // Read-only output pointer must fail with E_INVALIDARG without faulting.
            let page = VirtualAlloc(ptr::null_mut(), 0x4000, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(page, 0x4000, PAGE_READONLY, &mut old_prot), TRUE);
            assert_eq!(WerpOpenUserArchive(page.cast()), E_INVALIDARG);
            assert_eq!(WerpOpenUserQueue(page.cast()), E_INVALIDARG);
            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);

            let _hive = IsolatedHive::new(HKEY_CURRENT_USER);
            let _mount = crate::path::tests::temp_mount(r"Q:\WerArchive271Neg");
            let empty_root = mkdir_p(r"Q:\WerArchive271Neg", &["EmptyLocal"]);
            let empty_z = to_wide_z(&empty_root);
            assert_eq!(
                SHSetKnownFolderPath(
                    &FOLDERID_LOCAL_APPDATA_GUID,
                    KF_FLAG_DONT_UNEXPAND,
                    ptr::null_mut(),
                    empty_z.as_ptr(),
                ),
                S_OK
            );

            // Opening succeeds even when Microsoft\Windows\WER\{ReportArchive,ReportQueue}
            // does not yet exist; enumeration reports ERROR_PATH_NOT_FOUND.
            let mut ha: HANDLE = ptr::null_mut();
            let mut hq: HANDLE = ptr::null_mut();
            assert_eq!(WerpOpenUserArchive(&mut ha), S_OK);
            assert_eq!(WerpOpenUserQueue(&mut hq), S_OK);
            assert!(!ha.is_null() && !hq.is_null());
            assert_eq!(
                WerpEnumerateStoreNext(ha, ptr::null_mut()),
                hresult_from_win32(ERROR_PATH_NOT_FOUND)
            );
            assert_eq!(
                WerpEnumerateStoreNext(hq, ptr::null_mut()),
                hresult_from_win32(ERROR_PATH_NOT_FOUND)
            );
            WerpCloseStore(ha);
            WerpCloseStore(hq);

            // Pointing Local AppData at a regular file must fail and clear *phReportStore.
            let regular_file = format!("{empty_root}\\not_a_dir.txt");
            write_bytes_file(&regular_file, b"file-not-dir");
            set_reg_sz(
                HKEY_CURRENT_USER,
                USER_SHELL_FOLDERS_KEY,
                "Local AppData",
                &regular_file,
            );

            let mut out_a: HANDLE = 0xDEADusize as HANDLE;
            let mut out_q: HANDLE = 0xBEEFusize as HANDLE;
            assert_eq!(
                WerpOpenUserArchive(&mut out_a),
                hresult_from_win32(ERROR_DIRECTORY)
            );
            assert!(out_a.is_null());
            assert_eq!(
                WerpOpenUserQueue(&mut out_q),
                hresult_from_win32(ERROR_DIRECTORY)
            );
            assert!(out_q.is_null());
        }
    }
}
