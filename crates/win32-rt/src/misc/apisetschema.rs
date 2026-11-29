// Ported from Wine 11.23 dlls/apisetschema/ (LGPL-2.1-or-later)
//! `apisetschema.dll`: Windows 10/11 API Set Schema v6 (`API_SET_NAMESPACE`).
//!
//! Embeds the canonical 672-entry Wine 11.23 `api-ms-win-*` / `ext-ms-*`
//! contract mapping table, constructs a binary-exact Windows 10 `API_SET_NAMESPACE` v6
//! lookup image on demand ([`schema_v6_bytes`]), implements hash-indexed binary search
//! ([`query_namespace_v6`], [`resolve_apiset`]), and exports `DllCanUnloadNow`,
//! `DllGetClassObject`, `ApiSetQueryApiSetPresence`, and `ApiSetQueryApiSetPresenceEx`.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::com::{write_null_out, Guid};
use crate::ntdll::UNICODE_STRING;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (winternl.h, ApiSet Schema Version 6)
// ---------------------------------------------------------------------------

pub const API_SET_SCHEMA_VERSION_V6: ULONG = 6;
pub const API_SET_HASH_FACTOR: ULONG = 31;
pub const API_SET_SCHEMA_ENTRY_FLAG_SEALED: ULONG = 1;

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
const STATUS_APISET_NOT_PRESENT: NTSTATUS = 0xC000_0482u32 as NTSTATUS;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct API_SET_NAMESPACE {
    pub Version: ULONG,
    pub Size: ULONG,
    pub Flags: ULONG,
    pub Count: ULONG,
    pub EntryOffset: ULONG,
    pub HashOffset: ULONG,
    pub HashFactor: ULONG,
}
const _: () = assert!(std::mem::size_of::<API_SET_NAMESPACE>() == 28);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct API_SET_HASH_ENTRY {
    pub Hash: ULONG,
    pub Index: ULONG,
}
const _: () = assert!(std::mem::size_of::<API_SET_HASH_ENTRY>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct API_SET_NAMESPACE_ENTRY {
    pub Flags: ULONG,
    pub NameOffset: ULONG,
    pub NameLength: ULONG,
    pub HashedLength: ULONG,
    pub ValueOffset: ULONG,
    pub ValueCount: ULONG,
}
const _: () = assert!(std::mem::size_of::<API_SET_NAMESPACE_ENTRY>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct API_SET_VALUE_ENTRY {
    pub Flags: ULONG,
    pub NameOffset: ULONG,
    pub NameLength: ULONG,
    pub ValueOffset: ULONG,
    pub ValueLength: ULONG,
}
const _: () = assert!(std::mem::size_of::<API_SET_VALUE_ENTRY>() == 20);

/// Canonical Wine 11.23 API-set contracts (`(contract_without_dll, host_dll_or_empty)`).
pub static APISET_ENTRIES: &[(&str, &str)] = &[
    ("api-ms-win-appmodel-runtime-internal-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-appmodel-runtime-l1-1-2", "kernelbase.dll"),
    ("api-ms-win-audiocore-spatial-config-l1-1-0", "windows.media.devices.dll"),
    ("api-ms-win-base-bootconfig-l1-1-0", "advapi32.dll"),
    ("api-ms-win-base-util-l1-1-0", "advapi32.dll"),
    ("api-ms-win-core-apiquery-l1-1-0", "ntdll.dll"),
    ("api-ms-win-core-apiquery-l2-1-0", "kernelbase.dll"),
    ("api-ms-win-core-appcompat-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-appinit-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-atoms-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-backgroundtask-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-biplmapi-l1-1-5", "twinapi.appcore.dll"),
    ("api-ms-win-core-biplmapi-l1-2-0", "twinapi.appcore.dll"),
    ("api-ms-win-core-biptcltapi-l1-1-7", "twinapi.appcore.dll"),
    ("api-ms-win-core-calendar-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-com-l1-1-1", "combase.dll"),
    ("api-ms-win-core-com-l2-1-1", "coml2.dll"),
    ("api-ms-win-core-com-midlproxystub-l1-1-0", "combase.dll"),
    ("api-ms-win-core-com-private-l1-1-0", "combase.dll"),
    ("api-ms-win-core-com-private-l1-2-0", "combase.dll"),
    ("api-ms-win-core-com-private-l1-3-0", "combase.dll"),
    ("api-ms-win-core-comm-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-commandlinetoargv-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-console-ansi-l2-1-0", "kernel32.dll"),
    ("api-ms-win-core-console-internal-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-console-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-console-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-core-console-l2-1-0", "kernelbase.dll"),
    ("api-ms-win-core-console-l2-2-0", "kernelbase.dll"),
    ("api-ms-win-core-console-l3-1-0", "kernelbase.dll"),
    ("api-ms-win-core-console-l3-2-0", "kernelbase.dll"),
    ("api-ms-win-core-crt-l1-1-0", "msvcrt.dll"),
    ("api-ms-win-core-crt-l2-1-0", "msvcrt.dll"),
    ("api-ms-win-core-datetime-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-debug-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-delayload-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-enclave-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-errorhandling-l1-1-3", "kernelbase.dll"),
    ("api-ms-win-core-featurestaging-l1-1-0", "shcore.dll"),
    ("api-ms-win-core-fibers-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-fibers-l2-1-1", "kernelbase.dll"),
    ("api-ms-win-core-file-ansi-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-file-ansi-l2-1-0", "kernel32.dll"),
    ("api-ms-win-core-file-fromapp-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-file-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-file-l1-2-2", "kernelbase.dll"),
    ("api-ms-win-core-file-l2-1-2", "kernelbase.dll"),
    ("api-ms-win-core-firmware-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-guard-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-handle-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-heap-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-heap-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-core-heap-l2-1-0", "kernelbase.dll"),
    ("api-ms-win-core-heap-obsolete-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-interlocked-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-interlocked-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-core-io-l1-1-1", "kernel32.dll"),
    ("api-ms-win-core-ioring-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-job-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-job-l2-1-0", "kernel32.dll"),
    ("api-ms-win-core-kernel32-legacy-ansi-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-kernel32-legacy-l1-1-5", "kernel32.dll"),
    ("api-ms-win-core-kernel32-private-l1-1-2", "kernel32.dll"),
    ("api-ms-win-core-kernel32-private-l1-2-0", "kernel32.dll"),
    ("api-ms-win-core-largeinteger-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-libraryloader-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-libraryloader-l1-2-2", "kernelbase.dll"),
    ("api-ms-win-core-libraryloader-l2-1-0", "kernelbase.dll"),
    ("api-ms-win-core-libraryloader-private-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-localization-ansi-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-localization-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-localization-l1-2-2", "kernelbase.dll"),
    ("api-ms-win-core-localization-l2-1-0", "kernelbase.dll"),
    ("api-ms-win-core-localization-obsolete-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-localization-obsolete-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-core-localization-obsolete-l1-3-0", "kernelbase.dll"),
    ("api-ms-win-core-localization-private-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-localregistry-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-marshal-l1-1-0", "combase.dll"),
    ("api-ms-win-core-memory-l1-1-4", "kernelbase.dll"),
    ("api-ms-win-core-misc-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-multipleproviderrouter-l1-1-0", "mpr.dll"),
    ("api-ms-win-core-namedpipe-ansi-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-namedpipe-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-namedpipe-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-core-namespace-ansi-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-namespace-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-normalization-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-path-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-pcw-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-perfcounters-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-perfcounters-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-core-perfstm-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-privateprofile-l1-1-1", "kernel32.dll"),
    ("api-ms-win-core-processenvironment-ansi-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-processenvironment-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-processenvironment-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-core-processsecurity-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-processsnapshot-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-processthreads-l1-1-3", "kernel32.dll"),
    ("api-ms-win-core-processtopology-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-processtopology-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-core-processtopology-obsolete-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-processtopology-private-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-profile-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-psapi-ansi-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-psapi-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-psapi-obsolete-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-psapiansi-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-psm-app-l1-1-0", "twinapi.appcore.dll"),
    ("api-ms-win-core-psm-appnotify-l1-1-0", "twinapi.appcore.dll"),
    ("api-ms-win-core-psm-key-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-psm-plm-l1-1-3", "twinapi.appcore.dll"),
    ("api-ms-win-core-psm-plm-l1-2-0", "twinapi.appcore.dll"),
    ("api-ms-win-core-psm-plm-l1-3-0", "twinapi.appcore.dll"),
    ("api-ms-win-core-psm-rtimer-l1-1-1", "twinapi.appcore.dll"),
    ("api-ms-win-core-psm-tc-l1-1-1", "twinapi.appcore.dll"),
    ("api-ms-win-core-quirks-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-realtime-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-registry-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-registry-l2-1-0", "advapi32.dll"),
    ("api-ms-win-core-registry-l2-2-0", "advapi32.dll"),
    ("api-ms-win-core-registry-l2-3-0", "advapi32.dll"),
    ("api-ms-win-core-registry-private-l1-1-0", "advapi32.dll"),
    ("api-ms-win-core-registryuserspecific-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-rtlsupport-l1-1-0", "ntdll.dll"),
    ("api-ms-win-core-rtlsupport-l1-2-0", "ntdll.dll"),
    ("api-ms-win-core-shlwapi-legacy-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-shlwapi-obsolete-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-shlwapi-obsolete-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-core-shutdown-ansi-l1-1-0", "advapi32.dll"),
    ("api-ms-win-core-shutdown-l1-1-0", "advapi32.dll"),
    ("api-ms-win-core-sidebyside-ansi-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-sidebyside-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-slapi-l1-1-0", "slc.dll"),
    ("api-ms-win-core-state-helpers-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-string-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-string-l2-1-0", "kernelbase.dll"),
    ("api-ms-win-core-string-obsolete-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-stringansi-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-stringloader-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-synch-ansi-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-synch-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-synch-l1-2-1", "kernelbase.dll"),
    ("api-ms-win-core-sysinfo-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-sysinfo-l1-2-1", "kernelbase.dll"),
    ("api-ms-win-core-sysinfo-l2-1-0", "advapi32.dll"),
    ("api-ms-win-core-systemtopology-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-threadpool-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-threadpool-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-core-threadpool-legacy-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-threadpool-private-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-timezone-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-timezone-private-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-toolhelp-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-ums-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-url-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-util-l1-1-0", "kernel32.dll"),
    ("api-ms-win-core-version-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-version-private-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-versionansi-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-windowsceip-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-core-windowserrorreporting-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-winrt-error-l1-1-1", "combase.dll"),
    ("api-ms-win-core-winrt-errorprivate-l1-1-1", "combase.dll"),
    ("api-ms-win-core-winrt-l1-1-0", "combase.dll"),
    ("api-ms-win-core-winrt-propertysetprivate-l1-1-1", "wintypes.dll"),
    ("api-ms-win-core-winrt-registration-l1-1-0", "combase.dll"),
    ("api-ms-win-core-winrt-robuffer-l1-1-0", "wintypes.dll"),
    ("api-ms-win-core-winrt-roparameterizediid-l1-1-0", "combase.dll"),
    ("api-ms-win-core-winrt-string-l1-1-1", "combase.dll"),
    ("api-ms-win-core-wow64-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-core-xstate-l1-1-0", "ntdll.dll"),
    ("api-ms-win-core-xstate-l2-1-0", "kernelbase.dll"),
    ("api-ms-win-crt-conio-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-convert-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-environment-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-filesystem-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-heap-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-locale-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-math-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-multibyte-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-private-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-process-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-runtime-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-stdio-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-string-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-time-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-crt-utility-l1-1-0", "ucrtbase.dll"),
    ("api-ms-win-deprecated-apis-advapi-l1-1-0", ""),
    ("api-ms-win-deprecated-apis-legacy-l1-1-0", ""),
    ("api-ms-win-deprecated-apis-legacy-l1-2-0", ""),
    ("api-ms-win-deprecated-apis-obsolete-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-devices-config-l1-1-1", "cfgmgr32.dll"),
    ("api-ms-win-devices-query-l1-1-1", "cfgmgr32.dll"),
    ("api-ms-win-devices-swdevice-l1-1-1", "cfgmgr32.dll"),
    ("api-ms-win-downlevel-advapi32-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-downlevel-advapi32-l2-1-0", "sechost.dll"),
    ("api-ms-win-downlevel-advapi32-l4-1-0", "advapi32.dll"),
    ("api-ms-win-downlevel-kernel32-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-downlevel-kernel32-l2-1-0", "kernel32.dll"),
    ("api-ms-win-downlevel-normaliz-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-downlevel-ole32-l1-1-0", "combase.dll"),
    ("api-ms-win-downlevel-shell32-l1-1-0", "shcore.dll"),
    ("api-ms-win-downlevel-shlwapi-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-downlevel-shlwapi-l2-1-0", "shcore.dll"),
    ("api-ms-win-downlevel-user32-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-downlevel-version-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-dwmapi-l1-1-0", "dwmapi.dll"),
    ("api-ms-win-dx-d3dkmt-l1-1-0", "gdi32.dll"),
    ("api-ms-win-eventing-classicprovider-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-eventing-consumer-l1-1-0", "sechost.dll"),
    ("api-ms-win-eventing-controller-l1-1-0", "sechost.dll"),
    ("api-ms-win-eventing-legacy-l1-1-0", "advapi32.dll"),
    ("api-ms-win-eventing-obsolete-l1-1-0", "sechost.dll"),
    ("api-ms-win-eventing-provider-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-eventing-tdh-l1-1-2", "tdh.dll"),
    ("api-ms-win-eventlog-legacy-l1-1-0", "advapi32.dll"),
    ("api-ms-win-eventlog-private-l1-1-0", "advapi32.dll"),
    ("api-ms-win-gaming-deviceinformation-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-gaming-tcui-l1-1-0", "gamingtcui.dll"),
    ("api-ms-win-gdi-dpiinfo-l1-1-0", "gdi32.dll"),
    ("api-ms-win-http-time-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-input-ie-interactioncontext-l1-1-0", ""),
    ("api-ms-win-legacy-shlwapi-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-mm-joystick-l1-1-0", "winmm.dll"),
    ("api-ms-win-mm-mci-l1-1-0", "winmm.dll"),
    ("api-ms-win-mm-misc-l1-1-1", "winmm.dll"),
    ("api-ms-win-mm-misc-l2-1-0", "winmm.dll"),
    ("api-ms-win-mm-mme-l1-1-0", "winmm.dll"),
    ("api-ms-win-mm-playsound-l1-1-0", "winmm.dll"),
    ("api-ms-win-mm-time-l1-1-0", "winmm.dll"),
    ("api-ms-win-ntuser-dc-access-l1-1-0", "user32.dll"),
    ("api-ms-win-ntuser-ie-message-l1-1-0", "user32.dll"),
    ("api-ms-win-ntuser-ie-window-l1-1-0", "user32.dll"),
    ("api-ms-win-ntuser-ie-wmpointer-l1-1-0", "user32.dll"),
    ("api-ms-win-ntuser-rectangle-l1-1-0", "user32.dll"),
    ("api-ms-win-ntuser-sysparams-l1-1-0", "user32.dll"),
    ("api-ms-win-obsolete-localization-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-obsolete-psapi-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-obsolete-shlwapi-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-ole32-ie-l1-1-0", "ole32.dll"),
    ("api-ms-win-oobe-notification-l1-1-0", "kernel32.dll"),
    ("api-ms-win-perf-legacy-l1-1-0", "advapi32.dll"),
    ("api-ms-win-power-base-l1-1-0", "powrprof.dll"),
    ("api-ms-win-power-limitsmanagement-l1-1-0", "powrprof.dll"),
    ("api-ms-win-power-setting-l1-1-0", "powrprof.dll"),
    ("api-ms-win-ro-typeresolution-l1-1-1", "wintypes.dll"),
    ("api-ms-win-rtcore-minuser-private-l1-1-1", ""),
    ("api-ms-win-rtcore-navigation-l1-1-0", ""),
    ("api-ms-win-rtcore-ntuser-clipboard-l1-1-0", "user32.dll"),
    ("api-ms-win-rtcore-ntuser-draw-l1-1-0", "user32.dll"),
    ("api-ms-win-rtcore-ntuser-powermanagement-l1-1-0", "user32.dll"),
    ("api-ms-win-rtcore-ntuser-private-l1-1-0", "user32.dll"),
    ("api-ms-win-rtcore-ntuser-shell-l1-1-0", "user32.dll"),
    ("api-ms-win-rtcore-ntuser-synch-l1-1-0", "user32.dll"),
    ("api-ms-win-rtcore-ntuser-window-l1-1-0", "user32.dll"),
    ("api-ms-win-rtcore-ntuser-winevent-l1-1-0", "user32.dll"),
    ("api-ms-win-rtcore-ntuser-wmpointer-l1-1-0", "user32.dll"),
    ("api-ms-win-rtcore-ntuser-wmpointer-l1-2-0", "user32.dll"),
    ("api-ms-win-rtcore-ole32-clipboard-l1-1-0", "ole32.dll"),
    ("api-ms-win-rtcore-session-l1-1-0", ""),
    ("api-ms-win-security-accesshlpr-l1-1-0", "sechost.dll"),
    ("api-ms-win-security-activedirectoryclient-l1-1-0", "ntdsapi.dll"),
    ("api-ms-win-security-appcontainer-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-security-audit-l1-1-1", "sechost.dll"),
    ("api-ms-win-security-base-ansi-l1-1-0", "advapi32.dll"),
    ("api-ms-win-security-base-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-security-base-l1-2-0", "kernelbase.dll"),
    ("api-ms-win-security-base-private-l1-1-1", "kernelbase.dll"),
    ("api-ms-win-security-capability-l1-1-0", "sechost.dll"),
    ("api-ms-win-security-cpwl-l1-1-0", "advapi32.dll"),
    ("api-ms-win-security-credentials-l1-1-0", "sechost.dll"),
    ("api-ms-win-security-credentials-l2-1-0", "sechost.dll"),
    ("api-ms-win-security-cryptoapi-l1-1-0", "cryptsp.dll"),
    ("api-ms-win-security-grouppolicy-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-security-isolatedcontainer-l1-1-1", "shcore.dll"),
    ("api-ms-win-security-isolationapi-l1-1-0", "sechost.dll"),
    ("api-ms-win-security-isolationapi-l1-2-0", "sechost.dll"),
    ("api-ms-win-security-isolationpolicy-l1-1-0", "sechost.dll"),
    ("api-ms-win-security-isolationpolicy-l1-2-0", "sechost.dll"),
    ("api-ms-win-security-logon-l1-1-1", "advapi32.dll"),
    ("api-ms-win-security-lsalookup-ansi-l2-1-0", "advapi32.dll"),
    ("api-ms-win-security-lsalookup-l1-1-1", "sechost.dll"),
    ("api-ms-win-security-lsalookup-l2-1-1", "advapi32.dll"),
    ("api-ms-win-security-lsapolicy-l1-1-0", "sechost.dll"),
    ("api-ms-win-security-provider-ansi-l1-1-0", "advapi32.dll"),
    ("api-ms-win-security-provider-l1-1-0", "advapi32.dll"),
    ("api-ms-win-security-sddl-ansi-l1-1-0", "advapi32.dll"),
    ("api-ms-win-security-sddl-l1-1-0", "sechost.dll"),
    ("api-ms-win-security-sddl-private-l1-1-0", "sechost.dll"),
    ("api-ms-win-security-sddlparsecond-l1-1-0", "sechost.dll"),
    ("api-ms-win-security-systemfunctions-l1-1-0", "advapi32.dll"),
    ("api-ms-win-security-trustee-l1-1-1", "advapi32.dll"),
    ("api-ms-win-service-core-ansi-l1-1-0", "advapi32.dll"),
    ("api-ms-win-service-core-l1-1-1", "sechost.dll"),
    ("api-ms-win-service-legacy-l1-1-0", "advapi32.dll"),
    ("api-ms-win-service-management-l1-1-0", "sechost.dll"),
    ("api-ms-win-service-management-l2-1-0", "sechost.dll"),
    ("api-ms-win-service-private-l1-1-1", "sechost.dll"),
    ("api-ms-win-service-private-l1-2-0", "sechost.dll"),
    ("api-ms-win-service-winsvc-l1-1-0", "sechost.dll"),
    ("api-ms-win-service-winsvc-l1-2-0", "sechost.dll"),
    ("api-ms-win-shcore-comhelpers-l1-1-0", "shcore.dll"),
    ("api-ms-win-shcore-obsolete-l1-1-0", "shcore.dll"),
    ("api-ms-win-shcore-path-l1-1-0", "shcore.dll"),
    ("api-ms-win-shcore-registry-l1-1-1", "shcore.dll"),
    ("api-ms-win-shcore-scaling-l1-1-1", "shcore.dll"),
    ("api-ms-win-shcore-stream-l1-1-0", "shcore.dll"),
    ("api-ms-win-shcore-stream-winrt-l1-1-0", "shcore.dll"),
    ("api-ms-win-shcore-sysinfo-l1-1-0", "shcore.dll"),
    ("api-ms-win-shcore-taskpool-l1-1-0", "shcore.dll"),
    ("api-ms-win-shcore-thread-l1-1-0", "shcore.dll"),
    ("api-ms-win-shcore-unicodeansi-l1-1-0", "shcore.dll"),
    ("api-ms-win-shell-associations-l1-1-3", "windows.storage.dll"),
    ("api-ms-win-shell-changenotify-l1-1-1", "windows.storage.dll"),
    ("api-ms-win-shell-dataobject-l1-1-1", "windows.storage.dll"),
    ("api-ms-win-shell-namespace-l1-1-1", "windows.storage.dll"),
    ("api-ms-win-shell-shdirectory-l1-1-0", "shcore.dll"),
    ("api-ms-win-shell-shell32legacy-shdirectory-l1-1-0", ""),
    ("api-ms-win-shell-shellcom-l1-1-0", "shell32.dll"),
    ("api-ms-win-shell-shellfolders-l1-1-0", "windows.storage.dll"),
    ("api-ms-win-shlwapi-ie-l1-1-0", "shlwapi.dll"),
    ("api-ms-win-shlwapi-winrt-storage-l1-1-1", "shlwapi.dll"),
    ("api-ms-win-stateseparation-helpers-l1-1-0", "kernelbase.dll"),
    ("api-ms-win-storage-exports-external-l1-1-2", "windows.storage.dll"),
    ("api-ms-win-storage-exports-internal-l1-1-0", "windows.storage.dll"),
    ("ext-ms-mf-pal-l2-1-1", ""),
    ("ext-ms-onecore-appchromeapi-l1-1-0", ""),
    ("ext-ms-onecore-appdefaults-l1-1-0", "windows.storage.dll"),
    ("ext-ms-onecore-appmodel-deployment-internal-l1-1-0", "appxdeploymentclient.dll"),
    ("ext-ms-onecore-appmodel-emclient-l1-1-0", ""),
    ("ext-ms-onecore-appmodel-emsvcs-l1-1-0", ""),
    ("ext-ms-onecore-appmodel-pacmanclient-l1-1-0", ""),
    ("ext-ms-onecore-comp-dwmmonitor-l1-1-0", ""),
    ("ext-ms-onecore-dcomp-l1-1-0", "dcomp.dll"),
    ("ext-ms-onecore-defaultdiscovery-l1-1-0", ""),
    ("ext-ms-onecore-hcap-svf-l1-1-0", ""),
    ("ext-ms-onecore-hlink-l1-1-0", "hlink.dll"),
    ("ext-ms-onecore-mpc-input-l1-1-0", ""),
    ("ext-ms-onecore-orientation-l1-1-0", ""),
    ("ext-ms-onecore-shellchromeapi-l1-1-2", ""),
    ("ext-ms-onecore-shellremindersapi-l1-1-0", ""),
    ("ext-ms-onecore-shlwapi-l1-1-0", "shlwapi.dll"),
    ("ext-ms-win-adsi-activeds-l1-1-0", "activeds.dll"),
    ("ext-ms-win-advapi32-auth-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-encryptedfile-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-eventingcontroller-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-eventlog-ansi-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-eventlog-l1-1-1", "advapi32.dll"),
    ("ext-ms-win-advapi32-hwprof-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-idletask-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-lsa-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-msi-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-npusername-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-ntmarta-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-psm-app-l1-1-0", "twinapi.appcore.dll"),
    ("ext-ms-win-advapi32-registry-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-safer-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-advapi32-shutdown-l1-1-0", "advapi32.dll"),
    ("ext-ms-win-appcompat-apphelp-l1-1-2", "apphelp.dll"),
    ("ext-ms-win-appmodel-appcontainerpath-l1-1-0", ""),
    ("ext-ms-win-appmodel-datasharingservice-extensions-l1-1-0", ""),
    ("ext-ms-win-appmodel-deployment-l1-1-1", ""),
    ("ext-ms-win-appmodel-deploymentvolumes-l1-1-1", ""),
    ("ext-ms-win-appmodel-opc-l1-1-0", "opcservices.dll"),
    ("ext-ms-win-appmodel-shellexecute-l1-1-0", "windows.storage.dll"),
    ("ext-ms-win-appmodel-usercontext-l1-1-0", ""),
    ("ext-ms-win-appmodel-viewscalefactor-l1-1-0", ""),
    ("ext-ms-win-audio-spatial-systemsound-l1-1-0", ""),
    ("ext-ms-win-audiocore-pal-l1-2-0", ""),
    ("ext-ms-win-audiocore-policymanager-l1-1-1", ""),
    ("ext-ms-win-audiocore-spatial-l1-1-0", ""),
    ("ext-ms-win-authz-claimpolicies-l1-1-0", "authz.dll"),
    ("ext-ms-win-authz-context-l1-1-0", "authz.dll"),
    ("ext-ms-win-base-psapi-l1-1-0", "psapi.dll"),
    ("ext-ms-win-base-rstrtmgr-l1-1-0", "rstrtmgr.dll"),
    ("ext-ms-win-bluetooth-apis-internal-l1-1-0", "bluetoothapis.dll"),
    ("ext-ms-win-bluetooth-apis-l1-1-0", "bluetoothapis.dll"),
    ("ext-ms-win-bluetooth-apis-private-l1-1-0", "bluetoothapis.dll"),
    ("ext-ms-win-casting-device-l1-1-0", ""),
    ("ext-ms-win-ci-xbox-l1-1-0", ""),
    ("ext-ms-win-cloudap-tbal-l1-1-0", ""),
    ("ext-ms-win-clouddomainjoin-usermanagement-l1-1-0", ""),
    ("ext-ms-win-cluster-clusapi-l1-1-5", "clusapi.dll"),
    ("ext-ms-win-cluster-resutils-l1-1-3", "resutils.dll"),
    ("ext-ms-win-cng-rng-l1-1-1", "bcryptprimitives.dll"),
    ("ext-ms-win-com-apartmentrestriction-l1-1-0", ""),
    ("ext-ms-win-com-coml2-l1-1-1", "coml2.dll"),
    ("ext-ms-win-com-ole32-l1-1-3", "ole32.dll"),
    ("ext-ms-win-com-ole32-l1-2-0", "ole32.dll"),
    ("ext-ms-win-com-ole32-l1-3-0", "ole32.dll"),
    ("ext-ms-win-com-ole32-l1-4-0", "ole32.dll"),
    ("ext-ms-win-com-sta-l1-1-0", "ole32.dll"),
    ("ext-ms-win-com-suspendresiliency-l1-1-0", ""),
    ("ext-ms-win-composition-holographic-l1-1-0", ""),
    ("ext-ms-win-compositor-hosting-l1-1-0", "user32.dll"),
    ("ext-ms-win-containers-policymanagercli-l1-1-1", ""),
    ("ext-ms-win-core-app-package-registration-l1-1-1", ""),
    ("ext-ms-win-core-app-package-volume-l1-1-0", ""),
    ("ext-ms-win-core-container-init-l1-1-0", ""),
    ("ext-ms-win-core-dhcp6client-l1-1-0", ""),
    ("ext-ms-win-core-iuri-l1-1-0", "urlmon.dll"),
    ("ext-ms-win-core-licensemanager-l1-1-2", ""),
    ("ext-ms-win-core-marshal-l2-1-0", "ole32.dll"),
    ("ext-ms-win-core-psm-extendedresourcemode-l1-1-0", ""),
    ("ext-ms-win-core-stateseparationext-l1-1-0", ""),
    ("ext-ms-win-core-winrt-remote-l1-1-0", ""),
    ("ext-ms-win-core-winsrv-min-l1-1-0", ""),
    ("ext-ms-win-core-xbrm-l1-1-1", ""),
    ("ext-ms-win-coreui-l1-1-0", ""),
    ("ext-ms-win-crypto-xbox-l1-1-0", ""),
    ("ext-ms-win-drvinst-desktop-l1-1-0", "newdev.dll"),
    ("ext-ms-win-dwmapi-ext-l1-1-0", "dwmapi.dll"),
    ("ext-ms-win-dwmapidxgi-ext-l1-1-1", "dwmapi.dll"),
    ("ext-ms-win-dx-d3d9-l1-1-0", "d3d9.dll"),
    ("ext-ms-win-dx-d3dkmt-dxcore-l1-1-3", "dxcore.dll"),
    ("ext-ms-win-dx-d3dkmt-gdi-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-dx-ddraw-l1-1-0", "ddraw.dll"),
    ("ext-ms-win-dx-dinput8-l1-1-0", "dinput8.dll"),
    ("ext-ms-win-dxcore-internal-l1-1-0", "dxcore.dll"),
    ("ext-ms-win-dxcore-l1-1-0", "dxcore.dll"),
    ("ext-ms-win-eventing-pdh-l1-1-2", "pdh.dll"),
    ("ext-ms-win-eventing-tdh-ext-l1-1-0", "tdh.dll"),
    ("ext-ms-win-eventing-tdh-priv-l1-1-0", "tdh.dll"),
    ("ext-ms-win-feclient-encryptedfile-l1-1-3", "feclient.dll"),
    ("ext-ms-win-fs-vssapi-l1-1-0", "vssapi.dll"),
    ("ext-ms-win-gaming-devicefamily-l1-1-0", ""),
    ("ext-ms-win-gaming-xinput-l1-1-0", "xinputuap.dll"),
    ("ext-ms-win-gdi-clipping-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-gdi-dc-create-l1-1-1", "gdi32.dll"),
    ("ext-ms-win-gdi-dc-l1-2-0", "gdi32.dll"),
    ("ext-ms-win-gdi-devcaps-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-gdi-draw-l1-1-1", "gdi32.dll"),
    ("ext-ms-win-gdi-edgegdi-l1-1-0", ""),
    ("ext-ms-win-gdi-font-l1-1-1", "gdi32.dll"),
    ("ext-ms-win-gdi-gdiplus-l1-1-0", "gdiplus.dll"),
    ("ext-ms-win-gdi-internal-desktop-l1-1-4", "gdi32.dll"),
    ("ext-ms-win-gdi-internal-uap-init-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-gdi-metafile-l1-1-2", "gdi32.dll"),
    ("ext-ms-win-gdi-path-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-gdi-print-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-gdi-private-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-gdi-render-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-gdi-rgn-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-gdi-wcs-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-hcihealth-utils-l1-1-0", ""),
    ("ext-ms-win-hyperv-compute-l1-1-1", ""),
    ("ext-ms-win-hyperv-compute-l1-2-4", ""),
    ("ext-ms-win-hyperv-computenetwork-l1-1-1", ""),
    ("ext-ms-win-hyperv-computestorage-l1-1-1", ""),
    ("ext-ms-win-hyperv-devicevirtualization-l1-1-1", ""),
    ("ext-ms-win-hyperv-devicevirtualization-l1-2-2", ""),
    ("ext-ms-win-hyperv-hgs-l1-1-0", ""),
    ("ext-ms-win-hyperv-hvemulation-l1-1-0", ""),
    ("ext-ms-win-hyperv-hvplatform-l1-1-5", ""),
    ("ext-ms-win-ie-textinput-l1-1-0", ""),
    ("ext-ms-win-imm-l1-1-2", "imm32.dll"),
    ("ext-ms-win-kernel32-appcompat-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-datetime-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-elevation-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-errorhandling-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-file-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-localization-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-package-current-l1-1-0", "kernelbase.dll"),
    ("ext-ms-win-kernel32-package-l1-1-1", "kernelbase.dll"),
    ("ext-ms-win-kernel32-process-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-quirks-l1-1-1", "kernel32.dll"),
    ("ext-ms-win-kernel32-registry-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-sidebyside-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-transacted-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-updateresource-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernel32-windowserrorreporting-l1-1-1", "kernel32.dll"),
    ("ext-ms-win-kernelbase-processthread-l1-1-0", "kernel32.dll"),
    ("ext-ms-win-kernelbase-processthread-l1-2-0", "kernel32.dll"),
    ("ext-ms-win-kioskmode-config-l1-1-0", ""),
    ("ext-ms-win-mapi-mapi32-l1-1-0", "mapistub.dll"),
    ("ext-ms-win-media-avi-l1-1-0", "avifil32.dll"),
    ("ext-ms-win-media-codecpack-mounting-l1-1-0", ""),
    ("ext-ms-win-mf-devicespecific-l1-1-0", ""),
    ("ext-ms-win-mf-vfw-l1-1-0", ""),
    ("ext-ms-win-mininput-extensions-l1-1-0", ""),
    ("ext-ms-win-mm-msacm-l1-1-0", "msacm32.dll"),
    ("ext-ms-win-mm-pehelper-l1-1-0", "mf.dll"),
    ("ext-ms-win-mm-wmvcore-l1-1-0", "wmvcore.dll"),
    ("ext-ms-win-msa-device-l1-1-0", ""),
    ("ext-ms-win-msi-misc-l1-1-0", "msi.dll"),
    ("ext-ms-win-msimg-draw-l1-1-0", "msimg32.dll"),
    ("ext-ms-win-net-vpn-l1-1-0", ""),
    ("ext-ms-win-networking-iphlpsvc-l1-1-0", ""),
    ("ext-ms-win-networking-mpssvc-l1-1-0", ""),
    ("ext-ms-win-networking-ncsiuserprobe-l1-1-0", ""),
    ("ext-ms-win-networking-teredo-l1-1-0", "windows.networking.connectivity.dll"),
    ("ext-ms-win-networking-wlanapi-l1-1-0", "wlanapi.dll"),
    ("ext-ms-win-networking-wlanstorage-l1-1-0", ""),
    ("ext-ms-win-networking-xblconnectivity-l1-1-0", ""),
    ("ext-ms-win-newdev-config-l1-1-2", "newdev.dll"),
    ("ext-ms-win-ntdsapi-activedirectoryclient-l1-1-1", "ntdsapi.dll"),
    ("ext-ms-win-ntuser-caret-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-chartranslation-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-dc-access-ext-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-dde-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-dialogbox-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-draw-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-gui-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-gui-l1-2-0", "user32.dll"),
    ("ext-ms-win-ntuser-gui-l1-3-0", "user32.dll"),
    ("ext-ms-win-ntuser-keyboard-ansi-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-keyboard-l1-1-1", "user32.dll"),
    ("ext-ms-win-ntuser-keyboard-l1-2-0", "user32.dll"),
    ("ext-ms-win-ntuser-keyboard-l1-3-0", "user32.dll"),
    ("ext-ms-win-ntuser-menu-l1-1-2", "user32.dll"),
    ("ext-ms-win-ntuser-message-l1-1-1", "user32.dll"),
    ("ext-ms-win-ntuser-misc-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-misc-l1-2-0", "user32.dll"),
    ("ext-ms-win-ntuser-misc-l1-3-0", "user32.dll"),
    ("ext-ms-win-ntuser-misc-l1-5-1", "user32.dll"),
    ("ext-ms-win-ntuser-misc-l1-6-0", "user32.dll"),
    ("ext-ms-win-ntuser-misc-l1-7-0", "user32.dll"),
    ("ext-ms-win-ntuser-mit-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-mouse-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-powermanagement-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-private-l1-1-1", "user32.dll"),
    ("ext-ms-win-ntuser-private-l1-2-0", "user32.dll"),
    ("ext-ms-win-ntuser-private-l1-3-3", "user32.dll"),
    ("ext-ms-win-ntuser-private-l1-4-0", "user32.dll"),
    ("ext-ms-win-ntuser-private-l1-5-0", "user32.dll"),
    ("ext-ms-win-ntuser-private-l1-6-0", "user32.dll"),
    ("ext-ms-win-ntuser-rawinput-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-rawinput-l1-2-0", "user32.dll"),
    ("ext-ms-win-ntuser-rectangle-ext-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-rim-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-rim-l1-2-0", "user32.dll"),
    ("ext-ms-win-ntuser-rotationmanager-l1-1-1", "user32.dll"),
    ("ext-ms-win-ntuser-server-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-string-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-synch-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-sysparams-ext-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-touch-hittest-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-uicontext-ext-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-window-l1-1-4", "user32.dll"),
    ("ext-ms-win-ntuser-windowclass-l1-1-1", "user32.dll"),
    ("ext-ms-win-ntuser-windowstation-ansi-l1-1-0", "user32.dll"),
    ("ext-ms-win-ntuser-windowstation-l1-1-1", "user32.dll"),
    ("ext-ms-win-odbc-odbc32-l1-1-0", "odbc32.dll"),
    ("ext-ms-win-ole32-bindctx-l1-1-0", "ole32.dll"),
    ("ext-ms-win-ole32-ie-ext-l1-1-0", "ole32.dll"),
    ("ext-ms-win-ole32-oleautomation-l1-1-0", "ole32.dll"),
    ("ext-ms-win-oleacc-l1-1-0", "oleacc.dll"),
    ("ext-ms-win-onecore-shutdown-l1-1-0", "twinapi.appcore.dll"),
    ("ext-ms-win-oobe-query-l1-1-0", ""),
    ("ext-ms-win-perception-device-l1-1-1", ""),
    ("ext-ms-win-printer-prntvpt-l1-1-2", "prntvpt.dll"),
    ("ext-ms-win-printer-winspool-core-l1-1-0", "winspool.drv"),
    ("ext-ms-win-printer-winspool-l1-1-4", "winspool.drv"),
    ("ext-ms-win-printer-winspool-l1-2-0", "winspool.drv"),
    ("ext-ms-win-profile-extender-l1-1-0", "userenv.dll"),
    ("ext-ms-win-profile-load-l1-1-0", ""),
    ("ext-ms-win-ras-rasapi32-l1-1-0", "rasapi32.dll"),
    ("ext-ms-win-ras-rasdlg-l1-1-0", "rasdlg.dll"),
    ("ext-ms-win-ras-tapi32-l1-1-1", "tapi32.dll"),
    ("ext-ms-win-remotewipe-platform-l1-1-0", ""),
    ("ext-ms-win-ro-typeresolution-l1-1-1", "wintypes.dll"),
    ("ext-ms-win-rometadata-dispenser-l1-1-0", "rometadata.dll"),
    ("ext-ms-win-rtcore-gdi-devcaps-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-rtcore-gdi-object-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-rtcore-gdi-rgn-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-rtcore-minuser-display-l1-1-0", ""),
    ("ext-ms-win-rtcore-minuser-host-l1-1-0", ""),
    ("ext-ms-win-rtcore-minuser-input-l1-1-4", ""),
    ("ext-ms-win-rtcore-minuser-internal-l1-1-0", ""),
    ("ext-ms-win-rtcore-minuser-private-ext-l1-1-3", ""),
    ("ext-ms-win-rtcore-ntuser-cursor-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-dc-access-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-dialogbox-l1-1-0", ""),
    ("ext-ms-win-rtcore-ntuser-dpi-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-dpi-l1-2-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-draw-l1-1-0", ""),
    ("ext-ms-win-rtcore-ntuser-gui-l1-1-1", ""),
    ("ext-ms-win-rtcore-ntuser-iam-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-inputintercept-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-integration-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-keyboard-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-message-ansi-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-message-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-mininit-l1-1-0", ""),
    ("ext-ms-win-rtcore-ntuser-misc-l1-1-0", ""),
    ("ext-ms-win-rtcore-ntuser-mouse-l1-1-0", ""),
    ("ext-ms-win-rtcore-ntuser-powermanagement-l1-1-0", ""),
    ("ext-ms-win-rtcore-ntuser-private-l1-1-1", ""),
    ("ext-ms-win-rtcore-ntuser-rawinput-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-rawinput-l1-2-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-synch-ext-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-syscolors-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-sysparams-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-usersecurity-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-window-ansi-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-window-ext-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-window-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-winevent-ext-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-winstamin-l1-1-0", ""),
    ("ext-ms-win-rtcore-ntuser-wmpointer-l1-1-0", "user32.dll"),
    ("ext-ms-win-rtcore-ntuser-wmpointermin-l1-1-0", ""),
    ("ext-ms-win-rtcore-ole32-dragdrop-l1-1-0", "ole32.dll"),
    ("ext-ms-win-rtcore-ole32-misc-l1-1-0", "ole32.dll"),
    ("ext-ms-win-rtcore-webview-l1-1-0", ""),
    ("ext-ms-win-secur32-translatename-l1-1-0", "secur32.dll"),
    ("ext-ms-win-security-chambers-l1-1-1", ""),
    ("ext-ms-win-security-credui-l1-1-0", "credui.dll"),
    ("ext-ms-win-security-crosscontainerauthhelper-l1-1-0", ""),
    ("ext-ms-win-security-cryptui-l1-1-0", "cryptui.dll"),
    ("ext-ms-win-security-developerunlock-l1-1-0", ""),
    ("ext-ms-win-security-deviceid-l1-1-0", ""),
    ("ext-ms-win-security-kerberos-l1-1-0", "kerberos.dll"),
    ("ext-ms-win-security-slc-l1-1-0", "slc.dll"),
    ("ext-ms-win-security-winscard-l1-1-1", "winscard.dll"),
    ("ext-ms-win-session-usertoken-l1-1-0", "wtsapi32.dll"),
    ("ext-ms-win-session-winlogon-notify-l1-1-0", ""),
    ("ext-ms-win-session-winsta-l1-1-4", "winsta.dll"),
    ("ext-ms-win-session-wtsapi32-l1-1-0", "wtsapi32.dll"),
    ("ext-ms-win-setupapi-classinstallers-l1-1-2", "setupapi.dll"),
    ("ext-ms-win-setupapi-inf-l1-1-1", "setupapi.dll"),
    ("ext-ms-win-setupapi-logging-l1-1-0", "setupapi.dll"),
    ("ext-ms-win-shell-aclui-l1-1-0", "aclui.dll"),
    ("ext-ms-win-shell-browsersettingsync-l1-1-0", ""),
    ("ext-ms-win-shell-comctl32-da-l1-1-0", "comctl32.dll"),
    ("ext-ms-win-shell-comctl32-init-l1-1-0", "comctl32.dll"),
    ("ext-ms-win-shell-comctl32-l1-1-0", "comctl32.dll"),
    ("ext-ms-win-shell-comctl32-window-l1-1-0", "comctl32.dll"),
    ("ext-ms-win-shell-comdlg32-l1-1-0", "comdlg32.dll"),
    ("ext-ms-win-shell-directory-l1-1-0", "windows.storage.dll"),
    ("ext-ms-win-shell-exports-internal-l1-1-0", "shell32.dll"),
    ("ext-ms-win-shell-propsys-l1-1-1", "propsys.dll"),
    ("ext-ms-win-shell-shdocvw-l1-1-0", "shdocvw.dll"),
    ("ext-ms-win-shell-shell32-l1-2-0", "shell32.dll"),
    ("ext-ms-win-shell-shell32-l1-3-0", "shell32.dll"),
    ("ext-ms-win-shell-shell32-l1-4-0", "shell32.dll"),
    ("ext-ms-win-shell-shell32-l1-5-0", "shell32.dll"),
    ("ext-ms-win-shell-shlwapi-l1-1-1", "shlwapi.dll"),
    ("ext-ms-win-shell-shlwapi-l1-2-0", "shlwapi.dll"),
    ("ext-ms-win-shell32-shellcom-l1-1-0", "windows.storage.dll"),
    ("ext-ms-win-shell32-shellfolders-l1-1-1", "windows.storage.dll"),
    ("ext-ms-win-shell32-shellfolders-l1-2-1", "windows.storage.dll"),
    ("ext-ms-win-storage-iscsidsc-l1-1-0", ""),
    ("ext-ms-win-sxs-oleautomation-l1-1-0", "sxs.dll"),
    ("ext-ms-win-sysmain-sfltapi-l1-1-0", ""),
    ("ext-ms-win-system-metrics-override-l1-1-1", ""),
    ("ext-ms-win-test-sys1-l1-1-0", ""),
    ("ext-ms-win-test-sys2-l1-1-0", ""),
    ("ext-ms-win-tsf-msctf-l1-1-4", "msctf.dll"),
    ("ext-ms-win-ui-viewmanagement-l1-1-0", ""),
    ("ext-ms-win-uiacore-l1-1-3", "uiautomationcore.dll"),
    ("ext-ms-win-usp10-l1-1-0", "gdi32.dll"),
    ("ext-ms-win-uxtheme-themes-l1-1-0", "uxtheme.dll"),
    ("ext-ms-win-wer-reporting-l1-1-3", "wer.dll"),
    ("ext-ms-win-wer-wct-l1-1-0", "wer.dll"),
    ("ext-ms-win-wer-xbox-l1-1-4", ""),
    ("ext-ms-win-wevtapi-eventlog-l1-1-3", "wevtapi.dll"),
    ("ext-ms-win-windowing-external-l1-1-0", "windows.ui.dll"),
    ("ext-ms-win-windowing-internal-l1-1-0", ""),
    ("ext-ms-win-winlogon-mincreds-l1-1-0", ""),
    ("ext-ms-win-winrt-storage-l1-1-0", "windows.storage.dll"),
    ("ext-ms-win-winrt-storage-l1-2-3", "windows.storage.dll"),
    ("ext-ms-win-wlan-scard-l1-1-0", "winscard.dll"),
    ("ext-ms-win-wpn-phoneext-l1-1-0", ""),
    ("ext-ms-win-wrp-sfc-l1-1-0", "sfc.dll"),
    ("ext-ms-win-xaml-pal-l1-1-0", ""),
    ("ext-ms-win-xaudio-platform-l1-1-0", ""),
    ("ext-ms-win-xblauth-console-l1-1-0", ""),
    ("ext-ms-win-xboxlive-xboxnetapisvc-l1-1-0", ""),
    ("ext-ms-win32-subsystem-query-l1-1-0", ""),
    ("ext-ms-windowscore-deviceinfo-l1-1-0", ""),
];

// ---------------------------------------------------------------------------
// Windows 10 ApiSet Schema v6 Binary Builder & Resolver
// ---------------------------------------------------------------------------

fn apiset_hash_len_str(name: &str) -> usize {
    let base = name.split('.').next().unwrap_or(name);
    base.rfind('-').unwrap_or(0)
}

fn apiset_hash_u16(units: &[u16], hash_len: usize, factor: u32) -> u32 {
    let mut h: u32 = 0;
    for &ch in units.iter().take(hash_len) {
        let lower = if (b'A' as u16..=b'Z' as u16).contains(&ch) {
            ch + 32
        } else {
            ch
        };
        h = h.wrapping_mul(factor).wrapping_add(lower as u32);
    }
    h
}

fn apiset_hash_str(name: &str, factor: u32) -> (u32, usize) {
    let hl = apiset_hash_len_str(name);
    let mut h: u32 = 0;
    for b in name.bytes().take(hl) {
        let lower = b.to_ascii_lowercase();
        h = h.wrapping_mul(factor).wrapping_add(lower as u32);
    }
    (h, hl)
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

fn write_u32_le(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let s = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Construct a binary-exact Windows 10 `API_SET_NAMESPACE` v6 image from [`APISET_ENTRIES`].
pub fn build_namespace_v6(entries: &[(&str, &str)]) -> Vec<u8> {
    let count = entries.len();
    let header_size = std::mem::size_of::<API_SET_NAMESPACE>();
    let entry_size = std::mem::size_of::<API_SET_NAMESPACE_ENTRY>();
    let value_size = std::mem::size_of::<API_SET_VALUE_ENTRY>();
    let hash_size = std::mem::size_of::<API_SET_HASH_ENTRY>();

    let entry_offset = header_size;
    let value_offset_base = entry_offset + count * entry_size;
    let hash_offset = value_offset_base + count * value_size;
    let str_offset_base = hash_offset + count * hash_size;

    let mut str_pool: Vec<u8> = Vec::new();
    let mut append_utf16 = |s: &str| -> (u32, u32) {
        if s.is_empty() {
            return (0, 0);
        }
        let off = (str_offset_base + str_pool.len()) as u32;
        let start = str_pool.len();
        for u in s.encode_utf16() {
            str_pool.extend_from_slice(&u.to_le_bytes());
        }
        let byte_len = (str_pool.len() - start) as u32;
        while str_pool.len() % 4 != 0 {
            str_pool.push(0);
        }
        (off, byte_len)
    };

    let mut ns_entries: Vec<(u32, u32, u32, u32, u32, u32)> = Vec::with_capacity(count);
    let mut val_entries: Vec<(u32, u32, u32, u32, u32)> = Vec::with_capacity(count);
    let mut hashes: Vec<(u32, u32)> = Vec::with_capacity(count);

    for (idx, &(api, host)) in entries.iter().enumerate() {
        let (hash, hash_len_chars) = apiset_hash_str(api, API_SET_HASH_FACTOR);
        let (name_off, name_len) = append_utf16(api);
        let (val_off, val_len) = append_utf16(host);
        let val_entry_off = (value_offset_base + idx * value_size) as u32;
        let val_count = if host.is_empty() { 0u32 } else { 1u32 };

        ns_entries.push((
            API_SET_SCHEMA_ENTRY_FLAG_SEALED,
            name_off,
            name_len,
            (hash_len_chars * 2) as u32,
            val_entry_off,
            val_count,
        ));
        val_entries.push((0, 0, 0, val_off, val_len));
        hashes.push((hash, idx as u32));
    }

    hashes.sort_unstable_by_key(|&(h, idx)| (h, idx));

    let total_size = align4(str_offset_base + str_pool.len());
    let mut buf = vec![0u8; total_size];

    // Header
    write_u32_le(&mut buf, 0, API_SET_SCHEMA_VERSION_V6);
    write_u32_le(&mut buf, 4, total_size as u32);
    write_u32_le(&mut buf, 8, 0);
    write_u32_le(&mut buf, 12, count as u32);
    write_u32_le(&mut buf, 16, entry_offset as u32);
    write_u32_le(&mut buf, 20, hash_offset as u32);
    write_u32_le(&mut buf, 24, API_SET_HASH_FACTOR);

    // Namespace entries
    for (i, &(flags, name_off, name_len, hashed_len, val_off, val_cnt)) in
        ns_entries.iter().enumerate()
    {
        let base = entry_offset + i * entry_size;
        write_u32_le(&mut buf, base, flags);
        write_u32_le(&mut buf, base + 4, name_off);
        write_u32_le(&mut buf, base + 8, name_len);
        write_u32_le(&mut buf, base + 12, hashed_len);
        write_u32_le(&mut buf, base + 16, val_off);
        write_u32_le(&mut buf, base + 20, val_cnt);
    }

    // Value entries
    for (i, &(flags, name_off, name_len, val_off, val_len)) in val_entries.iter().enumerate() {
        let base = value_offset_base + i * value_size;
        write_u32_le(&mut buf, base, flags);
        write_u32_le(&mut buf, base + 4, name_off);
        write_u32_le(&mut buf, base + 8, name_len);
        write_u32_le(&mut buf, base + 12, val_off);
        write_u32_le(&mut buf, base + 16, val_len);
    }

    // Sorted hash table
    for (i, &(h, idx)) in hashes.iter().enumerate() {
        let base = hash_offset + i * hash_size;
        write_u32_le(&mut buf, base, h);
        write_u32_le(&mut buf, base + 4, idx);
    }

    // UTF-16LE string pool
    buf[str_offset_base..str_offset_base + str_pool.len()].copy_from_slice(&str_pool);
    buf
}

/// Cached static Windows 10 `API_SET_NAMESPACE` v6 binary blob for this process.
pub fn schema_v6_bytes() -> &'static [u8] {
    static BLOB: OnceLock<Vec<u8>> = OnceLock::new();
    BLOB.get_or_init(|| build_namespace_v6(APISET_ENTRIES))
}

/// Query a binary `API_SET_NAMESPACE` v6 image for `name_units` (UTF-16LE code units).
/// Returns `(in_schema_exact, Option<resolved_host_dll>)` or an `NTSTATUS` error.
pub fn query_namespace_v6(
    map: &[u8],
    name_units: &[u16],
    forbid_extension: bool,
) -> Result<(bool, Option<String>), NTSTATUS> {
    if name_units.len() <= 4 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let starts_prefix = |pfx: &[u8; 4]| {
        name_units
            .iter()
            .take(4)
            .zip(pfx.iter())
            .all(|(&u, &b)| (u <= 0x7F) && (u as u8).eq_ignore_ascii_case(&b))
    };
    if !starts_prefix(b"api-") && !starts_prefix(b"ext-") {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut hash_len = 0usize;
    for (i, &u) in name_units.iter().enumerate() {
        if u == b'.' as u16 {
            if forbid_extension {
                return Err(STATUS_INVALID_PARAMETER);
            }
            break;
        }
        if u == b'-' as u16 {
            hash_len = i;
        }
    }
    if hash_len == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }

    let version = read_u32_le(map, 0).ok_or(STATUS_APISET_NOT_PRESENT)?;
    if version != API_SET_SCHEMA_VERSION_V6 {
        return Err(STATUS_APISET_NOT_PRESENT);
    }
    let count = read_u32_le(map, 12).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
    let entry_offset = read_u32_le(map, 16).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
    let hash_offset = read_u32_le(map, 20).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
    let factor = read_u32_le(map, 24).ok_or(STATUS_APISET_NOT_PRESENT)?;

    let target_hash = apiset_hash_u16(name_units, hash_len, factor);

    let mut lo: isize = 0;
    let mut hi: isize = (count as isize) - 1;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let hoff = hash_offset + (mid as usize) * 8;
        let h = read_u32_le(map, hoff).ok_or(STATUS_APISET_NOT_PRESENT)?;
        if h < target_hash {
            lo = mid + 1;
        } else if h > target_hash {
            hi = mid - 1;
        } else {
            let idx = read_u32_le(map, hoff + 4).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let eoff = entry_offset + idx * 24;
            let name_off = read_u32_le(map, eoff + 4).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let name_len = read_u32_le(map, eoff + 8).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let hashed_len = read_u32_le(map, eoff + 12).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let val_off = read_u32_le(map, eoff + 16).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let val_cnt = read_u32_le(map, eoff + 20).ok_or(STATUS_APISET_NOT_PRESENT)?;

            if hashed_len != hash_len * 2 {
                return Ok((false, None));
            }
            let stored_bytes = map
                .get(name_off..name_off + name_len)
                .ok_or(STATUS_APISET_NOT_PRESENT)?;
            let eq_prefix = (0..hash_len).all(|i| {
                let su = u16::from_le_bytes([stored_bytes[i * 2], stored_bytes[i * 2 + 1]]);
                let nu = name_units[i];
                let a = if (b'A' as u16..=b'Z' as u16).contains(&su) { su + 32 } else { su };
                let b = if (b'A' as u16..=b'Z' as u16).contains(&nu) { nu + 32 } else { nu };
                a == b
            });
            if !eq_prefix {
                return Ok((false, None));
            }
            let exact = name_len == name_units.len() * 2
                && (0..name_units.len()).all(|i| {
                    let su = u16::from_le_bytes([stored_bytes[i * 2], stored_bytes[i * 2 + 1]]);
                    let nu = name_units[i];
                    let a = if (b'A' as u16..=b'Z' as u16).contains(&su) { su + 32 } else { su };
                    let b = if (b'A' as u16..=b'Z' as u16).contains(&nu) { nu + 32 } else { nu };
                    a == b
                });
            if val_cnt == 0 {
                return Ok((exact, None));
            }
            let host_off = read_u32_le(map, val_off + 12).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let host_len = read_u32_le(map, val_off + 16).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            if host_off == 0 || host_len == 0 {
                return Ok((exact, None));
            }
            let host_bytes = map
                .get(host_off..host_off + host_len)
                .ok_or(STATUS_APISET_NOT_PRESENT)?;
            let mut host_units = Vec::with_capacity(host_len / 2);
            for chunk in host_bytes.chunks_exact(2) {
                host_units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
            return Ok((exact, Some(String::from_utf16_lossy(&host_units))));
        }
    }
    Ok((false, None))
}

/// Resolve an API-set contract name (case-insensitive, with or without `.dll`) to its host DLL.
pub fn resolve_apiset(name: &str) -> Option<String> {
    let units: Vec<u16> = name.encode_utf16().collect();
    query_namespace_v6(schema_v6_bytes(), &units, false)
        .ok()
        .and_then(|(_, host)| host)
}

// ---------------------------------------------------------------------------
// Win64 Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn ApiSetQueryApiSetPresence(
    name: *const UNICODE_STRING,
    present: *mut BOOLEAN,
) -> NTSTATUS {
    if name.is_null() || present.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let us = std::ptr::read_unaligned(name);
    if us.buf.is_null() || (us.len as usize) < 2 {
        std::ptr::write_unaligned(present, 0);
        return STATUS_SUCCESS;
    }
    let char_len = (us.len as usize) / 2;
    let mut units = Vec::with_capacity(char_len);
    for i in 0..char_len {
        units.push(std::ptr::read_unaligned(us.buf.add(i)));
    }
    let is_present = matches!(
        query_namespace_v6(schema_v6_bytes(), &units, false),
        Ok((_, Some(_)))
    );
    std::ptr::write_unaligned(present, u8::from(is_present));
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ApiSetQueryApiSetPresenceEx(
    name: *const UNICODE_STRING,
    in_schema: *mut BOOLEAN,
    present: *mut BOOLEAN,
) -> NTSTATUS {
    if name.is_null() || in_schema.is_null() || present.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let us = std::ptr::read_unaligned(name);
    if us.buf.is_null() || (us.len as usize) < 2 {
        return STATUS_INVALID_PARAMETER;
    }
    let char_len = (us.len as usize) / 2;
    let mut units = Vec::with_capacity(char_len);
    for i in 0..char_len {
        units.push(std::ptr::read_unaligned(us.buf.add(i)));
    }
    match query_namespace_v6(schema_v6_bytes(), &units, true) {
        Ok((exact, host)) => {
            std::ptr::write_unaligned(in_schema, u8::from(exact));
            std::ptr::write_unaligned(present, u8::from(exact && host.is_some()));
            STATUS_SUCCESS
        }
        Err(STATUS_APISET_NOT_PRESENT) => {
            std::ptr::write_unaligned(in_schema, 0);
            std::ptr::write_unaligned(present, 0);
            STATUS_SUCCESS
        }
        Err(e) => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;

    #[test]
    fn apiset_schema_v6_binary_and_resolution() {
        let blob = schema_v6_bytes();
        assert_eq!(read_u32_le(blob, 0), Some(API_SET_SCHEMA_VERSION_V6));
        assert_eq!(read_u32_le(blob, 12), Some(APISET_ENTRIES.len() as u32));
        assert_eq!(read_u32_le(blob, 24), Some(API_SET_HASH_FACTOR));
        assert_eq!(APISET_ENTRIES.len(), 672);

        // Resolution (case-insensitive, with/without .dll, different minor version)
        assert_eq!(
            resolve_apiset("api-ms-win-crt-runtime-l1-1-0.dll").as_deref(),
            Some("ucrtbase.dll")
        );
        assert_eq!(
            resolve_apiset("API-MS-WIN-CORE-SYNCH-L1-2-0").as_deref(),
            Some("kernelbase.dll")
        );
        assert_eq!(
            resolve_apiset("ext-ms-win-cluster-resutils-l1-1-3.dll").as_deref(),
            Some("resutils.dll")
        );
        // Empty target in schema returns None
        assert_eq!(resolve_apiset("api-ms-win-deprecated-apis-advapi-l1-1-0"), None);
        assert_eq!(resolve_apiset("not-an-apiset.dll"), None);
    }

    #[test]
    fn apiset_exports_presence_and_com_entry_points() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            let mut out = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());

            let mut units: Vec<u16> = "api-ms-win-crt-runtime-l1-1-0".encode_utf16().collect();
            let us = UNICODE_STRING {
                len: (units.len() * 2) as u16,
                max: (units.len() * 2) as u16,
                buf: units.as_mut_ptr(),
            };
            let mut present = 0u8;
            assert_eq!(ApiSetQueryApiSetPresence(&us, &mut present), STATUS_SUCCESS);
            assert_eq!(present, 1);

            let mut in_schema = 0u8;
            let mut present_ex = 0u8;
            assert_eq!(
                ApiSetQueryApiSetPresenceEx(&us, &mut in_schema, &mut present_ex),
                STATUS_SUCCESS
            );
            assert_eq!(in_schema, 1);
            assert_eq!(present_ex, 1);

            // Extension forbidden in Ex
            let mut with_dll: Vec<u16> =
                "api-ms-win-crt-runtime-l1-1-0.dll".encode_utf16().collect();
            let us_dll = UNICODE_STRING {
                len: (with_dll.len() * 2) as u16,
                max: (with_dll.len() * 2) as u16,
                buf: with_dll.as_mut_ptr(),
            };
            assert_eq!(
                ApiSetQueryApiSetPresenceEx(&us_dll, &mut in_schema, &mut present_ex),
                STATUS_INVALID_PARAMETER
            );
        }

        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "ApiSetQueryApiSetPresence",
            "ApiSetQueryApiSetPresenceEx",
        ] {
            assert!(
                crate::lookup("apisetschema.dll", sym).is_some(),
                "missing export apisetschema.dll!{sym}"
            );
        }
    }
}
