//! KernelBase-specific functions and verified shared implementations.
//!
//! Wine 12.0-rc2 dlls/kernelbase/kernelbase.spec and dlls/kernelbase/process.c,
//! copyright 1996, 1998 Alexandre Julliard. Handle tests follow
//! dlls/kernelbase/tests/process.c, copyright 2021 Jinoh Kang.
//! Character classes follow dlls/kernelbase/locale.c, copyright 1995 Martin
//! von Loewis, 1998 David Lee Lambert, 2000 Julio César Gázquez, 2003 Jon
//! Griffiths, 2005 Dmitry Timoshkov and 2002, 2019 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

// Additional exact imports from the same Win32 providers.
// @exports PathIsFileSpecA PathIsFileSpecW UrlIsNoHistoryA UrlIsNoHistoryW DelayLoadFailureHook
pub use super::shlwapi::{DelayLoadFailureHook, PathIsFileSpecA, PathIsFileSpecW, UrlIsNoHistoryA, UrlIsNoHistoryW};
// @exports BaseCheckAppcompatCache BaseDumpAppcompatCache
pub use crate::kernel32::appcompat_cache::{BaseCheckAppcompatCache, BaseDumpAppcompatCache};
// @exports BaseInitAppcompatCacheSupport BaseCleanupAppcompatCacheSupport SetLastConsoleEventActive
pub use crate::kernel32::cache132::{
    BaseCleanupAppcompatCacheSupport, BaseInitAppcompatCacheSupport, SetLastConsoleEventActive,
};
// @exports BaseUpdateAppcompatCache
pub use crate::kernel32::retail50::BaseUpdateAppcompatCache;
mod retail50;
mod local71;
mod nls86;
mod mui150;
// @exports NotifyRedirectedStringChange
pub use mui150::NotifyRedirectedStringChange;
mod cache102;
// @exports InvalidateTzSpecificCache
pub use cache102::InvalidateTzSpecificCache;
pub(crate) use cache102::{
    invalidate_tz_specific_cache, lookup_or_compute_cutovers, lookup_or_compute_zone_for_year,
    note_tz_registry_override, note_tz_registry_write,
};
// @exports GetCPHashNode NlsGetACPFromLocale SpecialMBToWC NlsIsUserDefaultLocale NlsWriteEtwEvent
pub use nls86::*;
pub use local71::*;
// @exports BaseGetProcessDllPath BaseGetProcessExePath BaseInvalidateDllSearchPathCache
// @exports BaseInvalidateProcessSearchPathCache BaseReleaseProcessDllPath BaseReleaseProcessExePath
pub use retail50::*;
// @exports CheckGroupPolicyEnabled NlsCheckPolicy InternalLcidToName Internal_EnumSystemLocales
// @exports NlsDispatchAnsiEnumProc NlsUpdateLocale NlsUpdateSystemLocale OpenRegKey
// @exports AdjustTokenPrivileges DuplicateToken DuplicateTokenEx ImpersonateLoggedOnUser
// @exports ImpersonateNamedPipeClient RevertToSelf
pub use crate::advapi32::{
    AdjustTokenPrivileges, DuplicateToken, DuplicateTokenEx, ImpersonateLoggedOnUser,
    ImpersonateNamedPipeClient, RevertToSelf,
};

// @exports CreateProcessAsUserA CreateProcessAsUserW CreateProcessInternalA CreateProcessInternalW
pub use crate::kernel32::process::{
    CreateProcessAsUserA, CreateProcessAsUserW, CreateProcessInternalA, CreateProcessInternalW,
};

// @exports __chkstk
pub use crate::ntdll::__chkstk;

// @exports ResolveDelayLoadedAPI
pub use crate::ntdll::LdrResolveDelayLoadedAPI as ResolveDelayLoadedAPI;


// @exports K32EnumDeviceDrivers K32EnumPageFilesA K32EnumPageFilesW K32GetDeviceDriverBaseNameA
// @exports K32GetDeviceDriverBaseNameW K32GetDeviceDriverFileNameA K32GetDeviceDriverFileNameW
// @exports K32GetPerformanceInfo
pub use crate::kernel32::psapi::{
    K32EnumDeviceDrivers, K32EnumPageFilesA, K32EnumPageFilesW, K32GetDeviceDriverBaseNameA,
    K32GetDeviceDriverBaseNameW, K32GetDeviceDriverFileNameA, K32GetDeviceDriverFileNameW,
    K32GetPerformanceInfo,
};

// @exports EnumDeviceDrivers EnumPageFilesA EnumPageFilesW GetDeviceDriverBaseNameA
// @exports GetDeviceDriverBaseNameW GetDeviceDriverFileNameA GetDeviceDriverFileNameW
// @exports GetPerformanceInfo
pub use super::psapi::{
    EnumDeviceDrivers, EnumPageFilesA, EnumPageFilesW, GetDeviceDriverBaseNameA,
    GetDeviceDriverBaseNameW, GetDeviceDriverFileNameA, GetDeviceDriverFileNameW,
    GetPerformanceInfo,
};

// @exports RaiseFailFastException
pub use crate::kernel32::process::{
    RaiseFailFastException,
};

// @exports GetFileSecurityW SetFileSecurityW GetKernelObjectSecurity SetKernelObjectSecurity
// @exports RegGetKeySecurity RegSetKeySecurity
pub use crate::advapi32::{
    GetFileSecurityW, SetFileSecurityW, GetKernelObjectSecurity, SetKernelObjectSecurity,
    RegGetKeySecurity, RegSetKeySecurity,
};

// @exports K32EmptyWorkingSet K32GetWsChanges K32GetWsChangesEx K32InitializeProcessForWsWatch
pub use crate::kernel32::psapi::{
    K32EmptyWorkingSet, K32GetWsChanges, K32GetWsChangesEx, K32InitializeProcessForWsWatch,
};

// @exports EmptyWorkingSet GetWsChanges GetWsChangesEx InitializeProcessForWsWatch
pub use super::psapi::{
    EmptyWorkingSet, GetWsChanges, GetWsChangesEx, InitializeProcessForWsWatch,
};

// @exports GetProcessWorkingSetSizeEx
pub use crate::kernel32::process::{
    GetProcessWorkingSetSizeEx,
};

mod affinity;
// @exports SetProcessGroupAffinity
pub use affinity::{
    SetProcessGroupAffinity,
};

// @exports CreateRemoteThreadEx QueueUserAPC2
pub use crate::kernel32::threads::{
    CreateRemoteThreadEx, QueueUserAPC2,
};

// @exports ClearCommBreak ClearCommError EscapeCommFunction GetCommConfig GetCommMask
// @exports GetCommModemStatus GetCommProperties GetCommState GetCommTimeouts PurgeComm
// @exports SetCommBreak SetCommConfig SetCommMask SetCommState SetCommTimeouts SetupComm
// @exports TransmitCommChar WaitCommEvent
pub use crate::kernel32::comm::{
    ClearCommBreak, ClearCommError, EscapeCommFunction, GetCommConfig, GetCommMask,
    GetCommModemStatus, GetCommProperties, GetCommState, GetCommTimeouts, PurgeComm, SetCommBreak,
    SetCommConfig, SetCommMask, SetCommState, SetCommTimeouts, SetupComm, TransmitCommChar,
    WaitCommEvent,
};

// @exports Wow64SetThreadContext Wow64DisableWow64FsRedirection Wow64EnableWow64FsRedirection
// @exports Wow64RevertWow64FsRedirection
pub use crate::kernel32::threads::{
    Wow64SetThreadContext, Wow64DisableWow64FsRedirection, Wow64EnableWow64FsRedirection,
    Wow64RevertWow64FsRedirection,
};

mod counters;
// @exports ConvertAuxiliaryCounterToPerformanceCounter
// @exports ConvertPerformanceCounterToAuxiliaryCounter
pub use counters::{
    ConvertAuxiliaryCounterToPerformanceCounter, ConvertPerformanceCounterToAuxiliaryCounter,
};

// @exports SetThreadToken SetTokenInformation CreateRestrictedToken AdjustTokenGroups
// @exports ImpersonateSelf ImpersonateAnonymousToken RegLoadAppKeyA RegLoadAppKeyW RegLoadKeyA
// @exports RegLoadKeyW RegLoadMUIStringA RegRestoreKeyA RegRestoreKeyW RegSaveKeyExA
// @exports RegSaveKeyExW RegUnLoadKeyA RegUnLoadKeyW
pub use crate::advapi32::{
    SetThreadToken, SetTokenInformation, CreateRestrictedToken, AdjustTokenGroups,
    ImpersonateSelf, ImpersonateAnonymousToken, RegLoadAppKeyA, RegLoadAppKeyW, RegLoadKeyA,
    RegLoadKeyW, RegLoadMUIStringA, RegRestoreKeyA, RegRestoreKeyW, RegSaveKeyExA, RegSaveKeyExW,
    RegUnLoadKeyA, RegUnLoadKeyW,
};

mod predefined;
// @exports DisablePredefinedHandleTableInternal RemapPredefinedHandleInternal
pub use predefined::{
    DisablePredefinedHandleTableInternal, RemapPredefinedHandleInternal,
};

mod resource_id;
// @exports BaseDllFreeResourceId BaseDllMapResourceIdW
pub use resource_id::{BaseDllFreeResourceId, BaseDllMapResourceIdW};

mod bem;
// @exports BemCopyReference BemCreateReference BemFreeReference
pub use bem::{BemCopyReference, BemCreateReference, BemFreeReference};

// @exports NotifyMountMgr
pub use crate::kernel32::file::mountmgr::NotifyMountMgr;

mod offline200;
pub use offline200::GetStringTableEntry;
mod nls238;
// @exports GetUserInfo GetUserInfoWord
pub use nls238::{GetUserInfo, GetUserInfoWord};
mod locale387;
// @exports GetFallbackDisplayName GetLocaleInfoHelper
pub use locale387::{GetFallbackDisplayName, GetLocaleInfoHelper};
// @exports GetStringTableEntry

mod bem163;
// @exports BemCreateContractFrom BemFreeContract
pub use bem163::{BemCreateContractFrom, BemFreeContract};

mod etw_desc;
// @exports NlsEventDataDescCreate
pub use etw_desc::NlsEventDataDescCreate;


// @exports AccessCheckAndAuditAlarmW ObjectCloseAuditAlarmW ObjectDeleteAuditAlarmW
// @exports ObjectOpenAuditAlarmW ObjectPrivilegeAuditAlarmW PrivilegedServiceAuditAlarmW
pub use crate::advapi32::{
    AccessCheckAndAuditAlarmW, ObjectCloseAuditAlarmW, ObjectDeleteAuditAlarmW,
    ObjectOpenAuditAlarmW, ObjectPrivilegeAuditAlarmW, PrivilegedServiceAuditAlarmW,
};

// @exports CreateBoundaryDescriptorW BaseFlushAppcompatCache IsEnclaveTypeSupported
pub use crate::kernel32::legacy::{
    CreateBoundaryDescriptorW, BaseFlushAppcompatCache, IsEnclaveTypeSupported,
};

// @exports CtrlRoutine
pub use crate::kernel32::file::{
    CtrlRoutine,
};

// @exports FindActCtxSectionGuid FindActCtxSectionStringW QueryActCtxW QueryActCtxSettingsW
// @exports ZombifyActCtx
pub use crate::kernel32::module::{
    FindActCtxSectionGuid, FindActCtxSectionStringW, QueryActCtxW, QueryActCtxSettingsW,
    ZombifyActCtx,
};

// @exports GetSystemFileCacheSize SetSystemFileCacheSize AllocateUserPhysicalPages
// @exports AllocateUserPhysicalPagesNuma FreeUserPhysicalPages MapUserPhysicalPages
pub use crate::kernel32::memory::{
    GetSystemFileCacheSize, SetSystemFileCacheSize, AllocateUserPhysicalPages,
    AllocateUserPhysicalPagesNuma, FreeUserPhysicalPages, MapUserPhysicalPages,
};

// @exports SetTimeZoneInformation SetSystemTimeAdjustment
pub use crate::kernel32::time::{
    SetTimeZoneInformation, SetSystemTimeAdjustment,
};

// @exports SetComputerNameA SetComputerNameW SetComputerNameExA SetComputerNameExW
pub use crate::kernel32::sysinfo::{
    SetComputerNameA, SetComputerNameW, SetComputerNameExA, SetComputerNameExW,
};

// @exports ContinueDebugEvent WaitForDebugEvent WaitForDebugEventEx
pub use crate::kernel32::process::{
    ContinueDebugEvent, WaitForDebugEvent, WaitForDebugEventEx,
};

// @exports SetCachedSigningLevel SetFileValidData
pub use crate::kernel32::file::{
    SetCachedSigningLevel, SetFileValidData,
};

// @exports BaseGetNamedObjectDirectory
pub use crate::kernel32::legacy::{
    BaseGetNamedObjectDirectory,
};

// @exports NlsValidateLocale Internal_EnumTimeFormats Internal_EnumDateFormats
// @exports Internal_EnumCalendarInfo
pub use crate::kernel32::string::internal::{
    NlsValidateLocale, Internal_EnumTimeFormats, Internal_EnumDateFormats,
    Internal_EnumCalendarInfo,
};

mod internal;
// @exports GetNamedLocaleHashNode
pub use crate::kernel32::string::internal::named511::GetNamedLocaleHashNode;
mod calendar507;
// @exports GetCalendar GetEraNameCountedString GetPtrCalData GetPtrCalDataArray
pub use calendar507::{GetCalendar, GetEraNameCountedString, GetPtrCalData, GetPtrCalDataArray};
// @exports GetCPFileNameFromRegistry NlsGetCacheUpdateCount
pub use crate::kernel32::nls_more::kernelbase::{GetCPFileNameFromRegistry, NlsGetCacheUpdateCount};
// @exports KernelBaseGetGlobalData GetIntegratedDisplaySize
pub use internal::{
    KernelBaseGetGlobalData, GetIntegratedDisplaySize,
};

// @exports CreatePseudoConsole ResizePseudoConsole ClosePseudoConsole
pub use crate::kernel32::console::{
    CreatePseudoConsole, ResizePseudoConsole, ClosePseudoConsole,
};

// @exports LoadAppInitDlls QuirkIsEnabled3
pub use internal::{
    LoadAppInitDlls, QuirkIsEnabled3,
};

// @exports DefineDosDeviceW DeleteVolumeMountPointW
pub use crate::kernel32::file::{
    DefineDosDeviceW, DeleteVolumeMountPointW,
};

// @exports PrivCopyFileExW
pub use crate::kernel32::extra_local::PrivCopyFileExW;

mod security_extra;
// @exports IsValidRelativeSecurityDescriptor MakeAbsoluteSD2 AccessCheckByTypeResultList
// @exports AccessCheckByTypeAndAuditAlarmW AccessCheckByTypeResultListAndAuditAlarmW
// @exports AccessCheckByTypeResultListAndAuditAlarmByHandleW
pub use security_extra::{
    AccessCheckByTypeAndAuditAlarmW, AccessCheckByTypeResultList,
    AccessCheckByTypeResultListAndAuditAlarmByHandleW, AccessCheckByTypeResultListAndAuditAlarmW,
    IsValidRelativeSecurityDescriptor, MakeAbsoluteSD2,
};

mod mui_strings;
// @exports GetUILanguageInfo LoadStringBaseExW LoadStringByReference
pub use mui_strings::{GetUILanguageInfo, LoadStringBaseExW, LoadStringByReference};

mod pipe_attr;
// @exports GetNamedPipeAttribute
pub use pipe_attr::GetNamedPipeAttribute;

mod shared;
pub use shared::*;
// @exports AcquireSRWLockExclusive AcquireSRWLockShared ActivateActCtx AddConsoleAliasA AddConsoleAliasW
// @exports AddDllDirectory AddRefActCtx AddVectoredContinueHandler AddVectoredExceptionHandler
// @exports AllocConsole AppPolicyGetMediaFoundationCodecLoading AppPolicyGetProcessTerminationMethod
// @exports AppPolicyGetShowDeveloperDiagnostic AppPolicyGetThreadInitializationType
// @exports AppPolicyGetWindowingModel AreFileApisANSI AttachConsole Beep CallNamedPipeW CallbackMayRunLong
// @exports CancelIo CancelIoEx CancelSynchronousIo CancelThreadpoolIo CancelWaitableTimer
// @exports ChangeTimerQueueTimer CheckRemoteDebuggerPresent CloseHandle CloseThreadpool
// @exports CloseThreadpoolCleanupGroup CloseThreadpoolCleanupGroupMembers CloseThreadpoolIo
// @exports CloseThreadpoolTimer CloseThreadpoolWait CloseThreadpoolWork CompareFileTime CompareStringA
// @exports CompareStringEx CompareStringOrdinal CompareStringW ConnectNamedPipe ConvertDefaultLocale
// @exports ConvertFiberToThread ConvertThreadToFiber ConvertThreadToFiberEx CopyContext CopyFile2
// @exports CopyFileExW CopyFileW CreateActCtxW CreateConsoleScreenBuffer CreateDirectoryA
// @exports CreateDirectoryExW CreateDirectoryW CreateEventA CreateEventExA CreateEventExW CreateEventW
// @exports CreateFiber CreateFiberEx CreateFile2 CreateFileA CreateFileMapping2 CreateFileMappingFromApp
// @exports CreateFileMappingNumaW CreateFileMappingW CreateFileW CreateHardLinkA CreateHardLinkW
// @exports CreateIoCompletionPort CreateMemoryResourceNotification CreateMutexA CreateMutexExA
// @exports CreateMutexExW CreateMutexW CreateNamedPipeW CreatePipe CreateProcessA CreateProcessW
// @exports CreateRemoteThread CreateSemaphoreExW CreateSemaphoreW CreateSymbolicLinkW CreateThread
// @exports CreateThreadpool CreateThreadpoolCleanupGroup CreateThreadpoolIo CreateThreadpoolTimer
// @exports CreateThreadpoolWait CreateThreadpoolWork CreateTimerQueue CreateTimerQueueTimer
// @exports CreateWaitableTimerExW CreateWaitableTimerW DeactivateActCtx DebugActiveProcess
// @exports DebugActiveProcessStop DebugBreak DecodePointer DecodeSystemPointer DeleteCriticalSection
// @exports DeleteFiber DeleteFileA DeleteFileW DeleteProcThreadAttributeList DeleteSynchronizationBarrier
// @exports DeleteTimerQueueEx DeleteTimerQueueTimer DeviceIoControl DisableThreadLibraryCalls
// @exports DisassociateCurrentThreadFromCallback DiscardVirtualMemory DisconnectNamedPipe
// @exports DnsHostnameToComputerNameExW DuplicateHandle EncodePointer EncodeSystemPointer
// @exports EnterCriticalSection EnterSynchronizationBarrier EnumCalendarInfoExEx EnumCalendarInfoExW
// @exports EnumCalendarInfoW EnumDateFormatsExEx EnumDateFormatsExW EnumDateFormatsW
// @exports EnumLanguageGroupLocalesW EnumProcessModules EnumProcessModulesEx EnumResourceLanguagesExA
// @exports EnumResourceLanguagesExW EnumResourceNamesExA EnumResourceNamesExW EnumResourceNamesW
// @exports EnumResourceTypesExA EnumResourceTypesExW EnumSystemCodePagesW EnumSystemFirmwareTables
// @exports EnumSystemGeoID EnumSystemLanguageGroupsW EnumSystemLocalesA EnumSystemLocalesEx
// @exports EnumSystemLocalesW EnumTimeFormatsEx EnumTimeFormatsW EnumUILanguagesW ExitProcess ExitThread
// @exports ExpandEnvironmentStringsA ExpandEnvironmentStringsW ExpungeConsoleCommandHistoryA
// @exports ExpungeConsoleCommandHistoryW FatalAppExitA FatalAppExitW FileTimeToLocalFileTime
// @exports FileTimeToSystemTime FillConsoleOutputAttribute FillConsoleOutputCharacterA
// @exports FillConsoleOutputCharacterW FindClose FindCloseChangeNotification FindFirstChangeNotificationA
// @exports FindFirstChangeNotificationW FindFirstFileA FindFirstFileExA FindFirstFileExW
// @exports FindFirstFileNameW FindFirstFileW FindFirstStreamW FindFirstVolumeW FindNLSString
// @exports FindNLSStringEx FindNextChangeNotification FindNextFileA FindNextFileNameW FindNextFileW
// @exports FindNextStreamW FindNextVolumeW FindResourceExW FindResourceW FindStringOrdinal FindVolumeClose
// @exports FlsAlloc FlsFree FlsGetValue FlsSetValue FlushConsoleInputBuffer FlushFileBuffers
// @exports FlushInstructionCache FlushProcessWriteBuffers FlushViewOfFile FoldStringW FormatMessageA
// @exports FormatMessageW FreeConsole FreeEnvironmentStringsA FreeEnvironmentStringsW FreeLibrary
// @exports FreeLibraryAndExitThread FreeLibraryWhenCallbackReturns FreeResource GenerateConsoleCtrlEvent
// @exports GetACP GetApplicationRestartSettings GetCPInfo GetCPInfoExW GetCalendarInfoEx GetCalendarInfoW
// @exports GetCommandLineA GetCommandLineW GetCompressedFileSizeA GetCompressedFileSizeW
// @exports GetComputerNameExA GetComputerNameExW GetConsoleAliasA GetConsoleAliasExesLengthA
// @exports GetConsoleAliasExesLengthW GetConsoleAliasW GetConsoleAliasesLengthA GetConsoleAliasesLengthW
// @exports GetConsoleCP GetConsoleCommandHistoryA GetConsoleCommandHistoryLengthA
// @exports GetConsoleCommandHistoryLengthW GetConsoleCommandHistoryW GetConsoleCursorInfo
// @exports GetConsoleDisplayMode GetConsoleFontSize GetConsoleInputExeNameA GetConsoleInputExeNameW
// @exports GetConsoleMode GetConsoleOriginalTitleA GetConsoleOriginalTitleW GetConsoleOutputCP
// @exports GetConsoleProcessList GetConsoleScreenBufferInfo GetConsoleScreenBufferInfoEx GetConsoleTitleA
// @exports GetConsoleTitleW GetConsoleWindow GetCurrencyFormatEx GetCurrencyFormatW GetCurrentActCtx
// @exports GetCurrentApplicationUserModelId GetCurrentConsoleFont GetCurrentConsoleFontEx
// @exports GetCurrentDirectoryA GetCurrentDirectoryW GetCurrentPackageFamilyName GetCurrentPackageFullName
// @exports GetCurrentPackageId GetCurrentPackageInfo GetCurrentPackagePath GetCurrentProcess
// @exports GetCurrentProcessId GetCurrentProcessorNumber GetCurrentProcessorNumberEx GetCurrentThread
// @exports GetCurrentThreadId GetCurrentThreadStackLimits GetDateFormatA GetDateFormatEx GetDateFormatW
// @exports GetDiskFreeSpaceA GetDiskFreeSpaceExA GetDiskFreeSpaceExW GetDiskFreeSpaceW
// @exports GetDiskSpaceInformationA GetDiskSpaceInformationW GetDriveTypeA GetDriveTypeW
// @exports GetDynamicTimeZoneInformation GetDynamicTimeZoneInformationEffectiveYears
// @exports GetEnabledXStateFeatures GetEnvironmentStrings GetEnvironmentStringsA GetEnvironmentStringsW
// @exports GetEnvironmentVariableA GetEnvironmentVariableW GetErrorMode GetExitCodeProcess
// @exports GetExitCodeThread GetFileAttributesA GetFileAttributesExA GetFileAttributesExW
// @exports GetFileAttributesW GetFileInformationByHandle GetFileInformationByHandleEx GetFileMUIInfo
// @exports GetFileMUIPath GetFileSize GetFileSizeEx GetFileTime GetFileType GetFinalPathNameByHandleA
// @exports GetFinalPathNameByHandleW GetFullPathNameA GetFullPathNameW GetGeoInfoEx GetGeoInfoW
// @exports GetHandleInformation GetLargePageMinimum GetLargestConsoleWindowSize GetLastError GetLocalTime
// @exports GetLocaleInfoA GetLocaleInfoEx GetLocaleInfoW GetLogicalDriveStringsW GetLogicalDrives
// @exports GetLogicalProcessorInformation GetLogicalProcessorInformationEx GetLongPathNameA
// @exports GetLongPathNameW GetMachineTypeAttributes GetMappedFileNameA GetMappedFileNameW
// @exports GetModuleBaseNameA GetModuleBaseNameW GetModuleFileNameA GetModuleFileNameExA
// @exports GetModuleFileNameExW GetModuleFileNameW GetModuleHandleA GetModuleHandleExA GetModuleHandleExW
// @exports GetModuleHandleW GetModuleInformation GetNLSVersion GetNLSVersionEx
// @exports GetNamedPipeClientComputerNameW GetNamedPipeHandleStateW GetNamedPipeInfo GetNativeSystemInfo
// @exports GetNumaHighestNodeNumber GetNumaNodeProcessorMaskEx GetNumaProximityNodeEx GetNumberFormatEx
// @exports GetNumberFormatW GetNumberOfConsoleInputEvents GetNumberOfConsoleMouseButtons GetOEMCP
// @exports GetOverlappedResult GetOverlappedResultEx GetPackageFamilyName GetPackageFullName
// @exports GetPackagePathByFullName GetPackagesByPackageFamily GetPhysicallyInstalledSystemMemory
// @exports GetPriorityClass GetProcAddress GetProcessGroupAffinity GetProcessHandleCount GetProcessHeap
// @exports GetProcessHeaps GetProcessId GetProcessIdOfThread GetProcessInformation GetProcessMemoryInfo
// @exports GetProcessMitigationPolicy GetProcessPreferredUILanguages GetProcessPriorityBoost
// @exports GetProcessShutdownParameters GetProcessTimes GetProcessVersion GetProductInfo
// @exports GetQueuedCompletionStatus GetQueuedCompletionStatusEx GetShortPathNameW GetStartupInfoW
// @exports GetStdHandle GetStringTypeA GetStringTypeExW GetStringTypeW GetSystemCpuSetInformation
// @exports GetSystemDefaultLCID GetSystemDefaultLangID GetSystemDefaultLocaleName
// @exports GetSystemDefaultUILanguage GetSystemDirectoryA GetSystemDirectoryW GetSystemFirmwareTable
// @exports GetSystemInfo GetSystemPreferredUILanguages GetSystemTime GetSystemTimeAdjustment
// @exports GetSystemTimeAsFileTime GetSystemTimePreciseAsFileTime GetSystemTimes
// @exports GetSystemWindowsDirectoryA GetSystemWindowsDirectoryW GetSystemWow64Directory2A
// @exports GetSystemWow64Directory2W GetSystemWow64DirectoryA GetSystemWow64DirectoryW GetTempFileNameA
// @exports GetTempFileNameW GetTempPath2A GetTempPath2W GetTempPathA GetTempPathW GetThreadContext
// @exports GetThreadDescription GetThreadErrorMode GetThreadGroupAffinity GetThreadIOPendingFlag
// @exports GetThreadId GetThreadIdealProcessorEx GetThreadLocale GetThreadPreferredUILanguages
// @exports GetThreadPriority GetThreadPriorityBoost GetThreadTimes GetThreadUILanguage GetTickCount
// @exports GetTickCount64 GetTimeFormatA GetTimeFormatEx GetTimeFormatW GetTimeZoneInformation
// @exports GetTimeZoneInformationForYear GetUserDefaultGeoName GetUserDefaultLCID GetUserDefaultLangID
// @exports GetUserDefaultLocaleName GetUserDefaultUILanguage GetUserGeoID GetUserPreferredUILanguages
// @exports GetVersion GetVersionExA GetVersionExW GetVolumeInformationA GetVolumeInformationByHandleW
// @exports GetVolumeInformationW GetVolumeNameForVolumeMountPointW GetVolumePathNameW
// @exports GetVolumePathNamesForVolumeNameW GetWindowsDirectoryA GetWindowsDirectoryW GetWriteWatch
// @exports GetXStateFeaturesMask GlobalAlloc GlobalFree GlobalMemoryStatusEx HeapAlloc HeapCompact
// @exports HeapCreate HeapDestroy HeapFree HeapLock HeapQueryInformation HeapReAlloc HeapSetInformation
// @exports HeapSize HeapSummary HeapUnlock HeapValidate HeapWalk IdnToAscii IdnToNameprepUnicode
// @exports IdnToUnicode InitOnceBeginInitialize InitOnceComplete InitOnceExecuteOnce InitOnceInitialize
// @exports InitializeConditionVariable InitializeContext InitializeContext2 InitializeCriticalSection
// @exports InitializeCriticalSectionAndSpinCount InitializeCriticalSectionEx
// @exports InitializeProcThreadAttributeList InitializeSListHead InitializeSRWLock
// @exports InitializeSynchronizationBarrier InterlockedFlushSList InterlockedPopEntrySList
// @exports InterlockedPushEntrySList InterlockedPushListSList InterlockedPushListSListEx
// @exports IsApiSetImplemented IsDBCSLeadByte IsDBCSLeadByteEx IsDebuggerPresent IsNLSDefinedString
// @exports IsNormalizedString IsProcessInJob IsProcessorFeaturePresent IsThreadAFiber IsThreadpoolTimerSet
// @exports IsValidCodePage IsValidLanguageGroup IsValidLocale IsValidLocaleName IsValidNLSVersion
// @exports IsWow64Process IsWow64Process2 K32EnumProcessModules K32EnumProcessModulesEx K32EnumProcesses
// @exports K32GetMappedFileNameA K32GetMappedFileNameW K32GetModuleBaseNameA K32GetModuleBaseNameW
// @exports K32GetModuleFileNameExA K32GetModuleFileNameExW K32GetModuleInformation
// @exports K32GetProcessImageFileNameA K32GetProcessImageFileNameW K32GetProcessMemoryInfo
// @exports K32QueryWorkingSet K32QueryWorkingSetEx LCIDToLocaleName LCMapStringA LCMapStringEx
// @exports LCMapStringW LeaveCriticalSection LeaveCriticalSectionWhenCallbackReturns LoadLibraryA
// @exports LoadLibraryExA LoadLibraryExW LoadLibraryW LoadPackagedLibrary LoadResource LocalAlloc
// @exports LocalFileTimeToFileTime LocalFree LocalLock LocalReAlloc LocalUnlock LocaleNameToLCID
// @exports LocateXStateFeature LockFile LockFileEx LockResource MapViewOfFile MapViewOfFile3
// @exports MapViewOfFileEx MapViewOfFileExNuma MapViewOfFileFromApp MoveFileExW MoveFileWithProgressW
// @exports MulDiv MultiByteToWideChar NeedCurrentDirectoryForExePathA NeedCurrentDirectoryForExePathW
// @exports NormalizeString OpenEventA OpenEventW OpenFileById OpenFileMappingFromApp OpenFileMappingW
// @exports OpenMutexW OpenProcess OpenProcessToken OpenSemaphoreW OpenThread OpenThreadToken
// @exports OpenWaitableTimerW OutputDebugStringA OutputDebugStringW PackageFullNameFromId
// @exports PackageIdFromFullName PathAllocCanonicalize PathAllocCombine PathCchAddBackslash
// @exports PathCchAddBackslashEx PathCchAddExtension PathCchAppend PathCchAppendEx PathCchCanonicalize
// @exports PathCchCanonicalizeEx PathCchCombine PathCchCombineEx PathCchFindExtension PathCchIsRoot
// @exports PathCchRemoveBackslash PathCchRemoveBackslashEx PathCchRemoveExtension PathCchRemoveFileSpec
// @exports PathCchRenameExtension PathCchSkipRoot PathCchStripPrefix PathCchStripToRoot PathIsUNCEx
// @exports PeekConsoleInputA PeekConsoleInputW PeekNamedPipe PostQueuedCompletionStatus
// @exports PrefetchVirtualMemory ProcessIdToSessionId PssCaptureSnapshot PssFreeSnapshot PssQuerySnapshot
// @exports PulseEvent QueryDepthSList QueryDosDeviceW QueryFullProcessImageNameA
// @exports QueryFullProcessImageNameW QueryIdleProcessorCycleTime QueryIdleProcessorCycleTimeEx
// @exports QueryInterruptTime QueryInterruptTimePrecise QueryIoRingCapabilities
// @exports QueryMemoryResourceNotification QueryPerformanceCounter QueryPerformanceFrequency
// @exports QueryProcessCycleTime QueryThreadCycleTime QueryThreadpoolStackInformation
// @exports QueryUnbiasedInterruptTime QueryUnbiasedInterruptTimePrecise QueryVirtualMemoryInformation
// @exports QueueUserAPC QueueUserWorkItem QuirkIsEnabled RaiseException ReOpenFile ReadConsoleA
// @exports ReadConsoleInputA ReadConsoleInputExA ReadConsoleInputExW ReadConsoleInputW ReadConsoleOutputA
// @exports ReadConsoleOutputAttribute ReadConsoleOutputCharacterA ReadConsoleOutputCharacterW
// @exports ReadConsoleOutputW ReadConsoleW ReadDirectoryChangesW ReadFile ReadFileEx ReadFileScatter
// @exports ReadProcessMemory RegisterWaitForSingleObjectEx ReleaseActCtx ReleaseMutex
// @exports ReleaseMutexWhenCallbackReturns ReleaseSRWLockExclusive ReleaseSRWLockShared ReleaseSemaphore
// @exports ReleaseSemaphoreWhenCallbackReturns RemoveDirectoryA RemoveDirectoryW RemoveDllDirectory
// @exports RemoveVectoredContinueHandler RemoveVectoredExceptionHandler ReplaceFileW ResetEvent
// @exports ResetWriteWatch ResolveLocaleName RestoreLastError ResumeThread ScrollConsoleScreenBufferA
// @exports ScrollConsoleScreenBufferW SearchPathA SearchPathW SetCalendarInfoW
// @exports SetConsoleActiveScreenBuffer SetConsoleCP SetConsoleCtrlHandler SetConsoleCursorInfo
// @exports SetConsoleCursorPosition SetConsoleDisplayMode SetConsoleInputExeNameA SetConsoleInputExeNameW
// @exports SetConsoleMode SetConsoleOutputCP SetConsoleScreenBufferInfoEx SetConsoleScreenBufferSize
// @exports SetConsoleTextAttribute SetConsoleTitleA SetConsoleTitleW SetConsoleWindowInfo
// @exports SetCriticalSectionSpinCount SetCurrentConsoleFontEx SetCurrentDirectoryA SetCurrentDirectoryW
// @exports SetDefaultDllDirectories SetEndOfFile SetEnvironmentStringsA SetEnvironmentStringsW
// @exports SetEnvironmentVariableA SetEnvironmentVariableW SetErrorMode SetEvent
// @exports SetEventWhenCallbackReturns SetFileApisToANSI SetFileApisToOEM SetFileAttributesA
// @exports SetFileAttributesW SetFileInformationByHandle SetFilePointer SetFilePointerEx SetFileTime
// @exports SetHandleCount SetHandleInformation SetLastError SetLocalTime SetLocaleInfoW
// @exports SetNamedPipeHandleState SetPriorityClass SetProcessAffinityUpdateMode SetProcessDefaultCpuSets
// @exports SetProcessInformation SetProcessMitigationPolicy SetProcessPreferredUILanguages
// @exports SetProcessPriorityBoost SetProcessShutdownParameters SetProcessWorkingSetSizeEx SetStdHandle
// @exports SetStdHandleEx SetSystemTime SetThreadContext SetThreadDescription SetThreadErrorMode
// @exports SetThreadGroupAffinity SetThreadIdealProcessor SetThreadIdealProcessorEx SetThreadInformation
// @exports SetThreadLocale SetThreadPreferredUILanguages SetThreadPriority SetThreadPriorityBoost
// @exports SetThreadSelectedCpuSets SetThreadStackGuarantee SetThreadUILanguage
// @exports SetThreadpoolStackInformation SetThreadpoolThreadMaximum SetThreadpoolThreadMinimum
// @exports SetThreadpoolTimer SetThreadpoolTimerEx SetThreadpoolWait SetUnhandledExceptionFilter
// @exports SetUserGeoID SetUserGeoName SetWaitableTimer SetWaitableTimerEx SetXStateFeaturesMask
// @exports SignalObjectAndWait SizeofResource Sleep SleepConditionVariableCS SleepConditionVariableSRW
// @exports SleepEx StartThreadpoolIo SubmitThreadpoolWork SuspendThread SwitchToFiber SwitchToThread
// @exports SystemTimeToFileTime SystemTimeToTzSpecificLocalTime SystemTimeToTzSpecificLocalTimeEx
// @exports TerminateProcess TerminateThread TlsAlloc TlsFree TlsGetValue TlsSetValue TransactNamedPipe
// @exports TryAcquireSRWLockExclusive TryAcquireSRWLockShared TryEnterCriticalSection
// @exports TrySubmitThreadpoolCallback TzSpecificLocalTimeToSystemTime TzSpecificLocalTimeToSystemTimeEx
// @exports UnhandledExceptionFilter UnlockFile UnlockFileEx UnmapViewOfFile UnmapViewOfFile2
// @exports UnmapViewOfFileEx UnregisterWaitEx UpdateProcThreadAttribute VerLanguageNameA VerLanguageNameW
// @exports VerSetConditionMask VirtualAlloc VirtualAlloc2 VirtualAlloc2FromApp VirtualAllocEx
// @exports VirtualAllocExNuma VirtualAllocFromApp VirtualFree VirtualFreeEx VirtualLock VirtualProtect
// @exports VirtualProtectEx VirtualProtectFromApp VirtualQuery VirtualQueryEx VirtualUnlock
// @exports WaitForMultipleObjects WaitForMultipleObjectsEx WaitForSingleObject WaitForSingleObjectEx
// @exports WaitForThreadpoolIoCallbacks WaitForThreadpoolTimerCallbacks WaitForThreadpoolWaitCallbacks
// @exports WaitForThreadpoolWorkCallbacks WaitNamedPipeW WaitOnAddress WakeAllConditionVariable
// @exports WakeByAddressAll WakeByAddressSingle WakeConditionVariable WerGetFlags
// @exports WerRegisterCustomMetadata WerRegisterFile WerRegisterMemoryBlock
// @exports WerRegisterRuntimeExceptionModule WerSetFlags WerUnregisterCustomMetadata WerUnregisterFile
// @exports WerUnregisterMemoryBlock WerUnregisterRuntimeExceptionModule WideCharToMultiByte
// @exports Wow64GetThreadContext WriteConsoleA WriteConsoleInputA WriteConsoleInputW WriteConsoleOutputA
// @exports WriteConsoleOutputAttribute WriteConsoleOutputCharacterA WriteConsoleOutputCharacterW
// @exports WriteConsoleOutputW WriteConsoleW WriteFile WriteFileEx WriteFileGather WriteProcessMemory
// @exports lstrcmp lstrcmpA lstrcmpW lstrcmpi lstrcmpiA lstrcmpiW lstrcpyn lstrcpynA lstrcpynW lstrlen
// @exports lstrlenA lstrlenW

use crate::kernel32::string as nls;
use crate::types::{BOOL, FALSE, HANDLE, TRUE};

// Both KernelBase and SHLWAPI read the same cached guest IEHarden policy.
pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "IsInternetESCEnabled",
    ptr: crate::Ptr(super::urlmon::IsInternetESCEnabledLocal as *const ()),
}];
pub static ORDINALS: &[(u16, &str)] = &[];

// The x86-64 spec forwards this name to the same NTDLL implementation.
// @exports CopyMemoryNonTemporal
pub use crate::ntdll::RtlCopyMemoryNonTemporal as CopyMemoryNonTemporal;

// Wine dlls/kernelbase/kernelbase.spec names both spellings.
// @exports EnumProcesses GetProcessImageFileNameA GetProcessImageFileNameW QueryWorkingSet QueryWorkingSetEx
pub use super::psapi::{
    EnumProcesses, GetProcessImageFileNameA, GetProcessImageFileNameW, QueryWorkingSet,
    QueryWorkingSetEx,
};

// dlls/version/version.spec imports these exact PE resource APIs.
// @exports GetFileVersionInfoA GetFileVersionInfoW GetFileVersionInfoExA GetFileVersionInfoExW
// @exports GetFileVersionInfoSizeA GetFileVersionInfoSizeW GetFileVersionInfoSizeExA GetFileVersionInfoSizeExW
// @exports VerFindFileA VerFindFileW VerQueryValueA VerQueryValueW
pub use super::version::{
    GetFileVersionInfoA, GetFileVersionInfoExA, GetFileVersionInfoExW, GetFileVersionInfoSizeA,
    GetFileVersionInfoSizeExA, GetFileVersionInfoSizeExW, GetFileVersionInfoSizeW,
    GetFileVersionInfoW, VerFindFileA, VerFindFileW, VerQueryValueA, VerQueryValueW,
};

// See Wine's dlls/user32/user32.spec. The shared handlers
// preserve the low-word character form of CharUpper/Lower and resource
// pointer returns for zero-length LoadStringW queries.
// @exports CharLowerA CharLowerBuffA CharLowerBuffW CharLowerW CharNextA CharNextExA CharNextW
// @exports CharPrevA CharPrevExA CharPrevW CharUpperA CharUpperBuffA CharUpperBuffW CharUpperW
// @exports IsCharAlphaA IsCharAlphaNumericA IsCharAlphaNumericW IsCharAlphaW
// @exports IsCharLowerA IsCharLowerW IsCharUpperA IsCharUpperW LoadStringA LoadStringW
pub use crate::user32::misc::{
    CharLowerA, CharLowerBuffA, CharLowerBuffW, CharLowerW, CharNextA, CharNextExA, CharNextW,
    CharPrevA, CharPrevExA, CharPrevW, CharUpperA, CharUpperBuffA, CharUpperBuffW, CharUpperW,
    IsCharAlphaA, IsCharAlphaNumericA, IsCharAlphaNumericW, IsCharAlphaW, IsCharLowerA, IsCharLowerW,
    IsCharUpperA, IsCharUpperW, LoadStringA, LoadStringW,
};

// Wine dlls/shlwapi/shlwapi.spec imports these from the same path implementation.
// PathIsValidCharA/W are noname in SHLWAPI but named in KernelBase.
// @exports PathAddBackslashA PathAddBackslashW PathAddExtensionA PathAddExtensionW PathAppendA
// @exports PathAppendW PathCanonicalizeA PathCanonicalizeW PathCombineA PathCombineW
// @exports PathCommonPrefixA PathCommonPrefixW PathFileExistsA PathFileExistsW PathFindExtensionA
// @exports PathFindExtensionW PathFindFileNameA PathFindFileNameW PathFindNextComponentA
// @exports PathFindNextComponentW PathGetArgsA PathGetArgsW PathGetCharTypeA PathGetCharTypeW
// @exports PathGetDriveNumberA PathGetDriveNumberW PathIsLFNFileSpecA PathIsLFNFileSpecW
// @exports PathIsPrefixA PathIsPrefixW PathIsRelativeA PathIsRelativeW PathIsRootA PathIsRootW
// @exports PathIsSameRootA PathIsSameRootW PathIsUNCA PathIsUNCServerA PathIsUNCServerShareA
// @exports PathIsUNCServerShareW PathIsUNCServerW PathIsUNCW PathIsValidCharA PathIsValidCharW
// @exports PathMatchSpecA PathMatchSpecExA PathMatchSpecExW PathMatchSpecW PathParseIconLocationA
// @exports PathParseIconLocationW PathQuoteSpacesA PathQuoteSpacesW PathRelativePathToA
// @exports PathRelativePathToW PathRemoveBackslashA PathRemoveBackslashW PathRemoveBlanksA
// @exports PathRemoveBlanksW PathRemoveExtensionA PathRemoveExtensionW PathRemoveFileSpecA
// @exports PathRemoveFileSpecW PathRenameExtensionA PathRenameExtensionW PathSearchAndQualifyA
// @exports PathSearchAndQualifyW PathSkipRootA PathSkipRootW PathStripPathA PathStripPathW
// @exports PathStripToRootA PathStripToRootW PathUnExpandEnvStringsA PathUnExpandEnvStringsW
// @exports PathUnquoteSpacesA PathUnquoteSpacesW
pub use super::shlwapi::{
    PathAddBackslashA, PathAddBackslashW, PathAddExtensionA, PathAddExtensionW, PathAppendA,
    PathAppendW, PathCanonicalizeA, PathCanonicalizeW, PathCombineA, PathCombineW,
    PathCommonPrefixA, PathCommonPrefixW, PathFileExistsA, PathFileExistsW, PathFindExtensionA,
    PathFindExtensionW, PathFindFileNameA, PathFindFileNameW, PathFindNextComponentA,
    PathFindNextComponentW, PathGetArgsA, PathGetArgsW, PathGetCharTypeA, PathGetCharTypeW,
    PathGetDriveNumberA, PathGetDriveNumberW, PathIsLFNFileSpecA, PathIsLFNFileSpecW,
    PathIsPrefixA, PathIsPrefixW, PathIsRelativeA, PathIsRelativeW, PathIsRootA, PathIsRootW,
    PathIsSameRootA, PathIsSameRootW, PathIsUNCA, PathIsUNCServerA, PathIsUNCServerShareA,
    PathIsUNCServerShareW, PathIsUNCServerW, PathIsUNCW, PathIsValidCharA, PathIsValidCharW,
    PathMatchSpecA, PathMatchSpecExA, PathMatchSpecExW, PathMatchSpecW, PathParseIconLocationA,
    PathParseIconLocationW, PathQuoteSpacesA, PathQuoteSpacesW, PathRelativePathToA,
    PathRelativePathToW, PathRemoveBackslashA, PathRemoveBackslashW, PathRemoveBlanksA,
    PathRemoveBlanksW, PathRemoveExtensionA, PathRemoveExtensionW, PathRemoveFileSpecA,
    PathRemoveFileSpecW, PathRenameExtensionA, PathRenameExtensionW, PathSearchAndQualifyA,
    PathSearchAndQualifyW, PathSkipRootA, PathSkipRootW, PathStripPathA, PathStripPathW,
    PathStripToRootA, PathStripToRootW, PathUnExpandEnvStringsA, PathUnExpandEnvStringsW,
    PathUnquoteSpacesA, PathUnquoteSpacesW,
};

// Shell string routines, including the noname SHLWAPI slots for
// SHTruncateString and StrCpyNX. The StrCSpn variants share the same ABI.
// @exports ChrCmpIA ChrCmpIW SHTruncateString StrCSpnA StrCSpnIA StrCSpnIW StrCSpnW StrCatBuffA
// @exports StrCatBuffW StrCatChainW StrChrA StrChrIA StrChrIW StrChrNW StrChrW StrCmpCA StrCmpCW
// @exports StrCmpICA StrCmpICW StrCmpIW StrCmpLogicalW StrCmpNA StrCmpNCA StrCmpNCW StrCmpNIA
// @exports StrCmpNICA StrCmpNICW StrCmpNIW StrCmpNW StrCmpW StrCpyNW StrCpyNXA StrCpyNXW StrDupA
// @exports StrDupW StrIsIntlEqualA StrIsIntlEqualW StrPBrkA StrPBrkW StrRChrA StrRChrIA StrRChrIW
// @exports StrRChrW StrRStrIA StrRStrIW StrSpnA StrSpnW StrStrA StrStrIA StrStrIW StrStrNIW
// @exports StrStrNW StrStrW StrToInt64ExA StrToInt64ExW StrToIntA StrToIntExA StrToIntExW StrToIntW
// @exports StrTrimA StrTrimW
pub use super::shlwapi::{
    ChrCmpIA, ChrCmpIW, SHTruncateString, StrCSpnA, StrCSpnIA, StrCSpnIW, StrCSpnW, StrCatBuffA,
    StrCatBuffW, StrCatChainW, StrChrA, StrChrIA, StrChrIW, StrChrNW, StrChrW, StrCmpCA, StrCmpCW,
    StrCmpICA, StrCmpICW, StrCmpIW, StrCmpLogicalW, StrCmpNA, StrCmpNCA, StrCmpNCW, StrCmpNIA,
    StrCmpNICA, StrCmpNICW, StrCmpNIW, StrCmpNW, StrCmpW, StrCpyNW, StrCpyNXA, StrCpyNXW, StrDupA,
    StrDupW, StrIsIntlEqualA, StrIsIntlEqualW, StrPBrkA, StrPBrkW, StrRChrA, StrRChrIA, StrRChrIW,
    StrRChrW, StrRStrIA, StrRStrIW, StrSpnA, StrSpnW, StrStrA, StrStrIA, StrStrIW, StrStrNIW,
    StrStrNW, StrStrW, StrToInt64ExA, StrToInt64ExW, StrToIntA, StrToIntExA, StrToIntExW,
    StrToIntW, StrTrimA, StrTrimW,
};

// URL parsing and canonicalization. Keep the same returned buffer pointers
// and allocation ownership as SHLWAPI.
// @exports HashData ParseURLA ParseURLW PathCreateFromUrlA PathCreateFromUrlAlloc
// @exports PathCreateFromUrlW PathIsURLA PathIsURLW UrlApplySchemeA UrlApplySchemeW
// @exports UrlCanonicalizeA UrlCanonicalizeW UrlCombineA UrlCombineW UrlCompareA UrlCompareW
// @exports UrlCreateFromPathA UrlCreateFromPathW UrlEscapeA UrlEscapeW UrlGetLocationA
// @exports UrlGetLocationW UrlGetPartA UrlGetPartW UrlHashA UrlHashW UrlIsA UrlIsOpaqueA
// @exports UrlIsOpaqueW UrlIsW UrlUnescapeA UrlUnescapeW
pub use super::shlwapi::{
    HashData, ParseURLA, ParseURLW, PathCreateFromUrlA, PathCreateFromUrlAlloc,
    PathCreateFromUrlW, PathIsURLA, PathIsURLW, UrlApplySchemeA, UrlApplySchemeW,
    UrlCanonicalizeA, UrlCanonicalizeW, UrlCombineA, UrlCombineW, UrlCompareA, UrlCompareW,
    UrlCreateFromPathA, UrlCreateFromPathW, UrlEscapeA, UrlEscapeW, UrlGetLocationA,
    UrlGetLocationW, UrlGetPartA, UrlGetPartW, UrlHashA, UrlHashW, UrlIsA, UrlIsOpaqueA,
    UrlIsOpaqueW, UrlIsW, UrlUnescapeA, UrlUnescapeW,
};

// HKCU/HKLM views must share HUSKEY ownership between DLLs. Verified
// against dlls/kernelbase/registry.c and dlls/shlwapi/shlwapi.spec.
// @exports SHRegCloseUSKey SHRegCreateUSKeyA SHRegCreateUSKeyW SHRegDeleteEmptyUSKeyA
// @exports SHRegDeleteEmptyUSKeyW SHRegDeleteUSValueA SHRegDeleteUSValueW SHRegEnumUSKeyA
// @exports SHRegEnumUSKeyW SHRegEnumUSValueA SHRegEnumUSValueW SHRegGetBoolUSValueA
// @exports SHRegGetBoolUSValueW SHRegGetUSValueA SHRegGetUSValueW SHRegOpenUSKeyA SHRegOpenUSKeyW
// @exports SHRegQueryInfoUSKeyA SHRegQueryInfoUSKeyW SHRegQueryUSValueA SHRegQueryUSValueW
// @exports SHRegSetUSValueA SHRegSetUSValueW SHRegWriteUSValueA SHRegWriteUSValueW
pub use super::shlwapi::{
    SHRegCloseUSKey, SHRegCreateUSKeyA, SHRegCreateUSKeyW, SHRegDeleteEmptyUSKeyA,
    SHRegDeleteEmptyUSKeyW, SHRegDeleteUSValueA, SHRegDeleteUSValueW, SHRegEnumUSKeyA,
    SHRegEnumUSKeyW, SHRegEnumUSValueA, SHRegEnumUSValueW, SHRegGetBoolUSValueA,
    SHRegGetBoolUSValueW, SHRegGetUSValueA, SHRegGetUSValueW, SHRegOpenUSKeyA, SHRegOpenUSKeyW,
    SHRegQueryInfoUSKeyA, SHRegQueryInfoUSKeyW, SHRegQueryUSValueA, SHRegQueryUSValueW,
    SHRegSetUSValueA, SHRegSetUSValueW, SHRegWriteUSValueA, SHRegWriteUSValueW,
};

// dlls/advapi32/advapi32.spec imports these guest registry operations.
// Keep the same handle table and notifications on both DLL surfaces.
// @exports RegCloseKey RegCopyTreeW RegCreateKeyExA RegCreateKeyExW RegDeleteKeyExA RegDeleteKeyExW
// @exports RegDeleteKeyValueA RegDeleteKeyValueW RegDeleteTreeA RegDeleteTreeW RegDeleteValueA
// @exports RegDeleteValueW RegEnumKeyExA RegEnumKeyExW RegEnumValueA RegEnumValueW RegFlushKey
// @exports RegGetValueA RegGetValueW RegLoadMUIStringW RegNotifyChangeKeyValue RegOpenCurrentUser
// @exports RegOpenKeyExA RegOpenKeyExW RegOpenUserClassesRoot RegQueryInfoKeyA RegQueryInfoKeyW
// @exports RegQueryValueExA RegQueryValueExW RegSetKeyValueA RegSetKeyValueW RegSetValueExA
// @exports RegSetValueExW
pub use crate::advapi32::{
    RegCloseKey, RegCopyTreeW, RegCreateKeyExA, RegCreateKeyExW, RegDeleteKeyExA, RegDeleteKeyExW,
    RegDeleteKeyValueA, RegDeleteKeyValueW, RegDeleteTreeA, RegDeleteTreeW, RegDeleteValueA,
    RegDeleteValueW, RegEnumKeyExA, RegEnumKeyExW, RegEnumValueA, RegEnumValueW, RegFlushKey,
    RegGetValueA, RegGetValueW, RegLoadMUIStringW, RegNotifyChangeKeyValue, RegOpenCurrentUser,
    RegOpenKeyExA, RegOpenKeyExW, RegOpenUserClassesRoot, RegQueryInfoKeyA, RegQueryInfoKeyW,
    RegQueryValueExA, RegQueryValueExW, RegSetKeyValueA, RegSetKeyValueW, RegSetValueExA,
    RegSetValueExW,
};

// In-memory SID operations. The freeing entry point has the same provider
// as AllocateAndInitializeSid.
// @exports AllocateAndInitializeSid AllocateLocallyUniqueId AreAllAccessesGranted
// @exports AreAnyAccessesGranted CopySid CreateWellKnownSid EqualDomainSid EqualPrefixSid EqualSid
// @exports FreeSid GetLengthSid GetSidIdentifierAuthority GetSidLengthRequired GetSidSubAuthority
// @exports GetSidSubAuthorityCount GetWindowsAccountDomainSid InitializeSid IsValidSid
// @exports IsWellKnownSid MapGenericMask
pub use crate::advapi32::{
    AllocateAndInitializeSid, AllocateLocallyUniqueId, AreAllAccessesGranted,
    AreAnyAccessesGranted, CopySid, CreateWellKnownSid, EqualDomainSid, EqualPrefixSid, EqualSid,
    FreeSid, GetLengthSid, GetSidIdentifierAuthority, GetSidLengthRequired, GetSidSubAuthority,
    GetSidSubAuthorityCount, GetWindowsAccountDomainSid, InitializeSid, IsValidSid,
    IsWellKnownSid, MapGenericMask,
};

// In-memory ACL manipulation and validation. These entry points do not
// change the host security policy.
// @exports AddAccessAllowedAce AddAccessAllowedAceEx AddAccessAllowedObjectAce AddAccessDeniedAce
// @exports AddAccessDeniedAceEx AddAccessDeniedObjectAce AddAce AddAuditAccessAce
// @exports AddAuditAccessAceEx AddAuditAccessObjectAce AddMandatoryAce DeleteAce FindFirstFreeAce
// @exports GetAce GetAclInformation InitializeAcl IsValidAcl SetAclInformation
pub use crate::advapi32::{
    AddAccessAllowedAce, AddAccessAllowedAceEx, AddAccessAllowedObjectAce, AddAccessDeniedAce,
    AddAccessDeniedAceEx, AddAccessDeniedObjectAce, AddAce, AddAuditAccessAce,
    AddAuditAccessAceEx, AddAuditAccessObjectAce, AddMandatoryAce, DeleteAce, FindFirstFreeAce,
    GetAce, GetAclInformation, InitializeAcl, IsValidAcl, SetAclInformation,
};

// The local performance counter provider is shared with Advapi32.
// @exports PerfCreateInstance PerfDeleteInstance PerfSetCounterRefValue PerfSetCounterSetInfo
// @exports PerfSetULongCounterValue PerfSetULongLongCounterValue PerfStartProvider
// @exports PerfStartProviderEx PerfStopProvider
pub use crate::advapi32::{
    PerfCreateInstance, PerfDeleteInstance, PerfSetCounterRefValue, PerfSetCounterSetInfo,
    PerfSetULongCounterValue, PerfSetULongLongCounterValue, PerfStartProvider,
    PerfStartProviderEx, PerfStopProvider,
};

// The ETW imports in dlls/kernelbase/kernelbase.spec share the local
// provider registry with NTDLL and Advapi32.
// @exports EventActivityIdControl EventEnabled EventProviderEnabled EventRegister
// @exports EventSetInformation EventUnregister EventWrite EventWriteEx EventWriteString EventWriteTransfer
// @exports GetTraceEnableFlags GetTraceEnableLevel GetTraceLoggerHandle
// @exports RegisterTraceGuidsW TraceEvent TraceMessage TraceMessageVa UnregisterTraceGuids
pub use crate::ntdll::{
    EtwEventActivityIdControl as EventActivityIdControl, EtwEventEnabled as EventEnabled,
    EtwEventProviderEnabled as EventProviderEnabled, EtwEventRegister as EventRegister,
    EtwEventSetInformation as EventSetInformation, EtwEventUnregister as EventUnregister,
    EtwEventWrite as EventWrite, EtwEventWriteEx as EventWriteEx, EtwEventWriteString as EventWriteString,
    EtwEventWriteTransfer as EventWriteTransfer,
    EtwGetTraceEnableFlags as GetTraceEnableFlags, EtwGetTraceEnableLevel as GetTraceEnableLevel,
    EtwGetTraceLoggerHandle as GetTraceLoggerHandle, EtwRegisterTraceGuidsW as RegisterTraceGuidsW,
    EtwLogTraceEvent as TraceEvent, EtwTraceMessage as TraceMessage,
    EtwTraceMessageVa as TraceMessageVa, EtwUnregisterTraceGuids as UnregisterTraceGuids,
};

// SHLWAPI ordinals identify these implementations. KernelBase publishes
// the names only. Resource loads are restricted to the guest PE table.
// @exports GetAcceptLanguagesA GetAcceptLanguagesW IsCharSpaceA IsCharSpaceW QISearch
// @exports SHLoadIndirectString UrlFixupW
pub use super::shlwapi::{
    GetAcceptLanguagesA, GetAcceptLanguagesW, IsCharSpaceA, IsCharSpaceW, QISearch,
    SHLoadIndirectString, UrlFixupW,
};

// @exports SHExpandEnvironmentStringsA SHExpandEnvironmentStringsW
pub use crate::kernel32::process::{
    ExpandEnvironmentStringsA as SHExpandEnvironmentStringsA,
    ExpandEnvironmentStringsW as SHExpandEnvironmentStringsW,
};

mod capability;
// @exports DeriveCapabilitySidsFromName
pub use capability::DeriveCapabilitySidsFromName;

mod security_info;
// @exports GetSecurityDescriptorRMControl SetSecurityDescriptorRMControl
// @exports QuerySecurityAccessMask SetSecurityAccessMask
pub use security_info::{
    GetSecurityDescriptorRMControl, QuerySecurityAccessMask,
    SetSecurityAccessMask, SetSecurityDescriptorRMControl,
};

// Share descriptor validation, packing and accessors with Advapi32.
// @exports AccessCheck AccessCheckByType CheckTokenMembership GetTokenInformation PrivilegeCheck
// @exports ConvertToAutoInheritPrivateObjectSecurity CreatePrivateObjectSecurity
// @exports CreatePrivateObjectSecurityEx CreatePrivateObjectSecurityWithMultipleInheritance
// @exports DestroyPrivateObjectSecurity GetPrivateObjectSecurity IsTokenRestricted
// @exports SetPrivateObjectSecurity SetPrivateObjectSecurityEx
// @exports GetSecurityDescriptorControl GetSecurityDescriptorDacl GetSecurityDescriptorGroup
// @exports GetSecurityDescriptorLength GetSecurityDescriptorOwner GetSecurityDescriptorSacl
// @exports InitializeSecurityDescriptor IsValidSecurityDescriptor MakeAbsoluteSD
// @exports MakeSelfRelativeSD SetSecurityDescriptorControl SetSecurityDescriptorDacl
// @exports SetSecurityDescriptorGroup SetSecurityDescriptorOwner SetSecurityDescriptorSacl
pub use crate::advapi32::{
    AccessCheck, AccessCheckByType, CheckTokenMembership, GetTokenInformation, PrivilegeCheck,
    ConvertToAutoInheritPrivateObjectSecurity, CreatePrivateObjectSecurity,
    CreatePrivateObjectSecurityEx, CreatePrivateObjectSecurityWithMultipleInheritance,
    DestroyPrivateObjectSecurity, GetPrivateObjectSecurity, IsTokenRestricted,
    SetPrivateObjectSecurity, SetPrivateObjectSecurityEx,
    GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorGroup,
    GetSecurityDescriptorLength, GetSecurityDescriptorOwner, GetSecurityDescriptorSacl,
    InitializeSecurityDescriptor, IsValidSecurityDescriptor, MakeAbsoluteSD, MakeSelfRelativeSD,
    SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorGroup,
    SetSecurityDescriptorOwner, SetSecurityDescriptorSacl,
};

pub unsafe extern "win64" fn EnumDynamicTimeZoneInformation(index: u32, out: *mut u8) -> u32 {
    crate::kernel32::time::enum_dynamic_time_zone_information(index, out)
}

pub unsafe extern "win64" fn Internal_EnumLanguageGroupLocales(
    callback: usize, group: u32, flags: u32, param: isize, unicode: BOOL,
) -> BOOL {
    crate::kernel32::string::internal_enum_language_group_locales(callback, group, flags, param, unicode)
}

pub unsafe extern "win64" fn Internal_EnumSystemCodePages(
    callback: usize, flags: u32, unicode: BOOL,
) -> BOOL {
    crate::kernel32::string::internal_enum_system_code_pages(callback, flags, unicode)
}

pub unsafe extern "win64" fn Internal_EnumSystemLanguageGroups(
    callback: usize, flags: u32, param: isize, unicode: BOOL,
) -> BOOL {
    crate::kernel32::string::internal_enum_system_language_groups(callback, flags, param, unicode)
}

pub unsafe extern "win64" fn Internal_EnumUILanguages(
    callback: usize, flags: u32, param: isize, unicode: BOOL,
) -> BOOL {
    // The implementation takes LONG_PTR. Preserve the high bits of LPARAM.
    crate::kernel32::string::internal_enum_ui_languages(callback, flags, param, unicode)
}

pub unsafe extern "win64" fn IsCharBlankW(ch: u16) -> BOOL {
    (nls::ctype1(ch) & nls::C1_BLANK != 0) as BOOL
}

pub unsafe extern "win64" fn IsCharCntrlW(ch: u16) -> BOOL {
    (nls::ctype1(ch) & nls::C1_CNTRL != 0) as BOOL
}

pub unsafe extern "win64" fn IsCharDigitW(ch: u16) -> BOOL {
    (nls::ctype1(ch) & nls::C1_DIGIT != 0) as BOOL
}

pub unsafe extern "win64" fn IsCharPunctW(ch: u16) -> BOOL {
    (nls::ctype1(ch) & nls::C1_PUNCT != 0) as BOOL
}

pub unsafe extern "win64" fn IsCharXDigitW(ch: u16) -> BOOL {
    (nls::ctype1(ch) & nls::C1_XDIGIT != 0) as BOOL
}

pub unsafe extern "win64" fn QueryProcessAffinityUpdateMode(process: HANDLE, flags: *mut u32) -> BOOL {
    use crate::kernel32::{memory, process as guest};
    if !guest::is_self(process) {
        let child = crate::handles::get_as::<guest::ChildProcessObj>(process).is_some();
        if child {
            log::warn!("QueryProcessAffinityUpdateMode cannot inspect another guest's policy");
        }
        crate::teb::set_last_error(if child {
            crate::types::err::ERROR_NOT_SUPPORTED
        } else {
            crate::types::err::ERROR_INVALID_HANDLE
        });
        return FALSE;
    }
    if !flags.is_null() {
        let public = guest::affinity_update_mode() & 1;
        if !memory::guest_io_accessible(flags as usize, 4, true)
            || memory::write_guest_io_bytes(flags.cast(), &public.to_le_bytes()).is_err()
        {
            crate::teb::set_last_error(crate::types::err::ERROR_NOACCESS);
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn CompareObjectHandles(first: HANDLE, second: HANDLE) -> BOOL {
    let status = crate::kernel32::module::compare_objects(first, second);
    if status == crate::ntdll::STATUS_SUCCESS {
        return TRUE;
    }
    crate::teb::set_last_error(crate::ntdll::RtlNtStatusToDosError(status));
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::{self, CURRENT_PROCESS, CURRENT_THREAD};
    use crate::kernel32::threads::DuplicateHandle;
    use crate::types::err;
    use std::ptr::null_mut;
    use std::sync::Arc;

    #[test]
    fn internal_locale_enumerators_validate_callbacks_and_keep_pointer_sized_params() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(None);
        unsafe extern "win64" fn record(
            text: u64, param: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            (param as *mut String).write_unaligned(crate::strings::from_ansi(text as *const u8));
            0 // stop after the first language
        }
        let handlers = [
            ("Internal_EnumLanguageGroupLocales", Internal_EnumLanguageGroupLocales as *const ()),
            ("Internal_EnumSystemCodePages", Internal_EnumSystemCodePages as *const ()),
            ("Internal_EnumSystemLanguageGroups", Internal_EnumSystemLanguageGroups as *const ()),
            ("Internal_EnumUILanguages", Internal_EnumUILanguages as *const ()),
        ];
        for (name, address) in handlers {
            assert_eq!(crate::lookup("kernelbase.dll", name), Some(address));
        }
        unsafe {
            assert_eq!(Internal_EnumLanguageGroupLocales(0, 1, 0, 0, TRUE), FALSE);
            assert_eq!(Internal_EnumSystemCodePages(0, 0, TRUE), FALSE);
            assert_eq!(Internal_EnumSystemLanguageGroups(0, 0, 0, FALSE), FALSE);
            assert_eq!(Internal_EnumUILanguages(0, 0, 0, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut output = String::new();
            let param = std::ptr::addr_of_mut!(output) as isize;
            assert_eq!(Internal_EnumUILanguages(record as *const () as usize, 0, param, FALSE), TRUE);
            assert_eq!(output.len(), 4);
            assert!(u16::from_str_radix(&output, 16).is_ok());
        }
    }

    #[test]
    fn shared_utility_entries_preserve_providers_and_buffer_contracts() {
        for (provider, name) in [
            ("shlwapi.dll", "PathFindFileNameW"),
            ("shlwapi.dll", "StrToIntExW"),
            ("shlwapi.dll", "PathIsValidCharW"),
            ("shlwapi.dll", "SHRegCloseUSKey"),
            ("shlwapi.dll", "SHLoadIndirectString"),
            ("shlwapi.dll", "IsInternetESCEnabled"),
            ("shlwapi.dll", "UrlCanonicalizeA"),
            ("user32.dll", "CharUpperW"),
            ("user32.dll", "LoadStringA"),
            ("version.dll", "VerQueryValueW"),
            ("advapi32.dll", "InitializeSecurityDescriptor"),
            ("advapi32.dll", "AccessCheck"),
            ("advapi32.dll", "AccessCheckByType"),
            ("advapi32.dll", "CheckTokenMembership"),
            ("advapi32.dll", "GetTokenInformation"),
            ("advapi32.dll", "PrivilegeCheck"),
            ("advapi32.dll", "RegOpenKeyExW"),
            ("advapi32.dll", "InitializeAcl"),
            ("advapi32.dll", "PerfStartProvider"),
            ("advapi32.dll", "GetPrivateObjectSecurity"),
            ("advapi32.dll", "CreatePrivateObjectSecurityWithMultipleInheritance"),
            ("advapi32.dll", "DestroyPrivateObjectSecurity"),
            ("advapi32.dll", "SetPrivateObjectSecurityEx"),
            ("advapi32.dll", "ConvertToAutoInheritPrivateObjectSecurity"),
            ("advapi32.dll", "IsTokenRestricted"),
            ("advapi32.dll", "EventEnabled"),
            ("advapi32.dll", "EventWriteString"),
        ] {
            let expected = crate::lookup(provider, name).unwrap();
            assert_eq!(crate::lookup("kernelbase.dll", name), Some(expected), "{name}");
        }
        unsafe {
            let mut buf = [0xccu8; 40];
            let text = buf.as_mut_ptr().add(1).cast::<u16>();
            let path = crate::strings::to_wide_z("C:\\tmp\\0x2a");
            for (i, unit) in path.into_iter().enumerate() {
                text.add(i).write_unaligned(unit);
            }
            let leaf = PathFindFileNameW(text);
            assert_eq!(leaf, text.add(7));
            let output = buf.as_mut_ptr().add(31).cast::<i32>();
            assert_eq!(StrToIntExW(leaf, 1, output), TRUE);
            assert_eq!(output.read_unaligned(), 42);
            assert_eq!(StrToIntExW(text, 1, output), FALSE);
            assert_eq!((buf[30], buf[35]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn query_process_token_type_preserves_unaligned_buffers() {
        let query: unsafe extern "win64" fn(
            HANDLE, u32, *mut u8, u32, *mut u32,
        ) -> BOOL = GetTokenInformation;
        unsafe {
            let process_token = -4isize as HANDLE;
            let mut bytes = [0xccu8; 12];
            let out = bytes.as_mut_ptr().add(1);
            let length = bytes.as_mut_ptr().add(7).cast::<u32>();
            assert_eq!(query(process_token, 8, out, 3, length), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(length.read_unaligned(), 4);
            assert_eq!(&bytes[..7], &[0xcc; 7]);
            assert_eq!(query(process_token, 8, out, 4, length), TRUE);
            assert_eq!(out.cast::<u32>().read_unaligned(), 1); // TokenPrimary
            assert_eq!(length.read_unaligned(), 4);
            assert_eq!((bytes[0], bytes[5], bytes[6], bytes[11]), (0xcc, 0xcc, 0xcc, 0xcc));
        }
    }

    #[test]
    fn classic_trace_registration_uses_nt_provider_storage() {
        for (symbol, nt) in [
            ("GetTraceEnableFlags", "EtwGetTraceEnableFlags"),
            ("GetTraceEnableLevel", "EtwGetTraceEnableLevel"),
            ("GetTraceLoggerHandle", "EtwGetTraceLoggerHandle"),
            ("RegisterTraceGuidsW", "EtwRegisterTraceGuidsW"),
            ("TraceEvent", "EtwLogTraceEvent"),
            ("TraceMessage", "EtwTraceMessage"),
            ("TraceMessageVa", "EtwTraceMessageVa"),
            ("UnregisterTraceGuids", "EtwUnregisterTraceGuids"),
        ] {
            assert_eq!(crate::lookup("kernelbase.dll", symbol), Some(crate::lookup("ntdll.dll", nt).unwrap()));
        }
        use std::ffi::c_void;
        unsafe extern "win64" fn request(_: u32, _: *mut c_void, _: *mut u32, _: *mut c_void) -> u32 {
            0
        }
        unsafe {
            let message: unsafe extern "win64" fn(u64, u32, *const u8, u16, *const u8) -> u32 =
                TraceMessageVa;
            assert_eq!(message(0, 0, std::ptr::null(), 1, std::ptr::null()), err::ERROR_INVALID_HANDLE);
            let mut registration = [0xa5u8; 10];
            let control = [0x5bu8; 16];
            let slot = registration.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(RegisterTraceGuidsW(
                request as *const () as *const c_void, null_mut(), control.as_ptr(), 0,
                null_mut(), std::ptr::null(), std::ptr::null(), slot,
            ), 0);
            let handle = slot.read_unaligned();
            assert_ne!(handle, 0);
            assert_eq!(crate::ntdll::EtwUnregisterTraceGuids(handle), 0);
            assert_eq!(UnregisterTraceGuids(handle), err::ERROR_INVALID_PARAMETER);
            assert_eq!((registration[0], registration[9]), (0xa5, 0xa5));
            assert_eq!(GetTraceLoggerHandle(std::ptr::null()), u64::MAX);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn provider_registration_and_teardown_are_shared_by_nt_and_win32() {
        let mut provider = [0x11u8; 16];
        provider[0] = 0x47;
        let mut handle = [0xccu8; 10];
        unsafe {
            let output = handle.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(
                EventRegister(provider.as_ptr().cast(), std::ptr::null(), null_mut(), output),
                0
            );
            let id = output.read_unaligned();
            assert_ne!(id, 0);
            assert_eq!(crate::advapi32::EventUnregister(id), 0);
            assert_eq!(EventUnregister(id), err::ERROR_INVALID_HANDLE);
            assert_eq!((handle[0], handle[9]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn character_class_exports_use_the_same_ctype1_data_as_user32() {
        type Classify = unsafe extern "win64" fn(u16) -> BOOL;
        let cases: [(&str, Classify, u16, u16); 5] = [
            ("IsCharBlankW", IsCharBlankW, 9, 10),
            ("IsCharCntrlW", IsCharCntrlW, 0, 32),
            ("IsCharDigitW", IsCharDigitW, 0x39, 0x41),
            ("IsCharPunctW", IsCharPunctW, 0x21, 32),
            ("IsCharXDigitW", IsCharXDigitW, 0x46, 0x47),
        ];
        unsafe {
            for (name, class, yes, no) in cases {
                assert_eq!(crate::lookup("kernelbase.dll", name), Some(class as *const ()));
                assert_eq!(class(yes), TRUE, "{name}");
                assert_eq!(class(no), FALSE, "{name}");
                assert_eq!(class(0xd800), FALSE, "{name}");
            }
            let mut packed = [0xccu8; 8];
            let text = packed.as_mut_ptr().add(1).cast::<u16>();
            text.write_unaligned(0x0061);
            text.add(1).write_unaligned(0);
            assert_eq!(CharUpperW(text), text);
            assert_eq!(text.read_unaligned(), 0x0041);
            assert_eq!(CharNextW(text), text.add(1));
            assert_eq!((packed[0], packed[5]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn comparison_checks_object_identity_and_rejects_stale_handles() {
        unsafe {
            let function: unsafe extern "win64" fn(HANDLE, HANDLE) -> BOOL = CompareObjectHandles;
            assert_eq!(
                crate::lookup("kernelbase.dll", "CompareObjectHandles"),
                Some(function as *const ())
            );
            let a = handles::insert(Arc::new(handles::Event::new(false, false, None)));
            let b = handles::insert(Arc::new(handles::Event::new(false, false, None)));
            for original in [CURRENT_PROCESS, CURRENT_THREAD, a] {
                let mut duplicate = null_mut();
                assert_eq!(
                    DuplicateHandle(
                        CURRENT_PROCESS, original, CURRENT_PROCESS, &mut duplicate, 0, FALSE, 2
                    ),
                    TRUE
                );
                crate::teb::set_last_error(999);
                assert_eq!(function(original, original), TRUE);
                assert_eq!(function(duplicate, original), TRUE);
                assert_eq!(crate::teb::last_error(), 999);
                assert!(handles::close(duplicate));
                assert_eq!(function(original, duplicate), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            }
            for (x, y) in [(a, b), (CURRENT_PROCESS, CURRENT_THREAD)] {
                assert_eq!(function(x, y), FALSE);
                assert_eq!(crate::teb::last_error(), 1656); // ERROR_NOT_SAME_OBJECT
            }
            assert_eq!(function(null_mut(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert!(handles::close(a));
            assert!(handles::close(b));
        }
    }

    #[test]
    fn restricted_mapping_grants_keep_the_section_identity() {
        use crate::kernel32::file::CreateFileMappingW;
        use crate::types::INVALID_HANDLE_VALUE;

        unsafe {
            let mapping = CreateFileMappingW(
                INVALID_HANDLE_VALUE, null_mut(), 4, 0, 4096, std::ptr::null(),
            );
            assert!(!mapping.is_null());
            let mut read_only = null_mut();
            assert_eq!(
                DuplicateHandle(
                    CURRENT_PROCESS, mapping, CURRENT_PROCESS, &mut read_only, 4, FALSE, 0
                ),
                TRUE
            );
            assert_eq!(CompareObjectHandles(mapping, read_only), TRUE);
            assert!(handles::close(read_only));
            assert!(handles::close(mapping));
        }
    }

    #[test]
    fn extra_local_kernelbase_exports_are_registered_and_share_priv_copy() {
        for (name, ptr) in [
            ("PrivCopyFileExW", PrivCopyFileExW as *const ()),
            (
                "IsValidRelativeSecurityDescriptor",
                IsValidRelativeSecurityDescriptor as *const (),
            ),
            ("MakeAbsoluteSD2", MakeAbsoluteSD2 as *const ()),
            (
                "AccessCheckByTypeResultList",
                AccessCheckByTypeResultList as *const (),
            ),
            (
                "AccessCheckByTypeAndAuditAlarmW",
                AccessCheckByTypeAndAuditAlarmW as *const (),
            ),
            (
                "AccessCheckByTypeResultListAndAuditAlarmW",
                AccessCheckByTypeResultListAndAuditAlarmW as *const (),
            ),
            (
                "AccessCheckByTypeResultListAndAuditAlarmByHandleW",
                AccessCheckByTypeResultListAndAuditAlarmByHandleW as *const (),
            ),
            ("GetUILanguageInfo", GetUILanguageInfo as *const ()),
            ("LoadStringBaseExW", LoadStringBaseExW as *const ()),
            ("LoadStringByReference", LoadStringByReference as *const ()),
            ("GetNamedPipeAttribute", GetNamedPipeAttribute as *const ()),
        ] {
            assert_eq!(crate::lookup("kernelbase.dll", name), Some(ptr), "{name}");
        }
        assert_eq!(
            crate::lookup("kernel32.dll", "PrivCopyFileExW"),
            crate::lookup("kernelbase.dll", "PrivCopyFileExW")
        );
    }
}
