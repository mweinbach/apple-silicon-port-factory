//! ntdll.dll: the subset used via direct imports or `GetProcAddress`.
//! NT and kernel32 share the Win64 exception and unwind entry points in
//! [`crate::unwind`], including the context-capturing assembly thunks.

use crate::heap;
use crate::strings::*;
use crate::teb;
use crate::types::*;
use std::ffi::c_void;

#[path = "ntdll/atom.rs"]
mod atom;
// @exports RtlAddAtomToAtomTable RtlCreateAtomTable RtlDeleteAtomFromAtomTable RtlDestroyAtomTable
// @exports RtlEmptyAtomTable RtlLookupAtomInAtomTable RtlPinAtomInAtomTable RtlQueryAtomInAtomTable
pub use self::atom::{
    RtlAddAtomToAtomTable, RtlCreateAtomTable, RtlDeleteAtomFromAtomTable, RtlDestroyAtomTable,
    RtlEmptyAtomTable, RtlLookupAtomInAtomTable, RtlPinAtomInAtomTable, RtlQueryAtomInAtomTable,
};

#[path = "ntdll/balanced.rs"]
mod balanced;
// @exports RtlDeleteElementGenericTableAvl RtlEnumerateGenericTableWithoutSplayingAvl
// @exports RtlInitializeGenericTableAvl RtlInsertElementGenericTableAvl
// @exports RtlLookupElementGenericTableAvl RtlNumberGenericTableElementsAvl RtlRbInsertNodeEx
// @exports RtlRbRemoveNode
pub use self::balanced::{
    RtlDeleteElementGenericTableAvl, RtlEnumerateGenericTableWithoutSplayingAvl,
    RtlInitializeGenericTableAvl, RtlInsertElementGenericTableAvl, RtlLookupElementGenericTableAvl,
    RtlNumberGenericTableElementsAvl, RtlRbInsertNodeEx, RtlRbRemoveNode,
};

#[path = "ntdll/bitmap.rs"]
mod bitmap;
// @exports RtlInitializeBitMap RtlSetAllBits RtlClearAllBits RtlSetBits RtlClearBits RtlAreBitsSet
// @exports RtlAreBitsClear RtlNumberOfSetBits RtlNumberOfClearBits RtlFindLeastSignificantBit
// @exports RtlFindMostSignificantBit RtlFindSetBits RtlFindClearBits RtlFindSetBitsAndClear
// @exports RtlFindClearBitsAndSet RtlFindNextForwardRunSet RtlFindNextForwardRunClear
// @exports RtlFindLastBackwardRunSet RtlFindLastBackwardRunClear RtlFindSetRuns RtlFindClearRuns
// @exports RtlFindLongestRunSet RtlFindLongestRunClear
pub use self::bitmap::{
    RtlAreBitsClear, RtlAreBitsSet, RtlBitmap, RtlBitmapRun, RtlClearAllBits, RtlClearBits,
    RtlFindClearBits, RtlFindClearBitsAndSet, RtlFindClearRuns, RtlFindLastBackwardRunClear,
    RtlFindLastBackwardRunSet, RtlFindLeastSignificantBit, RtlFindLongestRunClear, RtlFindLongestRunSet,
    RtlFindMostSignificantBit, RtlFindNextForwardRunClear, RtlFindNextForwardRunSet, RtlFindSetBits,
    RtlFindSetBitsAndClear, RtlFindSetRuns, RtlInitializeBitMap, RtlNumberOfClearBits, RtlNumberOfSetBits,
    RtlSetAllBits, RtlSetBits,
};

#[path = "ntdll/codepage.rs"]
mod codepage;
// @exports RtlAnsiCharToUnicodeChar RtlAnsiStringToUnicodeSize RtlAnsiStringToUnicodeString
// @exports RtlEqualComputerName RtlEqualDomainName RtlMultiByteToUnicodeN RtlMultiByteToUnicodeSize
// @exports RtlOemStringToUnicodeSize RtlOemStringToUnicodeString RtlOemToUnicodeN RtlUTF8ToUnicodeN
// @exports RtlUnicodeStringToAnsiSize RtlUnicodeStringToAnsiString RtlUnicodeStringToOemSize
// @exports RtlUnicodeStringToOemString RtlUnicodeToMultiByteN RtlUnicodeToMultiByteSize
// @exports RtlUnicodeToOemN RtlUnicodeToUTF8N RtlUpcaseUnicodeStringToAnsiString
// @exports RtlUpcaseUnicodeStringToCountedOemString RtlUpcaseUnicodeStringToOemString
// @exports RtlUpcaseUnicodeToMultiByteN RtlUpcaseUnicodeToOemN RtlxAnsiStringToUnicodeSize
// @exports RtlxOemStringToUnicodeSize RtlxUnicodeStringToAnsiSize RtlxUnicodeStringToOemSize
pub use self::codepage::{
    RtlAnsiCharToUnicodeChar, RtlAnsiStringToUnicodeSize, RtlAnsiStringToUnicodeString,
    RtlEqualComputerName, RtlEqualDomainName, RtlMultiByteToUnicodeN, RtlMultiByteToUnicodeSize,
    RtlOemStringToUnicodeSize, RtlOemStringToUnicodeString, RtlOemToUnicodeN, RtlUTF8ToUnicodeN,
    RtlUnicodeStringToAnsiSize, RtlUnicodeStringToAnsiString, RtlUnicodeStringToOemSize,
    RtlUnicodeStringToOemString, RtlUnicodeToMultiByteN, RtlUnicodeToMultiByteSize, RtlUnicodeToOemN,
    RtlUnicodeToUTF8N, RtlUpcaseUnicodeStringToAnsiString, RtlUpcaseUnicodeStringToCountedOemString,
    RtlUpcaseUnicodeStringToOemString, RtlUpcaseUnicodeToMultiByteN, RtlUpcaseUnicodeToOemN,
    RtlxAnsiStringToUnicodeSize, RtlxOemStringToUnicodeSize, RtlxUnicodeStringToAnsiSize,
    RtlxUnicodeStringToOemSize,
};

#[path = "ntdll/compression.rs"]
mod compression;
// @exports RtlCompressBuffer RtlDecompressBuffer RtlDecompressFragment
// @exports RtlGetCompressionWorkSpaceSize
pub use self::compression::{
    RtlCompressBuffer, RtlDecompressBuffer, RtlDecompressFragment, RtlGetCompressionWorkSpaceSize,
};

#[path = "ntdll/context.rs"]
mod context;
// @exports RtlCopyContext RtlCopyExtendedContext RtlGetEnabledExtendedFeatures
// @exports RtlGetExtendedContextLength RtlGetExtendedContextLength2 RtlGetExtendedFeaturesMask
// @exports RtlInitializeContext RtlInitializeExtendedContext RtlInitializeExtendedContext2
// @exports RtlLocateExtendedFeature RtlLocateExtendedFeature2 RtlLocateLegacyContext
// @exports RtlSetExtendedFeaturesMask RtlWow64GetCpuAreaInfo
pub use self::context::{
    RtlCopyContext, RtlCopyExtendedContext, RtlGetEnabledExtendedFeatures,
    RtlGetExtendedContextLength, RtlGetExtendedContextLength2, RtlGetExtendedFeaturesMask,
    RtlInitializeContext, RtlInitializeExtendedContext, RtlInitializeExtendedContext2,
    RtlLocateExtendedFeature, RtlLocateExtendedFeature2, RtlLocateLegacyContext,
    RtlSetExtendedFeaturesMask, RtlWow64GetCpuAreaInfo,
};

#[path = "ntdll/counted_cp.rs"]
mod counted_cp;
// @exports RtlConsoleMultiByteToUnicodeN RtlUnicodeStringToCountedOemString
pub use self::counted_cp::{
    RtlConsoleMultiByteToUnicodeN, RtlUnicodeStringToCountedOemString,
};

#[path = "ntdll/crt_format.rs"]
mod crt_format;
// @exports _snprintf _snprintf_s _snwprintf _snwprintf_s _swprintf _vscprintf _vscwprintf _vsnprintf
// @exports _vsnprintf_s _vsnwprintf _vsnwprintf_s _vswprintf sprintf sprintf_s sscanf swprintf
// @exports swprintf_s vsprintf vsprintf_s vswprintf_s
pub use self::crt_format::{
    _snprintf, _snprintf_s, _snwprintf, _snwprintf_s, _swprintf, _vscprintf, _vscwprintf, _vsnprintf,
    _vsnprintf_s, _vsnwprintf, _vsnwprintf_s, _vswprintf, sprintf, sprintf_s, sscanf, swprintf,
    swprintf_s, vsprintf, vsprintf_s, vswprintf_s,
};

#[path = "ntdll/crt_number.rs"]
mod crt_number;
// @exports _atoi64 _errno _i64toa _i64toa_s _i64tow _i64tow_s _itoa _itoa_s _itow _itow_s _ltoa
// @exports _ltoa_s _ltow _ltow_s _ui64toa _ui64toa_s _ui64tow _ui64tow_s _ultoa _ultoa_s _ultow
// @exports _ultow_s _wcstoi64 _wcstoui64 _wtoi _wtoi64 _wtol abs atan atan2 atoi atol ceil cos fabs
// @exports floor labs log pow sin sqrt strtol strtoul tan wcstol wcstoul
pub use self::crt_number::{
    _atoi64, _errno, _i64toa, _i64toa_s, _i64tow, _i64tow_s, _itoa, _itoa_s, _itow, _itow_s, _ltoa,
    _ltoa_s, _ltow, _ltow_s, _ui64toa, _ui64toa_s, _ui64tow, _ui64tow_s, _ultoa, _ultoa_s, _ultow,
    _ultow_s, _wcstoi64, _wcstoui64, _wtoi, _wtoi64, _wtol, abs, atan, atan2, atoi, atol, ceil, cos,
    fabs, floor, labs, log, pow, sin, sqrt, strtol, strtoul, tan, wcstol, wcstoul,
};

#[path = "ntdll/crt_text.rs"]
mod crt_text;
// @exports __isascii __iscsym __iscsymf __toascii _memccpy _memicmp _strcmpi _stricmp _strlwr
// @exports _strlwr_s _strnicmp _strupr _strupr_s _tolower _toupper _wcsicmp _wcslwr _wcslwr_s
// @exports _wcsnicmp _wcsupr _wcsupr_s isalnum isalpha iscntrl isdigit isgraph islower isprint
// @exports ispunct isspace isupper iswalnum iswalpha iswascii iswctype iswdigit iswgraph iswlower
// @exports iswprint iswspace iswxdigit isxdigit memchr memcpy memcpy_s memmove memmove_s strcat
// @exports strcat_s strchr strcmp strcpy strcpy_s strcspn strlen strncat strncat_s strncmp strncpy
// @exports strncpy_s strnlen strpbrk strrchr strspn strstr strtok_s tolower toupper towlower
// @exports towupper wcscat wcscat_s wcschr wcscmp wcscpy wcscpy_s wcscspn wcslen wcsncat_s wcsncmp
// @exports wcsncpy wcsncpy_s wcsnlen wcspbrk wcsrchr wcsspn wcsstr wcstok wcstok_s wcstombs mbstowcs
pub use self::crt_text::{
    __isascii, __iscsym, __iscsymf, __toascii, _memccpy, _memicmp, _strcmpi, _stricmp, _strlwr,
    _strlwr_s, _strnicmp, _strupr, _strupr_s, _tolower, _toupper, _wcsicmp, _wcslwr, _wcslwr_s,
    _wcsnicmp, _wcsupr, _wcsupr_s, isalnum, isalpha, iscntrl, isdigit, isgraph, islower, isprint,
    ispunct, isspace, isupper, iswalnum, iswalpha, iswascii, iswctype, iswdigit, iswgraph, iswlower,
    iswprint, iswspace, iswxdigit, isxdigit, memchr, memcpy, memcpy_s, memmove, memmove_s, strcat,
    strcat_s, strchr, strcmp, strcpy, strcpy_s, strcspn, strlen, strncat, strncat_s, strncmp,
    strncpy, strncpy_s, strnlen, strpbrk, strrchr, strspn, strstr, strtok_s, tolower, toupper,
    towlower, towupper, wcscat, wcscat_s, wcschr, wcscmp, wcscpy, wcscpy_s, wcscspn, wcslen,
    wcsncat_s, wcsncmp, wcsncpy, wcsncpy_s, wcsnlen, wcspbrk, wcsrchr, wcsspn, wcsstr, wcstok,
    wcstok_s, wcstombs, mbstowcs,
};

#[path = "ntdll/crt_util.rs"]
mod crt_util;
// @exports _lfind _makepath_s _splitpath _splitpath_s _wmakepath_s _wsplitpath_s bsearch bsearch_s
// @exports qsort qsort_s
pub use self::crt_util::{
    _lfind, _makepath_s, _splitpath, _splitpath_s, _wmakepath_s, _wsplitpath_s, bsearch, bsearch_s,
    qsort, qsort_s,
};

#[path = "ntdll/custom_cp.rs"]
mod custom_cp;
// @exports RtlCustomCPToUnicodeN RtlInitCodePageTable RtlInitNlsTables RtlUnicodeToCustomCPN
// @exports RtlUpcaseUnicodeToCustomCPN
pub use self::custom_cp::{
    CpTableInfo, NlsTableInfo, RtlCustomCPToUnicodeN, RtlInitCodePageTable, RtlInitNlsTables,
    RtlUnicodeToCustomCPN, RtlUpcaseUnicodeToCustomCPN,
};

#[path = "ntdll/debug_print.rs"]
mod debug_print;
// @exports NtSetDebugFilterState DbgPrint DbgPrintEx vDbgPrintEx vDbgPrintExWithPrefix RtlDebugPrintTimes
pub use self::debug_print::{
    NtSetDebugFilterState, RtlDebugPrintTimes,
    DbgPrint, DbgPrintEx, vDbgPrintEx, vDbgPrintExWithPrefix,
};

#[path = "ntdll/descriptor.rs"]
mod descriptor;
// @exports RtlAbsoluteToSelfRelativeSD RtlConvertToAutoInheritSecurityObject
// @exports RtlCopySecurityDescriptor RtlCreateSecurityDescriptor RtlDeleteSecurityObject
// @exports RtlGetControlSecurityDescriptor RtlGetDaclSecurityDescriptor
// @exports RtlGetGroupSecurityDescriptor RtlGetOwnerSecurityDescriptor RtlGetSaclSecurityDescriptor
// @exports RtlLengthSecurityDescriptor RtlMakeSelfRelativeSD RtlNewInstanceSecurityObject
// @exports RtlNewSecurityObject RtlNewSecurityObjectEx RtlNewSecurityObjectWithMultipleInheritance
// @exports RtlQuerySecurityObject RtlSelfRelativeToAbsoluteSD RtlSetControlSecurityDescriptor
// @exports RtlSetDaclSecurityDescriptor RtlSetGroupSecurityDescriptor RtlSetOwnerSecurityDescriptor
// @exports RtlSetSaclSecurityDescriptor RtlSetSecurityObject RtlValidRelativeSecurityDescriptor
// @exports RtlValidSecurityDescriptor
pub use self::descriptor::{
    RtlAbsoluteToSelfRelativeSD, RtlConvertToAutoInheritSecurityObject, RtlCopySecurityDescriptor,
    RtlCreateSecurityDescriptor, RtlDeleteSecurityObject, RtlGetControlSecurityDescriptor,
    RtlGetDaclSecurityDescriptor, RtlGetGroupSecurityDescriptor, RtlGetOwnerSecurityDescriptor,
    RtlGetSaclSecurityDescriptor, RtlLengthSecurityDescriptor, RtlMakeSelfRelativeSD,
    RtlNewInstanceSecurityObject, RtlNewSecurityObject, RtlNewSecurityObjectEx,
    RtlNewSecurityObjectWithMultipleInheritance, RtlQuerySecurityObject,
    RtlSelfRelativeToAbsoluteSD, RtlSetControlSecurityDescriptor, RtlSetDaclSecurityDescriptor,
    RtlSetGroupSecurityDescriptor, RtlSetOwnerSecurityDescriptor, RtlSetSaclSecurityDescriptor,
    RtlSetSecurityObject, RtlValidRelativeSecurityDescriptor, RtlValidSecurityDescriptor,
};

#[path = "ntdll/digests.rs"]
mod digests;
// @exports A_SHAFinal A_SHAInit A_SHAUpdate MD4Final MD4Init MD4Update MD5Final MD5Init MD5Update
pub use self::digests::{
    A_SHAFinal, A_SHAInit, A_SHAUpdate, MD4Final, MD4Init, MD4Update, MD5Final, MD5Init, MD5Update,
};

#[path = "ntdll/environment.rs"]
mod environment;
// @exports RtlCreateEnvironment RtlDestroyEnvironment RtlQueryEnvironmentVariable RtlQueryEnvironmentVariable_U
// @exports RtlSetCurrentEnvironment RtlSetEnvironmentVariable RtlExpandEnvironmentStrings RtlExpandEnvironmentStrings_U
pub use self::environment::{
    RtlCreateEnvironment, RtlDestroyEnvironment, RtlExpandEnvironmentStrings, RtlExpandEnvironmentStrings_U,
    RtlQueryEnvironmentVariable, RtlQueryEnvironmentVariable_U, RtlSetCurrentEnvironment, RtlSetEnvironmentVariable,
};

#[path = "ntdll/format_message.rs"]
mod format_message;
// @exports RtlFormatMessage RtlFormatMessageEx
pub use self::format_message::{
    RtlFormatMessage, RtlFormatMessageEx,
};

#[path = "ntdll/frames.rs"]
mod frames;
pub(crate) use self::frames::guest_backtrace;
// @exports RtlGetCallersAddress RtlWalkFrameChain
pub use self::frames::{
    RtlGetCallersAddress, RtlWalkFrameChain,
};

#[path = "ntdll/global_atoms.rs"]
mod global_atoms;
// @exports NtAddAtom NtDeleteAtom NtFindAtom NtQueryInformationAtom
pub use self::global_atoms::{
    NtAddAtom, NtDeleteAtom, NtFindAtom, NtQueryInformationAtom,
};

#[path = "ntdll/handle_table.rs"]
mod handle_table;
// @exports RtlAllocateHandle RtlDestroyHandleTable RtlFreeHandle RtlInitializeHandleTable
// @exports RtlIsValidHandle RtlIsValidIndexHandle
pub use self::handle_table::{
    RtlAllocateHandle, RtlDestroyHandleTable, RtlFreeHandle, RtlInitializeHandleTable,
    RtlIsValidHandle, RtlIsValidIndexHandle,
};

#[path = "ntdll/images.rs"]
mod images;
// @exports RtlAddressInSectionTable RtlImageDirectoryEntryToData RtlImageNtHeader
// @exports RtlImageRvaToSection RtlImageRvaToVa
pub use self::images::{
    RtlAddressInSectionTable, RtlImageDirectoryEntryToData, RtlImageNtHeader, RtlImageRvaToSection,
    RtlImageRvaToVa,
};

#[path = "ntdll/io_files.rs"]
mod io_files;
// @exports NtDeleteFile NtLockFile NtQueryEaFile NtSetEaFile NtSetVolumeInformationFile
// @exports NtUnlockFile
pub use self::io_files::{
    NtDeleteFile, NtLockFile, NtQueryEaFile, NtSetEaFile, NtSetVolumeInformationFile, NtUnlockFile,
};

#[path = "ntdll/io_cancel.rs"]
mod io_cancel;
// @exports NtCancelIoFile NtCancelIoFileEx NtCancelSynchronousIoFile
// @exports NtNotifyChangeDirectoryFile
pub use self::io_cancel::{
    NtCancelIoFile, NtCancelIoFileEx, NtCancelSynchronousIoFile, NtNotifyChangeDirectoryFile,
};

#[path = "ntdll/io_pipe.rs"]
mod io_pipe;
// @exports NtCreateMailslotFile NtCreateNamedPipeFile NtFsControlFile
pub use self::io_pipe::{
    NtCreateMailslotFile, NtCreateNamedPipeFile, NtFsControlFile,
};

#[path = "ntdll/user_process.rs"]
pub(crate) mod user_process;
#[path = "ntdll/passive582.rs"]
pub(crate) mod passive582;
// @exports NtCreateProcessEx
pub use self::passive582::NtCreateProcessEx;
// @exports NtCreateUserProcess NtGetNextProcess NtResumeProcess NtSuspendProcess
// @exports RtlCreateUserProcess
pub use self::user_process::{
    NtCreateUserProcess, NtGetNextProcess, NtResumeProcess, NtSuspendProcess, RtlCreateUserProcess,
};

#[path = "ntdll/csr.rs"]
mod csr;
// @exports CsrClientCallServer
pub use self::csr::CsrClientCallServer;

#[path = "ntdll/extra_local.rs"]
mod extra_local;
// @exports CsrAllocateCaptureBuffer CsrAllocateCapturePointer CsrAllocateMessagePointer
// @exports CsrCaptureMessageBuffer CsrCaptureMessageString CsrCaptureTimeout CsrFreeCaptureBuffer
// @exports CsrProbeForRead CsrProbeForWrite RtlRunDecodeUnicodeString RtlRunEncodeUnicodeString
// @exports RtlValidateProcessHeaps
pub use self::extra_local::{
    CsrAllocateCaptureBuffer, CsrAllocateCapturePointer, CsrAllocateMessagePointer,
    CsrCaptureMessageBuffer, CsrCaptureMessageString, CsrCaptureTimeout, CsrFreeCaptureBuffer,
    CsrProbeForRead, CsrProbeForWrite, RtlRunDecodeUnicodeString, RtlRunEncodeUnicodeString,
    RtlValidateProcessHeaps,
};

#[path = "ntdll/range_list.rs"]
mod range_list;
// @exports RtlDeleteOwnersRanges RtlDeleteRange RtlFindRange
pub use self::range_list::{RtlDeleteOwnersRanges, RtlDeleteRange, RtlFindRange};

#[path = "ntdll/property_sets.rs"]
mod property_sets;
// @exports RtlClosePropertySet RtlCreatePropertySet RtlEnumerateProperties RtlFlushPropertySet
// @exports RtlQueryProperties RtlQueryPropertyNames RtlQueryPropertySet RtlSetProperties
// @exports RtlSetPropertyNames RtlSetPropertySetClassId
pub use self::property_sets::{
    RtlClosePropertySet, RtlCreatePropertySet, RtlEnumerateProperties, RtlFlushPropertySet,
    RtlQueryProperties, RtlQueryPropertyNames, RtlQueryPropertySet, RtlSetProperties,
    RtlSetPropertyNames, RtlSetPropertySetClassId,
};

#[path = "ntdll/property_names.rs"]
mod property_names;
// @exports RtlGuidToPropertySetName RtlPropertySetNameToGuid
pub use self::property_names::{RtlGuidToPropertySetName, RtlPropertySetNameToGuid};

#[path = "ntdll/mem_stream.rs"]
mod mem_stream;
// @exports RtlFinalReleaseOutOfProcessMemoryStream RtlQueryInterfaceMemoryStream
// @exports RtlReadMemoryStream RtlReadOutOfProcessMemoryStream RtlReleaseMemoryStream
pub use self::mem_stream::{
    RtlFinalReleaseOutOfProcessMemoryStream, RtlQueryInterfaceMemoryStream, RtlReadMemoryStream,
    RtlReadOutOfProcessMemoryStream, RtlReleaseMemoryStream,
};

#[path = "ntdll/rtl_heap_ext.rs"]
pub(crate) mod rtl_heap_ext;
// @exports RtlCreateTagHeap RtlQueryTagHeap RtlUsageHeap RtlZeroHeap
pub use self::rtl_heap_ext::{RtlCreateTagHeap, RtlQueryTagHeap, RtlUsageHeap, RtlZeroHeap};

#[path = "ntdll/ui_list.rs"]
mod ui_list;
// @exports RtlConvertUiListToApiList
pub use self::ui_list::RtlConvertUiListToApiList;

#[path = "ntdll/rxact.rs"]
mod rxact;
// @exports RtlAbortRXact RtlAddActionToRXact RtlAddAttributeActionToRXact RtlApplyRXact
// @exports RtlApplyRXactNoFlush RtlInitializeRXact RtlStartRXact
pub use self::rxact::{
    RtlAbortRXact, RtlAddActionToRXact, RtlAddAttributeActionToRXact, RtlApplyRXact,
    RtlApplyRXactNoFlush, RtlInitializeRXact, RtlStartRXact,
};

#[path = "ntdll/ldr_checksum.rs"]
mod ldr_checksum;
// @exports LdrVerifyImageMatchesChecksum
pub use self::ldr_checksum::LdrVerifyImageMatchesChecksum;

#[path = "ntdll/security_ext.rs"]
mod security_ext;
// @exports RtlCreateAndSetSD RtlCreateUserSecurityObject RtlNewSecurityGrantedAccess
pub use self::security_ext::{
    RtlCreateAndSetSD, RtlCreateUserSecurityObject, RtlNewSecurityGrantedAccess,
};

#[path = "ntdll/user_thread.rs"]
mod user_thread;
// @exports NtCreateThread RtlCreateUserStack RtlCreateUserThread RtlFreeUserStack
pub use self::user_thread::{
    NtCreateThread, RtlCreateUserStack, RtlCreateUserThread, RtlFreeUserStack,
};

#[path = "ntdll/integer.rs"]
mod integer;
// @exports RtlCharToInteger RtlUnicodeStringToInteger RtlIntegerToChar RtlLargeIntegerToChar
// @exports RtlIntegerToUnicodeString RtlInt64ToUnicodeString RtlComputeCrc32 RtlUniform
pub use self::integer::{
    RtlCharToInteger, RtlComputeCrc32, RtlInt64ToUnicodeString, RtlIntegerToChar, RtlIntegerToUnicodeString,
    RtlLargeIntegerToChar, RtlUnicodeStringToInteger, RtlUniform,
};

#[path = "ntdll/jobs.rs"]
mod jobs;
// @exports NtCreateJobObject NtOpenJobObject NtTerminateJobObject NtAssignProcessToJobObject
// @exports NtSetInformationJobObject NtIsProcessInJob NtQueryInformationJobObject
pub use self::jobs::{
    NtCreateJobObject, NtOpenJobObject, NtTerminateJobObject, NtAssignProcessToJobObject,
    NtSetInformationJobObject, NtIsProcessInJob, NtQueryInformationJobObject,
};

#[path = "ntdll/keyed.rs"]
mod keyed;
pub(crate) use self::keyed::{duplicate_keyed_grant, keyed_identity};
// @exports NtCreateKeyedEvent NtOpenKeyedEvent NtReleaseKeyedEvent NtWaitForKeyedEvent
pub use self::keyed::{
    NtCreateKeyedEvent, NtOpenKeyedEvent, NtReleaseKeyedEvent, NtWaitForKeyedEvent,
};

#[path = "ntdll/loader_info.rs"]
mod loader_info;
pub(crate) use self::loader_info::nul_terminated;
// @exports LdrDisableThreadCalloutsForDll LdrEnumerateLoadedModules
// @exports LdrQueryProcessModuleInformation RtlFindExportedRoutineByName RtlLookupFunctionTable
pub use self::loader_info::{
    LdrDisableThreadCalloutsForDll, LdrEnumerateLoadedModules, LdrQueryProcessModuleInformation,
    RtlFindExportedRoutineByName, RtlLookupFunctionTable,
};

#[path = "ntdll/loader_path.rs"]
mod loader_path;
// @exports LdrAddDllDirectory LdrAddRefDll LdrGetDllDirectory LdrGetDllFullName LdrGetDllHandleEx
// @exports LdrGetDllPath LdrRemoveDllDirectory LdrSetDefaultDllDirectories LdrSetDllDirectory
// @exports RtlGetExePath RtlGetSearchPath RtlReleasePath RtlSetSearchPathMode
pub use self::loader_path::{
    LdrAddDllDirectory, LdrAddRefDll, LdrGetDllDirectory, LdrGetDllFullName, LdrGetDllHandleEx,
    LdrGetDllPath, LdrRemoveDllDirectory, LdrSetDefaultDllDirectories, LdrSetDllDirectory,
    RtlGetExePath, RtlGetSearchPath, RtlReleasePath, RtlSetSearchPathMode,
};

#[path = "ntdll/backtraces.rs"]
mod backtraces;
// @exports RtlQueryProcessBackTraceInformation
pub use self::backtraces::RtlQueryProcessBackTraceInformation;

#[path = "ntdll/module_snapshot.rs"]
mod module_snapshot;
// @exports RtlQueryProcessHeapInformation RtlQueryProcessLockInformation
// @exports RtlCreateQueryDebugBuffer RtlDestroyQueryDebugBuffer RtlQueryProcessDebugInformation
pub use self::module_snapshot::{
    RtlQueryProcessHeapInformation, RtlQueryProcessLockInformation,
    RtlCreateQueryDebugBuffer, RtlDestroyQueryDebugBuffer, RtlQueryProcessDebugInformation,
};

#[path = "ntdll/parameters.rs"]
mod parameters;
// @exports RtlAcquirePebLock RtlCreateProcessParameters RtlCreateProcessParametersEx
// @exports RtlDeNormalizeProcessParams RtlDestroyProcessParameters RtlNormalizeProcessParams
// @exports RtlReleasePebLock
pub use self::parameters::{
    RtlAcquirePebLock, RtlCreateProcessParameters, RtlCreateProcessParametersEx,
    RtlDeNormalizeProcessParams, RtlDestroyProcessParameters, RtlNormalizeProcessParams,
    RtlReleasePebLock,
};

#[path = "ntdll/prefix.rs"]
mod prefix;
// @exports PfxFindPrefix PfxInitialize PfxInsertPrefix PfxRemovePrefix
pub use self::prefix::{
    PfxFindPrefix, PfxInitialize, PfxInsertPrefix, PfxRemovePrefix,
};

#[path = "ntdll/registry.rs"]
mod registry;
// @exports NtEnumerateKey NtOpenKeyEx NtQueryKey RtlCheckRegistryKey RtlpNtEnumerateSubKey
// @exports RtlpNtOpenKey
pub use self::registry::{
    NtEnumerateKey, NtOpenKeyEx, NtQueryKey, RtlCheckRegistryKey, RtlpNtEnumerateSubKey,
    RtlpNtOpenKey,
};

#[path = "ntdll/registry_table.rs"]
mod registry_table;
// @exports RtlQueryRegistryValues RtlQueryRegistryValuesEx
pub use self::registry_table::{
    RtlQueryRegistryValues, RtlQueryRegistryValuesEx,
};

#[path = "ntdll/registry_value.rs"]
mod registry_value;
// @exports NtEnumerateValueKey NtQueryMultipleValueKey NtQueryValueKey RtlpNtQueryValueKey
pub use self::registry_value::{
    NtEnumerateValueKey, NtQueryMultipleValueKey, NtQueryValueKey, RtlpNtQueryValueKey,
};

#[path = "ntdll/relocation.rs"]
mod relocation;
// @exports LdrProcessRelocationBlock
pub use self::relocation::{
    LdrProcessRelocationBlock,
};

#[path = "ntdll/resource.rs"]
mod resource;
// @exports RtlAcquireResourceExclusive RtlAcquireResourceShared RtlConvertExclusiveToShared
// @exports RtlConvertSharedToExclusive RtlDeleteResource RtlDumpResource RtlInitializeResource
// @exports RtlReleaseResource
pub use self::resource::{
    RtlAcquireResourceExclusive, RtlAcquireResourceShared, RtlConvertExclusiveToShared,
    RtlConvertSharedToExclusive, RtlDeleteResource, RtlDumpResource, RtlInitializeResource,
    RtlReleaseResource,
};

#[path = "ntdll/resource_directory.rs"]
mod resource_directory;
#[path = "ntdll/alternate_resources.rs"]
mod alternate_resources;
// @exports LdrFlushAlternateResourceModules LdrLoadAlternateResourceModule LdrUnloadAlternateResourceModule
pub use self::alternate_resources::{
    LdrFlushAlternateResourceModules, LdrLoadAlternateResourceModule, LdrUnloadAlternateResourceModule,
};
pub(crate) use self::resource_directory::{ResourceImage, ResourceKey};
// @exports LdrAccessResource LdrEnumResources LdrFindResourceDirectory_U LdrFindResource_U RtlFindMessage
pub use self::resource_directory::{LdrAccessResource, LdrFindResource_U, RtlFindMessage};
pub use self::resource_directory::{LdrEnumResources, LdrFindResourceDirectory_U};

#[path = "ntdll/rtl_acl.rs"]
mod rtl_acl;
// @exports RtlAddAccessAllowedAce RtlAddAccessAllowedAceEx RtlAddAccessAllowedObjectAce
// @exports RtlAddAccessDeniedAce RtlAddAccessDeniedAceEx RtlAddAccessDeniedObjectAce RtlAddAce
// @exports RtlAddAuditAccessAce RtlAddAuditAccessAceEx RtlAddAuditAccessObjectAce
// @exports RtlAddMandatoryAce RtlAddProcessTrustLabelAce RtlCreateAcl RtlDeleteAce RtlFirstFreeAce
// @exports RtlGetAce RtlQueryInformationAcl RtlSetInformationAcl RtlValidAcl
pub use self::rtl_acl::{
    RtlAddAccessAllowedAce, RtlAddAccessAllowedAceEx, RtlAddAccessAllowedObjectAce,
    RtlAddAccessDeniedAce, RtlAddAccessDeniedAceEx, RtlAddAccessDeniedObjectAce, RtlAddAce,
    RtlAddAuditAccessAce, RtlAddAuditAccessAceEx, RtlAddAuditAccessObjectAce, RtlAddMandatoryAce,
    RtlAddProcessTrustLabelAce, RtlCreateAcl, RtlDeleteAce, RtlFirstFreeAce, RtlGetAce,
    RtlQueryInformationAcl, RtlSetInformationAcl, RtlValidAcl,
};

// @exports NtApphelpCacheControl
pub use crate::kernel32::appcompat_cache::nt::NtApphelpCacheControl;
// @exports RtlExtendHeap RtlProtectHeap
pub use crate::heap::{RtlExtendHeap, RtlProtectHeap};

#[path = "ntdll/rtl_heap.rs"]
mod rtl_heap;
// @exports RtlCompactHeap
// @exports RtlCreateHeap RtlDestroyHeap RtlEnumProcessHeaps RtlGetUserInfoHeap RtlLockHeap
// @exports RtlQueryHeapInformation RtlSetHeapInformation RtlSetUserFlagsHeap RtlSetUserValueHeap
// @exports RtlUnlockHeap RtlValidateHeap RtlWalkHeap
pub use self::rtl_heap::{
    RtlCompactHeap,
    RtlCreateHeap, RtlDestroyHeap, RtlEnumProcessHeaps, RtlGetUserInfoHeap, RtlLockHeap,
    RtlQueryHeapInformation, RtlSetHeapInformation, RtlSetUserFlagsHeap, RtlSetUserValueHeap,
    RtlUnlockHeap, RtlValidateHeap, RtlWalkHeap,
};

#[path = "ntdll/rtl_ip.rs"]
mod rtl_ip;
// @exports RtlIpv4AddressToStringA RtlIpv4AddressToStringExA RtlIpv4AddressToStringExW
// @exports RtlIpv4AddressToStringW RtlIpv4StringToAddressA RtlIpv4StringToAddressExA
// @exports RtlIpv4StringToAddressExW RtlIpv4StringToAddressW RtlIpv6AddressToStringA
// @exports RtlIpv6AddressToStringExA RtlIpv6AddressToStringExW RtlIpv6AddressToStringW
// @exports RtlIpv6StringToAddressA RtlIpv6StringToAddressExA RtlIpv6StringToAddressExW
// @exports RtlIpv6StringToAddressW
pub use self::rtl_ip::{
    RtlIpv4AddressToStringA, RtlIpv4AddressToStringExA, RtlIpv4AddressToStringExW,
    RtlIpv4AddressToStringW, RtlIpv4StringToAddressA, RtlIpv4StringToAddressExA,
    RtlIpv4StringToAddressExW, RtlIpv4StringToAddressW, RtlIpv6AddressToStringA,
    RtlIpv6AddressToStringExA, RtlIpv6AddressToStringExW, RtlIpv6AddressToStringW,
    RtlIpv6StringToAddressA, RtlIpv6StringToAddressExA, RtlIpv6StringToAddressExW,
    RtlIpv6StringToAddressW,
};

#[path = "ntdll/rtl_locale.rs"]
mod rtl_locale;
pub(crate) use self::rtl_locale::resource_language_order;
// @exports RtlGetProcessPreferredUILanguages RtlGetSystemPreferredUILanguages
// @exports RtlGetThreadPreferredUILanguages RtlGetUserPreferredUILanguages RtlIdnToAscii
// @exports RtlIdnToNameprepUnicode RtlIdnToUnicode RtlIsNormalizedString RtlIsValidLocaleName
// @exports RtlLcidToLocaleName RtlLocaleNameToLcid RtlNormalizeString
// @exports RtlSetProcessPreferredUILanguages RtlSetThreadPreferredUILanguages
// @exports RtlpQueryDefaultUILanguage
pub use self::rtl_locale::{
    RtlGetProcessPreferredUILanguages, RtlGetSystemPreferredUILanguages,
    RtlGetThreadPreferredUILanguages, RtlGetUserPreferredUILanguages, RtlIdnToAscii,
    RtlIdnToNameprepUnicode, RtlIdnToUnicode, RtlIsNormalizedString, RtlIsValidLocaleName,
    RtlLcidToLocaleName, RtlLocaleNameToLcid, RtlNormalizeString, RtlSetProcessPreferredUILanguages,
    RtlSetThreadPreferredUILanguages, RtlpQueryDefaultUILanguage,
};

#[path = "ntdll/rtl_path.rs"]
mod rtl_path;
// @exports RtlDosPathNameToNtPathName_U_WithStatus RtlReleaseRelativeName
// @exports RtlDetermineDosPathNameType_U RtlDoesFileExists_U RtlDosPathNameToNtPathName_U
// @exports RtlDosPathNameToRelativeNtPathName_U RtlDosPathNameToRelativeNtPathName_U_WithStatus
// @exports RtlDosSearchPath_U RtlGetCurrentDirectory_U RtlGetFullPathName_U RtlGetFullPathName_UEx
// @exports RtlGetLongestNtPathLength RtlIsDosDeviceName_U RtlIsNameLegalDOS8Dot3
// @exports RtlSetCurrentDirectory_U
pub use self::rtl_path::{
    RtlDosPathNameToNtPathName_U_WithStatus, RtlReleaseRelativeName,
    RtlDetermineDosPathNameType_U, RtlDoesFileExists_U, RtlDosPathNameToNtPathName_U,
    RtlDosPathNameToRelativeNtPathName_U, RtlDosPathNameToRelativeNtPathName_U_WithStatus,
    RtlDosSearchPath_U, RtlGetCurrentDirectory_U, RtlGetFullPathName_U, RtlGetFullPathName_UEx,
    RtlGetLongestNtPathLength, RtlIsDosDeviceName_U, RtlIsNameLegalDOS8Dot3, RtlSetCurrentDirectory_U,
};

#[path = "ntdll/rtl_pool.rs"]
mod rtl_pool;
// @exports RtlCreateTimer RtlCreateTimerQueue RtlDeleteTimer RtlDeleteTimerQueueEx RtlDeregisterWait
// @exports RtlDeregisterWaitEx RtlQueueWorkItem RtlRegisterWait RtlUpdateTimer
pub use self::rtl_pool::{
    RtlCreateTimer, RtlCreateTimerQueue, RtlDeleteTimer, RtlDeleteTimerQueueEx, RtlDeregisterWait,
    RtlDeregisterWaitEx, RtlQueueWorkItem, RtlRegisterWait, RtlUpdateTimer,
};

#[path = "ntdll/rtl_sid.rs"]
mod rtl_sid;
// @exports RtlAllocateAndInitializeSid RtlAreAllAccessesGranted RtlAreAnyAccessesGranted
// @exports RtlConvertSidToUnicodeString RtlCopyLuid RtlCopyLuidAndAttributesArray RtlCopySid
// @exports RtlEqualLuid RtlEqualPrefixSid RtlEqualSid RtlFreeSid RtlIdentifierAuthoritySid
// @exports RtlInitializeSid RtlLengthRequiredSid RtlLengthSid RtlMapGenericMask
// @exports RtlSubAuthorityCountSid RtlSubAuthoritySid RtlValidSid
pub use self::rtl_sid::{
    RtlAllocateAndInitializeSid, RtlAreAllAccessesGranted, RtlAreAnyAccessesGranted,
    RtlConvertSidToUnicodeString, RtlCopyLuid, RtlCopyLuidAndAttributesArray, RtlCopySid,
    RtlEqualLuid, RtlEqualPrefixSid, RtlEqualSid, RtlFreeSid, RtlIdentifierAuthoritySid,
    RtlInitializeSid, RtlLengthRequiredSid, RtlLengthSid, RtlMapGenericMask, RtlSubAuthorityCountSid,
    RtlSubAuthoritySid, RtlValidSid,
};

#[path = "ntdll/rtl_strings.rs"]
mod rtl_strings;
// @exports RtlInitString RtlInitAnsiStringEx RtlInitUnicodeStringEx RtlFreeAnsiString RtlFreeOemString
// @exports RtlCopyString RtlAppendAsciizToString RtlAppendStringToString RtlAppendUnicodeStringToString
// @exports RtlEraseUnicodeString RtlDuplicateUnicodeString RtlCreateUnicodeString
// @exports RtlCreateUnicodeStringFromAsciiz RtlIsTextUnicode
// @exports RtlUpperChar RtlUpperString RtlCompareString RtlEqualString RtlPrefixString
// @exports RtlCompareUnicodeStrings RtlCompareUnicodeString RtlEqualUnicodeString RtlPrefixUnicodeString
// @exports RtlUpcaseUnicodeChar RtlDowncaseUnicodeChar RtlUpcaseUnicodeString RtlDowncaseUnicodeString
// @exports RtlHashUnicodeString RtlGUIDFromString RtlStringFromGUID
// @exports RtlAppendUnicodeToString RtlCopyUnicodeString RtlFindCharInUnicodeString
pub use self::rtl_strings::{
    RtlAppendUnicodeToString, RtlCopyUnicodeString, RtlFindCharInUnicodeString,
    RtlAppendAsciizToString, RtlAppendStringToString, RtlAppendUnicodeStringToString, RtlCompareString,
    RtlCompareUnicodeString, RtlCompareUnicodeStrings, RtlCopyString, RtlCreateUnicodeString,
    RtlCreateUnicodeStringFromAsciiz, RtlDowncaseUnicodeChar, RtlDowncaseUnicodeString,
    RtlDuplicateUnicodeString, RtlEqualString, RtlEqualUnicodeString, RtlEraseUnicodeString,
    RtlFreeAnsiString, RtlFreeOemString, RtlGUIDFromString, RtlHashUnicodeString, RtlInitAnsiStringEx,
    RtlInitString, RtlInitUnicodeStringEx, RtlIsTextUnicode, RtlPrefixString, RtlPrefixUnicodeString,
    RtlStringFromGUID, RtlUpcaseUnicodeChar, RtlUpcaseUnicodeString, RtlUpperChar, RtlUpperString,
};

#[path = "ntdll/rtl_sync.rs"]
mod rtl_sync;
// @exports RtlBarrier RtlDeleteBarrier RtlFirstEntrySList RtlInitBarrier RtlInitializeConditionVariable
// @exports RtlInitializeCriticalSectionEx RtlInitializeSListHead RtlInterlockedFlushSList
// @exports RtlInterlockedPopEntrySList RtlInterlockedPushEntrySList RtlInterlockedPushListSList
// @exports RtlInterlockedPushListSListEx RtlIsCriticalSectionLocked RtlQueryDepthSList
// @exports RtlRunOnceBeginInitialize RtlRunOnceComplete RtlRunOnceExecuteOnce RtlRunOnceInitialize
// @exports RtlSetCriticalSectionSpinCount RtlSleepConditionVariableCS RtlSleepConditionVariableSRW
// @exports RtlTryAcquireSRWLockExclusive RtlTryAcquireSRWLockShared RtlWaitOnAddress RtlWakeAddressAll
// @exports RtlWakeAddressSingle RtlWakeAllConditionVariable RtlWakeConditionVariable
pub use self::rtl_sync::{
    RtlBarrier, RtlDeleteBarrier, RtlFirstEntrySList, RtlInitBarrier, RtlInitializeConditionVariable,
    RtlInitializeCriticalSectionEx, RtlInitializeSListHead, RtlInterlockedFlushSList,
    RtlInterlockedPopEntrySList, RtlInterlockedPushEntrySList, RtlInterlockedPushListSList,
    RtlInterlockedPushListSListEx, RtlIsCriticalSectionLocked, RtlQueryDepthSList,
    RtlRunOnceBeginInitialize, RtlRunOnceComplete, RtlRunOnceExecuteOnce, RtlRunOnceInitialize,
    RtlSetCriticalSectionSpinCount, RtlSleepConditionVariableCS, RtlSleepConditionVariableSRW,
    RtlTryAcquireSRWLockExclusive, RtlTryAcquireSRWLockShared, RtlWaitOnAddress, RtlWakeAddressAll,
    RtlWakeAddressSingle, RtlWakeAllConditionVariable, RtlWakeConditionVariable,
};

#[path = "ntdll/rtl_thread.rs"]
mod rtl_thread;
// @exports RtlDecodePointer RtlDecodeSystemPointer RtlEncodePointer RtlEncodeSystemPointer
// @exports RtlFlsAlloc RtlFlsFree RtlFlsGetValue RtlFlsSetValue RtlGetCurrentProcessorNumberEx
// @exports RtlGetFrame RtlGetLastNtStatus RtlGetNtGlobalFlags RtlGetNtProductType RtlGetProcessHeaps
// @exports RtlGetProductInfo RtlGetThreadErrorMode RtlIsCurrentProcess RtlIsCurrentThread
// @exports RtlPopFrame RtlPushFrame RtlRestoreLastWin32Error
// @exports RtlSetLastWin32ErrorAndNtStatusFromNtStatus RtlSetThreadErrorMode
pub use self::rtl_thread::{
    RtlDecodePointer, RtlDecodeSystemPointer, RtlEncodePointer, RtlEncodeSystemPointer, RtlFlsAlloc,
    RtlFlsFree, RtlFlsGetValue, RtlFlsSetValue, RtlGetCurrentProcessorNumberEx, RtlGetFrame,
    RtlGetLastNtStatus, RtlGetNtGlobalFlags, RtlGetNtProductType, RtlGetProcessHeaps,
    RtlGetProductInfo, RtlGetThreadErrorMode, RtlIsCurrentProcess, RtlIsCurrentThread, RtlPopFrame,
    RtlPushFrame, RtlRestoreLastWin32Error, RtlSetLastWin32ErrorAndNtStatusFromNtStatus,
    RtlSetThreadErrorMode,
};

#[path = "ntdll/rtl_time.rs"]
mod rtl_time;
// @exports NtGetTickCount RtlQueryUnbiasedInterruptTime RtlTimeFieldsToTime RtlTimeToTimeFields
// @exports RtlTimeToElapsedTimeFields RtlTimeToSecondsSince1970 RtlTimeToSecondsSince1980
// @exports RtlSecondsSince1970ToTime RtlSecondsSince1980ToTime RtlGetSystemTimePrecise
// @exports RtlSetTimeZoneInformation
// @exports RtlSystemTimeToLocalTime RtlLocalTimeToSystemTime RtlQueryTimeZoneInformation
// @exports RtlQueryDynamicTimeZoneInformation RtlCutoverTimeToSystemTime
pub use self::rtl_time::{
    RtlCutoverTimeToSystemTime,
    NtGetTickCount, RtlGetSystemTimePrecise, RtlLocalTimeToSystemTime, RtlQueryDynamicTimeZoneInformation,
    RtlSetTimeZoneInformation, RtlQueryTimeZoneInformation, RtlQueryUnbiasedInterruptTime, RtlSecondsSince1970ToTime,
    RtlSecondsSince1980ToTime, RtlSystemTimeToLocalTime, RtlTimeFieldsToTime, RtlTimeToElapsedTimeFields,
    RtlTimeToSecondsSince1970, RtlTimeToSecondsSince1980, RtlTimeToTimeFields, TimeFields,
};

#[path = "ntdll/rtl_tp.rs"]
mod rtl_tp;
// @exports TpAllocCleanupGroup TpAllocIoCompletion TpAllocPool TpAllocTimer TpAllocWait TpAllocWork
// @exports TpCallbackLeaveCriticalSectionOnCompletion TpCallbackMayRunLong
// @exports TpCallbackReleaseMutexOnCompletion TpCallbackReleaseSemaphoreOnCompletion
// @exports TpCallbackSetEventOnCompletion TpCallbackUnloadDllOnCompletion TpCancelAsyncIoOperation
// @exports TpDisassociateCallback TpIsTimerSet TpPostWork TpQueryPoolStackInformation
// @exports TpReleaseCleanupGroup TpReleaseCleanupGroupMembers TpReleaseIoCompletion TpReleasePool
// @exports TpReleaseTimer TpReleaseWait TpReleaseWork TpSetPoolMaxThreads TpSetPoolMinThreads
// @exports TpSetPoolStackInformation TpSetTimer TpSetTimerEx TpSetWait TpSimpleTryPost
// @exports TpStartAsyncIoOperation TpWaitForIoCompletion TpWaitForTimer TpWaitForWait TpWaitForWork
pub use self::rtl_tp::{
    TpAllocCleanupGroup, TpAllocIoCompletion, TpAllocPool, TpAllocTimer, TpAllocWait, TpAllocWork,
    TpCallbackLeaveCriticalSectionOnCompletion, TpCallbackMayRunLong,
    TpCallbackReleaseMutexOnCompletion, TpCallbackReleaseSemaphoreOnCompletion,
    TpCallbackSetEventOnCompletion, TpCallbackUnloadDllOnCompletion, TpCancelAsyncIoOperation,
    TpDisassociateCallback, TpIsTimerSet, TpPostWork, TpQueryPoolStackInformation,
    TpReleaseCleanupGroup, TpReleaseCleanupGroupMembers, TpReleaseIoCompletion, TpReleasePool,
    TpReleaseTimer, TpReleaseWait, TpReleaseWork, TpSetPoolMaxThreads, TpSetPoolMinThreads,
    TpSetPoolStackInformation, TpSetTimer, TpSetTimerEx, TpSetWait, TpSimpleTryPost,
    TpStartAsyncIoOperation, TpWaitForIoCompletion, TpWaitForTimer, TpWaitForWait, TpWaitForWork,
};

#[path = "ntdll/scatter.rs"]
mod scatter;
// @exports NtFlushBuffersFile NtFlushBuffersFileEx NtReadFileScatter NtWriteFileGather
// @exports RtlSetIoCompletionCallback
pub use self::scatter::{
    NtFlushBuffersFile, NtFlushBuffersFileEx, NtReadFileScatter, NtWriteFileGather,
    RtlSetIoCompletionCallback,
};

#[path = "ntdll/sections.rs"]
mod sections;
// @exports NtCreateSectionEx NtMapViewOfSectionEx NtUnmapViewOfSectionEx
pub use self::sections::{
    NtCreateSectionEx, NtMapViewOfSectionEx, NtUnmapViewOfSectionEx,
};

#[path = "ntdll/short_name.rs"]
mod short_name;
// @exports RtlGenerate8dot3Name
pub use self::short_name::{
    GenerateNameContext, RtlGenerate8dot3Name,
};

#[path = "ntdll/sid_copy.rs"]
mod sid_copy;
// @exports RtlCopySidAndAttributesArray RtlCreateServiceSid RtlDeriveCapabilitySidsFromName
pub use self::sid_copy::{
    RtlCopySidAndAttributesArray, RtlCreateServiceSid, RtlDeriveCapabilitySidsFromName,
};

/// D3DKMT shares the native object namespace and its validation rules.
pub(crate) fn kmt_attributes(
    input: *const std::ffi::c_void,
) -> Result<(u32, Option<String>), NTSTATUS> {
    sync_objects::Attributes::parse(input).map(|a| (a.flags, a.name))
}

#[path = "ntdll/sync_objects.rs"]
mod sync_objects;
pub(crate) use sync_objects::find_named as find_named_object;
// @exports NtCancelTimer NtCreateMutant NtCreateSemaphore NtOpenEvent NtOpenMutant NtOpenSemaphore
// @exports NtOpenTimer NtPulseEvent NtQueryEvent NtQueryIoCompletion NtQueryMutant NtQuerySemaphore
// @exports NtQueryTimer NtReleaseMutant NtResetEvent NtSetEventBoostPriority NtSetInformationObject
// @exports NtSetTimer
pub use self::sync_objects::{
    NtCancelTimer, NtCreateMutant, NtCreateSemaphore, NtOpenEvent, NtOpenMutant, NtOpenSemaphore,
    NtOpenTimer, NtPulseEvent, NtQueryEvent, NtQueryIoCompletion, NtQueryMutant, NtQuerySemaphore,
    NtQueryTimer, NtReleaseMutant, NtResetEvent, NtSetEventBoostPriority, NtSetInformationObject,
    NtSetTimer,
};

#[path = "ntdll/system.rs"]
mod system;
// @exports NtAreMappedFilesTheSame NtFlushProcessWriteBuffers NtFlushVirtualMemory NtGetWriteWatch
// @exports NtLockVirtualMemory NtQueryDefaultLocale NtQueryDefaultUILanguage
// @exports NtQueryInstallUILanguage NtQuerySystemInformationEx NtResetWriteWatch
// @exports NtSetInformationVirtualMemory NtUnlockVirtualMemory RtlConvertDeviceFamilyInfoToString
// @exports RtlGetCurrentTransaction RtlSetCurrentTransaction RtlSetUnhandledExceptionFilter
// @exports RtlWow64GetCurrentMachine RtlWow64GetProcessMachines RtlWow64GetSharedInfoProcess
// @exports RtlWow64IsWowGuestMachineSupported
pub use self::system::{
    NtAreMappedFilesTheSame, NtFlushProcessWriteBuffers, NtFlushVirtualMemory, NtGetWriteWatch,
    NtLockVirtualMemory, NtQueryDefaultLocale, NtQueryDefaultUILanguage, NtQueryInstallUILanguage,
    NtQuerySystemInformationEx, NtResetWriteWatch, NtSetInformationVirtualMemory,
    NtUnlockVirtualMemory, RtlConvertDeviceFamilyInfoToString, RtlGetCurrentTransaction,
    RtlSetCurrentTransaction, RtlSetUnhandledExceptionFilter, RtlWow64GetCurrentMachine,
    RtlWow64GetProcessMachines, RtlWow64GetSharedInfoProcess, RtlWow64IsWowGuestMachineSupported,
};

#[path = "ntdll/trees.rs"]
mod trees;
// @exports RtlSubtreePredecessor RtlSubtreeSuccessor RtlRealPredecessor RtlRealSuccessor RtlSplay
// @exports RtlDeleteNoSplay RtlDelete RtlInitializeGenericTable RtlNumberGenericTableElements
// @exports RtlIsGenericTableEmpty RtlInsertElementGenericTable RtlLookupElementGenericTable
// @exports RtlDeleteElementGenericTable RtlEnumerateGenericTableWithoutSplaying RtlEnumerateGenericTable
// @exports RtlGetElementGenericTable
pub use self::trees::{
    GenericTable, RtlDelete, RtlDeleteElementGenericTable, RtlDeleteNoSplay, RtlEnumerateGenericTable,
    RtlEnumerateGenericTableWithoutSplaying, RtlGetElementGenericTable, RtlInitializeGenericTable,
    RtlInsertElementGenericTable, RtlIsGenericTableEmpty, RtlLookupElementGenericTable,
    RtlNumberGenericTableElements, RtlRealPredecessor, RtlRealSuccessor, RtlSplay, RtlSubtreePredecessor,
    RtlSubtreeSuccessor, SplayLinks,
};

// Wine 12.0-rc2 dlls/ntdll/ntdll.spec and include/winnt.h. The Win64
// functions in unwind.rs are already the kernel32 targets. Use the same
// address to preserve caller-context capture and function-table identity.
// @exports RtlAddFunctionTable RtlAddGrowableFunctionTable RtlCaptureContext RtlCaptureStackBackTrace
// @exports RtlDeleteFunctionTable RtlDeleteGrowableFunctionTable RtlGrowFunctionTable
// @exports RtlInstallFunctionTableCallback RtlLookupFunctionEntry RtlRestoreContext RtlUnwind
// @exports RtlUnwindEx RtlVirtualUnwind VerSetConditionMask
pub use crate::kernel32::sysinfo::VerSetConditionMask;
pub use crate::unwind::{
    RtlAddFunctionTable, RtlAddGrowableFunctionTable, RtlCaptureContext, RtlCaptureStackBackTrace,
    RtlDeleteFunctionTable, RtlDeleteGrowableFunctionTable, RtlGrowFunctionTable,
    RtlInstallFunctionTableCallback, RtlLookupFunctionEntry, RtlRestoreContext, RtlUnwind, RtlUnwindEx,
    RtlVirtualUnwind,
};

// Wine 12.0-rc2 dlls/ntdll/signal_x86_64.c delegates the native query
// directly to NtQuerySystemInformation in a 64-bit process.
// @exports RtlGetNativeSystemInformation NtGetCurrentProcessorNumber
pub use self::NtQuerySystemInformation as RtlGetNativeSystemInformation;
pub use crate::kernel32::threads::GetCurrentProcessorNumber as NtGetCurrentProcessorNumber;

#[path = "ntdll/user_security.rs"]
mod user_security;
// @exports NtAccessCheck NtPrivilegeCheck RtlFormatCurrentUserKeyPath RtlOpenCurrentUser
pub use self::user_security::{
    NtAccessCheck, NtPrivilegeCheck, RtlFormatCurrentUserKeyPath, RtlOpenCurrentUser,
};

#[path = "ntdll/virtual_unwind.rs"]
mod virtual_unwind;
// @exports RtlVirtualUnwind2
pub use self::virtual_unwind::{
    RtlVirtualUnwind2,
};

#[path = "ntdll/volume.rs"]
mod volume;
// @exports NtQueryVolumeInformationFile
pub use self::volume::{
    NtQueryVolumeInformationFile,
};

#[path = "ntdll/raise.rs"]
mod raise;
// @exports DbgBreakPoint DbgUserBreakPoint KiRaiseUserExceptionDispatcher NtContinueEx NtTestAlert
// @exports RtlAssert RtlIsEcCode RtlRaiseException RtlRaiseStatus __chkstk
pub use self::raise::{
    DbgBreakPoint, DbgUserBreakPoint, KiRaiseUserExceptionDispatcher, NtContinueEx, NtTestAlert,
    RtlAssert, RtlIsEcCode, RtlRaiseException, RtlRaiseStatus, __chkstk,
};

// The x64 jump helpers must preserve the caller's frame. Use the existing
// capture shims directly, including the frame argument in RDX for _setjmp.
// @exports __C_specific_handler _local_unwind _setjmp _setjmpex longjmp memcmp memset wcsncat
pub use crate::misc::vcruntime140::{
    __C_specific_handler, __intrinsic_setjmp as _setjmp, __intrinsic_setjmpex as _setjmpex,
    _local_unwind, longjmp, memcmp, memset,
};
pub use crate::ucrt::string::wcsncat;

#[path = "ntdll/delay.rs"]
mod delay;
// @exports LdrResolveDelayLoadedAPI
pub use self::delay::{
    LdrResolveDelayLoadedAPI,
};

#[path = "ntdll/alpc_attributes.rs"]
mod alpc_attributes;
// @exports AlpcGetHeaderSize AlpcGetMessageAttribute AlpcInitializeMessageAttribute
pub use self::alpc_attributes::{
    AlpcGetHeaderSize, AlpcGetMessageAttribute, AlpcInitializeMessageAttribute,
};

#[path = "ntdll/loader_events.rs"]
mod loader_events;
#[path = "ntdll/secure_cache.rs"]
mod secure_cache;
// @exports RtlRegisterSecureMemoryCacheCallback RtlDeregisterSecureMemoryCacheCallback RtlFlushSecureMemoryCache
pub use self::secure_cache::{
    RtlDeregisterSecureMemoryCacheCallback, RtlFlushSecureMemoryCache,
    RtlRegisterSecureMemoryCacheCallback,
};
pub use self::loader_events::notify_module;
// @exports LdrFindEntryForAddress LdrRegisterDllNotification LdrUnregisterDllNotification
// @exports RtlGetUnloadEventTrace RtlGetUnloadEventTraceEx
pub use self::loader_events::{
    LdrFindEntryForAddress, LdrRegisterDllNotification, LdrUnregisterDllNotification,
    RtlGetUnloadEventTrace, RtlGetUnloadEventTraceEx,
};

#[path = "ntdll/work_list.rs"]
mod work_list;
// @exports RtlWow64PopAllCrossProcessWorkFromWorkList RtlWow64PopCrossProcessWorkFromFreeList
// @exports RtlWow64PushCrossProcessWorkOntoFreeList RtlWow64PushCrossProcessWorkOntoWorkList
// @exports RtlWow64RequestCrossProcessHeavyFlush
pub use self::work_list::{
    RtlWow64PopAllCrossProcessWorkFromWorkList, RtlWow64PopCrossProcessWorkFromFreeList,
    RtlWow64PushCrossProcessWorkOntoFreeList, RtlWow64PushCrossProcessWorkOntoWorkList,
    RtlWow64RequestCrossProcessHeavyFlush,
};

#[path = "ntdll/native_machine.rs"]
mod native_machine;
// @exports NtConvertBetweenAuxiliaryCounterAndPerformanceCounter NtResumeThread NtSuspendThread
// @exports RtlOpenCrossProcessEmulatorWorkConnection RtlWow64EnableFsRedirection
// @exports RtlWow64EnableFsRedirectionEx RtlWow64GetCurrentCpuArea RtlWow64GetThreadSelectorEntry
// @exports RtlWow64SetThreadContext RtlWow64SuspendThread
pub use self::native_machine::{
    NtConvertBetweenAuxiliaryCounterAndPerformanceCounter, NtResumeThread, NtSuspendThread,
    RtlOpenCrossProcessEmulatorWorkConnection, RtlWow64EnableFsRedirection,
    RtlWow64EnableFsRedirectionEx, RtlWow64GetCurrentCpuArea, RtlWow64GetThreadSelectorEntry,
    RtlWow64SetThreadContext, RtlWow64SuspendThread,
};

#[path = "ntdll/manifest_prober.rs"]
mod manifest_prober;
// @exports LdrSetDllManifestProber
pub use self::manifest_prober::{activate_module, ActiveModuleActCtx, LdrSetDllManifestProber};

#[path = "ntdll/activation.rs"]
pub(crate) mod activation;
// @exports RtlActivateActivationContext RtlActivateActivationContextEx
// @exports RtlActivateActivationContextUnsafeFast RtlAddRefActivationContext
// @exports RtlCreateActivationContext RtlDeactivateActivationContext
// @exports RtlDeactivateActivationContextUnsafeFast RtlFindActivationContextSectionGuid
// @exports RtlFindActivationContextSectionString RtlFreeActivationContextStack
// @exports RtlFreeThreadActivationContextStack RtlGetActiveActivationContext
// @exports RtlIsActivationContextActive RtlQueryActivationContextApplicationSettings
// @exports RtlQueryInformationActivationContext RtlQueryInformationActiveActivationContext
// @exports RtlReleaseActivationContext RtlZombifyActivationContext
pub use self::activation::{
    RtlActivateActivationContext, RtlActivateActivationContextEx,
    RtlActivateActivationContextUnsafeFast, RtlAddRefActivationContext, RtlCreateActivationContext,
    RtlDeactivateActivationContext, RtlDeactivateActivationContextUnsafeFast,
    RtlFindActivationContextSectionGuid, RtlFindActivationContextSectionString,
    RtlFreeActivationContextStack, RtlFreeThreadActivationContextStack,
    RtlGetActiveActivationContext, RtlIsActivationContextActive,
    RtlQueryActivationContextApplicationSettings, RtlQueryInformationActivationContext,
    RtlQueryInformationActiveActivationContext, RtlReleaseActivationContext,
    RtlZombifyActivationContext,
};

#[path = "ntdll/counters.rs"]
mod counters;
// @exports NtAllocateLocallyUniqueId NtAllocateUuids NtQuerySystemTime
pub use self::counters::{
    NtAllocateLocallyUniqueId, NtAllocateUuids, NtQuerySystemTime,
};

#[path = "ntdll/debug_objects.rs"]
mod debug_objects;
// @exports DbgUiConnectToDbg DbgUiContinue DbgUiConvertStateChangeStructure DbgUiDebugActiveProcess
// @exports DbgUiGetThreadDebugObject DbgUiIssueRemoteBreakin DbgUiRemoteBreakin
// @exports DbgUiSetThreadDebugObject DbgUiStopDebugging DbgUiWaitStateChange NtCreateDebugObject
// @exports NtDebugActiveProcess NtDebugContinue NtRemoveProcessDebug NtSetInformationDebugObject
// @exports NtSystemDebugControl NtWaitForDebugEvent
pub use self::debug_objects::{
    DbgUiConnectToDbg, DbgUiContinue, DbgUiConvertStateChangeStructure, DbgUiDebugActiveProcess,
    DbgUiGetThreadDebugObject, DbgUiIssueRemoteBreakin, DbgUiRemoteBreakin,
    DbgUiSetThreadDebugObject, DbgUiStopDebugging, DbgUiWaitStateChange, NtCreateDebugObject,
    NtDebugActiveProcess, NtDebugContinue, NtRemoveProcessDebug, NtSetInformationDebugObject,
    NtSystemDebugControl, NtWaitForDebugEvent,
};

#[path = "ntdll/directory.rs"]
mod directory;
// @exports NtCreateDirectoryObject NtCreateSymbolicLinkObject NtMakePermanentObject
// @exports NtMakeTemporaryObject NtOpenDirectoryObject NtOpenPrivateNamespace
// @exports NtOpenSymbolicLinkObject NtQueryDirectoryObject NtQuerySymbolicLinkObject
pub use self::directory::{
    NtCreateDirectoryObject, NtCreateSymbolicLinkObject, NtMakePermanentObject,
    NtMakeTemporaryObject, NtOpenDirectoryObject, NtOpenPrivateNamespace, NtOpenSymbolicLinkObject,
    NtQueryDirectoryObject, NtQuerySymbolicLinkObject,
};

#[path = "ntdll/completion.rs"]
mod completion;
// @exports NtAllocateReserveObject NtCreateIoCompletion NtOpenIoCompletion NtRemoveIoCompletionEx
// @exports NtSetIoCompletion NtSetIoCompletionEx
pub use self::completion::{
    NtAllocateReserveObject, NtCreateIoCompletion, NtOpenIoCompletion, NtRemoveIoCompletionEx,
    NtSetIoCompletion, NtSetIoCompletionEx,
};

#[path = "ntdll/alerts.rs"]
mod alerts;
// @exports NtAlertMultipleThreadByThreadId NtAlertResumeThread NtAlertThread
// @exports NtAlertThreadByThreadId NtQueueApcThread NtQueueApcThreadEx NtQueueApcThreadEx2
// @exports NtSignalAndWaitForSingleObject NtWaitForAlertByThreadId
pub use self::alerts::{
    NtAlertMultipleThreadByThreadId, NtAlertResumeThread, NtAlertThread, NtAlertThreadByThreadId,
    NtQueueApcThread, NtQueueApcThreadEx, NtQueueApcThreadEx2, NtSignalAndWaitForSingleObject,
    NtWaitForAlertByThreadId,
};

#[path = "ntdll/teardown.rs"]
pub(crate) mod teardown;
// @exports LdrShutdownProcess LdrShutdownThread NtTerminateProcess NtTerminateThread
// @exports RtlExitUserProcess RtlExitUserThread RtlProcessFlsData
pub use self::teardown::{
    LdrShutdownProcess, LdrShutdownThread, NtTerminateProcess, NtTerminateThread,
    RtlExitUserProcess, RtlExitUserThread, RtlProcessFlsData,
};

#[path = "ntdll/native_user.rs"]
pub(crate) mod native_user;
// @exports NtCallbackReturn NtdllDefWindowProc_A NtdllDefWindowProc_W NtdllDialogWndProc_A
// @exports NtdllDialogWndProc_W RtlInitializeNtUserPfn RtlResetNtUserPfn RtlRetrieveNtUserPfn
// @exports WinSqmEndSession WinSqmIncrementDWORD WinSqmIsOptedIn WinSqmSetDWORD WinSqmSetIfMaxDWORD
// @exports WinSqmStartSession
pub use self::native_user::{
    NtCallbackReturn, NtdllDefWindowProc_A, NtdllDefWindowProc_W, NtdllDialogWndProc_A,
    NtdllDialogWndProc_W, RtlInitializeNtUserPfn, RtlResetNtUserPfn, RtlRetrieveNtUserPfn,
    WinSqmEndSession, WinSqmIncrementDWORD, WinSqmIsOptedIn, WinSqmSetDWORD, WinSqmSetIfMaxDWORD,
    WinSqmStartSession,
};

#[path = "ntdll/token_access.rs"]
mod token_access;
// @exports NtAccessCheckAndAuditAlarm NtAccessCheckByTypeAndAuditAlarm NtAdjustGroupsToken
// @exports NtAdjustPrivilegesToken NtCloseObjectAuditAlarm NtCompareTokens NtCreateLowBoxToken
// @exports NtCreateToken NtDuplicateToken NtFilterToken NtImpersonateAnonymousToken
// @exports NtOpenProcessToken NtOpenProcessTokenEx NtOpenThreadToken NtOpenThreadTokenEx
// @exports NtQueryInformationToken NtQuerySecurityObject NtSetInformationToken NtSetSecurityObject
// @exports RtlAdjustPrivilege RtlDefaultNpAcl RtlImpersonateSelf
pub use self::token_access::{
    NtAccessCheckAndAuditAlarm, NtAccessCheckByTypeAndAuditAlarm, NtAdjustGroupsToken,
    NtAdjustPrivilegesToken, NtCloseObjectAuditAlarm, NtCompareTokens, NtCreateLowBoxToken,
    NtCreateToken, NtDuplicateToken, NtFilterToken, NtImpersonateAnonymousToken, NtOpenProcessToken,
    NtOpenProcessTokenEx, NtOpenThreadToken, NtOpenThreadTokenEx, NtQueryInformationToken,
    NtQuerySecurityObject, NtSetInformationToken, NtSetSecurityObject, RtlAdjustPrivilege,
    RtlDefaultNpAcl, RtlImpersonateSelf,
};

#[path = "ntdll/lpc.rs"]
pub(crate) mod lpc;
// @exports NtAcceptConnectPort NtAlpcAcceptConnectPort NtAlpcConnectPort NtAlpcCreatePort
// @exports NtAlpcDisconnectPort NtAlpcImpersonateClientOfPort NtAlpcSendWaitReceivePort
// @exports NtCompleteConnectPort NtConnectPort NtCreatePort NtImpersonateClientOfPort NtListenPort
// @exports NtReadRequestData NtRegisterThreadTerminatePort NtReplyPort NtReplyWaitReceivePort
// @exports NtReplyWaitReceivePortEx NtRequestWaitReplyPort NtSecureConnectPort NtWriteRequestData
pub use self::lpc::{
    NtAcceptConnectPort, NtAlpcAcceptConnectPort, NtAlpcConnectPort, NtAlpcCreatePort,
    NtAlpcDisconnectPort, NtAlpcImpersonateClientOfPort, NtAlpcSendWaitReceivePort,
    NtCompleteConnectPort, NtConnectPort, NtCreatePort, NtImpersonateClientOfPort, NtListenPort,
    NtReadRequestData, NtRegisterThreadTerminatePort, NtReplyPort, NtReplyWaitReceivePort,
    NtReplyWaitReceivePortEx, NtRequestWaitReplyPort, NtSecureConnectPort, NtWriteRequestData,
};

#[path = "ntdll/registry_write.rs"]
mod registry_write;
// @exports LdrQueryImageFileExecutionOptions NtCreateKey NtCreateKeyTransacted NtDeleteKey
// @exports NtDeleteValueKey NtFlushKey NtLoadKey NtLoadKey2 NtLoadKeyEx NtNotifyChangeKey
// @exports NtNotifyChangeMultipleKeys NtOpenKeyTransacted NtOpenKeyTransactedEx NtQueryLicenseValue
// @exports NtRenameKey NtReplaceKey NtRestoreKey NtRollbackTransaction NtSaveKey
// @exports NtSetInformationKey NtSetValueKey NtUnloadKey RtlCreateRegistryKey
// @exports RtlDeleteRegistryValue RtlWriteRegistryValue RtlpNtCreateKey RtlpNtMakeTemporaryKey
// @exports RtlpNtSetValueKey
pub use self::registry_write::{
    LdrQueryImageFileExecutionOptions, NtCreateKey, NtCreateKeyTransacted, NtDeleteKey,
    NtDeleteValueKey, NtFlushKey, NtLoadKey, NtLoadKey2, NtLoadKeyEx, NtNotifyChangeKey,
    NtNotifyChangeMultipleKeys, NtOpenKeyTransacted, NtOpenKeyTransactedEx, NtQueryLicenseValue,
    NtRenameKey, NtReplaceKey, NtRestoreKey, NtRollbackTransaction, NtSaveKey, NtSetInformationKey,
    NtSetValueKey, NtUnloadKey, RtlCreateRegistryKey, RtlDeleteRegistryValue, RtlWriteRegistryValue,
    RtlpNtCreateKey, RtlpNtMakeTemporaryKey, RtlpNtSetValueKey,
};

#[path = "ntdll/language.rs"]
pub(crate) mod language;
// @exports NtGetNlsSectionPtr NtInitializeNlsFiles NtSetDefaultLocale NtSetDefaultUILanguage
// @exports RtlGetLocaleFileMappingAddress RtlResetRtlTranslations
pub use self::language::{
    NtGetNlsSectionPtr, NtInitializeNlsFiles, NtSetDefaultLocale, NtSetDefaultUILanguage,
    RtlGetLocaleFileMappingAddress, RtlResetRtlTranslations,
};

#[path = "ntdll/controls.rs"]
mod controls;
// @exports NtCreatePagingFile NtDisplayString NtInitiatePowerAction NtLoadDriver NtPowerInformation
// @exports NtQuerySystemEnvironmentValue NtQuerySystemEnvironmentValueEx NtRaiseHardError
// @exports NtSetIntervalProfile NtSetLdtEntries NtSetSystemInformation NtSetSystemTime
// @exports NtSetThreadExecutionState NtShutdownSystem NtTraceControl NtUnloadDriver
// @exports NtWorkerFactoryWorkerReady
pub use self::controls::{
    NtCreatePagingFile, NtDisplayString, NtInitiatePowerAction, NtLoadDriver, NtPowerInformation,
    NtQuerySystemEnvironmentValue, NtQuerySystemEnvironmentValueEx, NtRaiseHardError,
    NtSetIntervalProfile, NtSetLdtEntries, NtSetSystemInformation, NtSetSystemTime,
    NtSetThreadExecutionState, NtShutdownSystem, NtTraceControl, NtUnloadDriver,
    NtWorkerFactoryWorkerReady,
};

#[path = "ntdll/runtime_state.rs"]
mod runtime_state;
// @exports RtlGetDeviceFamilyInfoEnum RtlQueryPackageIdentity
// @exports RtlQueryProcessPlaceholderCompatibilityMode RtlpUnWaitCriticalSection
// @exports RtlpWaitForCriticalSection
pub use self::runtime_state::{
    RtlGetDeviceFamilyInfoEnum, RtlQueryPackageIdentity,
    RtlQueryProcessPlaceholderCompatibilityMode, RtlpUnWaitCriticalSection,
    RtlpWaitForCriticalSection,
};

// Wine 12.0-rc2 dlls/ntdll/loader.c exposes these API-set queries directly.
// Share the runtime's schema and the exact guest-callable function addresses.
// @exports ApiSetQueryApiSetPresence ApiSetQueryApiSetPresenceEx
pub use crate::misc::apisetschema::{ApiSetQueryApiSetPresence, ApiSetQueryApiSetPresenceEx};

// Wine 12.0-rc2 dlls/ntdll/{loader,locale}.c and include/winternl.h.
// In a native AMD64 process the WoW64-only initialization fields are empty.
// Reserve the full versioned extent and expose stable data addresses.
static SYSTEM_DLL_BLOCK: [u64; 0xf0 / 8] = {
    let mut block = [0; 0xf0 / 8];
    block[0] = 0xf0;
    block
};
static FLTUSED_DATA: u32 = 0x9875;
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "LdrSystemDllInitBlock", ptr: crate::Ptr(SYSTEM_DLL_BLOCK.as_ptr().cast()) },
    crate::Export { name: "NlsAnsiCodePage", ptr: crate::Ptr(custom_cp::NLS_ANSI.as_ptr().cast()) },
    crate::Export { name: "NlsMbCodePageTag", ptr: crate::Ptr(custom_cp::NLS_ANSI_DBCS.as_ptr().cast()) },
    crate::Export { name: "NlsMbOemCodePageTag", ptr: crate::Ptr(custom_cp::NLS_OEM_DBCS.as_ptr().cast()) },
    crate::Export { name: "_fltused", ptr: crate::Ptr((&FLTUSED_DATA as *const u32).cast()) },
];
const AUTO_EXPORTS: &[crate::Export] = include!(concat!(env!("OUT_DIR"), "/ntdll_exports.rs"));
pub static EXPORTS: &[crate::Export] =
    &crate::combine_exports::<{ AUTO_EXPORTS.len() + EXTRA_EXPORTS.len() }>(AUTO_EXPORTS, EXTRA_EXPORTS);

pub const STATUS_SUCCESS: NTSTATUS = 0;
pub const STATUS_WAIT_0: NTSTATUS = 0;
pub const STATUS_ABANDONED_WAIT_0: NTSTATUS = 0x0000_0080;
pub const STATUS_USER_APC: NTSTATUS = 0x0000_00C0;
pub const STATUS_TIMEOUT: NTSTATUS = 0x0000_0102;
pub const STATUS_OBJECT_NAME_EXISTS: NTSTATUS = 0x4000_0000;
pub const STATUS_BUFFER_OVERFLOW: NTSTATUS = 0x8000_0005u32 as i32;
pub const STATUS_NO_MORE_FILES: NTSTATUS = 0x8000_0006u32 as i32;
pub const STATUS_NO_MORE_ENTRIES: NTSTATUS = 0x8000_001Au32 as i32;
pub const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001u32 as i32;
pub const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as i32;
pub const STATUS_MORE_ENTRIES: NTSTATUS = 0x0000_0105;
pub const STATUS_INVALID_INFO_CLASS: NTSTATUS = 0xC000_0003u32 as i32;
pub const STATUS_INFO_LENGTH_MISMATCH: NTSTATUS = 0xC000_0004u32 as i32;
pub const STATUS_ACCESS_VIOLATION: NTSTATUS = 0xC000_0005u32 as i32;
pub const STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008u32 as i32;
pub const STATUS_INVALID_CID: NTSTATUS = 0xC000_000Bu32 as i32;
pub const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as i32;
pub const STATUS_NO_SUCH_FILE: NTSTATUS = 0xC000_000Fu32 as i32;
pub const STATUS_INVALID_DEVICE_REQUEST: NTSTATUS = 0xC000_0010u32 as i32;
pub const STATUS_END_OF_FILE: NTSTATUS = 0xC000_0011u32 as i32;
pub const STATUS_NO_MEMORY: NTSTATUS = 0xC000_0017u32 as i32;
pub const STATUS_CONFLICTING_ADDRESSES: NTSTATUS = 0xC000_0018u32 as i32;
pub const STATUS_NOT_MAPPED_VIEW: NTSTATUS = 0xC000_0019u32 as i32;
pub const STATUS_UNABLE_TO_FREE_VM: NTSTATUS = 0xC000_001Au32 as i32;
pub const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022u32 as i32;
pub const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023u32 as i32;
pub const STATUS_OBJECT_TYPE_MISMATCH: NTSTATUS = 0xC000_0024u32 as i32;
pub const STATUS_NOT_COMMITTED: NTSTATUS = 0xC000_002Du32 as i32;
pub const STATUS_OBJECT_NAME_INVALID: NTSTATUS = 0xC000_0033u32 as i32;
pub const STATUS_OBJECT_NAME_NOT_FOUND: NTSTATUS = 0xC000_0034u32 as i32;
pub const STATUS_OBJECT_NAME_COLLISION: NTSTATUS = 0xC000_0035u32 as i32;
pub const STATUS_OBJECT_PATH_NOT_FOUND: NTSTATUS = 0xC000_003Au32 as i32;
pub const STATUS_INVALID_PAGE_PROTECTION: NTSTATUS = 0xC000_0045u32 as i32;
pub const STATUS_SEMAPHORE_LIMIT_EXCEEDED: NTSTATUS = 0xC000_0047u32 as i32;
pub const STATUS_SECTION_NOT_IMAGE: NTSTATUS = 0xC000_0049u32 as i32;
pub const STATUS_PRIVILEGE_NOT_HELD: NTSTATUS = 0xC000_0061u32 as i32;
pub const STATUS_FILE_INVALID: NTSTATUS = 0xC000_0098u32 as i32;
pub const STATUS_FREE_VM_NOT_AT_BASE: NTSTATUS = 0xC000_009Fu32 as i32;
pub const STATUS_MEMORY_NOT_ALLOCATED: NTSTATUS = 0xC000_00A0u32 as i32;
pub const STATUS_FILE_IS_A_DIRECTORY: NTSTATUS = 0xC000_00BAu32 as i32;
pub const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BBu32 as i32;
pub const STATUS_NOT_A_DIRECTORY: NTSTATUS = 0xC000_0103u32 as i32;
pub const STATUS_INVALID_ADDRESS: NTSTATUS = 0xC000_0141u32 as i32;
pub const STATUS_PORT_NOT_SET: NTSTATUS = 0xC000_0353u32 as i32;

pub const STATUS_UNKNOWN_REVISION: NTSTATUS = 0xC000_0058u32 as i32;
pub const STATUS_REVISION_MISMATCH: NTSTATUS = 0xC000_0059u32 as i32;
pub const STATUS_INVALID_ACL: NTSTATUS = 0xC000_0077u32 as i32;
pub const STATUS_INVALID_SECURITY_DESCR: NTSTATUS = 0xC000_0079u32 as i32;
pub const STATUS_ALLOTTED_SPACE_EXCEEDED: NTSTATUS = 0xC000_0099u32 as i32;
pub const STATUS_BAD_DESCRIPTOR_FORMAT: NTSTATUS = 0xC000_00E7u32 as i32;

const VER_NT_WORKSTATION: u8 = 1;

/// RTL_OSVERSIONINFOW / RTL_OSVERSIONINFOEXW.
pub unsafe extern "win64" fn RtlGetVersion(v: *mut u32) -> NTSTATUS {
    if v.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let size = std::ptr::read_unaligned(v);
    std::ptr::write_unaligned(v.add(1), teb::OS_MAJOR);
    std::ptr::write_unaligned(v.add(2), teb::OS_MINOR);
    std::ptr::write_unaligned(v.add(3), teb::OS_BUILD);
    std::ptr::write_unaligned(v.add(4), 2u32); // VER_PLATFORM_WIN32_NT
    std::ptr::write_bytes(v.add(5) as *mut u8, 0, 128 * 2);
    if size >= 284 {
        let p = v as *mut u8;
        std::ptr::write_unaligned(p.add(276) as *mut u16, 0u16); // wServicePackMajor
        std::ptr::write_unaligned(p.add(278) as *mut u16, 0u16); // wServicePackMinor
        std::ptr::write_unaligned(p.add(280) as *mut u16, 0x100u16); // VER_SUITE_SINGLEUSERTS
        *p.add(282) = VER_NT_WORKSTATION;
        *p.add(283) = 0; // wReserved
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlGetNtVersionNumbers(major: *mut u32, minor: *mut u32, build: *mut u32) {
    if !major.is_null() {
        std::ptr::write_unaligned(major, teb::OS_MAJOR);
    }
    if !minor.is_null() {
        std::ptr::write_unaligned(minor, teb::OS_MINOR);
    }
    if !build.is_null() {
        std::ptr::write_unaligned(build, 0xF000_0000 | teb::OS_BUILD);
    }
}

// Facility handling adapted from Wine 12.0-rc2 dlls/ntdll/error.c,
// Copyright 2000 Alexandre Julliard, 2002 Andriy Palamarchuk,
// 2010 André Hentschel. SPDX-License-Identifier: LGPL-2.1-or-later
pub fn ntstatus_to_win32(s: u32) -> u32 {
    if s & 0x2000_0000 != 0 {
        return s; // application-defined status
    }
    let s = if s >> 28 == 0xD { s & !0x1000_0000 } else { s };
    match s {
        0 | 0x4000_0010 => 0, // STATUS_SUCCESS | STATUS_RECEIVE_EXPEDITED
        0x0000_00C0 => WAIT_IO_COMPLETION,
        0x0000_0102 => err::ERROR_TIMEOUT,
        0x0000_0103 => err::ERROR_IO_PENDING,
        0x0000_0123 => 759, // STATUS_PROCESS_NOT_IN_JOB
        0x0000_0124 => 760, // STATUS_PROCESS_IN_JOB
        0x4000_0000 => 698, // STATUS_OBJECT_NAME_EXISTS -> ERROR_OBJECT_NAME_EXISTS
        0x4000_0025 => 722, // STATUS_TIMER_RESUME_IGNORED -> ERROR_TIMER_RESUME_IGNORED
        0x0000_0105 | 0x8000_0005 => err::ERROR_MORE_DATA,
        0x8000_0002 => err::ERROR_NOACCESS, // STATUS_DATATYPE_MISALIGNMENT
        0x8000_0006 => err::ERROR_NO_MORE_FILES,
        0x8000_001A => err::ERROR_NO_MORE_ITEMS,
        0xC015_0001..=0xC015_000C => 14000 + (s - 0xC015_0001), // ERROR_SXS_* manifest failures
        0xC000_0001 => 31,  // STATUS_UNSUCCESSFUL -> ERROR_GEN_FAILURE
        0xC000_0002 => err::ERROR_CALL_NOT_IMPLEMENTED,
        0xC000_0003 => err::ERROR_INVALID_PARAMETER, // STATUS_INVALID_INFO_CLASS
        0xC000_0004 => 24,  // STATUS_INFO_LENGTH_MISMATCH -> ERROR_BAD_LENGTH
        0xC000_0005 => err::ERROR_NOACCESS,
        0xC000_0008 | 0xC000_0235 => err::ERROR_INVALID_HANDLE,
        0xC000_0206 => 1784, // STATUS_INVALID_BUFFER_SIZE -> ERROR_INVALID_USER_BUFFER
        0xC000_000B => err::ERROR_INVALID_PARAMETER, // STATUS_INVALID_CID
        0xC000_000D | 0xC000_00EF..=0xC000_00FA => err::ERROR_INVALID_PARAMETER,
        0xC000_000F => err::ERROR_FILE_NOT_FOUND, // STATUS_NO_SUCH_FILE
        0xC000_0225 => 1168, // STATUS_NOT_FOUND
        0xC000_0295 => 4200, // STATUS_WMI_GUID_NOT_FOUND
        0xC000_0010 => err::ERROR_INVALID_FUNCTION, // STATUS_INVALID_DEVICE_REQUEST
        0xC000_0011 => err::ERROR_HANDLE_EOF,
        0xC000_0017 => err::ERROR_NOT_ENOUGH_MEMORY,
        0xC000_0018 | 0xC000_0019 | 0xC000_002D | 0xC000_009F | 0xC000_00A0 | 0xC000_0141 => {
            err::ERROR_INVALID_ADDRESS
        }
        0xC000_001A => err::ERROR_INVALID_PARAMETER, // STATUS_UNABLE_TO_FREE_VM
        0xC000_001F => err::ERROR_ACCESS_DENIED, // STATUS_INVALID_VIEW_SIZE
        0xC000_0022 | 0xC000_00BA | 0xC000_010A => err::ERROR_ACCESS_DENIED,
        0xC000_0023 => err::ERROR_INSUFFICIENT_BUFFER,
        0xC000_0024 => err::ERROR_INVALID_HANDLE,
        0xC000_002A => 158, // STATUS_NOT_LOCKED
        0xC000_0033 => err::ERROR_INVALID_NAME,
        0xC000_0034 => err::ERROR_FILE_NOT_FOUND,
        0xC000_0035 => err::ERROR_ALREADY_EXISTS,
        0xC000_003A => err::ERROR_PATH_NOT_FOUND,
        0xC000_003B => 161, // STATUS_OBJECT_PATH_SYNTAX_BAD -> ERROR_BAD_PATHNAME
        0xC000_003C => 1117, // STATUS_DATA_OVERRUN -> ERROR_IO_DEVICE
        0xC000_003F => 23, // STATUS_CRC_ERROR -> ERROR_CRC
        0xC000_0045 => err::ERROR_INVALID_PARAMETER, // STATUS_INVALID_PAGE_PROTECTION
        0xC000_0046 => 288, // STATUS_MUTANT_NOT_OWNED -> ERROR_NOT_OWNER
        0xC000_0047 => err::ERROR_TOO_MANY_POSTS,
        0xC000_0049 => err::ERROR_INVALID_PARAMETER, // STATUS_SECTION_NOT_IMAGE
        0xC000_0054 | 0xC000_0055 => 33, // FILE_LOCK_CONFLICT | LOCK_NOT_GRANTED
        0x0000_0101 => 739, // STATUS_ALERTED
        0x0000_0106 => 1300, // STATUS_NOT_ALL_ASSIGNED
        0x0000_0107 => 1301, // STATUS_SOME_NOT_MAPPED
        0xC000_0044 => 1816, // STATUS_QUOTA_EXCEEDED
        0xC000_004B => err::ERROR_ACCESS_DENIED, // STATUS_THREAD_IS_TERMINATING
        0xC000_005D => 1310, // STATUS_CANT_DISABLE_MANDATORY
        0xC000_005F => 1312, // STATUS_NO_SUCH_LOGON_SESSION
        0xC000_00A6 => 1347, // STATUS_CANT_OPEN_ANONYMOUS
        0xC000_00A8 => 1349, // STATUS_BAD_TOKEN_TYPE
        0xC000_02B3 => 629, // STATUS_CANT_ENABLE_DENY_ONLY
        0xC000_02EB => 641, // STATUS_SYSTEM_SHUTDOWN -> ERROR_SYSTEM_SHUTDOWN
        0xC000_0353 => 642, // STATUS_PORT_NOT_SET
        0xC000_0354 => 1284, // STATUS_DEBUGGER_INACTIVE
        0xC000_0060 => 1313, // STATUS_NO_SUCH_PRIVILEGE
        0xC000_0073 => 1332, // STATUS_NONE_MAPPED
        0xC000_00B5 => 121, // STATUS_IO_TIMEOUT -> ERROR_SEM_TIMEOUT
        0xC000_00CD => 68, // STATUS_TOO_MANY_NAMES
        0xC000_00D4 => 17, // STATUS_NOT_SAME_DEVICE
        0xC000_009A => 1450, // STATUS_INSUFFICIENT_RESOURCES
        0xC000_0106 => 206, // STATUS_NAME_TOO_LONG
        0xC000_017C => 1018, // STATUS_KEY_DELETED
        0xC000_017E => 1389, // STATUS_TOO_MANY_SIDS
        0xC000_0188 => 1502, // STATUS_LOG_FILE_FULL -> ERROR_LOG_FILE_FULL
        0xC002_0017 => 1722, // RPC_NT_SERVER_UNAVAILABLE
        0xC000_0058 => 1305, // STATUS_UNKNOWN_REVISION
        0xC000_0059 => 1306, // STATUS_REVISION_MISMATCH
        0xC000_005A => 1307, // STATUS_INVALID_OWNER
        0xC000_005B => 1308, // STATUS_INVALID_PRIMARY_GROUP
        0xC000_005C => 1309, // STATUS_NO_IMPERSONATION_TOKEN
        0xC000_007C => 1008, // STATUS_NO_TOKEN
        0xC000_007F => 112, // STATUS_DISK_FULL
        0xC000_00A5 => 1346, // STATUS_BAD_IMPERSONATION_LEVEL
        0xC000_00E6 => 1360, // STATUS_GENERIC_NOT_MAPPED
        0xC000_0061 => err::ERROR_PRIVILEGE_NOT_HELD,
        0xC000_0077 => 1336, // STATUS_INVALID_ACL
        0xC000_0079 => 1338, // STATUS_INVALID_SECURITY_DESCR
        0xC000_0088 => err::ERROR_INVALID_ADDRESS, // STATUS_NOT_MAPPED_DATA
        0xC000_0089 => 1812, // STATUS_RESOURCE_DATA_NOT_FOUND
        0xC000_008A => 1813, // STATUS_RESOURCE_TYPE_NOT_FOUND
        0xC000_008B => 1814, // STATUS_RESOURCE_NAME_NOT_FOUND
        0xC000_0204 => 1815, // STATUS_RESOURCE_LANG_NOT_FOUND
        0xC000_0099 => 1344, // STATUS_ALLOTTED_SPACE_EXCEEDED
        0xC000_00E7 => 1361, // STATUS_BAD_DESCRIPTOR_FORMAT
        0xC000_011E => 1006, // STATUS_MAPPED_FILE_SIZE_ZERO
        0xC000_0220 => 1132, // STATUS_MAPPED_ALIGNMENT
        0xC000_01AC => 1656, // STATUS_NOT_SAME_OBJECT
        0xC000_0716 => err::ERROR_INVALID_NAME, // STATUS_INVALID_IDN_NORMALIZATION
        0xC000_0717 => err::ERROR_NO_UNICODE_TRANSLATION,
        0xC000_0078 => 1337, // STATUS_INVALID_SID -> ERROR_INVALID_SID
        0xC000_0098 => 1006, // STATUS_FILE_INVALID -> ERROR_FILE_INVALID
        0xC000_009D => 1167, // STATUS_DEVICE_NOT_CONNECTED -> ERROR_DEVICE_NOT_CONNECTED
        0xC000_00BB => err::ERROR_NOT_SUPPORTED,
        0xC000_0103 => 267, // STATUS_NOT_A_DIRECTORY -> ERROR_DIRECTORY
        0xC000_0120 => 995,  // STATUS_CANCELLED -> ERROR_OPERATION_ABORTED
        0xC000_0129 => 565,  // STATUS_TOO_MANY_THREADS
        0xC000_0135 => err::ERROR_MOD_NOT_FOUND,
        0xC000_0139 => err::ERROR_PROC_NOT_FOUND,
        0xC000_014B => err::ERROR_BROKEN_PIPE, // STATUS_PIPE_BROKEN
        0xC000_0185 => 1117, // STATUS_IO_DEVICE_ERROR -> ERROR_IO_DEVICE
        s if matches!(s >> 16, 0xC001 | 0x8007 | 0xC007) => s & 0xFFFF,
        _ => 317, // ERROR_MR_MID_NOT_FOUND
    }
}

pub unsafe extern "win64" fn RtlNtStatusToDosError(s: NTSTATUS) -> u32 {
    teb::set_last_status(s as u32);
    ntstatus_to_win32(s as u32)
}
pub unsafe extern "win64" fn RtlNtStatusToDosErrorNoTeb(s: NTSTATUS) -> u32 {
    ntstatus_to_win32(s as u32)
}
pub unsafe extern "win64" fn RtlGetLastWin32Error() -> u32 {
    teb::last_error()
}
pub unsafe extern "win64" fn RtlSetLastWin32Error(e: u32) {
    teb::set_last_error(e)
}
pub unsafe extern "win64" fn RtlGetCurrentPeb() -> *mut u8 {
    teb::peb()
}
pub unsafe extern "win64" fn NtCurrentTeb() -> *mut u8 {
    teb::current()
}

unsafe fn rusage_process_times_100ns() -> Option<(u64, u64)> {
    let mut ru: libc::rusage = std::mem::zeroed();
    if libc::getrusage(libc::RUSAGE_SELF, &mut ru) == 0 {
        let user = (ru.ru_utime.tv_sec.max(0) as u64)
            .saturating_mul(10_000_000)
            .saturating_add((ru.ru_utime.tv_usec.max(0) as u64).saturating_mul(10));
        let kernel = (ru.ru_stime.tv_sec.max(0) as u64)
            .saturating_mul(10_000_000)
            .saturating_add((ru.ru_stime.tv_usec.max(0) as u64).saturating_mul(10));
        Some((kernel, user))
    } else {
        None
    }
}

pub unsafe extern "win64" fn NtQueryInformationProcess(h: HANDLE, class: u32, out: *mut u8, len: u32, ret: *mut u32) -> NTSTATUS {
    if let Some(status) = passive582::query(h, false, class, out, len as usize, ret.cast()) {
        return status;
    }
    let put_ret = |n: u32| {
        if !ret.is_null() {
            std::ptr::write_unaligned(ret, n);
        }
    };
    let is_self = crate::kernel32::process::is_self(h);
    let child = if is_self {
        None
    } else {
        crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(h)
    };
    if !is_self && child.is_none() {
        return STATUS_INVALID_HANDLE;
    }
    let pid = child.as_ref().map_or_else(std::process::id, |c| c.pid);
    match class {
        0 => {
            // ProcessBasicInformation (48 bytes on x64)
            put_ret(48);
            if len < 48 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, 48);
            let exit_status = child
                .as_ref()
                .and_then(|c| c.current_exit_code())
                .unwrap_or(crate::kernel32::threads::STILL_ACTIVE);
            std::ptr::write_unaligned(out as *mut u32, exit_status);
            std::ptr::write_unaligned(out.add(8) as *mut usize, if is_self { teb::peb() as usize } else { 0 });
            std::ptr::write_unaligned(
                out.add(16) as *mut usize,
                if is_self {
                    crate::kernel32::process::current_process_affinity_mask()
                } else {
                    0
                },
            );
            std::ptr::write_unaligned(
                out.add(24) as *mut i32,
                if is_self {
                    crate::kernel32::process::current_process_base_priority()
                } else {
                    0
                },
            ); // BasePriority
            std::ptr::write_unaligned(out.add(32) as *mut usize, pid as usize);
            let ppid = if child.is_some() {
                std::process::id() as usize
            } else {
                libc::getppid().max(0) as usize
            };
            std::ptr::write_unaligned(out.add(40) as *mut usize, ppid);
            STATUS_SUCCESS
        }
        3 => {
            // ProcessVmCounters (VM_COUNTERS = 88, VM_COUNTERS_EX = 96, VM_COUNTERS_EX2 = 104)
            if !is_self {
                put_ret(0);
                return STATUS_ACCESS_DENIED;
            }
            let want = if len >= 104 {
                104u32
            } else if len >= 96 {
                96u32
            } else {
                88u32
            };
            put_ret(want);
            if len < 88 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, want as usize);
            let (vsize, peak_vsize, rss, peak_rss) = crate::kernel32::process::task_vm_memory();
            let private_commit = crate::kernel32::memory::committed_private_bytes().max(rss);
            static PEAK_PRIVATE_COMMIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let peak_private = PEAK_PRIVATE_COMMIT
                .fetch_max(private_commit, std::sync::atomic::Ordering::Relaxed)
                .max(private_commit);
            let mut ru: libc::rusage = std::mem::zeroed();
            let page_faults = if libc::getrusage(libc::RUSAGE_SELF, &mut ru) == 0 {
                (ru.ru_minflt.max(0) as u64)
                    .saturating_add(ru.ru_majflt.max(0) as u64)
                    .min(u32::MAX as u64) as u32
            } else {
                0
            };
            std::ptr::write_unaligned(out.add(0) as *mut usize, peak_vsize as usize); // PeakVirtualSize
            std::ptr::write_unaligned(out.add(8) as *mut usize, vsize as usize); // VirtualSize
            std::ptr::write_unaligned(out.add(16) as *mut u32, page_faults); // PageFaultCount
            std::ptr::write_unaligned(out.add(24) as *mut usize, peak_rss as usize); // PeakWorkingSetSize
            std::ptr::write_unaligned(out.add(32) as *mut usize, rss as usize); // WorkingSetSize
            std::ptr::write_unaligned(out.add(72) as *mut usize, private_commit as usize); // PagefileUsage
            std::ptr::write_unaligned(out.add(80) as *mut usize, peak_private as usize); // PeakPagefileUsage
            if want >= 96 {
                std::ptr::write_unaligned(out.add(88) as *mut usize, private_commit as usize); // PrivateUsage
            }
            if want >= 104 {
                std::ptr::write_unaligned(out.add(96) as *mut usize, rss as usize); // PrivateWorkingSetSize
            }
            STATUS_SUCCESS
        }
        4 => {
            // ProcessTimes (KERNEL_USER_TIMES: 32 bytes)
            if !is_self {
                put_ret(0);
                return STATUS_ACCESS_DENIED;
            }
            put_ret(32);
            if len < 32 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let Some((kernel, user)) = rusage_process_times_100ns() else {
                return STATUS_UNSUCCESSFUL;
            };
            let created = crate::kernel32::time::process_start_filetime();
            std::ptr::write_bytes(out, 0, 32);
            std::ptr::write_unaligned(out as *mut u64, created); // CreationTime
            std::ptr::write_unaligned(out.add(16) as *mut u64, kernel); // KernelTime
            std::ptr::write_unaligned(out.add(24) as *mut u64, user); // UserTime
            STATUS_SUCCESS
        }
        7 => {
            // ProcessDebugPort: 0 = not being debugged.
            put_ret(8);
            if len < 8 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(out as *mut usize, 0);
            STATUS_SUCCESS
        }
        0x12 => {
            // ProcessPriorityClass (PROCESS_PRIORITY_CLASS: 2 bytes)
            if !is_self {
                put_ret(0);
                return STATUS_ACCESS_DENIED;
            }
            put_ret(2);
            if len < 2 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let win_class = crate::kernel32::process::GetPriorityClass(h);
            if win_class == 0 {
                put_ret(0);
                return STATUS_ACCESS_DENIED;
            }
            let nt_class: u8 = match win_class {
                0x40 => 1,    // IDLE_PRIORITY_CLASS
                0x4000 => 5,  // BELOW_NORMAL_PRIORITY_CLASS
                0x8000 => 6,  // ABOVE_NORMAL_PRIORITY_CLASS
                0x80 => 3,    // HIGH_PRIORITY_CLASS
                0x100 => 4,   // REALTIME_PRIORITY_CLASS
                _ => 2,       // NORMAL_PRIORITY_CLASS
            };
            *out = 1; // Foreground
            *out.add(1) = nt_class;
            STATUS_SUCCESS
        }
        0x14 => {
            // ProcessHandleCount (4 bytes)
            put_ret(4);
            if len < 4 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let mut count = 0u32;
            if crate::kernel32::process::GetProcessHandleCount(h, &mut count) == 0 {
                put_ret(0);
                return if child.is_some() {
                    STATUS_ACCESS_DENIED
                } else {
                    STATUS_INVALID_HANDLE
                };
            }
            std::ptr::write_unaligned(out as *mut u32, count);
            STATUS_SUCCESS
        }
        0x15 => {
            // ProcessAffinityMask (8 bytes)
            if !is_self {
                put_ret(0);
                return STATUS_ACCESS_DENIED;
            }
            put_ret(8);
            if len < 8 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(
                out as *mut usize,
                crate::kernel32::process::current_process_affinity_mask(),
            );
            STATUS_SUCCESS
        }
        0x18 => {
            // ProcessSessionInformation (4 bytes)
            put_ret(4);
            if len < 4 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(out as *mut u32, 1);
            STATUS_SUCCESS
        }
        0x1A => {
            // ProcessWow64Information: 0 = native 64-bit process.
            put_ret(8);
            if len < 8 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(out as *mut usize, 0);
            STATUS_SUCCESS
        }
        0x1B | 0x2B | 60 => {
            // ProcessImageFileName (0x1B) / ProcessImageFileNameWin32 (0x2B) / ProcessCommandLineInformation (60)
            if class == 60 && !is_self {
                put_ret(0);
                return STATUS_ACCESS_DENIED;
            }
            let win_exe = if let Some(ref c) = child {
                c.exe_win.clone()
            } else {
                crate::process::try_config()
                    .map(|c| c.exe_path.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "C:\\Games\\Game.exe".to_string())
            };
            let path = if class == 0x1B {
                crate::path::win32_to_nt_device_path(&win_exe)
            } else if class == 60 {
                // ProcessCommandLineInformation
                if crate::process::try_config().is_some() {
                    from_wide(crate::process::cmdline_w())
                } else {
                    win_exe
                }
            } else {
                win_exe
            };
            let wide: Vec<u16> = path.encode_utf16().collect();
            let byte_len = wide.len() * 2;
            let needed = (16 + byte_len + 2) as u32;
            put_ret(needed);
            if len < needed || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, needed as usize);
            let buf_ptr = out.add(16);
            if byte_len > 0 {
                std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, buf_ptr, byte_len);
            }
            std::ptr::write_unaligned(out as *mut u16, byte_len as u16);
            std::ptr::write_unaligned(out.add(2) as *mut u16, (byte_len + 2) as u16);
            std::ptr::write_unaligned(out.add(8) as *mut usize, buf_ptr as usize);
            STATUS_SUCCESS
        }
        0x1D => {
            // ProcessBreakOnTermination (4 bytes)
            put_ret(4);
            if len < 4 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(out as *mut u32, 0);
            STATUS_SUCCESS
        }
        0x1E => {
            // ProcessDebugObjectHandle: anti-cheats require STATUS_PORT_NOT_SET (0xC0000353)
            put_ret(8);
            if len < 8 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(out as *mut usize, 0);
            STATUS_PORT_NOT_SET
        }
        0x1F => {
            // ProcessDebugFlags: 1 = NoDebugInherit (= NOT debugged)
            put_ret(4);
            if len < 4 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(out as *mut u32, 1);
            STATUS_SUCCESS
        }
        0x22 => {
            // Win64 ProcessExecuteFlags (Wine 12.0-rc2 dlls/ntdll/unix/process.c).
            // DEP enabled, thunk emulation disabled, policy permanent.
            put_ret(4);
            if len != 4 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if out.is_null() {
                return STATUS_ACCESS_VIOLATION;
            }
            out.cast::<u32>().write_unaligned(0x0d);
            STATUS_SUCCESS
        }
        0x24 => {
            // ProcessCookie (per-process random 32-bit cookie)
            if !is_self {
                put_ret(0);
                return STATUS_ACCESS_DENIED;
            }
            put_ret(4);
            if len < 4 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(out as *mut u32, crate::kernel32::process::process_cookie() as u32);
            STATUS_SUCCESS
        }
        0x2D => {
            // PHNT ntpsapi.h, ProcessAffinityUpdateMode. Return the same
            // guest policy bits as QueryProcessAffinityUpdateMode.
            use crate::kernel32::memory::{guest_io_accessible, write_guest_io_bytes};
            if !is_self {
                return STATUS_ACCESS_DENIED;
            }
            if !ret.is_null()
                && (!guest_io_accessible(ret as usize, 4, true)
                    || write_guest_io_bytes(ret.cast(), &4u32.to_ne_bytes()).is_err())
            {
                return STATUS_ACCESS_VIOLATION;
            }
            if len != 4 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let mode = crate::kernel32::process::affinity_update_mode();
            if !guest_io_accessible(out as usize, 4, true)
                || write_guest_io_bytes(out, &mode.to_ne_bytes()).is_err()
            {
                return STATUS_ACCESS_VIOLATION;
            }
            STATUS_SUCCESS
        }
        0x3D => {
            // ProcessProtectionInformation (PS_PROTECTION: 1 byte, 0 = unprotected)
            put_ret(1);
            if len < 1 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            *out = 0;
            STATUS_SUCCESS
        }
        0x4B => {
            // ProcessSubsystemInformation (4 bytes: 0 = SubsystemInformationTypeWin32)
            put_ret(4);
            if len < 4 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(out as *mut u32, 0);
            STATUS_SUCCESS
        }
        _ => {
            // Matches Windows NT kernel: unrecognized or unsupported PROCESSINFOCLASS
            // values return STATUS_INVALID_INFO_CLASS.
            log::debug!("NtQueryInformationProcess(class={class}) -> STATUS_INVALID_INFO_CLASS");
            put_ret(0);
            STATUS_INVALID_INFO_CLASS
        }
    }
}

pub unsafe extern "win64" fn NtSetInformationProcess(
    _h: HANDLE,
    class: u32,
    _info: *const c_void,
    _len: u32,
) -> NTSTATUS {
    log::debug!("NtSetInformationProcess(class={class}) accepted");
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtSetInformationThread(h: HANDLE, class: u32, info: *const c_void, len: u32) -> NTSTATUS {
    if class == 29 {
        return native_machine::set_wow_context(h, info, len);
    }
    // Anti-cheats probe ThreadHideFromDebugger (0x11) with non-zero length or non-null
    // buffer to detect naive stubs that unconditionally return STATUS_SUCCESS!
    if class == 0x11 {
        if len != 0 || !info.is_null() {
            return STATUS_INFO_LENGTH_MISMATCH;
        }
        let target = if h == crate::handles::CURRENT_THREAD {
            Some(crate::thread::ensure_current_thread_object())
        } else {
            crate::handles::get_as::<crate::thread::ThreadObj>(h)
        };
        let Some(t) = target else {
            return STATUS_INVALID_HANDLE;
        };
        t.hide_from_debugger.store(true, std::sync::atomic::Ordering::Release);
        return STATUS_SUCCESS;
    }
    log::debug!("NtSetInformationThread(class={class}) accepted");
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtQueryInformationThread(h: HANDLE, class: u32, out: *mut u8, len: u32, ret: *mut u32) -> NTSTATUS {
    let put_ret = |n: u32| {
        if !ret.is_null() {
            std::ptr::write_unaligned(ret, n);
        }
    };
    let tobj = if h == crate::handles::CURRENT_THREAD {
        Some(crate::thread::ensure_current_thread_object())
    } else {
        crate::handles::get_as::<crate::thread::ThreadObj>(h)
    };
    let child_thr = if tobj.is_none() {
        crate::handles::get_as::<crate::kernel32::process::ChildThreadObj>(h)
    } else {
        None
    };
    if tobj.is_none() && child_thr.is_none() {
        return STATUS_INVALID_HANDLE;
    }
    match class {
        0 => {
            // ThreadBasicInformation (48 bytes on x64)
            put_ret(48);
            if len < 48 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, 48);
            if let Some(ref t) = tobj {
                let exit_status = t.exit_code().unwrap_or(crate::kernel32::threads::STILL_ACTIVE);
                let tid = t.tid.load(std::sync::atomic::Ordering::Relaxed);
                let tebp = t.teb.load(std::sync::atomic::Ordering::Relaxed);
                let proc_mask = crate::kernel32::process::current_process_affinity_mask();
                let aff = t.affinity_mask.load(std::sync::atomic::Ordering::Acquire);
                let prio = t.priority.load(std::sync::atomic::Ordering::Relaxed);
                let base_prio = crate::kernel32::process::thread_base_priority(prio);
                std::ptr::write_unaligned(out as *mut u32, exit_status);
                std::ptr::write_unaligned(out.add(8) as *mut usize, tebp);
                std::ptr::write_unaligned(out.add(16) as *mut usize, std::process::id() as usize);
                std::ptr::write_unaligned(out.add(24) as *mut usize, tid);
                std::ptr::write_unaligned(out.add(32) as *mut usize, if aff == 0 { proc_mask } else { aff });
                std::ptr::write_unaligned(out.add(40) as *mut i32, base_prio);
                std::ptr::write_unaligned(out.add(44) as *mut i32, base_prio);
            } else if let Some(ref ct) = child_thr {
                let exit_status = ct.process.current_exit_code().unwrap_or(crate::kernel32::threads::STILL_ACTIVE);
                std::ptr::write_unaligned(out as *mut u32, exit_status);
                std::ptr::write_unaligned(out.add(16) as *mut usize, ct.process.pid as usize);
                std::ptr::write_unaligned(out.add(24) as *mut usize, ct.tid as usize);
            }
            STATUS_SUCCESS
        }
        1 => {
            // ThreadTimes (KERNEL_USER_TIMES: 32 bytes)
            let Some(ref t) = tobj else {
                put_ret(0);
                return STATUS_ACCESS_DENIED;
            };
            put_ret(32);
            if len < 32 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let (created, exited, kernel, user) = t.times_100ns();
            std::ptr::write_unaligned(out as *mut u64, created);
            std::ptr::write_unaligned(out.add(8) as *mut u64, exited);
            std::ptr::write_unaligned(out.add(16) as *mut u64, kernel);
            std::ptr::write_unaligned(out.add(24) as *mut u64, user);
            STATUS_SUCCESS
        }
        9 => {
            // ThreadQuerySetWin32StartAddress (8 bytes)
            let Some(ref t) = tobj else {
                log::warn!("NtQueryInformationThread(ThreadQuerySetWin32StartAddress): child thread query is not supported");
                put_ret(0);
                return STATUS_NOT_SUPPORTED;
            };
            put_ret(8);
            if len < 8 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let start = t.start_address.load(std::sync::atomic::Ordering::Acquire);
            std::ptr::write_unaligned(out as *mut usize, start);
            STATUS_SUCCESS
        }
        0x0C => {
            // ThreadAmILastThread (4 bytes)
            if tobj.is_none() {
                log::warn!("NtQueryInformationThread(ThreadAmILastThread): child thread query is not supported");
                put_ret(0);
                return STATUS_NOT_SUPPORTED;
            }
            put_ret(4);
            if len < 4 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let live = crate::thread::all_threads()
                .iter()
                .filter(|t| t.exit_code().is_none())
                .count();
            std::ptr::write_unaligned(out as *mut u32, (live <= 1) as u32);
            STATUS_SUCCESS
        }
        16 | 20 => {
            // ThreadIsIoPending, ThreadIsTerminated. Wine 12.0-rc2
            // dlls/ntdll/unix/thread.c uses an exact four-byte result.
            if len != 4 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if out.is_null() && class == 16 {
                return STATUS_ACCESS_DENIED;
            }
            let invalid = |p: usize| p == 0 || crate::kernel32::memory::inaccessible(p, 4, true).is_some();
            if invalid(out as usize) || (!ret.is_null() && invalid(ret as usize)) {
                return STATUS_ACCESS_VIOLATION;
            }
            let result = if class == 16 {
                let Some(t) = tobj.as_ref() else {
                    return STATUS_NOT_SUPPORTED;
                };
                let tid = t.tid.load(std::sync::atomic::Ordering::Acquire) as u32;
                crate::kernel32::threads::thread_io_pending(tid)
            } else if let Some(t) = tobj.as_ref() {
                t.exit_code().is_some()
            } else {
                child_thr.as_ref().is_some_and(|t| t.process.current_exit_code().is_some())
            };
            out.cast::<u32>().write_unaligned(result as u32);
            put_ret(4);
            STATUS_SUCCESS
        }
        0x11 => {
            // ThreadHideFromDebugger (1 byte)
            let Some(ref t) = tobj else {
                log::warn!("NtQueryInformationThread(ThreadHideFromDebugger): child thread query is not supported");
                put_ret(0);
                return STATUS_NOT_SUPPORTED;
            };
            put_ret(1);
            if len != 1 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let hidden = t.hide_from_debugger.load(std::sync::atomic::Ordering::Acquire);
            *out = hidden as u8;
            STATUS_SUCCESS
        }
        0x1D => {
            // ThreadWow64Context (29): WOW64_CONTEXT is 0x2CC (716) bytes.
            // Mirrors 64-bit Windows ntoskrnl and Wine 11.23 dlls/ntdll/unix/thread.c:
            // validate buffer length, non-null pointer, and i386 ContextFlags; because all
            // processes in this runtime are native 64-bit (no WOW64 subsystem;
            // ProcessWow64Information == 0, IsWow64Process == FALSE), fail honestly with
            // STATUS_INVALID_PARAMETER without modifying the caller's context buffer.
            const WOW64_CTX_LEN: u32 =
                std::mem::size_of::<crate::misc::wow64cpu::WOW64_CONTEXT>() as u32;
            const WOW64_CTX_I386: u32 = crate::misc::wow64cpu::CONTEXT_I386;
            const CTX_ARCH_MASK: u32 = 0x00FF_0000;
            const WOW64_CTX_KNOWN_MASK: u32 = crate::misc::wow64cpu::CONTEXT_I386_ALL
                | 0x0000_0040 // WOW64_CONTEXT_XSTATE
                | 0x0800_0000 // WOW64_CONTEXT_EXCEPTION_ACTIVE
                | 0x1000_0000 // WOW64_CONTEXT_SERVICE_ACTIVE
                | 0x4000_0000 // WOW64_CONTEXT_EXCEPTION_REQUEST
                | 0x8000_0000; // WOW64_CONTEXT_EXCEPTION_REPORTING
            if len != WOW64_CTX_LEN {
                put_ret(WOW64_CTX_LEN);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            put_ret(0);
            if out.is_null() {
                return STATUS_INVALID_PARAMETER;
            }
            let flags = std::ptr::read_unaligned(out as *const u32);
            if (flags & CTX_ARCH_MASK) != WOW64_CTX_I386 || (flags & !WOW64_CTX_KNOWN_MASK) != 0 {
                return STATUS_INVALID_PARAMETER;
            }
            STATUS_INVALID_PARAMETER
        }
        0x1E => {
            // ThreadGroupInformation (GROUP_AFFINITY: 16 bytes)
            let Some(ref t) = tobj else {
                log::warn!("NtQueryInformationThread(ThreadGroupInformation): child thread affinity query is not supported");
                put_ret(0);
                return STATUS_NOT_SUPPORTED;
            };
            put_ret(16);
            if len < 16 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let proc_mask = crate::kernel32::process::current_process_affinity_mask();
            let m = t.affinity_mask.load(std::sync::atomic::Ordering::Acquire);
            let mask = if m == 0 { proc_mask } else { m };
            let group = t.affinity_group.load(std::sync::atomic::Ordering::Acquire);
            std::ptr::write_bytes(out, 0, 16);
            std::ptr::write_unaligned(out as *mut usize, mask);
            std::ptr::write_unaligned(out.add(8) as *mut u16, group);
            STATUS_SUCCESS
        }
        0x26 => {
            // ThreadNameInformation (UNICODE_STRING header + UTF-16LE chars)
            let Some(ref t) = tobj else {
                log::warn!("NtQueryInformationThread(ThreadNameInformation): child thread query is not supported");
                put_ret(0);
                return STATUS_NOT_SUPPORTED;
            };
            let name = crate::thread::defer_lock(&t.name).clone();
            let wide: Vec<u16> = name.encode_utf16().collect();
            let byte_len = wide.len() * 2;
            let needed = (16 + byte_len + 2) as u32;
            put_ret(needed);
            if len < needed || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, needed as usize);
            let buf_ptr = out.add(16);
            if byte_len > 0 {
                std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, buf_ptr, byte_len);
            }
            std::ptr::write_unaligned(out as *mut u16, byte_len as u16);
            std::ptr::write_unaligned(out.add(2) as *mut u16, (byte_len + 2) as u16);
            std::ptr::write_unaligned(out.add(8) as *mut usize, buf_ptr as usize);
            STATUS_SUCCESS
        }
        _ => {
            // Matches Windows NT kernel: unrecognized or unsupported THREADINFOCLASS
            // values return STATUS_INVALID_INFO_CLASS.
            log::debug!("NtQueryInformationThread(class={class}) -> STATUS_INVALID_INFO_CLASS");
            put_ret(0);
            STATUS_INVALID_INFO_CLASS
        }
    }
}

pub unsafe extern "win64" fn NtQuerySystemInformation(class: u32, out: *mut u8, len: u32, ret: *mut u32) -> NTSTATUS {
    let put_ret = |n: u32| {
        if !ret.is_null() {
            std::ptr::write_unaligned(ret, n);
        }
    };
    match class {
        0 => {
            // SystemBasicInformation (64 bytes on x64)
            put_ret(64);
            if len < 64 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, 64);
            (out.add(4) as *mut u32).write_unaligned(156_250); // TimerResolution
            (out.add(8) as *mut u32).write_unaligned(0x1000); // PageSize
            let total_pages = (crate::process::physical_memory() / 0x1000) as u32;
            (out.add(12) as *mut u32).write_unaligned(total_pages); // NumberOfPhysicalPages
            (out.add(16) as *mut u32).write_unaligned(1); // LowestPhysicalPageNumber
            (out.add(20) as *mut u32).write_unaligned(total_pages); // HighestPhysicalPageNumber
            (out.add(24) as *mut u32).write_unaligned(0x10000); // AllocationGranularity
            (out.add(32) as *mut usize).write_unaligned(0x10000); // MinimumUserModeAddress
            (out.add(40) as *mut usize).write_unaligned(0x7FFF_FFFE_FFFF); // MaximumUserModeAddress
            let n = crate::process::num_cpus();
            let mask = if n >= 64 { usize::MAX } else { (1usize << n) - 1 };
            (out.add(48) as *mut usize).write_unaligned(mask); // ActiveProcessorsAffinityMask
            *out.add(56) = n as u8; // NumberOfProcessors
            STATUS_SUCCESS
        }
        1 => {
            // SystemProcessorInformation (12 bytes)
            put_ret(12);
            if len < 12 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, 12);
            (out as *mut u16).write_unaligned(9); // PROCESSOR_ARCHITECTURE_AMD64
            (out.add(2) as *mut u16).write_unaligned(6); // ProcessorLevel
            (out.add(8) as *mut u32).write_unaligned(0); // ProcessorFeatureBits
            STATUS_SUCCESS
        }
        2 => {
            // SystemPerformanceInformation (312 bytes)
            put_ret(312);
            if len < 312 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if out.is_null() {
                return STATUS_ACCESS_VIOLATION;
            }
            let Some(available) = crate::kernel32::sysinfo::try_available_physical_memory() else {
                return STATUS_UNSUCCESSFUL;
            };
            let Some(times) = crate::kernel32::time::processor_times_100ns() else {
                return STATUS_UNSUCCESSFUL;
            };
            // Wine 12.0-rc2 include/winternl.h: four LARGE_INTEGERs and
            // three operation counts precede AvailablePages. Offset 8 is
            // ReadTransferCount. Leave unavailable counters at zero.
            let idle = times.iter().fold(0u64, |sum, cpu| sum.saturating_add(cpu.idle));
            let avail_pages = (available / 0x1000).min(u32::MAX as u64) as u32;
            std::ptr::write_bytes(out, 0, 312);
            out.cast::<u64>().write_unaligned(idle);
            out.add(44).cast::<u32>().write_unaligned(avail_pages);
            let (committed, limit, peak) = system::system_commit_pages(available);
            out.add(48).cast::<[u32; 3]>().write_unaligned([committed, limit, peak]);
            STATUS_SUCCESS
        }
        3 => {
            // SystemTimeOfDayInformation (48 bytes)
            put_ret(48);
            if len < 48 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, 48);
            let now = now_filetime();
            let up = crate::kernel32::time::interrupt_time_100ns();
            (out as *mut u64).write_unaligned(now.saturating_sub(up)); // BootTime
            (out.add(8) as *mut u64).write_unaligned(now); // CurrentTime
            STATUS_SUCCESS
        }
        5 => {
            // SystemProcessInformation (single entry for our process, no debugger/cheat processes)
            let needed = 256u32;
            put_ret(needed);
            if len < needed || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, needed as usize);
            let n_threads = crate::thread::all_threads().len().max(1) as u32;
            (out.add(4) as *mut u32).write_unaligned(n_threads); // NumberOfThreads
            (out.add(80) as *mut usize).write_unaligned(std::process::id() as usize); // UniqueProcessId
            out.add(96).cast::<u32>().write_unaligned(crate::handles::live_count());
            out.add(200).cast::<u64>().write_unaligned(crate::kernel32::memory::committed_private_bytes());
            STATUS_SUCCESS
        }
        8 => {
            // SystemProcessorPerformanceInformation, one 48-byte record per
            // guest processor. KernelTime includes IdleTime as on Windows.
            let ncpus = crate::process::num_cpus() as usize;
            let needed = (ncpus * 48) as u32;
            put_ret(needed);
            if len < needed || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let Some(times) = crate::kernel32::time::processor_times_100ns()
                .filter(|records| records.len() == ncpus)
            else {
                return STATUS_UNSUCCESSFUL;
            };
            for (cpu, time) in times.into_iter().enumerate() {
                out.add(cpu * 48).cast::<[u64; 6]>().write_unaligned([
                    time.idle, time.kernel, time.user, 0, 0, 0,
                ]);
            }
            STATUS_SUCCESS
        }
        0x0B => {
            // SystemModuleInformation (RTL_PROCESS_MODULES with 1 clean ntoskrnl.exe entry)
            let needed = 304u32;
            put_ret(needed);
            if len < needed || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, needed as usize);
            (out as *mut u32).write_unaligned(1); // NumberOfModules = 1
            let path = b"\\SystemRoot\\system32\\ntoskrnl.exe\0";
            std::ptr::copy_nonoverlapping(path.as_ptr(), out.add(48), path.len());
            STATUS_SUCCESS
        }
        18 => {
            // SystemPageFileInformation enumerates named NT paging files.
            // The runtime does not create any. Darwin swap contributes to
            // the commit limit, but has no corresponding guest file name.
            put_ret(0);
            STATUS_SUCCESS
        }
        21 => {
            // SYSTEM_CACHE_INFORMATION reports the guest cache only. There
            // are no guest-managed cache pages. Do not count the host's
            // entire system file cache as memory used by this process.
            if !ret.is_null() && registry::write(ret.cast(), &64u32.to_le_bytes()).is_err() {
                return STATUS_ACCESS_VIOLATION;
            }
            if len < 64 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let (low, high, flags) = crate::kernel32::memory::guest_file_cache_limits();
            let mut record = [0u8; 64];
            record[24..32].copy_from_slice(&(low / 4096).to_le_bytes());
            record[32..40].copy_from_slice(&(high / 4096).to_le_bytes());
            record[60..64].copy_from_slice(&flags.to_le_bytes());
            registry::write(out, &record).map_or_else(|e| e, |_| STATUS_SUCCESS)
        }
        28 => {
            // SYSTEM_TIME_ADJUSTMENT_QUERY is two DWORDs, a BOOLEAN and
            // three bytes of padding. Use the same fixed guest increment as
            // GetSystemTimeAdjustment (Wine 12.0-rc2 unix/system.c).
            put_ret(12);
            if len != 12 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if out.is_null() {
                return STATUS_ACCESS_VIOLATION;
            }
            let increment = crate::kernel32::time::SYSTEM_TIME_INCREMENT;
            out.cast::<[u32; 3]>().write_unaligned([increment, increment, 1]);
            STATUS_SUCCESS
        }
        0x23 => {
            // SystemKernelDebuggerInformation (2 bytes):
            // KdDebuggerEnabled = 0, KdDebuggerNotPresent = 1
            put_ret(2);
            if len < 2 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            *out = 0; // KdDebuggerEnabled = FALSE
            *out.add(1) = 1; // KdDebuggerNotPresent = TRUE
            STATUS_SUCCESS
        }
        0x49 => {
            // SystemLogicalProcessorInformation
            let mut io_len = len;
            let saved = teb::last_error();
            let ok = crate::kernel32::sysinfo::GetLogicalProcessorInformation(out, &mut io_len);
            teb::set_last_error(saved);
            put_ret(io_len);
            if ok != 0 {
                STATUS_SUCCESS
            } else {
                STATUS_INFO_LENGTH_MISMATCH
            }
        }
        0x67 => {
            // SystemCodeIntegrityInformation (8 bytes):
            // Length = 8, CodeIntegrityOptions = 0x01 (CODEINTEGRITY_OPTION_ENABLED, TESTSIGNING = 0)
            put_ret(8);
            if len < 8 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            (out as *mut u32).write_unaligned(8);
            (out.add(4) as *mut u32).write_unaligned(0x01); // CODEINTEGRITY_OPTION_ENABLED
            STATUS_SUCCESS
        }
        83 | 107 => {
            // The non-Ex queries select processor group zero or RelationAll.
            let query = if class == 83 { 0u32 } else { 0xffff };
            NtQuerySystemInformationEx(class, std::ptr::addr_of!(query).cast(), 4, out, len, ret)
        }
        // These classes require a process-handle query in the Ex API.
        // Preserve ReturnLength on this early validation failure.
        175 | 181 | 230 => STATUS_INVALID_PARAMETER,
        0x9F => {
            // SystemKernelDebuggerInformationEx (3 bytes: Allowed=0, Enabled=0, Present=0)
            put_ret(3);
            if len < 3 || out.is_null() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_bytes(out, 0, 3);
            STATUS_SUCCESS
        }
        _ => {
            // Matches Windows NT kernel: unrecognized or unsupported SYSTEM_INFORMATION_CLASS
            // values return STATUS_INVALID_INFO_CLASS.
            log::debug!("NtQuerySystemInformation(class={class}) -> STATUS_INVALID_INFO_CLASS");
            put_ret(0);
            STATUS_INVALID_INFO_CLASS
        }
    }
}

pub unsafe extern "win64" fn RtlVerifyVersionInfo(
    v: *const crate::kernel32::sysinfo::OSVERSIONINFOEXW,
    type_mask: u32,
    cond_mask: u64,
) -> NTSTATUS {
    // Share the ordered component comparison with kernel32. Preserve both
    // failure codes in Wine 12.0-rc2 dlls/ntdll/version.c without leaving
    // the Win32 wrapper's LastError on the calling thread.
    let saved = teb::last_error();
    let ok = crate::kernel32::sysinfo::VerifyVersionInfoW(v, type_mask, cond_mask);
    let error = teb::last_error();
    teb::set_last_error(saved);
    if ok != 0 {
        STATUS_SUCCESS
    } else if error == err::ERROR_BAD_ARGUMENTS {
        STATUS_INVALID_PARAMETER
    } else {
        STATUS_REVISION_MISMATCH
    }
}

pub unsafe extern "win64" fn RtlAreLongPathsEnabled() -> u8 {
    1
}

pub unsafe extern "win64" fn RtlDllShutdownInProgress() -> u8 {
    teardown::shutting_down() as u8
}

static TIMER_RES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(156_250);

pub unsafe extern "win64" fn NtSetTimerResolution(desired: u32, set: u8, current: *mut u32) -> NTSTATUS {
    if set != 0 {
        TIMER_RES.store(desired.max(5000), std::sync::atomic::Ordering::Relaxed);
    }
    if !current.is_null() {
        std::ptr::write_unaligned(current, TIMER_RES.load(std::sync::atomic::Ordering::Relaxed));
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtQueryTimerResolution(min: *mut u32, max: *mut u32, cur: *mut u32) -> NTSTATUS {
    if min.is_null() || max.is_null() || cur.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    std::ptr::write_unaligned(min, 156_250);
    std::ptr::write_unaligned(max, 5000);
    std::ptr::write_unaligned(cur, TIMER_RES.load(std::sync::atomic::Ordering::Relaxed));
    STATUS_SUCCESS
}

/// Convert an NT `PLARGE_INTEGER` timeout/interval (100ns units; negative = relative,
/// positive = absolute UTC FILETIME, null = infinite) into an `Option<Duration>`.
/// Preserves sub-millisecond non-zero intervals (minimum 1 µs) so callers do not
/// silently truncate short relative waits to 0 ms.
unsafe fn nt_timeout_to_duration(timeout: *const i64) -> Option<std::time::Duration> {
    if timeout.is_null() {
        return None;
    }
    let v = std::ptr::read_unaligned(timeout);
    if v == 0 {
        return Some(std::time::Duration::ZERO);
    }
    if v < 0 {
        let nanos = v.unsigned_abs().saturating_mul(100).max(1_000);
        Some(std::time::Duration::from_nanos(nanos))
    } else {
        let now = now_filetime() as i64;
        if v <= now {
            Some(std::time::Duration::ZERO)
        } else {
            let delta_100ns = (v - now) as u64;
            let nanos = delta_100ns.saturating_mul(100).max(1_000);
            Some(std::time::Duration::from_nanos(nanos))
        }
    }
}

pub unsafe extern "win64" fn NtDelayExecution(alertable: u8, interval: *const i64) -> NTSTATUS {
    if interval.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let dur = nt_timeout_to_duration(interval);
    if alertable != 0 {
        if crate::handles::alertable_sleep_duration(dur) {
            return alerts::interruption();
        }
        return STATUS_SUCCESS;
    }
    match dur {
        None => {
            let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::Sleep, u64::MAX);
            if crate::wait_trace::enabled() {
                crate::wait_trace::begin_active_wait(
                    crate::wait_trace::WaitObjKind::Sleep,
                    u64::MAX,
                    0,
                    0,
                    crate::hitch::now_ns(),
                );
            }
            loop {
                std::thread::park();
            }
        }
        Some(d) if d.is_zero() => std::thread::yield_now(),
        Some(d) => {
            let ms_arg = d.as_millis().min(u64::MAX as u128) as u64;
            let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::Sleep, ms_arg);
            let tracing = crate::wait_trace::enabled();
            let t0 = if tracing {
                let t = crate::hitch::now_ns();
                crate::wait_trace::begin_active_wait(
                    crate::wait_trace::WaitObjKind::Sleep,
                    ms_arg,
                    0,
                    crate::wait_trace::WAIT_FLAG_HAD_TIMEOUT,
                    t,
                );
                t
            } else {
                0
            };
            std::thread::sleep(d);
            if tracing {
                crate::wait_trace::record_wait_end(
                    crate::wait_trace::WaitObjKind::Sleep,
                    ms_arg,
                    0,
                    t0,
                    crate::hitch::now_ns(),
                    crate::wait_trace::WaitOutcome::TimedOut,
                    crate::wait_trace::WAIT_FLAG_HAD_TIMEOUT,
                    crate::wait_trace::WakeInfo::empty(),
                );
            }
        }
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtYieldExecution() -> NTSTATUS {
    libc::sched_yield();
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtCompareObjects(first: HANDLE, second: HANDLE) -> NTSTATUS {
    crate::kernel32::module::compare_objects(first, second)
}

const STATUS_HANDLE_NOT_CLOSABLE: NTSTATUS = 0xc000_0235u32 as i32;

pub unsafe extern "win64" fn NtClose(h: HANDLE) -> NTSTATUS {
    if crate::handles::is_protected_from_close(h) {
        return STATUS_HANDLE_NOT_CLOSABLE;
    }
    let saved = teb::last_error();
    let closed = if crate::handles::get(h).is_some_and(|obj| obj.type_name() == "RegKey") {
        // Registry watches are keyed by the handle that registered them.
        // Closing an unrelated duplicate must not retire the original watch.
        crate::advapi32::RegCloseKey(h) == 0
    } else {
        crate::kernel32::threads::CloseHandle(h) != 0
    };
    teb::set_last_error(saved);
    if closed { STATUS_SUCCESS } else { STATUS_INVALID_HANDLE }
}

// Heap
pub unsafe extern "win64" fn RtlAllocateHeap(h: HANDLE, flags: u32, size: usize) -> *mut c_void {
    crate::kernel32::memory::HeapAlloc(h, flags, size)
}
pub unsafe extern "win64" fn RtlFreeHeap(h: HANDLE, flags: u32, p: *mut c_void) -> u8 {
    crate::kernel32::memory::HeapFree(h, flags, p) as u8
}
pub unsafe extern "win64" fn RtlReAllocateHeap(h: HANDLE, flags: u32, p: *mut c_void, size: usize) -> *mut c_void {
    crate::kernel32::memory::HeapReAlloc(h, flags, p, size)
}
pub unsafe extern "win64" fn RtlSizeHeap(h: HANDLE, flags: u32, p: *mut c_void) -> usize {
    crate::kernel32::memory::HeapSize(h, flags, p)
}

// Memory
// Wine 12.0-rc2 dlls/ntdll/string.c and ntdll.spec. Copyright 2000
// Alexandre Julliard and Jon Griffiths, 2003 Thomas Mertes. LGPL-2.1-or-later.
// @exports RtlCopyMemoryNonTemporal
pub use self::RtlCopyMemory as RtlCopyMemoryNonTemporal;

pub unsafe extern "win64" fn RtlFillMemoryUlong(dst: *mut u32, len: u32, value: u32) {
    for i in 0..len as usize / 4 {
        dst.add(i).write_unaligned(value);
    }
}

pub unsafe extern "win64" fn RtlCompareMemoryUlong(src: *const u32, len: usize, value: u32) -> usize {
    let words = len / 4;
    (0..words).find(|&i| src.add(i).read_unaligned() != value).unwrap_or(words) * 4
}

pub unsafe extern "win64" fn RtlZeroMemory(d: *mut u8, n: usize) {
    std::ptr::write_bytes(d, 0, n)
}
pub unsafe extern "win64" fn RtlFillMemory(d: *mut u8, n: usize, v: u8) {
    std::ptr::write_bytes(d, v, n)
}
pub unsafe extern "win64" fn RtlMoveMemory(d: *mut u8, s: *const u8, n: usize) {
    std::ptr::copy(s, d, n)
}
pub unsafe extern "win64" fn RtlCopyMemory(d: *mut u8, s: *const u8, n: usize) {
    std::ptr::copy(s, d, n)
}
pub unsafe extern "win64" fn RtlCompareMemory(a: *const u8, b: *const u8, n: usize) -> usize {
    (0..n).find(|&i| *a.add(i) != *b.add(i)).unwrap_or(n)
}

// Strings
#[repr(C)]
pub struct UNICODE_STRING {
    pub len: u16,
    pub max: u16,
    pub buf: *mut u16,
}

#[repr(C)]
pub struct ANSI_STRING {
    pub len: u16,
    pub max: u16,
    pub buf: *mut u8,
}

pub unsafe extern "win64" fn RtlInitUnicodeString(us: *mut UNICODE_STRING, s: LPCWSTR) {
    if us.is_null() {
        return;
    }
    let n = if s.is_null() { 0 } else { crate::strings::wcslen(s) };
    let bytes = n.saturating_mul(2).min(0xFFFC) as u16;
    std::ptr::write_unaligned(
        us,
        UNICODE_STRING {
            len: bytes,
            max: if s.is_null() { 0 } else { bytes + 2 },
            buf: s as *mut u16,
        },
    );
}

// Output-only string descriptors may have an uninitialized Length. Read only
// MaximumLength and Buffer until the operation publishes the new length.
unsafe fn output_unicode(dst: *mut UNICODE_STRING) -> UNICODE_STRING {
    UNICODE_STRING {
        len: 0,
        max: std::ptr::addr_of!((*dst).max).read_unaligned(),
        buf: std::ptr::addr_of!((*dst).buf).read_unaligned(),
    }
}

pub(crate) fn upcase_unit(unit: u16) -> u16 {
    language::case_unit(unit, true).unwrap_or_else(|| crate::strings::wupper(unit))
}

pub unsafe extern "win64" fn RtlFreeUnicodeString(us: *mut UNICODE_STRING) {
    if us.is_null() {
        return;
    }
    let cur = std::ptr::read_unaligned(us);
    if !cur.buf.is_null() {
        heap::free(cur.buf as *mut c_void);
    }
    std::ptr::write_unaligned(
        us,
        UNICODE_STRING {
            len: 0,
            max: 0,
            buf: std::ptr::null_mut(),
        },
    );
}

pub unsafe extern "win64" fn RtlInitAnsiString(dest: *mut ANSI_STRING, src: LPCSTR) {
    if dest.is_null() {
        return;
    }
    if src.is_null() {
        std::ptr::write_unaligned(
            dest,
            ANSI_STRING {
                len: 0,
                max: 0,
                buf: std::ptr::null_mut(),
            },
        );
        return;
    }
    let len = crate::strings::strlen(src).min(0xFFFE) as u16;
    std::ptr::write_unaligned(
        dest,
        ANSI_STRING {
            len,
            max: len + 1,
            buf: src as *mut u8,
        },
    );
}

static RAND_STATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub unsafe extern "win64" fn RtlRandomEx(seed: *mut u32) -> u32 {
    let s = if seed.is_null() { RAND_STATE.load(std::sync::atomic::Ordering::Relaxed) } else { seed.read_unaligned() };
    let n = s.wrapping_mul(0x7FFF_FFED).wrapping_add(0x7FFF_FFC3) % 0x7FFF_FFFF;
    if !seed.is_null() {
        seed.write_unaligned(n);
    } else {
        RAND_STATE.store(n, std::sync::atomic::Ordering::Relaxed);
    }
    n
}
pub unsafe extern "win64" fn RtlRandom(seed: *mut u32) -> u32 {
    RtlRandomEx(seed)
}
pub unsafe extern "win64" fn RtlGenRandom(buf: *mut c_void, len: u32) -> u8 {
    libc::arc4random_buf(buf, len as usize);
    1
}

// Critical sections under their Rtl names.
pub unsafe extern "win64" fn RtlInitializeCriticalSection(cs: *mut crate::sync::CriticalSection) -> NTSTATUS {
    crate::sync::InitializeCriticalSection(cs);
    STATUS_SUCCESS
}
pub unsafe extern "win64" fn RtlInitializeCriticalSectionAndSpinCount(cs: *mut crate::sync::CriticalSection, spin: u32) -> NTSTATUS {
    crate::sync::InitializeCriticalSectionAndSpinCount(cs, spin);
    STATUS_SUCCESS
}
pub unsafe extern "win64" fn RtlEnterCriticalSection(cs: *mut crate::sync::CriticalSection) -> NTSTATUS {
    crate::sync::EnterCriticalSection(cs);
    STATUS_SUCCESS
}
pub unsafe extern "win64" fn RtlLeaveCriticalSection(cs: *mut crate::sync::CriticalSection) -> NTSTATUS {
    crate::sync::LeaveCriticalSection(cs);
    STATUS_SUCCESS
}
pub unsafe extern "win64" fn RtlTryEnterCriticalSection(cs: *mut crate::sync::CriticalSection) -> u8 {
    crate::sync::TryEnterCriticalSection(cs) as u8
}
pub unsafe extern "win64" fn RtlDeleteCriticalSection(cs: *mut crate::sync::CriticalSection) -> NTSTATUS {
    crate::sync::DeleteCriticalSection(cs);
    STATUS_SUCCESS
}
pub unsafe extern "win64" fn RtlIsCriticalSectionLockedByThread(cs: *const crate::sync::CriticalSection) -> u32 {
    if cs.is_null() {
        return 0;
    }
    crate::sync::is_cs_locked_by_thread(cs, teb::thread_id() as usize) as u32
}
pub unsafe extern "win64" fn RtlAcquireSRWLockExclusive(p: *mut c_void) {
    crate::sync::AcquireSRWLockExclusive(p)
}
pub unsafe extern "win64" fn RtlReleaseSRWLockExclusive(p: *mut c_void) {
    crate::sync::ReleaseSRWLockExclusive(p)
}
pub unsafe extern "win64" fn RtlAcquireSRWLockShared(p: *mut c_void) {
    crate::sync::AcquireSRWLockShared(p)
}
pub unsafe extern "win64" fn RtlReleaseSRWLockShared(p: *mut c_void) {
    crate::sync::ReleaseSRWLockShared(p)
}
pub unsafe extern "win64" fn RtlInitializeSRWLock(p: *mut c_void) {
    crate::sync::InitializeSRWLock(p)
}

fn vm_err_to_ntstatus(e: crate::kernel32::memory::NtVmError) -> NTSTATUS {
    use crate::kernel32::memory::NtVmError;
    match e {
        NtVmError::InvalidHandle => STATUS_INVALID_HANDLE,
        NtVmError::AccessDenied => STATUS_ACCESS_DENIED,
        NtVmError::InvalidParameter => STATUS_INVALID_PARAMETER,
        NtVmError::InvalidPageProtection => STATUS_INVALID_PAGE_PROTECTION,
        NtVmError::ConflictingAddresses => STATUS_CONFLICTING_ADDRESSES,
        NtVmError::NoMemory => STATUS_NO_MEMORY,
        NtVmError::PrivilegeNotHeld => STATUS_PRIVILEGE_NOT_HELD,
        NtVmError::MemoryNotAllocated => STATUS_MEMORY_NOT_ALLOCATED,
        NtVmError::FreeVmNotAtBase => STATUS_FREE_VM_NOT_AT_BASE,
        NtVmError::UnableToFreeVm => STATUS_UNABLE_TO_FREE_VM,
        NtVmError::NotCommitted => STATUS_NOT_COMMITTED,
        NtVmError::AccessViolation => STATUS_ACCESS_VIOLATION,
    }
}

pub unsafe extern "win64" fn NtAllocateVirtualMemoryEx(
    proc_: HANDLE,
    base_addr: *mut *mut c_void,
    region_size: *mut usize,
    alloc_type: u32,
    page_prot: u32,
    ext_params: *mut c_void,
    ext_count: u32,
) -> NTSTATUS {
    use crate::kernel32::memory::{nt_virtual_alloc_extended, MEM_COMMIT};
    let protection = (alloc_type & MEM_COMMIT != 0).then_some(page_prot);
    system::transform_range(base_addr, region_size, protection, |address, size| {
        nt_virtual_alloc_extended(proc_, address, size, alloc_type, page_prot, ext_params, ext_count)
            .map_err(vm_err_to_ntstatus)
    })
}

#[path = "ntdll/wnf682.rs"]
pub(crate) mod wnf682;
// @exports NtQueryWnfStateData RtlQueryWnfStateData
pub use wnf682::{NtQueryWnfStateData, RtlQueryWnfStateData};

pub unsafe extern "win64" fn RtlSubscribeWnfStateChangeNotification(
    sub_out: *mut usize,
    _state_name: u64,
    _change_stamp: u32,
    _cb: *const c_void,
    _ctx: *mut c_void,
    _type_id: *const c_void,
    _group: u32,
    _flags: u32,
) -> NTSTATUS {
    static NEXT_WNF: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0x1000);
    if !sub_out.is_null() {
        *sub_out = NEXT_WNF.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlUnsubscribeWnfNotificationWaitForCompletion(_sub: usize) -> NTSTATUS {
    STATUS_SUCCESS
}

/// Native-unsupported: Windows Kernel Transaction Manager (KTM / Transactional NTFS,
/// deprecated by Microsoft) has no equivalent kernel transaction object on Darwin/APFS.
/// Matches Windows when TxF / KTM is unavailable on non-NTFS volumes (`STATUS_NOT_IMPLEMENTED`).
pub unsafe extern "win64" fn NtCreateTransaction(
    out: *mut HANDLE,
    _access: u32,
    _obj_attr: *const c_void,
    _uow: *const u8,
    _tm: HANDLE,
    _create_opts: u32,
    _iso_level: u32,
    _iso_flags: u32,
    _timeout: *const i64,
    _desc: *const UNICODE_STRING,
) -> NTSTATUS {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    log::debug!("NtCreateTransaction: KTM/TxF unavailable on Darwin/APFS -> STATUS_NOT_IMPLEMENTED");
    STATUS_NOT_IMPLEMENTED
}

/// Native-unsupported: KTM / Transactional NTFS does not exist on Darwin/APFS.
/// Returns `STATUS_INVALID_HANDLE` for a NULL handle and `STATUS_NOT_IMPLEMENTED` otherwise.
pub unsafe extern "win64" fn NtCommitTransaction(txn: HANDLE, _wait: u8) -> NTSTATUS {
    if txn.is_null() {
        return STATUS_INVALID_HANDLE;
    }
    log::debug!("NtCommitTransaction: KTM/TxF unavailable on Darwin/APFS -> STATUS_NOT_IMPLEMENTED");
    STATUS_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn RtlQueryPerformanceCounter(out: *mut i64) -> i32 {
    crate::kernel32::time::QueryPerformanceCounter(out)
}
pub unsafe extern "win64" fn RtlQueryPerformanceFrequency(out: *mut i64) -> i32 {
    crate::kernel32::time::QueryPerformanceFrequency(out)
}

pub unsafe extern "win64" fn RtlIsProcessorFeaturePresent(f: u32) -> u8 {
    crate::kernel32::sysinfo::processor_feature(f) as u8
}

// Wine 12.0-rc2 dlls/ntdll/misc.c and ntdll.spec define the same Win64
// provider APIs as advapi32. All producers share one process-local registry.
// Copyright 2000 Juergen Schmied, 2010 Marcus Meissner.
// SPDX-License-Identifier: LGPL-2.1-or-later
// @exports EtwEventActivityIdControl EtwEventEnabled EtwEventProviderEnabled EtwEventSetInformation
// @exports EtwEventUnregister EtwEventWriteEx EtwEventWriteString EtwEventWriteTransfer
// @exports EtwGetTraceEnableFlags EtwGetTraceEnableLevel EtwGetTraceLoggerHandle
// @exports EtwLogTraceEvent EtwRegisterTraceGuidsA EtwTraceMessage EtwTraceMessageVa
pub use crate::advapi32::{
    EventActivityIdControl as EtwEventActivityIdControl, EventEnabled as EtwEventEnabled,
    EventProviderEnabled as EtwEventProviderEnabled, EventSetInformation as EtwEventSetInformation,
    EventUnregister as EtwEventUnregister, EventWriteEx as EtwEventWriteEx,
    EventWriteString as EtwEventWriteString, EventWriteTransfer as EtwEventWriteTransfer,
    GetTraceEnableFlags as EtwGetTraceEnableFlags, GetTraceEnableLevel as EtwGetTraceEnableLevel,
    GetTraceLoggerHandle as EtwGetTraceLoggerHandle, RegisterTraceGuidsA as EtwRegisterTraceGuidsA,
    TraceEvent as EtwLogTraceEvent, TraceMessage as EtwTraceMessage,
    TraceMessageVa as EtwTraceMessageVa,
};

// phnt/ntwmi.h, ETW_NT_FLAGS_TRACE_HEADER. The other packet types have
// distinct layouts and must not be decoded as an EVENT_TRACE_HEADER.
pub unsafe extern "win64" fn NtTraceEvent(
    logger: HANDLE,
    flags: u32,
    size: u32,
    fields: *const u8,
) -> NTSTATUS {
    if flags != 0x100 {
        return STATUS_NOT_SUPPORTED;
    }
    match crate::advapi32::trace_classic_header(logger as u64, fields, size) {
        0 => STATUS_SUCCESS,
        err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
        err::ERROR_NOT_ENOUGH_MEMORY => STATUS_NO_MEMORY,
        err::ERROR_MORE_DATA => STATUS_BUFFER_OVERFLOW,
        _ => STATUS_INVALID_PARAMETER,
    }
}

pub unsafe extern "win64" fn EtwRegisterTraceGuidsW(
    callback: *const c_void,
    context: *mut c_void,
    control: *const u8,
    count: u32,
    classes: *mut u8,
    image: LPCWSTR,
    resource: LPCWSTR,
    out: *mut u64,
) -> u32 {
    // Local registration does not install MOF resources. The shared
    // backend rejects either non-null path before reading the strings.
    crate::advapi32::classic_register(
        callback, context, control, count, classes, image.cast(), resource.cast(), out,
    )
}

pub unsafe extern "win64" fn EtwUnregisterTraceGuids(registration: u64) -> u32 {
    crate::advapi32::classic_unregister_guest(registration)
}

pub unsafe extern "win64" fn EtwEventRegister(
    guid: *const GUID, callback: *const c_void, context: *mut c_void, handle: *mut u64,
) -> u32 {
    crate::advapi32::EventRegister(guid.cast(), callback, context, handle)
}

pub unsafe extern "win64" fn EtwEventWrite(
    handle: u64, descriptor: *const c_void, count: u32, data: *const c_void,
) -> u32 {
    EtwEventWriteTransfer(handle, descriptor, std::ptr::null(), std::ptr::null(), count, data)
}

// ---------------------------------------------------------------------------
// Direct Virtual Memory, Context, VEH & Loader NT APIs (Anti-Cheat / Packer)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NtAllocateVirtualMemory(
    proc_: HANDLE,
    base_addr: *mut *mut c_void,
    _zero_bits: usize,
    region_size: *mut usize,
    alloc_type: u32,
    protect: u32,
) -> NTSTATUS {
    use crate::kernel32::memory::{nt_virtual_alloc, MEM_COMMIT, MEM_RESERVE_PLACEHOLDER};
    // MEM_RESERVE_PLACEHOLDER is only valid via NtAllocateVirtualMemoryEx / VirtualAlloc2.
    if alloc_type & MEM_RESERVE_PLACEHOLDER != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let protection = (alloc_type & MEM_COMMIT != 0).then_some(protect);
    system::transform_range(base_addr, region_size, protection, |address, size| {
        nt_virtual_alloc(proc_, address, size, alloc_type, protect, 0x10000).map_err(vm_err_to_ntstatus)
    })
}

pub unsafe extern "win64" fn ZwAllocateVirtualMemory(
    proc_: HANDLE,
    base_addr: *mut *mut c_void,
    zero_bits: usize,
    region_size: *mut usize,
    alloc_type: u32,
    protect: u32,
) -> NTSTATUS {
    NtAllocateVirtualMemory(proc_, base_addr, zero_bits, region_size, alloc_type, protect)
}

pub unsafe extern "win64" fn NtFreeVirtualMemory(
    proc_: HANDLE,
    base_addr: *mut *mut c_void,
    region_size: *mut usize,
    free_type: u32,
) -> NTSTATUS {
    use crate::kernel32::memory::{
        free_range, nt_virtual_free, protect_output_accessible, PAGE_NOACCESS,
    };
    system::transform_range(base_addr, region_size, None, |address, size| {
        // A zero-sized release covers the entire allocation, even when
        // the base page and the parameter slots have different protections.
        if let Some((start, span)) = free_range(address, size, free_type) {
            for p in [base_addr as usize, region_size as usize] {
                if !protect_output_accessible(p, size_of::<usize>(), start, span, PAGE_NOACCESS) {
                    return Err(STATUS_ACCESS_VIOLATION);
                }
            }
        }
        nt_virtual_free(proc_, address, size, free_type).map_err(vm_err_to_ntstatus)
    })
}

pub unsafe extern "win64" fn ZwFreeVirtualMemory(
    proc_: HANDLE,
    base_addr: *mut *mut c_void,
    region_size: *mut usize,
    free_type: u32,
) -> NTSTATUS {
    NtFreeVirtualMemory(proc_, base_addr, region_size, free_type)
}

pub unsafe extern "win64" fn NtProtectVirtualMemory(
    proc_: HANDLE,
    base_addr: *mut *mut c_void,
    region_size: *mut usize,
    new_protect: u32,
    old_protect: *mut u32,
) -> NTSTATUS {
    system::transform_range(base_addr, region_size, Some(new_protect), |address, size| {
        crate::kernel32::memory::nt_virtual_protect(
            proc_, address as *mut c_void, size, new_protect, old_protect,
        )
        .map_err(vm_err_to_ntstatus)
    })
}

pub unsafe extern "win64" fn ZwProtectVirtualMemory(
    proc_: HANDLE,
    base_addr: *mut *mut c_void,
    region_size: *mut usize,
    new_protect: u32,
    old_protect: *mut u32,
) -> NTSTATUS {
    NtProtectVirtualMemory(proc_, base_addr, region_size, new_protect, old_protect)
}

pub unsafe extern "win64" fn NtQueryVirtualMemory(
    proc_: HANDLE,
    base_addr: *const c_void,
    info_class: u32,
    info: *mut c_void,
    len: usize,
    ret_len: *mut usize,
) -> NTSTATUS {
    if info_class == 1 {
        // MemoryWorkingSetInformation enumerates registered guest mappings.
        // The PSAPI helper also validates the process and return-length slot.
        return crate::kernel32::psapi::query_working_set(proc_, info, len, ret_len);
    }
    if info_class == 4 {
        // MemoryWorkingSetExInformation consumes address/flag records.
        // The shared PSAPI helper validates the pseudo-handle and both buffers.
        return crate::kernel32::psapi::query_working_set_ex(proc_, info, len, ret_len);
    }
    if !ret_len.is_null()
        && crate::kernel32::memory::inaccessible(ret_len as usize, size_of::<usize>(), true).is_some()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    if let Err(e) = crate::kernel32::memory::check_vm_process_handle(proc_) {
        let st = vm_err_to_ntstatus(e);
        if !ret_len.is_null() {
            std::ptr::write_unaligned(ret_len, 0);
        }
        log::debug!("NtQueryVirtualMemory(proc={proc_:p}, class={info_class}, {base_addr:p}) -> {st:#x}");
        return st;
    }
    match info_class {
        // MemoryRegionInformation and MemoryImageInformation use the same
        // registered guest views as the Win32 memory queries.
        3 | 6 => crate::kernel32::memory::query_virtual_memory_details(
            base_addr, info_class, info, len, ret_len,
        ),
        0 => {
            // MemoryBasicInformation
            let saved = teb::last_error();
            let got = crate::kernel32::memory::VirtualQueryEx(
                proc_,
                base_addr,
                info as *mut crate::kernel32::memory::MemoryBasicInformation,
                len,
            );
            let error = teb::last_error();
            teb::set_last_error(saved);
            log::trace!("NtQueryVirtualMemory(Basic, proc={proc_:p}, {base_addr:p}) -> got={got}");
            if !ret_len.is_null() {
                std::ptr::write_unaligned(ret_len, got);
            }
            if got != 0 {
                STATUS_SUCCESS
            } else if error == err::ERROR_NOACCESS {
                STATUS_ACCESS_VIOLATION
            } else if error == err::ERROR_INSUFFICIENT_BUFFER {
                STATUS_INFO_LENGTH_MISMATCH
            } else {
                STATUS_INVALID_PARAMETER
            }
        }
        2 => {
            // MemoryMappedFilenameInformation (UNICODE_STRING + NUL-terminated UTF-16 NT device path)
            let addr = base_addr as usize;
            let mapped = crate::try_loader()
                .and_then(|l| l.module_from_address(addr).and_then(|h| l.module_path(Some(h))))
                .map(Some)
                .or_else(|| crate::kernel32::file::mapped_file_path_at(addr));
            let win_path = match mapped {
                Some(Some(p)) => p,
                Some(None) => {
                    if !ret_len.is_null() {
                        std::ptr::write_unaligned(ret_len, 0);
                    }
                    log::debug!("NtQueryVirtualMemory(MemoryMappedFilenameInformation, {base_addr:p}) -> STATUS_FILE_INVALID (anonymous section)");
                    return STATUS_FILE_INVALID;
                }
                None => {
                    if !ret_len.is_null() {
                        std::ptr::write_unaligned(ret_len, 0);
                    }
                    log::debug!("NtQueryVirtualMemory(MemoryMappedFilenameInformation, {base_addr:p}) -> STATUS_INVALID_ADDRESS");
                    return STATUS_INVALID_ADDRESS;
                }
            };
            let nt_path = crate::path::win32_to_nt_device_path(&win_path);
            let wide: Vec<u16> = nt_path.encode_utf16().collect();
            let byte_len = wide.len() * 2;
            let needed = 16 + byte_len + 2;
            if !ret_len.is_null() {
                std::ptr::write_unaligned(ret_len, needed);
            }
            if info.is_null() || len < needed {
                log::debug!(
                    "NtQueryVirtualMemory(MemoryMappedFilenameInformation, {base_addr:p}, len={len}) -> STATUS_BUFFER_OVERFLOW (need {needed} for {nt_path:?})"
                );
                return STATUS_BUFFER_OVERFLOW;
            }
            if crate::kernel32::memory::inaccessible(info as usize, needed, true).is_some() {
                return STATUS_ACCESS_VIOLATION;
            }
            let out = info as *mut u8;
            std::ptr::write_bytes(out, 0, needed);
            let buf_ptr = out.add(16) as *mut u16;
            for (i, &c) in wide.iter().enumerate() {
                std::ptr::write_unaligned(buf_ptr.add(i), c);
            }
            std::ptr::write_unaligned(buf_ptr.add(wide.len()), 0u16);
            std::ptr::write_unaligned(out as *mut u16, byte_len as u16);
            std::ptr::write_unaligned(out.add(2) as *mut u16, (byte_len + 2) as u16);
            std::ptr::write_unaligned(out.add(8) as *mut usize, buf_ptr as usize);
            log::debug!("NtQueryVirtualMemory(MemoryMappedFilenameInformation, {base_addr:p}) -> {nt_path:?}");
            STATUS_SUCCESS
        }
        _ => {
            if !ret_len.is_null() {
                std::ptr::write_unaligned(ret_len, 0);
            }
            log::debug!("NtQueryVirtualMemory(class={info_class}, {base_addr:p}) -> STATUS_INVALID_INFO_CLASS");
            STATUS_INVALID_INFO_CLASS
        }
    }
}

pub unsafe extern "win64" fn ZwQueryVirtualMemory(
    proc_: HANDLE,
    base_addr: *const c_void,
    info_class: u32,
    info: *mut c_void,
    len: usize,
    ret_len: *mut usize,
) -> NTSTATUS {
    NtQueryVirtualMemory(proc_, base_addr, info_class, info, len, ret_len)
}

pub unsafe extern "win64" fn NtReadVirtualMemory(
    proc_: HANDLE,
    base_addr: *const c_void,
    buffer: *mut c_void,
    size: usize,
    bytes_read: *mut usize,
) -> NTSTATUS {
    if let Some(status) = passive582::read_snapshot(proc_, base_addr as usize, buffer, size, bytes_read) {
        return status;
    }
    if let Err(e) = crate::kernel32::memory::check_vm_process_handle(proc_) {
        return vm_err_to_ntstatus(e);
    }
    if (base_addr.is_null() || buffer.is_null()) && size > 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if size > 0 {
        std::ptr::copy_nonoverlapping(base_addr as *const u8, buffer as *mut u8, size);
    }
    if !bytes_read.is_null() {
        std::ptr::write_unaligned(bytes_read, size);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtWriteVirtualMemory(
    proc_: HANDLE,
    base_addr: *mut c_void,
    buffer: *const c_void,
    size: usize,
    bytes_written: *mut usize,
) -> NTSTATUS {
    if let Err(e) = crate::kernel32::memory::check_vm_process_handle(proc_) {
        return vm_err_to_ntstatus(e);
    }
    if (base_addr.is_null() || buffer.is_null()) && size > 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if size > 0 {
        std::ptr::copy_nonoverlapping(buffer as *const u8, base_addr as *mut u8, size);
        let _ = crate::kernel32::memory::FlushInstructionCache(proc_, base_addr, size);
    }
    if !bytes_written.is_null() {
        std::ptr::write_unaligned(bytes_written, size);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtFlushInstructionCache(
    proc_: HANDLE,
    base_addr: *const c_void,
    len: usize,
) -> NTSTATUS {
    let _ = crate::kernel32::memory::FlushInstructionCache(proc_, base_addr, len);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ZwFlushInstructionCache(
    proc_: HANDLE,
    base_addr: *const c_void,
    len: usize,
) -> NTSTATUS {
    NtFlushInstructionCache(proc_, base_addr, len)
}

pub unsafe extern "win64" fn NtGetContextThread(
    _thread: HANDLE,
    ctx: *mut crate::unwind::Context,
) -> NTSTATUS {
    if ctx.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let flags = (*ctx).context_flags;
    crate::unwind::RtlCaptureContext(ctx);
    (*ctx).context_flags = flags;
    // Ensure hardware debug registers Dr0..Dr3, Dr6, Dr7 report clean (0 = no hardware breakpoints)
    (*ctx).dr = [0; 6];
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn LdrLockLoaderLock(
    _flags: u32,
    disposition: *mut u32,
    cookie: *mut usize,
) -> NTSTATUS {
    if !disposition.is_null() {
        *disposition = 1; // LDR_LOCK_LOADER_LOCK_DISPOSITION_LOCK_ACQUIRED
    }
    if !cookie.is_null() {
        *cookie = 0x4C44_5231;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn LdrUnlockLoaderLock(_flags: u32, _cookie: usize) -> NTSTATUS {
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtSetContextThread(
    _thread: HANDLE,
    ctx: *const crate::unwind::Context,
) -> NTSTATUS {
    if ctx.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    STATUS_SUCCESS
}

/// `ntdll.dll!RtlWow64GetThreadContext`: queries `ThreadWow64Context` (class `0x1D`, 0x2CC bytes)
/// via `NtQueryInformationThread` (matching 64-bit Windows and Wine 11.23 `dlls/ntdll/process.c`).
pub unsafe extern "win64" fn RtlWow64GetThreadContext(
    thread: HANDLE,
    ctx: *mut crate::misc::wow64cpu::WOW64_CONTEXT,
) -> NTSTATUS {
    NtQueryInformationThread(
        thread,
        0x1D,
        ctx as *mut u8,
        std::mem::size_of::<crate::misc::wow64cpu::WOW64_CONTEXT>() as u32,
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn NtQueryPerformanceCounter(
    counter: *mut i64,
    freq: *mut i64,
) -> NTSTATUS {
    if counter.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    crate::kernel32::time::QueryPerformanceCounter(counter);
    if !freq.is_null() {
        crate::kernel32::time::QueryPerformanceFrequency(freq);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ZwQueryPerformanceCounter(
    counter: *mut i64,
    freq: *mut i64,
) -> NTSTATUS {
    NtQueryPerformanceCounter(counter, freq)
}

pub unsafe extern "win64" fn NtOpenProcess(
    out_handle: *mut HANDLE,
    access: u32,
    obj_attr: *const c_void,
    client_id: *const c_void,
) -> NTSTATUS {
    if out_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    use crate::kernel32::guest;
    let Some(output) = guest::OutputBatch::capture([(out_handle as usize, 8)]) else {
        return STATUS_ACCESS_VIOLATION;
    };
    if client_id.is_null() {
        output.publish([&[0; 8]]);
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(cid) = guest::read::<16>(client_id.cast()) else { return STATUS_ACCESS_VIOLATION };
    let pid = u64::from_le_bytes(cid[..8].try_into().unwrap());
    let tid = u64::from_le_bytes(cid[8..].try_into().unwrap());
    let (Ok(pid), Ok(tid)) = (u32::try_from(pid), u32::try_from(tid)) else {
        return STATUS_INVALID_CID;
    };
    let inherit_flags = match user_process::unnamed_handle_flags(obj_attr) {
        Ok(f) => f,
        Err(status) => return status,
    };
    let grant = if access == 0 { 0 } else {
        match user_process::map_process_access(access) {
            Ok(grant) => grant,
            Err(status) => return status,
        }
    };
    let self_pid = std::process::id();
    let tid_valid = |t: u32| t == teb::thread_id() || crate::thread::find_by_tid(t).is_some();
    let obj: Option<std::sync::Arc<dyn crate::handles::KObject>> =
        if (pid == self_pid && tid == 0) || ((pid == self_pid || pid == 0) && tid != 0 && tid_valid(tid)) {
            Some(crate::kernel32::process::current_process_object())
        } else if pid != 0 && tid == 0 {
            let _defer = crate::thread::TerminateDeferGuard::enter();
            if let Some((h, obj)) = passive582::open(pid, grant, inherit_flags) {
                if !output.publish([&(h as usize).to_le_bytes()]) {
                    crate::handles::close_owned(h, &*obj);
                    return STATUS_ACCESS_VIOLATION;
                }
                return STATUS_SUCCESS;
            }
            crate::kernel32::process::find_child_process(pid).map(|p| p as std::sync::Arc<dyn crate::handles::KObject>)
        } else {
            None
        };
    let Some(obj) = obj else {
        output.publish([&[0; 8]]);
        return STATUS_INVALID_CID;
    };
    let h = crate::handles::insert_with_flags(obj.clone(), inherit_flags);
    user_process::record_handle_access(h, grant);
    if !output.publish([&(h as usize).to_le_bytes()]) {
        crate::handles::close_owned(h, &*obj);
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtOpenThread(
    out_handle: *mut HANDLE,
    _access: u32,
    obj_attr: *const c_void,
    client_id: *const c_void,
) -> NTSTATUS {
    if out_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if client_id.is_null() {
        std::ptr::write_unaligned(out_handle, std::ptr::null_mut());
        return STATUS_INVALID_PARAMETER;
    }
    let cid = client_id as *const u8;
    let pid = std::ptr::read_unaligned(cid as *const usize) as u32;
    let tid = std::ptr::read_unaligned(cid.add(8) as *const usize) as u32;
    if tid == 0 || (pid != 0 && pid != std::process::id()) {
        std::ptr::write_unaligned(out_handle, std::ptr::null_mut());
        return STATUS_INVALID_CID;
    }
    let found = if tid == teb::thread_id() {
        Some(crate::thread::ensure_current_thread_object())
    } else {
        crate::thread::find_by_tid(tid)
    };
    let Some(t) = found else {
        std::ptr::write_unaligned(out_handle, std::ptr::null_mut());
        return STATUS_INVALID_CID;
    };
    let inherit_flags = if (object_attributes_flags(obj_attr) & OBJ_INHERIT) != 0 {
        crate::handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let h = crate::handles::insert_with_flags(t, inherit_flags);
    std::ptr::write_unaligned(out_handle, h);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtDuplicateObject(
    src_proc: HANDLE,
    src_handle: HANDLE,
    dst_proc: HANDLE,
    target_handle: *mut HANDLE,
    desired_access: u32,
    handle_attributes: u32,
    options: u32,
) -> NTSTATUS {
    let mut flags = 0u32;
    if (handle_attributes & OBJ_INHERIT) != 0 {
        flags |= crate::handles::HANDLE_FLAG_INHERIT;
    }
    match crate::kernel32::threads::duplicate_object_inner(
        src_proc,
        src_handle,
        dst_proc,
        target_handle,
        flags,
        options,
        desired_access,
    ) {
        Ok(()) => STATUS_SUCCESS,
        Err(e) => {
            use crate::kernel32::memory;
            if !target_handle.is_null()
                && (!memory::guest_io_accessible(target_handle as usize, 8, true)
                    || memory::write_guest_io_bytes(target_handle.cast(), &[0; 8]).is_err())
            {
                return STATUS_ACCESS_VIOLATION;
            }
            match e {
                crate::kernel32::threads::DuplicateError::NoAccess => STATUS_ACCESS_VIOLATION,
                crate::kernel32::threads::DuplicateError::InvalidHandle => STATUS_INVALID_HANDLE,
                crate::kernel32::threads::DuplicateError::AccessDenied => STATUS_ACCESS_DENIED,
                crate::kernel32::threads::DuplicateError::InvalidParameter => STATUS_INVALID_PARAMETER,
            }
        }
    }
}

pub unsafe extern "win64" fn ZwDuplicateObject(
    src_proc: HANDLE,
    src_handle: HANDLE,
    dst_proc: HANDLE,
    target_handle: *mut HANDLE,
    desired_access: u32,
    handle_attributes: u32,
    options: u32,
) -> NTSTATUS {
    NtDuplicateObject(
        src_proc,
        src_handle,
        dst_proc,
        target_handle,
        desired_access,
        handle_attributes,
        options,
    )
}

pub unsafe extern "win64" fn RtlAddVectoredExceptionHandler(
    first: u32,
    handler: Option<crate::unwind::VectoredHandler>,
) -> *mut c_void {
    crate::unwind::add_vectored_exception_handler(first, handler)
}

pub unsafe extern "win64" fn RtlRemoveVectoredExceptionHandler(handle: *mut c_void) -> u32 {
    crate::unwind::RemoveVectoredExceptionHandler(handle)
}

pub unsafe extern "win64" fn RtlAddVectoredContinueHandler(
    first: u32,
    handler: Option<crate::unwind::VectoredHandler>,
) -> *mut c_void {
    crate::unwind::add_vectored_continue_handler(first, handler)
}

pub unsafe extern "win64" fn RtlRemoveVectoredContinueHandler(handle: *mut c_void) -> u32 {
    crate::unwind::remove_vectored_continue_handler(handle)
}

pub unsafe extern "win64" fn LdrGetDllHandle(
    pw_path: LPCWSTR,
    _unused: *const c_void,
    module_file_name: *const UNICODE_STRING,
    p_hmodule: *mut HMODULE,
) -> NTSTATUS {
    // LDR_GET_DLL_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT. Share counted names,
    // live image validation and search path handling with the Ex API.
    let status = LdrGetDllHandleEx(1, pw_path, std::ptr::null_mut(), module_file_name, p_hmodule);
    if status != STATUS_SUCCESS && !p_hmodule.is_null() && !module_file_name.is_null() {
        p_hmodule.write_unaligned(std::ptr::null_mut());
    }
    status
}

pub(crate) unsafe fn nt_continue_with_callers(
    ctx: *const crate::unwind::Context,
    test_alert: u8,
    caller_fns: &[usize],
) -> NTSTATUS {
    if ctx.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if test_alert != 0 && crate::thread::has_pending_apc() {
        crate::thread::run_pending_apcs();
    }
    let target = std::ptr::read_unaligned(ctx);
    if crate::unwind::capture_ntcontinue(&target) {
        return STATUS_SUCCESS;
    }
    // On non-x86_64 hosts (e.g. ARM64), restoring a guest CONTEXT outside `NTCONTINUE_STACK`
    // requires an active emulator EH callout (`eh::callout` -> `eh::land`). Falling back to
    // native `restore_context_asm` would branch directly to x86-64 guest RIP as host code.
    #[cfg(not(target_arch = "x86_64"))]
    {
        if !crate::unwind::has_guest_callout_for(caller_fns) {
            log::warn!(
                "NtContinue: called outside exception capture scope without an active guest EH callout (rip=0x{:x})",
                target.rip
            );
            return STATUS_INVALID_PARAMETER;
        }
    }
    crate::unwind::restore_context_for_caller(
        &target as *const crate::unwind::Context as *mut crate::unwind::Context,
        std::ptr::null_mut(),
        caller_fns,
    )
}

pub unsafe extern "win64" fn NtContinue(
    ctx: *const crate::unwind::Context,
    test_alert: u8,
) -> NTSTATUS {
    nt_continue_with_callers(
        ctx,
        test_alert,
        &[NtContinue as *const () as usize, ZwContinue as *const () as usize],
    )
}

pub unsafe extern "win64" fn ZwContinue(
    ctx: *const crate::unwind::Context,
    test_alert: u8,
) -> NTSTATUS {
    nt_continue_with_callers(
        ctx,
        test_alert,
        &[ZwContinue as *const () as usize, NtContinue as *const () as usize],
    )
}


pub unsafe extern "win64" fn LdrGetProcedureAddress(
    hmodule: HMODULE,
    func_name: *const u8,
    ordinal: u32,
    func_addr: *mut *const c_void,
) -> NTSTATUS {
    if func_addr.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if hmodule.is_null() {
        std::ptr::write_unaligned(func_addr, std::ptr::null());
        return STATUS_INVALID_PARAMETER;
    }
    let (proc_label, resolved): (String, Option<usize>) = if !func_name.is_null() {
        // ANSI_STRING: { Length: u16, MaximumLength: u16, pad: u32, Buffer: *const u8 }
        let byte_len = std::ptr::read_unaligned(func_name as *const u16) as usize;
        let buf = std::ptr::read_unaligned(func_name.add(8) as *const *const u8);
        if byte_len > 0 && !buf.is_null() {
            let name = read_ansi_len(buf, byte_len);
            if name.is_empty() {
                std::ptr::write_unaligned(func_addr, std::ptr::null());
                return STATUS_INVALID_PARAMETER;
            }
            let r = crate::loader().get_proc_address(hmodule as usize, crate::ProcName::Name(&name));
            (name, r)
        } else if ordinal != 0 {
            if ordinal > u16::MAX as u32 {
                std::ptr::write_unaligned(func_addr, std::ptr::null());
                return 0xC000_0139u32 as i32; // STATUS_ENTRYPOINT_NOT_FOUND
            }
            let r = crate::loader().get_proc_address(hmodule as usize, crate::ProcName::Ordinal(ordinal as u16));
            (format!("#{ordinal}"), r)
        } else {
            std::ptr::write_unaligned(func_addr, std::ptr::null());
            return STATUS_INVALID_PARAMETER;
        }
    } else {
        if ordinal == 0 {
            std::ptr::write_unaligned(func_addr, std::ptr::null());
            return STATUS_INVALID_PARAMETER;
        }
        if ordinal > u16::MAX as u32 {
            std::ptr::write_unaligned(func_addr, std::ptr::null());
            return 0xC000_0139u32 as i32; // STATUS_ENTRYPOINT_NOT_FOUND
        }
        let r = crate::loader().get_proc_address(hmodule as usize, crate::ProcName::Ordinal(ordinal as u16));
        (format!("#{ordinal}"), r)
    };
    match resolved {
        Some(p) => {
            crate::debug_assert_guest_callable(p, "ntdll::LdrGetProcedureAddress");
            std::ptr::write_unaligned(func_addr, p as *const c_void);
            STATUS_SUCCESS
        }
        None => {
            let h = hmodule as usize;
            let mod_name = crate::loader().module_path(Some(h)).unwrap_or_else(|| format!("0x{h:x}"));
            crate::kernel32::module::warn_proc_not_found_once("LdrGetProcedureAddress", &mod_name, &proc_label);
            std::ptr::write_unaligned(func_addr, std::ptr::null());
            0xC000_0139u32 as i32 // STATUS_ENTRYPOINT_NOT_FOUND
        }
    }
}

pub unsafe extern "win64" fn LdrGetProcedureAddressEx(
    hmodule: HMODULE,
    func_name: *const u8,
    ordinal: u32,
    func_addr: *mut *const c_void,
    _flags: u32,
) -> NTSTATUS {
    LdrGetProcedureAddress(hmodule, func_name, ordinal, func_addr)
}

/// Extract an optional section/object name from a Windows x64 `OBJECT_ATTRIBUTES*`.
/// Layout: `{ Length: u32, pad: u32, RootDirectory: HANDLE, ObjectName: *const UNICODE_STRING, ... }`.
unsafe fn object_attributes_name(obj_attr: *const c_void) -> Option<String> {
    if obj_attr.is_null() {
        return None;
    }
    let name_ptr = std::ptr::read_unaligned((obj_attr as *const u8).add(16) as *const *const UNICODE_STRING);
    if name_ptr.is_null() {
        return None;
    }
    let us = std::ptr::read_unaligned(name_ptr);
    if us.buf.is_null() || us.len == 0 {
        return None;
    }
    let words = (us.len as usize) / 2;
    let mut tmp = Vec::with_capacity(words);
    for i in 0..words {
        tmp.push(std::ptr::read_unaligned(us.buf.add(i)));
    }
    let s = String::from_utf16_lossy(&tmp);
    let trimmed = s
        .strip_prefix("\\BaseNamedObjects\\")
        .or_else(|| s.strip_prefix("\\Sessions\\1\\BaseNamedObjects\\"))
        .unwrap_or(&s);
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub unsafe extern "win64" fn NtCreateSection(
    section_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    maximum_size: *const i64,
    section_page_protection: u32,
    allocation_attributes: u32,
    file_handle: HANDLE,
) -> NTSTATUS {
    if section_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if allocation_attributes == passive582::SEC_IMAGE {
        if section_page_protection != 2 {
            return STATUS_NOT_SUPPORTED;
        }
        if !maximum_size.is_null() {
            match crate::kernel32::guest::read::<8>(maximum_size.cast()) {
                Ok(bytes) if i64::from_le_bytes(bytes) == 0 => {}
                Ok(_) => return STATUS_NOT_SUPPORTED,
                Err(_) => return STATUS_ACCESS_VIOLATION,
            }
        }
        let flags = match user_process::unnamed_handle_flags(object_attributes) {
            Ok(f) => f,
            Err(status) => return status,
        };
        return passive582::create_section(section_handle, desired_access, file_handle, flags);
    }
    if crate::kernel32::memory::inaccessible(section_handle as usize, 8, true).is_some()
        || (!object_attributes.is_null() && crate::kernel32::memory::inaccessible(object_attributes as usize, 48, false).is_some())
        || (!maximum_size.is_null() && crate::kernel32::memory::inaccessible(maximum_size as usize, 8, false).is_some())
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let max_size = if maximum_size.is_null() {
        0u64
    } else {
        let v = std::ptr::read_unaligned(maximum_size);
        if v < 0 {
            return STATUS_INVALID_PARAMETER;
        }
        v as u64
    };
    let backing = if file_handle.is_null() { INVALID_HANDLE_VALUE } else { file_handle };
    let name = object_attributes_name(object_attributes);
    let flags = if object_attributes_flags(object_attributes) & OBJ_INHERIT != 0 {
        crate::handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let saved = teb::last_error();
    let h = crate::kernel32::file::create_mapping_with_access(
        backing, section_page_protection | allocation_attributes, max_size, name, desired_access, flags,
    );
    let e = teb::last_error();
    teb::set_last_error(saved);
    if h.is_null() {
        log::debug!("NtCreateSection(prot={section_page_protection:#x}, size={max_size:#x}, file={file_handle:p}) failed: win32={e}");
        return match e {
            err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
            err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
            err::ERROR_NOT_ENOUGH_MEMORY => STATUS_NO_MEMORY,
            err::ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
            _ => STATUS_INVALID_PARAMETER,
        };
    }
    std::ptr::write_unaligned(section_handle, h);
    log::debug!("NtCreateSection(prot={section_page_protection:#x}, size={max_size:#x}) -> {h:p}");
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ZwCreateSection(
    section_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    maximum_size: *const i64,
    section_page_protection: u32,
    allocation_attributes: u32,
    file_handle: HANDLE,
) -> NTSTATUS {
    NtCreateSection(
        section_handle,
        desired_access,
        object_attributes,
        maximum_size,
        section_page_protection,
        allocation_attributes,
        file_handle,
    )
}

pub unsafe extern "win64" fn NtMapViewOfSection(
    section_handle: HANDLE,
    process_handle: HANDLE,
    base_address: *mut *mut c_void,
    _zero_bits: usize,
    _commit_size: usize,
    section_offset: *mut i64,
    view_size: *mut usize,
    _inherit_disposition: u32,
    allocation_type: u32,
    win32_protect: u32,
) -> NTSTATUS {
    if !process_handle.is_null() && process_handle != crate::handles::CURRENT_PROCESS {
        return STATUS_ACCESS_DENIED;
    }
    if base_address.is_null() || view_size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some((total_size, _, _)) = crate::kernel32::file::mapping_info(section_handle) else {
        return STATUS_INVALID_HANDLE;
    };
    let req_base = std::ptr::read_unaligned(base_address);
    let offset = if section_offset.is_null() {
        0u64
    } else {
        let v = std::ptr::read_unaligned(section_offset);
        if v < 0 {
            return STATUS_INVALID_PARAMETER;
        }
        v as u64
    };
    if offset > total_size {
        return STATUS_INVALID_PARAMETER;
    }
    let req_size = std::ptr::read_unaligned(view_size);
    let actual_len = if req_size == 0 {
        (total_size - offset) as usize
    } else {
        req_size.min((total_size - offset) as usize)
    };
    let p = crate::kernel32::file::MapViewOfFile3(
        section_handle,
        process_handle,
        req_base,
        offset,
        actual_len,
        allocation_type,
        win32_protect,
        std::ptr::null_mut(),
        0,
    );
    if p.is_null() {
        let e = teb::last_error();
        log::debug!("NtMapViewOfSection({section_handle:p}, base={req_base:p}, off={offset:#x}, len={actual_len:#x}, prot={win32_protect:#x}) failed: win32={e}");
        return match e {
            err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
            err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
            _ => STATUS_CONFLICTING_ADDRESSES,
        };
    }
    std::ptr::write_unaligned(base_address, p);
    std::ptr::write_unaligned(view_size, (actual_len + 0xFFF) & !0xFFF);
    log::debug!("NtMapViewOfSection({section_handle:p}, off={offset:#x}, len={actual_len:#x}, prot={win32_protect:#x}) -> {p:p}");
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ZwMapViewOfSection(
    section_handle: HANDLE,
    process_handle: HANDLE,
    base_address: *mut *mut c_void,
    zero_bits: usize,
    commit_size: usize,
    section_offset: *mut i64,
    view_size: *mut usize,
    inherit_disposition: u32,
    allocation_type: u32,
    win32_protect: u32,
) -> NTSTATUS {
    NtMapViewOfSection(
        section_handle,
        process_handle,
        base_address,
        zero_bits,
        commit_size,
        section_offset,
        view_size,
        inherit_disposition,
        allocation_type,
        win32_protect,
    )
}

pub unsafe extern "win64" fn NtUnmapViewOfSection(
    process_handle: HANDLE,
    base_address: *mut c_void,
) -> NTSTATUS {
    if !process_handle.is_null() && process_handle != crate::handles::CURRENT_PROCESS {
        return STATUS_ACCESS_DENIED;
    }
    if crate::kernel32::file::UnmapViewOfFile(base_address) != 0 {
        STATUS_SUCCESS
    } else {
        log::debug!("NtUnmapViewOfSection({base_address:p}) -> STATUS_NOT_MAPPED_VIEW");
        STATUS_NOT_MAPPED_VIEW
    }
}

pub unsafe extern "win64" fn ZwUnmapViewOfSection(
    process_handle: HANDLE,
    base_address: *mut c_void,
) -> NTSTATUS {
    NtUnmapViewOfSection(process_handle, base_address)
}

pub unsafe extern "win64" fn NtCreateThreadEx(
    thread_handle: *mut HANDLE,
    _desired_access: u32,
    _object_attributes: *const c_void,
    process_handle: HANDLE,
    start_routine: *const c_void,
    argument: *mut c_void,
    create_flags: u32,
    _zero_bits: usize,
    stack_size: usize,
    maximum_stack_size: usize,
    _attribute_list: *mut c_void,
) -> NTSTATUS {
    if thread_handle.is_null() || start_routine.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !process_handle.is_null() && process_handle != crate::handles::CURRENT_PROCESS {
        return STATUS_ACCESS_DENIED;
    }
    // THREAD_CREATE_FLAGS_CREATE_SUSPENDED = 0x1 -> Win32 CREATE_SUSPENDED = 0x4
    let win32_flags = if create_flags & 0x1 != 0 { 0x4 } else { 0 };
    let stack = maximum_stack_size.max(stack_size);
    let entry: unsafe extern "win64" fn(*mut c_void) -> u32 = std::mem::transmute(start_routine);
    let h = crate::kernel32::threads::CreateThread(
        std::ptr::null_mut(),
        stack,
        Some(entry),
        argument,
        win32_flags,
        std::ptr::null_mut(),
    );
    if h.is_null() {
        return STATUS_NO_MEMORY;
    }
    std::ptr::write_unaligned(thread_handle, h);
    log::debug!("NtCreateThreadEx(start={start_routine:p}, flags={create_flags:#x}) -> {h:p}");
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ZwCreateThreadEx(
    thread_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    process_handle: HANDLE,
    start_routine: *const c_void,
    argument: *mut c_void,
    create_flags: u32,
    zero_bits: usize,
    stack_size: usize,
    maximum_stack_size: usize,
    attribute_list: *mut c_void,
) -> NTSTATUS {
    NtCreateThreadEx(
        thread_handle,
        desired_access,
        object_attributes,
        process_handle,
        start_routine,
        argument,
        create_flags,
        zero_bits,
        stack_size,
        maximum_stack_size,
        attribute_list,
    )
}

pub unsafe extern "win64" fn NtGetNextThread(
    process_handle: HANDLE,
    thread_handle: HANDLE,
    _desired_access: u32,
    _handle_attributes: u32,
    _flags: u32,
    new_thread_handle: *mut HANDLE,
) -> NTSTATUS {
    if new_thread_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !process_handle.is_null() && process_handle != crate::handles::CURRENT_PROCESS {
        return STATUS_ACCESS_DENIED;
    }
    let threads = crate::thread::all_threads();
    let next = if thread_handle.is_null() {
        threads.first().cloned()
    } else {
        let cur = if thread_handle == crate::handles::CURRENT_THREAD {
            crate::thread::current_thread_object()
        } else {
            crate::handles::get_as::<crate::thread::ThreadObj>(thread_handle)
        };
        let Some(cur) = cur else {
            return STATUS_INVALID_HANDLE;
        };
        let pos = threads.iter().position(|t| std::sync::Arc::ptr_eq(t, &cur));
        pos.and_then(|i| threads.get(i + 1).cloned())
    };
    match next {
        Some(t) => {
            let h = crate::handles::insert(t);
            std::ptr::write_unaligned(new_thread_handle, h);
            STATUS_SUCCESS
        }
        None => {
            std::ptr::write_unaligned(new_thread_handle, std::ptr::null_mut());
            STATUS_NO_MORE_ENTRIES
        }
    }
}

pub unsafe extern "win64" fn ZwGetNextThread(
    process_handle: HANDLE,
    thread_handle: HANDLE,
    desired_access: u32,
    handle_attributes: u32,
    flags: u32,
    new_thread_handle: *mut HANDLE,
) -> NTSTATUS {
    NtGetNextThread(
        process_handle,
        thread_handle,
        desired_access,
        handle_attributes,
        flags,
        new_thread_handle,
    )
}

/// Native-unsupported direct call: Windows kernel-to-user trap-frame entry point
/// (`ntoskrnl!PspLookupKernelUserEntryPoints`). Exported so `GetProcAddress` and
/// anti-cheat/hook inspection resolve a distinct address in `ntdll.dll`; our runtime
/// dispatches hardware exceptions via `signals.rs` -> `unwind::dispatch_exception`.
pub unsafe extern "win64" fn KiUserExceptionDispatcher() {
    log::warn!("KiUserExceptionDispatcher: kernel-to-user entry point called directly");
}

/// Native-unsupported direct call: Windows kernel-to-user APC trap-frame entry point.
/// Exported for address resolution/hooking; user APCs are delivered via `thread::run_pending_apcs`.
pub unsafe extern "win64" fn KiUserApcDispatcher() {
    log::warn!("KiUserApcDispatcher: kernel-to-user entry point called directly");
}

/// Native-unsupported direct call: Windows kernel-to-user win32k callback entry point.
/// Exported for address resolution/hooking; window/UI callbacks dispatch natively via `user32/`.
pub unsafe extern "win64" fn KiUserCallbackDispatcher() {
    log::warn!("KiUserCallbackDispatcher: kernel-to-user entry point called directly");
}

pub unsafe extern "win64" fn RtlDispatchException(
    rec: *mut crate::unwind::ExceptionRecord,
    ctx: *mut crate::unwind::Context,
) -> u8 {
    if rec.is_null() || ctx.is_null() {
        return 0;
    }
    if crate::unwind::dispatch_veh_guest(&mut *rec, &mut *ctx) {
        1
    } else {
        0
    }
}

pub(crate) unsafe fn nt_raise_exception_with_callers(
    rec: *mut crate::unwind::ExceptionRecord,
    ctx: *mut crate::unwind::Context,
    first_chance: u8,
    caller_fns: &[usize],
) -> NTSTATUS {
    if rec.is_null() || ctx.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if first_chance != 0 && crate::unwind::dispatch_veh_guest(&mut *rec, &mut *ctx) {
        #[cfg(not(target_arch = "x86_64"))]
        {
            if !crate::unwind::has_guest_callout_for(caller_fns) {
                log::warn!(
                    "NtRaiseException: VEH continued without an active guest EH callout (rip=0x{:x})",
                    (*ctx).rip
                );
                return STATUS_INVALID_PARAMETER;
            }
        }
        crate::unwind::restore_context_for_caller(ctx, std::ptr::null_mut(), caller_fns);
    }
    crate::unwind::dispatch_exception(&mut *rec, &mut *ctx);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtRaiseException(
    rec: *mut crate::unwind::ExceptionRecord,
    ctx: *mut crate::unwind::Context,
    first_chance: u8,
) -> NTSTATUS {
    nt_raise_exception_with_callers(
        rec,
        ctx,
        first_chance,
        &[NtRaiseException as *const () as usize, ZwRaiseException as *const () as usize],
    )
}

pub unsafe extern "win64" fn ZwRaiseException(
    rec: *mut crate::unwind::ExceptionRecord,
    ctx: *mut crate::unwind::Context,
    first_chance: u8,
) -> NTSTATUS {
    nt_raise_exception_with_callers(
        rec,
        ctx,
        first_chance,
        &[ZwRaiseException as *const () as usize, NtRaiseException as *const () as usize],
    )
}

fn nt_path_to_win32(nt: &str) -> String {
    if let Some(win) = crate::path::nt_device_path_to_win32(nt) {
        return win;
    }
    let stripped = nt
        .strip_prefix("\\??\\")
        .or_else(|| nt.strip_prefix("\\DosDevices\\"))
        .or_else(|| nt.strip_prefix("\\\\?\\"))
        .unwrap_or(nt);
    crate::path::nt_device_path_to_win32(stripped).unwrap_or_else(|| stripped.to_string())
}

unsafe fn resolve_nt_file_path(obj_attr: *const c_void) -> Result<String, NTSTATUS> {
    if obj_attr.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let root_dir = std::ptr::read_unaligned((obj_attr as *const u8).add(8) as *const HANDLE);
    let name_ptr = std::ptr::read_unaligned((obj_attr as *const u8).add(16) as *const *const UNICODE_STRING);
    if name_ptr.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let us = std::ptr::read_unaligned(name_ptr);
    let raw = if us.len == 0 {
        String::new()
    } else if us.buf.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    } else {
        let words = (us.len as usize) / 2;
        let mut tmp = Vec::with_capacity(words);
        for i in 0..words {
            tmp.push(std::ptr::read_unaligned(us.buf.add(i)));
        }
        String::from_utf16_lossy(&tmp)
    };
    if !root_dir.is_null() {
        let Some((root_win, is_dir)) = crate::kernel32::file::file_win_path(root_dir) else {
            return Err(STATUS_INVALID_HANDLE);
        };
        if raw.starts_with('\\') {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        if raw.is_empty() {
            return Ok(root_win);
        }
        if !is_dir {
            return Err(STATUS_NOT_A_DIRECTORY);
        }
        return Ok(format!("{}\\{}", root_win.trim_end_matches('\\'), raw));
    }
    if raw.is_empty() {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    Ok(nt_path_to_win32(&raw))
}

fn win32_file_err_to_ntstatus(e: u32) -> NTSTATUS {
    match e {
        err::ERROR_INVALID_FUNCTION => STATUS_INVALID_DEVICE_REQUEST,
        err::ERROR_FILE_NOT_FOUND => STATUS_OBJECT_NAME_NOT_FOUND,
        err::ERROR_PATH_NOT_FOUND => STATUS_OBJECT_PATH_NOT_FOUND,
        err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
        err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
        err::ERROR_NO_MORE_FILES => STATUS_NO_MORE_FILES,
        err::ERROR_HANDLE_EOF => STATUS_END_OF_FILE,
        err::ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
        err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
        err::ERROR_ALREADY_EXISTS | err::ERROR_FILE_EXISTS => STATUS_OBJECT_NAME_COLLISION,
        err::ERROR_INSUFFICIENT_BUFFER => STATUS_BUFFER_TOO_SMALL,
        err::ERROR_MORE_DATA => STATUS_BUFFER_OVERFLOW,
        err::ERROR_NOACCESS => STATUS_ACCESS_VIOLATION,
        err::ERROR_INVALID_NAME => STATUS_OBJECT_NAME_INVALID,
        err::ERROR_BROKEN_PIPE => 0xC000_014Bu32 as i32, // STATUS_PIPE_BROKEN
        _ => STATUS_UNSUCCESSFUL,
    }
}

pub unsafe extern "win64" fn NtCreateFile(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    io_status_block: *mut u8,
    _allocation_size: *const i64,
    file_attributes: u32,
    share_access: u32,
    create_disposition: u32,
    create_options: u32,
    _ea_buffer: *mut c_void,
    _ea_length: u32,
) -> NTSTATUS {
    const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
    const FILE_NON_DIRECTORY_FILE: u32 = 0x0000_0040;
    const FILE_NO_INTERMEDIATE_BUFFERING: u32 = 0x0000_0008;
    const FILE_SYNCHRONOUS_IO_ALERT: u32 = 0x0000_0010;
    const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
    const FILE_DELETE_ON_CLOSE: u32 = 0x0000_1000;
    const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;

    if file_handle.is_null() || object_attributes.is_null() || io_status_block.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(file_handle, std::ptr::null_mut());
    if create_disposition > 5 {
        return STATUS_INVALID_PARAMETER;
    }
    if (create_options & FILE_DIRECTORY_FILE) != 0 && (create_options & FILE_NON_DIRECTORY_FILE) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let win_path = match resolve_nt_file_path(object_attributes) {
        Ok(p) => p,
        Err(st) => {
            std::ptr::write_unaligned(io_status_block as *mut i32, st);
            std::ptr::write_unaligned(io_status_block.add(8) as *mut usize, 0);
            return st;
        }
    };
    let host_meta = crate::path::to_host(&win_path).and_then(|hp| std::fs::metadata(&hp).ok().map(|m| (hp, m)));
    let existed_before = host_meta.is_some();
    if let Some((_, ref meta)) = host_meta {
        if meta.is_dir() && (create_options & FILE_NON_DIRECTORY_FILE) != 0 {
            std::ptr::write_unaligned(io_status_block as *mut i32, STATUS_FILE_IS_A_DIRECTORY);
            std::ptr::write_unaligned(io_status_block.add(8) as *mut usize, 0);
            return STATUS_FILE_IS_A_DIRECTORY;
        }
        if !meta.is_dir() && (create_options & FILE_DIRECTORY_FILE) != 0 {
            std::ptr::write_unaligned(io_status_block as *mut i32, STATUS_NOT_A_DIRECTORY);
            std::ptr::write_unaligned(io_status_block.add(8) as *mut usize, 0);
            return STATUS_NOT_A_DIRECTORY;
        }
    } else if (create_options & FILE_DIRECTORY_FILE) != 0 && matches!(create_disposition, 2 | 3) {
        if let Some(hp) = crate::path::to_host(&win_path) {
            if let Err(e) = std::fs::create_dir(&hp) {
                let st = match e.raw_os_error() {
                    Some(libc::ENOENT) => STATUS_OBJECT_PATH_NOT_FOUND,
                    Some(libc::EEXIST) => STATUS_OBJECT_NAME_COLLISION,
                    Some(libc::EACCES) | Some(libc::EPERM) => STATUS_ACCESS_DENIED,
                    _ => STATUS_UNSUCCESSFUL,
                };
                std::ptr::write_unaligned(io_status_block as *mut i32, st);
                std::ptr::write_unaligned(io_status_block.add(8) as *mut usize, 0);
                return st;
            }
        }
    }

    let wpath = to_wide_z(&win_path);
    // FILE_SUPERSEDE=0, FILE_OPEN=1, FILE_CREATE=2, FILE_OPEN_IF=3, FILE_OVERWRITE=4, FILE_OVERWRITE_IF=5
    let win_disp = match create_disposition {
        0 | 5 => 2, // CREATE_ALWAYS
        1 => 3,     // OPEN_EXISTING
        2 => if (create_options & FILE_DIRECTORY_FILE) != 0 && !existed_before { 3 } else { 1 }, // CREATE_NEW
        3 => 4,     // OPEN_ALWAYS
        4 => 5,     // TRUNCATE_EXISTING
        _ => unreachable!(),
    };
    let mut flags = file_attributes & 0x0000_FFFF;
    if (create_options & FILE_DIRECTORY_FILE) != 0 || host_meta.as_ref().is_some_and(|(_, m)| m.is_dir()) {
        flags |= FILE_FLAG_BACKUP_SEMANTICS;
    }
    if (create_options & FILE_DELETE_ON_CLOSE) != 0 {
        flags |= FILE_FLAG_DELETE_ON_CLOSE;
    }
    // Preserve the unbuffered handle contract for the page-segment IO
    // path (Wine 12.0-rc2 dlls/kernelbase/file.c and ntdll/unix/file.c).
    if create_options & FILE_NO_INTERMEDIATE_BUFFERING != 0 {
        flags |= FILE_FLAG_NO_BUFFERING;
        if create_options & (FILE_SYNCHRONOUS_IO_ALERT | FILE_SYNCHRONOUS_IO_NONALERT) == 0 {
            flags |= FILE_FLAG_OVERLAPPED;
        }
    }
    #[repr(C)]
    struct SecAttr {
        n_length: u32,
        _pad: u32,
        sec_desc: *mut c_void,
        b_inherit_handle: BOOL,
    }
    let mut sa = SecAttr {
        n_length: std::mem::size_of::<SecAttr>() as u32,
        _pad: 0,
        sec_desc: std::ptr::null_mut(),
        b_inherit_handle: if (object_attributes_flags(object_attributes) & OBJ_INHERIT) != 0 {
            TRUE
        } else {
            FALSE
        },
    };
    let h = crate::kernel32::file::CreateFileW(
        wpath.as_ptr(),
        desired_access,
        share_access,
        &mut sa as *mut _ as *mut c_void,
        win_disp,
        flags,
        std::ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        let st = win32_file_err_to_ntstatus(teb::last_error());
        std::ptr::write_unaligned(io_status_block as *mut i32, st);
        std::ptr::write_unaligned(io_status_block.add(8) as *mut usize, 0);
        return st;
    }
    std::ptr::write_unaligned(file_handle, h);
    // FILE_SUPERSEDED=0, FILE_OPENED=1, FILE_CREATED=2, FILE_OVERWRITTEN=3
    let info: usize = match create_disposition {
        0 => if existed_before { 0 } else { 2 },
        1 => 1,
        2 => 2,
        3 => if existed_before { 1 } else { 2 },
        4 => 3,
        5 => if existed_before { 3 } else { 2 },
        _ => 1,
    };
    std::ptr::write_unaligned(io_status_block as *mut i32, STATUS_SUCCESS);
    std::ptr::write_unaligned(io_status_block.add(8) as *mut usize, info);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ZwCreateFile(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    io_status_block: *mut u8,
    allocation_size: *const i64,
    file_attributes: u32,
    share_access: u32,
    create_disposition: u32,
    create_options: u32,
    ea_buffer: *mut c_void,
    ea_length: u32,
) -> NTSTATUS {
    NtCreateFile(
        file_handle,
        desired_access,
        object_attributes,
        io_status_block,
        allocation_size,
        file_attributes,
        share_access,
        create_disposition,
        create_options,
        ea_buffer,
        ea_length,
    )
}

pub unsafe extern "win64" fn NtOpenFile(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    io_status_block: *mut u8,
    share_access: u32,
    open_options: u32,
) -> NTSTATUS {
    NtCreateFile(
        file_handle,
        desired_access,
        object_attributes,
        io_status_block,
        std::ptr::null(),
        0,
        share_access,
        1, // FILE_OPEN
        open_options,
        std::ptr::null_mut(),
        0,
    )
}

pub unsafe extern "win64" fn ZwOpenFile(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    io_status_block: *mut u8,
    share_access: u32,
    open_options: u32,
) -> NTSTATUS {
    NtOpenFile(file_handle, desired_access, object_attributes, io_status_block, share_access, open_options)
}

pub unsafe extern "win64" fn NtQueryAttributesFile(
    object_attributes: *const c_void,
    file_info: *mut u8,
) -> NTSTATUS {
    if object_attributes.is_null() || file_info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let win_path = match resolve_nt_file_path(object_attributes) {
        Ok(p) => p,
        Err(st) => return st,
    };
    let mut wide: Vec<u16> = win_path.encode_utf16().collect();
    wide.push(0);
    // WIN32_FILE_ATTRIBUTE_DATA is 36 bytes:
    // +0 attrs(u32), +4 creation(u64), +12 access(u64), +20 write(u64), +28 size_hi(u32), +32 size_lo(u32)
    let mut fad = [0u8; 36];
    if crate::kernel32::file::GetFileAttributesExW(wide.as_ptr(), 0, fad.as_mut_ptr()) == 0 {
        return win32_file_err_to_ntstatus(teb::last_error());
    }
    let attrs = u32::from_le_bytes(fad[0..4].try_into().unwrap());
    let creation = u64::from_le_bytes(fad[4..12].try_into().unwrap());
    let access = u64::from_le_bytes(fad[12..20].try_into().unwrap());
    let write = u64::from_le_bytes(fad[20..28].try_into().unwrap());
    std::ptr::write_bytes(file_info, 0, 40);
    std::ptr::write_unaligned(file_info.add(0) as *mut u64, creation);
    std::ptr::write_unaligned(file_info.add(8) as *mut u64, access);
    std::ptr::write_unaligned(file_info.add(16) as *mut u64, write);
    std::ptr::write_unaligned(file_info.add(24) as *mut u64, write);
    std::ptr::write_unaligned(file_info.add(32) as *mut u32, attrs);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ZwQueryAttributesFile(
    object_attributes: *const c_void,
    file_info: *mut u8,
) -> NTSTATUS {
    NtQueryAttributesFile(object_attributes, file_info)
}

pub unsafe extern "win64" fn NtQueryFullAttributesFile(
    object_attributes: *const c_void,
    file_info: *mut u8,
) -> NTSTATUS {
    if object_attributes.is_null() || file_info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let win_path = match resolve_nt_file_path(object_attributes) {
        Ok(p) => p,
        Err(st) => return st,
    };
    let mut wide: Vec<u16> = win_path.encode_utf16().collect();
    wide.push(0);
    let mut fad = [0u8; 36];
    if crate::kernel32::file::GetFileAttributesExW(wide.as_ptr(), 0, fad.as_mut_ptr()) == 0 {
        return win32_file_err_to_ntstatus(teb::last_error());
    }
    let attrs = u32::from_le_bytes(fad[0..4].try_into().unwrap());
    let creation = u64::from_le_bytes(fad[4..12].try_into().unwrap());
    let access = u64::from_le_bytes(fad[12..20].try_into().unwrap());
    let write = u64::from_le_bytes(fad[20..28].try_into().unwrap());
    let size_hi = u32::from_le_bytes(fad[28..32].try_into().unwrap()) as u64;
    let size_lo = u32::from_le_bytes(fad[32..36].try_into().unwrap()) as u64;
    let size = (size_hi << 32) | size_lo;
    let alloc = (size + 4095) & !4095;
    std::ptr::write_bytes(file_info, 0, 56);
    std::ptr::write_unaligned(file_info.add(0) as *mut u64, creation);
    std::ptr::write_unaligned(file_info.add(8) as *mut u64, access);
    std::ptr::write_unaligned(file_info.add(16) as *mut u64, write);
    std::ptr::write_unaligned(file_info.add(24) as *mut u64, write);
    std::ptr::write_unaligned(file_info.add(32) as *mut u64, alloc);
    std::ptr::write_unaligned(file_info.add(40) as *mut u64, size);
    std::ptr::write_unaligned(file_info.add(48) as *mut u32, attrs);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ZwQueryFullAttributesFile(
    object_attributes: *const c_void,
    file_info: *mut u8,
) -> NTSTATUS {
    NtQueryFullAttributesFile(object_attributes, file_info)
}

// Preserve relative, absolute and infinite timeout conversion while
// staging potentially unaligned guest fields, including the readable
// subpage of a protected host page.
unsafe fn checked_wait_timeout(timeout: *const i64) -> Result<Option<std::time::Duration>, NTSTATUS> {
    if timeout.is_null() {
        return Ok(None);
    }
    use crate::kernel32::memory;
    let mut raw = [0u8; 8];
    if !memory::guest_io_accessible(timeout as usize, 8, false)
        || memory::read_guest_io_bytes(timeout.cast(), &mut raw).is_err()
    {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok(nt_timeout_to_duration(&i64::from_le_bytes(raw)))
}

pub unsafe extern "win64" fn NtWaitForSingleObject(
    handle: HANDLE,
    alertable: u8,
    timeout: *const i64,
) -> NTSTATUS {
    let dur = match checked_wait_timeout(timeout) {
        Ok(dur) => dur,
        Err(status) => return status,
    };
    if handle == crate::handles::CURRENT_PROCESS {
        if alertable != 0 {
            if crate::handles::alertable_sleep_duration(dur) {
                return alerts::interruption();
            }
            return 0x0000_0102; // STATUS_TIMEOUT
        }
        match dur {
            None => loop {
                std::thread::park();
            },
            Some(d) if d.is_zero() => {}
            Some(d) => std::thread::sleep(d),
        }
        return 0x0000_0102; // STATUS_TIMEOUT
    }
    let r = crate::handles::wait_single_handle(handle, dur, alertable != 0);
    match r {
        crate::handles::WaitResult::Object(_) => STATUS_SUCCESS,
        crate::handles::WaitResult::Abandoned(_) => 0x0000_0080, // STATUS_ABANDONED_WAIT_0
        crate::handles::WaitResult::Timeout => 0x0000_0102,      // STATUS_TIMEOUT
        crate::handles::WaitResult::IoCompletion => alerts::interruption(),
        crate::handles::WaitResult::Failed(err::ERROR_ACCESS_DENIED) => STATUS_ACCESS_DENIED,
        crate::handles::WaitResult::Failed(_) => STATUS_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn ZwWaitForSingleObject(
    handle: HANDLE,
    alertable: u8,
    timeout: *const i64,
) -> NTSTATUS {
    NtWaitForSingleObject(handle, alertable, timeout)
}

pub unsafe extern "win64" fn NtWaitForMultipleObjects(
    count: u32,
    handles: *const HANDLE,
    wait_type: u32,
    alertable: u8,
    timeout: *const i64,
) -> NTSTATUS {
    // NT WAIT_TYPE: WaitAll = 0, WaitAny = 1.
    if count == 0 || count > 64 || handles.is_null() || wait_type > 1 {
        return STATUS_INVALID_PARAMETER;
    }
    let wait_all = wait_type == 0;
    let objs = match crate::kernel32::threads::resolve_waitables(handles, count as usize, wait_all) {
        Ok(objs) => objs,
        Err(err::ERROR_INVALID_PARAMETER) => return STATUS_INVALID_PARAMETER,
        Err(err::ERROR_NOACCESS) => return STATUS_ACCESS_VIOLATION,
        Err(err::ERROR_ACCESS_DENIED) => return STATUS_ACCESS_DENIED,
        Err(_) => return STATUS_INVALID_HANDLE,
    };
    let dur = match checked_wait_timeout(timeout) {
        Ok(dur) => dur,
        Err(status) => return status,
    };
    let r = crate::handles::wait_for_duration(objs.as_slice(), wait_all, dur, alertable != 0);
    match r {
        crate::handles::WaitResult::Object(i) => STATUS_WAIT_0 + i as NTSTATUS,
        crate::handles::WaitResult::Abandoned(i) => STATUS_ABANDONED_WAIT_0 + i as NTSTATUS,
        crate::handles::WaitResult::Timeout => STATUS_TIMEOUT,
        crate::handles::WaitResult::IoCompletion => alerts::interruption(),
        crate::handles::WaitResult::Failed(err::ERROR_ACCESS_DENIED) => STATUS_ACCESS_DENIED,
        crate::handles::WaitResult::Failed(_) => STATUS_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn ZwWaitForMultipleObjects(
    count: u32,
    handles: *const HANDLE,
    wait_type: u32,
    alertable: u8,
    timeout: *const i64,
) -> NTSTATUS {
    NtWaitForMultipleObjects(count, handles, wait_type, alertable, timeout)
}

pub unsafe extern "win64" fn NtReleaseSemaphore(
    handle: HANDLE,
    release_count: i32,
    previous_count: *mut i32,
) -> NTSTATUS {
    if release_count <= 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(obj) = crate::handles::get(handle) else {
        return STATUS_INVALID_HANDLE;
    };
    let Some(sem) = obj.as_any().downcast_ref::<crate::handles::Semaphore>() else {
        return STATUS_OBJECT_TYPE_MISMATCH;
    };
    match sem.release(release_count) {
        Some(prev) => {
            if !previous_count.is_null() {
                std::ptr::write_unaligned(previous_count, prev);
            }
            STATUS_SUCCESS
        }
        None => STATUS_SEMAPHORE_LIMIT_EXCEEDED,
    }
}

pub unsafe extern "win64" fn ZwReleaseSemaphore(
    handle: HANDLE,
    release_count: i32,
    previous_count: *mut i32,
) -> NTSTATUS {
    NtReleaseSemaphore(handle, release_count, previous_count)
}

pub unsafe extern "win64" fn NtRemoveIoCompletion(
    io_completion_handle: HANDLE,
    key_context: *mut usize,
    apc_context: *mut *mut c_void,
    io_status_block: *mut u8,
    timeout: *const i64,
) -> NTSTATUS {
    if io_status_block.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(obj) = crate::handles::get(io_completion_handle) else {
        return STATUS_INVALID_HANDLE;
    };
    let iocp = match completion::port(&*obj, 2) {
        Ok(value) => value,
        Err(error) => return error,
    };
    if registry::writable(io_status_block, 16).is_err()
        || (!key_context.is_null() && registry::writable(key_context.cast(), 8).is_err())
        || (!apc_context.is_null() && registry::writable(apc_context.cast(), 8).is_err())
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let dur = match checked_wait_timeout(timeout) {
        Ok(value) => value,
        Err(error) => return error,
    };
    match iocp.dequeue_up_to_duration(1, dur, false) {
        crate::kernel32::file::IocpDequeue::Packets(mut v) => {
            if let Some(pkt) = v.pop() {
                if !key_context.is_null() {
                    std::ptr::write_unaligned(key_context, pkt.key);
                }
                if !apc_context.is_null() {
                    std::ptr::write_unaligned(apc_context, pkt.overlapped as *mut c_void);
                }
                // IO_STATUS_BLOCK on x64: { Status: i32 (union PVOID, 8 bytes), Information: usize }
                std::ptr::write_unaligned(io_status_block as *mut usize, pkt.internal_status);
                std::ptr::write_unaligned(io_status_block.add(8) as *mut usize, pkt.bytes as usize);
                STATUS_SUCCESS
            } else {
                STATUS_TIMEOUT
            }
        }
        crate::kernel32::file::IocpDequeue::Timeout => STATUS_TIMEOUT,
        crate::kernel32::file::IocpDequeue::IoCompletion => STATUS_USER_APC,
    }
}

pub unsafe extern "win64" fn ZwRemoveIoCompletion(
    io_completion_handle: HANDLE,
    key_context: *mut usize,
    apc_context: *mut *mut c_void,
    io_status_block: *mut u8,
    timeout: *const i64,
) -> NTSTATUS {
    NtRemoveIoCompletion(io_completion_handle, key_context, apc_context, io_status_block, timeout)
}

pub unsafe extern "win64" fn NtSetEvent(
    event_handle: HANDLE,
    previous_state: *mut i32,
) -> NTSTATUS {
    sync_objects::set_event(event_handle, previous_state)
}

pub unsafe extern "win64" fn ZwSetEvent(
    event_handle: HANDLE,
    previous_state: *mut i32,
) -> NTSTATUS {
    NtSetEvent(event_handle, previous_state)
}

pub unsafe extern "win64" fn NtClearEvent(event_handle: HANDLE) -> NTSTATUS {
    sync_objects::NtResetEvent(event_handle, std::ptr::null_mut())
}

pub unsafe extern "win64" fn ZwClearEvent(event_handle: HANDLE) -> NTSTATUS {
    NtClearEvent(event_handle)
}

const OBJ_INHERIT: u32 = 0x0000_0002;
const OBJ_OPENIF: u32 = 0x0000_0080;

/// Read `OBJECT_ATTRIBUTES.Attributes` (byte offset 24 on x64).
unsafe fn object_attributes_flags(obj_attr: *const c_void) -> u32 {
    if obj_attr.is_null() {
        return 0;
    }
    std::ptr::read_unaligned((obj_attr as *const u8).add(24) as *const u32)
}

pub unsafe extern "win64" fn NtCreateEvent(
    event_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    event_type: u32,
    initial_state: u8,
) -> NTSTATUS {
    // EVENT_TYPE: NotificationEvent = 0 (manual reset), SynchronizationEvent = 1 (auto reset).
    if event_handle.is_null() || event_type > 1 {
        return STATUS_INVALID_PARAMETER;
    }
    if registry::writable(event_handle.cast(), 8).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let (attrs, name) = match sync_objects::Attributes::parse_for(object_attributes, true) {
        Ok(attributes) => (attributes.flags, attributes.name),
        Err(status) => return status,
    };
    let handle_flags = if (attrs & OBJ_INHERIT) != 0 {
        crate::handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let handle_flags = handle_flags | crate::handles::event_flags(desired_access);
    let manual_reset = event_type == 0;
    let initial = initial_state != 0;

    let Some(n) = name else {
        let ev = std::sync::Arc::new(crate::handles::Event::new(manual_reset, initial, None));
        std::ptr::write_unaligned(event_handle, crate::handles::insert_with_flags(ev, handle_flags));
        return STATUS_SUCCESS;
    };

    let mut names = crate::thread::defer_lock(crate::handles::named_objects());
    if let Some(existing) = sync_objects::find_named(
        &names, &n, attrs & sync_objects::OBJ_CASE_INSENSITIVE != 0,
    ) {
        if existing.has_open_handles() {
            if !existing.as_any().is::<crate::handles::Event>() {
                drop(names);
                std::ptr::write_unaligned(event_handle, std::ptr::null_mut());
                return STATUS_OBJECT_TYPE_MISMATCH;
            }
            if (attrs & OBJ_OPENIF) != 0 {
                let h = crate::handles::insert_with_flags(existing.clone(), handle_flags);
                drop(names);
                std::ptr::write_unaligned(event_handle, h);
                return STATUS_OBJECT_NAME_EXISTS;
            }
            drop(names);
            std::ptr::write_unaligned(event_handle, std::ptr::null_mut());
            return STATUS_OBJECT_NAME_COLLISION;
        }
        names.remove(&n);
    }
    let ev: std::sync::Arc<dyn crate::handles::KObject> =
        std::sync::Arc::new(crate::handles::Event::new(manual_reset, initial, Some(n.clone())));
    let h = crate::handles::insert_with_flags(ev.clone(), handle_flags);
    names.insert(n, ev);
    drop(names);
    std::ptr::write_unaligned(event_handle, h);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ZwCreateEvent(
    event_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    event_type: u32,
    initial_state: u8,
) -> NTSTATUS {
    NtCreateEvent(event_handle, desired_access, object_attributes, event_type, initial_state)
}

pub unsafe extern "win64" fn NtReadFile(
    file: HANDLE,
    event: HANDLE,
    _apc_routine: *const c_void,
    _apc_ctx: *mut c_void,
    io_status_block: *mut u8,
    buffer: *mut c_void,
    length: u32,
    byte_offset: *const i64,
    _key: *const u32,
) -> NTSTATUS {
    const FILE_USE_FILE_POINTER_POSITION: i64 = -2;
    if io_status_block.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let ev = if !event.is_null() {
        let Some(e) = crate::handles::get_as::<crate::handles::Event>(event) else {
            return if crate::handles::get(event).is_some() {
                STATUS_OBJECT_TYPE_MISMATCH
            } else {
                STATUS_INVALID_HANDLE
            };
        };
        e.reset();
        Some(e)
    } else {
        None
    };
    let mut ov: crate::kernel32::file::OVERLAPPED = std::mem::zeroed();
    let ov_ptr = if !byte_offset.is_null() {
        let off = std::ptr::read_unaligned(byte_offset);
        if off >= 0 {
            ov.offset = off as u32;
            ov.offset_high = (off as u64 >> 32) as u32;
            &mut ov as *mut _
        } else if off == FILE_USE_FILE_POINTER_POSITION {
            std::ptr::null_mut()
        } else {
            return STATUS_INVALID_PARAMETER;
        }
    } else {
        std::ptr::null_mut()
    };
    let mut got: u32 = 0;
    let ok = crate::kernel32::file::ReadFile(file, buffer, length, &mut got, ov_ptr);
    let st = if ok != 0 {
        if let Some(e) = ev {
            e.set();
        }
        STATUS_SUCCESS
    } else {
        win32_file_err_to_ntstatus(teb::last_error())
    };
    std::ptr::write_unaligned(io_status_block as *mut i32, st);
    std::ptr::write_unaligned(io_status_block.add(8) as *mut usize, got as usize);
    st
}

pub unsafe extern "win64" fn ZwReadFile(
    file: HANDLE,
    event: HANDLE,
    apc_routine: *const c_void,
    apc_ctx: *mut c_void,
    io_status_block: *mut u8,
    buffer: *mut c_void,
    length: u32,
    byte_offset: *const i64,
    key: *const u32,
) -> NTSTATUS {
    NtReadFile(file, event, apc_routine, apc_ctx, io_status_block, buffer, length, byte_offset, key)
}

pub unsafe extern "win64" fn NtWriteFile(
    file: HANDLE,
    event: HANDLE,
    _apc_routine: *const c_void,
    _apc_ctx: *mut c_void,
    io_status_block: *mut u8,
    buffer: *const c_void,
    length: u32,
    byte_offset: *const i64,
    _key: *const u32,
) -> NTSTATUS {
    const FILE_WRITE_TO_END_OF_FILE: i64 = -1;
    const FILE_USE_FILE_POINTER_POSITION: i64 = -2;
    if io_status_block.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let ev = if !event.is_null() {
        let Some(e) = crate::handles::get_as::<crate::handles::Event>(event) else {
            return if crate::handles::get(event).is_some() {
                STATUS_OBJECT_TYPE_MISMATCH
            } else {
                STATUS_INVALID_HANDLE
            };
        };
        e.reset();
        Some(e)
    } else {
        None
    };
    let mut ov: crate::kernel32::file::OVERLAPPED = std::mem::zeroed();
    let ov_ptr = if !byte_offset.is_null() {
        let off = std::ptr::read_unaligned(byte_offset);
        if off >= 0 {
            ov.offset = off as u32;
            ov.offset_high = (off as u64 >> 32) as u32;
            &mut ov as *mut _
        } else if off == FILE_WRITE_TO_END_OF_FILE {
            ov.offset = u32::MAX;
            ov.offset_high = u32::MAX;
            &mut ov as *mut _
        } else if off == FILE_USE_FILE_POINTER_POSITION {
            std::ptr::null_mut()
        } else {
            return STATUS_INVALID_PARAMETER;
        }
    } else {
        std::ptr::null_mut()
    };
    let mut wrote: u32 = 0;
    let ok = crate::kernel32::file::WriteFile(file, buffer, length, &mut wrote, ov_ptr);
    let st = if ok != 0 {
        if let Some(e) = ev {
            e.set();
        }
        STATUS_SUCCESS
    } else {
        win32_file_err_to_ntstatus(teb::last_error())
    };
    std::ptr::write_unaligned(io_status_block as *mut i32, st);
    std::ptr::write_unaligned(io_status_block.add(8) as *mut usize, wrote as usize);
    st
}

pub unsafe extern "win64" fn ZwWriteFile(
    file: HANDLE,
    event: HANDLE,
    apc_routine: *const c_void,
    apc_ctx: *mut c_void,
    io_status_block: *mut u8,
    buffer: *const c_void,
    length: u32,
    byte_offset: *const i64,
    key: *const u32,
) -> NTSTATUS {
    NtWriteFile(file, event, apc_routine, apc_ctx, io_status_block, buffer, length, byte_offset, key)
}

pub unsafe extern "win64" fn LdrLoadDll(
    path_to_file: LPCWSTR,
    flags: *const u32,
    module_file_name: *const UNICODE_STRING,
    module_handle: *mut HMODULE,
) -> NTSTATUS {
    if module_file_name.is_null() || module_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let us = std::ptr::read_unaligned(module_file_name);
    if us.buf.is_null() || us.len == 0 {
        std::ptr::write_unaligned(module_handle, std::ptr::null_mut());
        return STATUS_INVALID_PARAMETER;
    }
    let words = (us.len as usize) / 2;
    let units = read_wide_slice(us.buf, words);
    let name = String::from_utf16_lossy(&units);
    let name = name.trim_end_matches('\0');
    if name.is_empty() {
        std::ptr::write_unaligned(module_handle, std::ptr::null_mut());
        return STATUS_INVALID_PARAMETER;
    }
    let mut fl = if flags.is_null() { 0 } else { std::ptr::read_unaligned(flags) };
    let search_path = if path_to_file.is_null() {
        None
    } else if (path_to_file as usize) & 1 != 0 {
        // Windows 8+ LdrLoadDll convention: bit 0 set on PathToFile means pointer to PULONG search flags.
        let fl_ptr = ((path_to_file as usize) & !1) as *const u32;
        if !fl_ptr.is_null() {
            fl |= std::ptr::read_unaligned(fl_ptr);
        }
        None
    } else {
        let s = read_wide_z(path_to_file, DEFAULT_MAX_STR_LEN);
        (!s.is_empty()).then_some(s)
    };
    let h = crate::kernel32::module::load_library_with_search_path(
        name,
        fl,
        search_path.as_deref(),
    );
    std::ptr::write_unaligned(module_handle, h);
    if h.is_null() {
        match teb::last_error() {
            err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
            err::ERROR_DLL_INIT_FAILED => 0xC000_0142u32 as i32, // STATUS_DLL_INIT_FAILED
            _ => 0xC000_0135u32 as i32,                          // STATUS_DLL_NOT_FOUND
        }
    } else {
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn LdrUnloadDll(hmod: HMODULE) -> NTSTATUS {
    if crate::kernel32::module::FreeLibrary(hmod) != 0 {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_HANDLE
    }
}

/// Native-unsupported direct call: Windows kernel-to-user initial thread startup entry point.
/// Exported for address resolution/hooking; thread initialization runs natively in `thread::thread_main`.
pub unsafe extern "win64" fn LdrInitializeThunk(_ctx: *mut c_void, _ntdll_base: *mut c_void) {
    log::warn!("LdrInitializeThunk: kernel-to-user entry point called directly");
}

pub unsafe extern "win64" fn RtlUserThreadStart(start: *const c_void, param: *mut c_void) {
    let _ = crate::kernel32::threads::BaseThreadInitThunk(0, start, param);
}

// ---------------------------------------------------------------------------
// Internal pub(crate) NT syscall implementations wired into `ntsyscall.rs`.
// Kept `pub(crate)` (non-exported) so existing `ntdll.dll` export tables stay
// stable while direct `syscall` dispatch serves full native semantics.
// ---------------------------------------------------------------------------

#[inline]
unsafe fn write_iosb(io_status_block: *mut u8, status: NTSTATUS, information: usize) {
    std::ptr::write_unaligned(io_status_block as *mut i32, status);
    std::ptr::write_unaligned(io_status_block.add(8) as *mut usize, information);
}

unsafe fn read_unicode_string_opt(ptr: *const UNICODE_STRING) -> Result<Option<String>, NTSTATUS> {
    if ptr.is_null() {
        return Ok(None);
    }
    let us = std::ptr::read_unaligned(ptr);
    if us.len == 0 {
        return Ok(Some(String::new()));
    }
    if (us.len & 1) != 0 || us.buf.is_null() {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    let words = (us.len as usize) / 2;
    let mut tmp = Vec::with_capacity(words);
    for i in 0..words {
        tmp.push(std::ptr::read_unaligned(us.buf.add(i)));
    }
    Ok(Some(String::from_utf16_lossy(&tmp)))
}

unsafe fn validate_optional_event(event: HANDLE) -> Result<Option<std::sync::Arc<crate::handles::Event>>, NTSTATUS> {
    if event.is_null() {
        return Ok(None);
    }
    if let Some(ev) = crate::handles::get_as::<crate::handles::Event>(event) {
        ev.reset();
        Ok(Some(ev))
    } else if crate::handles::get(event).is_some() {
        Err(STATUS_OBJECT_TYPE_MISMATCH)
    } else {
        Err(STATUS_INVALID_HANDLE)
    }
}

pub(crate) use self::NtDeviceIoControlFile as nt_device_io_control_file;

pub unsafe extern "win64" fn NtDeviceIoControlFile(
    file_handle: HANDLE,
    event: HANDLE,
    _apc_routine: *const c_void,
    _apc_context: *mut c_void,
    io_status_block: *mut u8,
    io_control_code: u32,
    input_buffer: *const c_void,
    input_buffer_length: u32,
    output_buffer: *mut c_void,
    output_buffer_length: u32,
) -> NTSTATUS {
    if io_status_block.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let ev = match validate_optional_event(event) {
        Ok(e) => e,
        Err(st) => return st,
    };
    let mut returned: u32 = 0;
    let ok = crate::kernel32::file::DeviceIoControl(
        file_handle,
        io_control_code,
        input_buffer,
        input_buffer_length,
        output_buffer,
        output_buffer_length,
        &mut returned,
        std::ptr::null_mut(),
    );
    let st = if ok != 0 {
        if let Some(e) = ev {
            e.set();
        }
        STATUS_SUCCESS
    } else {
        let mapped = win32_file_err_to_ntstatus(teb::last_error());
        if mapped == STATUS_BUFFER_OVERFLOW {
            if let Some(e) = ev {
                e.set();
            }
        }
        mapped
    };
    write_iosb(io_status_block, st, returned as usize);
    st
}

fn nt_canonical_object_type_name(raw: &'static str) -> &'static str {
    match raw {
        "Mutex" => "Mutant",
        "WaitableTimer" => "Timer",
        "RegKey" => "Key",
        "IoCompletionPort" => "IoCompletion",
        "ChildProcess" => "Process",
        "ChildThread" => "Thread",
        other => other,
    }
}

fn object_nt_name(obj: &std::sync::Arc<dyn crate::handles::KObject>) -> Option<String> {
    if let Some(name) = keyed::name(&**obj)
        .or_else(|| crate::misc::win32u::kmt::dispmgr496::name(&**obj))
    {
        return Some(format!(r"\BaseNamedObjects\{name}"));
    }
    if let Some(f) = obj.as_any().downcast_ref::<crate::kernel32::file::FileObj>() {
        if !f.win_path.is_empty() {
            return Some(if f.win_path.starts_with('\\') {
                f.win_path.clone()
            } else {
                format!("\\??\\{}", f.win_path)
            });
        }
        return None;
    }
    if let Some(ev) = obj.as_any().downcast_ref::<crate::handles::Event>() {
        if let Some(name) = crate::kernel32::sysinfo::memory_notification_name(ev) {
            return Some(name.to_owned());
        }
        return ev.name.as_ref().map(|n| format!("\\BaseNamedObjects\\{n}"));
    }
    if let Some(m) = obj.as_any().downcast_ref::<crate::handles::MutexObj>() {
        return m.name.as_ref().map(|n| format!("\\BaseNamedObjects\\{n}"));
    }
    if let Some(s) = obj.as_any().downcast_ref::<crate::handles::Semaphore>() {
        return s.name.as_ref().map(|n| format!("\\BaseNamedObjects\\{n}"));
    }
    if let Some(t) = obj.as_any().downcast_ref::<crate::handles::WaitableTimer>() {
        return t.name.as_ref().map(|n| format!("\\BaseNamedObjects\\{n}"));
    }
    if let Some(job) = obj.as_any().downcast_ref::<crate::kernel32::process::JobObj>() {
        return job.nt_name();
    }
    directory::name(&**obj)
        .or_else(|| completion::name(&**obj))
        .or_else(|| lpc::name(&**obj))
        .or_else(|| crate::misc::win32u::kmt::nt_name(&**obj))
}

pub(crate) use self::NtQueryObject as nt_query_object;

pub unsafe extern "win64" fn NtQueryObject(
    handle: HANDLE,
    object_information_class: u32,
    object_information: *mut u8,
    object_information_length: u32,
    return_length: *mut u32,
) -> NTSTATUS {
    const OBJECT_BASIC_INFO_SIZE: usize = 56;
    const OBJECT_NAME_HEADER_SIZE: usize = 16;
    const OBJECT_TYPE_HEADER_SIZE: usize = 104;
    const OBJECT_HANDLE_FLAG_INFO_SIZE: usize = 2;
    use crate::misc::win32u::kmt::dispmgr496;
    let writable = |size| crate::kernel32::memory::inaccessible(object_information as usize, size, true).is_none();

    if !return_length.is_null() {
        if crate::kernel32::memory::inaccessible(return_length as usize, 4, true).is_some() {
            return STATUS_ACCESS_VIOLATION;
        }
        std::ptr::write_unaligned(return_length, 0);
    }
    let (type_name, name_opt, flags, granted_access, handle_count, pointer_count): (
        &'static str,
        Option<String>,
        u32,
        u32,
        u32,
        u32,
    ) = if handle == crate::handles::CURRENT_PROCESS {
        ("Process", None, 0, 0x001F_FFFF, 1, 1)
    } else if handle == crate::handles::CURRENT_THREAD {
        ("Thread", None, 0, 0x001F_FFFF, 1, 1)
    } else {
        let Some(obj) = crate::handles::get(handle) else {
            return STATUS_INVALID_HANDLE;
        };
        let Some(fl) = crate::handles::get_flags(handle) else {
            return STATUS_INVALID_HANDLE;
        };
        let event_access = if obj.as_any().is::<crate::handles::Event>() {
            let Some(access) = crate::handles::event_grant(handle) else {
                return STATUS_INVALID_HANDLE;
            };
            Some(access)
        } else {
            None
        };
        let (access, hcnt, pointers) = keyed::basic_info(&*obj)
            .or_else(|| lpc::basic_info(&*obj))
            .or_else(|| passive582::basic_info(&*obj))
            .or_else(|| dispmgr496::basic_info(&*obj))
            .or_else(|| crate::misc::win32u::kmt::resource_basic_info(&*obj))
            .or_else(|| crate::misc::win32u::sink68::sink_basic_info(&*obj))
            .or_else(|| crate::misc::win32u::share286::basic_info(&*obj))
            .unwrap_or_else(|| {
            let access = obj
                .as_any()
                .downcast_ref::<crate::kernel32::file::FileObj>()
                .map(|f| f.access)
                .or_else(|| crate::kernel32::file::mapping_info(handle).map(|(_, access, _)| access))
                .or_else(|| directory::granted_access(&*obj))
                .or_else(|| completion::granted_access(&*obj))
                .or_else(|| debug_objects::granted_access(&*obj))
                .or(event_access)
                .or_else(|| user_process::granted_access_for_handle(handle))
                .unwrap_or(match obj.type_name() {
                    "Job" => 0x001F_003F,
                    _ => 0x001F_0003,
                });
            let strong = std::sync::Arc::strong_count(&obj) as u32;
            (access, strong.saturating_sub(1).max(1), strong.max(1))
        });
        (
            nt_canonical_object_type_name(obj.type_name()),
            object_nt_name(&obj),
            fl,
            access,
            hcnt,
            pointers,
        )
    };

    match object_information_class {
        0 => {
            // ObjectBasicInformation (56 bytes on x64)
            if !return_length.is_null() {
                std::ptr::write_unaligned(return_length, OBJECT_BASIC_INFO_SIZE as u32);
            }
            if (object_information_length as usize) < OBJECT_BASIC_INFO_SIZE {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if !writable(OBJECT_BASIC_INFO_SIZE) {
                return STATUS_ACCESS_VIOLATION;
            }
            let name_len = match &name_opt {
                Some(s) => OBJECT_NAME_HEADER_SIZE + (s.encode_utf16().count() + 1) * 2,
                None => OBJECT_NAME_HEADER_SIZE,
            };
            let type_len = OBJECT_TYPE_HEADER_SIZE + (type_name.encode_utf16().count() + 1) * 2;
            let attrs = if (flags & crate::handles::HANDLE_FLAG_INHERIT) != 0 { OBJ_INHERIT } else { 0 };
            std::ptr::write_bytes(object_information, 0, OBJECT_BASIC_INFO_SIZE);
            std::ptr::write_unaligned(object_information.add(0) as *mut u32, attrs);
            std::ptr::write_unaligned(object_information.add(4) as *mut u32, granted_access);
            std::ptr::write_unaligned(object_information.add(8) as *mut u32, handle_count);
            std::ptr::write_unaligned(object_information.add(12) as *mut u32, pointer_count);
            std::ptr::write_unaligned(object_information.add(36) as *mut u32, name_len as u32);
            std::ptr::write_unaligned(object_information.add(40) as *mut u32, type_len as u32);
            STATUS_SUCCESS
        }
        1 => {
            // ObjectNameInformation: UNICODE_STRING (16B) + NUL-terminated UTF-16LE buffer
            let wide_z = name_opt.as_deref().map(to_wide_z);
            let needed = match &wide_z {
                Some(w) => OBJECT_NAME_HEADER_SIZE + w.len() * 2,
                None => OBJECT_NAME_HEADER_SIZE,
            };
            if !return_length.is_null() {
                std::ptr::write_unaligned(return_length, needed as u32);
            }
            if (object_information_length as usize) < needed {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if !writable(needed) {
                return STATUS_ACCESS_VIOLATION;
            }
            std::ptr::write_bytes(object_information, 0, needed);
            if let Some(w) = wide_z {
                let str_bytes = ((w.len() - 1) * 2) as u16;
                let max_bytes = (w.len() * 2) as u16;
                let buf_ptr = object_information.add(OBJECT_NAME_HEADER_SIZE) as *mut u16;
                std::ptr::write_unaligned(object_information.add(0) as *mut u16, str_bytes);
                std::ptr::write_unaligned(object_information.add(2) as *mut u16, max_bytes);
                std::ptr::write_unaligned(object_information.add(8) as *mut *mut u16, buf_ptr);
                std::ptr::copy_nonoverlapping(w.as_ptr().cast::<u8>(), buf_ptr.cast::<u8>(), w.len() * 2);
            }
            STATUS_SUCCESS
        }
        2 => {
            // ObjectTypeInformation: OBJECT_TYPE_INFORMATION (104B on x64) + UTF-16LE TypeName
            let wide_z = to_wide_z(type_name);
            let needed = OBJECT_TYPE_HEADER_SIZE + wide_z.len() * 2;
            if !return_length.is_null() {
                std::ptr::write_unaligned(return_length, needed as u32);
            }
            if (object_information_length as usize) < needed {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if !writable(needed) {
                return STATUS_ACCESS_VIOLATION;
            }
            std::ptr::write_bytes(object_information, 0, needed);
            let str_bytes = ((wide_z.len() - 1) * 2) as u16;
            let max_bytes = (wide_z.len() * 2) as u16;
            let buf_ptr = object_information.add(OBJECT_TYPE_HEADER_SIZE) as *mut u16;
            std::ptr::write_unaligned(object_information.add(0) as *mut u16, str_bytes);
            std::ptr::write_unaligned(object_information.add(2) as *mut u16, max_bytes);
            std::ptr::write_unaligned(object_information.add(8) as *mut *mut u16, buf_ptr);
            if type_name == "ALPC Port" {
                object_information.add(68).cast::<[u32; 4]>().write_unaligned(lpc::MAPPING);
                object_information.add(84).cast::<u32>().write_unaligned(lpc::PORT_ALL_ACCESS);
            } else if type_name == dispmgr496::TYPE_NAME {
                object_information.add(64).cast::<u32>().write_unaligned(0x100);
                object_information.add(68).cast::<[u32; 4]>().write_unaligned(dispmgr496::MAPPING);
                object_information.add(84).cast::<u32>().write_unaligned(dispmgr496::VALID_ACCESS);
            } else if type_name == crate::misc::win32u::kmt::RESOURCE_TYPE_NAME {
                object_information.add(64).cast::<u32>().write_unaligned(0x100);
                object_information.add(68).cast::<[u32; 4]>().write_unaligned(crate::misc::win32u::kmt::RESOURCE_MAPPING);
                object_information.add(84).cast::<u32>().write_unaligned(crate::misc::win32u::kmt::RESOURCE_VALID_ACCESS);
            } else if type_name == "CompositionInputSink" {
                let mapping = crate::misc::win32u::sink68::SINK_MAPPING;
                object_information.add(68).cast::<[u32; 4]>().write_unaligned(mapping);
                object_information.add(84).cast::<u32>().write_unaligned(mapping[3]);
            } else {
                object_information.add(84).cast::<u32>().write_unaligned(0x001F_FFFF);
            }
            std::ptr::copy_nonoverlapping(wide_z.as_ptr().cast::<u8>(), buf_ptr.cast::<u8>(), wide_z.len() * 2);
            STATUS_SUCCESS
        }
        4 => {
            // ObjectHandleFlagInformation (2 bytes: Inherit: u8, ProtectFromClose: u8)
            if !return_length.is_null() {
                std::ptr::write_unaligned(return_length, OBJECT_HANDLE_FLAG_INFO_SIZE as u32);
            }
            if (object_information_length as usize) != OBJECT_HANDLE_FLAG_INFO_SIZE {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if !writable(OBJECT_HANDLE_FLAG_INFO_SIZE) {
                return STATUS_ACCESS_VIOLATION;
            }
            std::ptr::write_unaligned(
                object_information,
                ((flags & crate::handles::HANDLE_FLAG_INHERIT) != 0) as u8,
            );
            std::ptr::write_unaligned(
                object_information.add(1),
                ((flags & crate::handles::HANDLE_FLAG_PROTECT_FROM_CLOSE) != 0) as u8,
            );
            STATUS_SUCCESS
        }
        _ => STATUS_INVALID_INFO_CLASS,
    }
}

pub(crate) use self::NtQueryInformationFile as nt_query_information_file;

pub unsafe extern "win64" fn NtQueryInformationFile(
    file_handle: HANDLE,
    io_status_block: *mut u8,
    file_information: *mut u8,
    length: u32,
    file_information_class: u32,
) -> NTSTATUS {
    use std::os::unix::fs::MetadataExt;

    if io_status_block.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(f) = crate::kernel32::file::get_file(file_handle) else {
        let st = if crate::handles::get(file_handle).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
        write_iosb(io_status_block, st, 0);
        return st;
    };
    if file_information.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }

    let cap = length as usize;
    let file_name_without_drive = || -> Vec<u16> {
        let rel = f.win_path.get(2..).unwrap_or(f.win_path.as_str());
        to_wide(rel)
    };
    let file_mode_flags = || -> u32 {
        const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
        const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
        const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
        const FILE_NO_INTERMEDIATE_BUFFERING: u32 = 0x0000_0008;
        let mut options = 0;
        if f.flags & FILE_FLAG_OVERLAPPED == 0 {
            options |= FILE_SYNCHRONOUS_IO_NONALERT;
        }
        if f.flags & FILE_FLAG_NO_BUFFERING != 0 {
            options |= FILE_NO_INTERMEDIATE_BUFFERING;
        }
        options
    };
    let query_pos = || -> Result<i64, NTSTATUS> {
        let pos = libc::lseek(f.fd(), 0, libc::SEEK_CUR);
        if pos < 0 {
            Err(win32_file_err_to_ntstatus(errno_to_win32(last_errno())))
        } else {
            Ok(pos as i64)
        }
    };
    let forward_fixed = |win32_class: u32, exact_len: usize| -> NTSTATUS {
        if cap < exact_len {
            write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
            return STATUS_INFO_LENGTH_MISMATCH;
        }
        if crate::kernel32::file::GetFileInformationByHandleEx(
            file_handle,
            win32_class,
            file_information,
            length,
        ) != 0
        {
            write_iosb(io_status_block, STATUS_SUCCESS, exact_len);
            STATUS_SUCCESS
        } else {
            let st = win32_file_err_to_ntstatus(teb::last_error());
            write_iosb(io_status_block, st, 0);
            st
        }
    };

    match file_information_class {
        4 => forward_fixed(0, 40),   // FileBasicInformation
        5 => forward_fixed(1, 24),   // FileStandardInformation
        6 => {
            // FileInternalInformation (8 bytes: IndexNumber)
            if cap < 8 {
                write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            match f.file().metadata() {
                Ok(m) => {
                    std::ptr::write_unaligned(file_information as *mut i64, m.ino() as i64);
                    write_iosb(io_status_block, STATUS_SUCCESS, 8);
                    STATUS_SUCCESS
                }
                Err(e) => {
                    let st = win32_file_err_to_ntstatus(errno_to_win32(e.raw_os_error().unwrap_or(0)));
                    write_iosb(io_status_block, st, 0);
                    st
                }
            }
        }
        7 => {
            // FileEaInformation (4 bytes)
            if cap < 4 {
                write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(file_information as *mut u32, io_files::ea_size(&f));
            write_iosb(io_status_block, STATUS_SUCCESS, 4);
            STATUS_SUCCESS
        }
        8 => {
            // FileAccessInformation (4 bytes: AccessFlags)
            if cap < 4 {
                write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(file_information as *mut u32, f.access);
            write_iosb(io_status_block, STATUS_SUCCESS, 4);
            STATUS_SUCCESS
        }
        9 | 48 => {
            // FileNameInformation (9) / FileNormalizedNameInformation (48)
            if cap < 4 {
                write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let w = file_name_without_drive();
            let total_name_bytes = w.len() * 2;
            std::ptr::write_unaligned(file_information as *mut u32, total_name_bytes as u32);
            let avail_bytes = (cap - 4) & !1;
            let copy_bytes = total_name_bytes.min(avail_bytes);
            if copy_bytes > 0 {
                std::ptr::copy_nonoverlapping(
                    w.as_ptr().cast::<u8>(),
                    file_information.add(4),
                    copy_bytes,
                );
            }
            let st = if copy_bytes < total_name_bytes {
                STATUS_BUFFER_OVERFLOW
            } else {
                STATUS_SUCCESS
            };
            write_iosb(io_status_block, st, 4 + copy_bytes);
            st
        }
        14 => {
            // FilePositionInformation (8 bytes: CurrentByteOffset)
            if cap < 8 {
                write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            match query_pos() {
                Ok(pos) => {
                    std::ptr::write_unaligned(file_information as *mut i64, pos);
                    write_iosb(io_status_block, STATUS_SUCCESS, 8);
                    STATUS_SUCCESS
                }
                Err(st) => {
                    write_iosb(io_status_block, st, 0);
                    st
                }
            }
        }
        16 => {
            // FileModeInformation (4 bytes)
            if cap < 4 {
                write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            std::ptr::write_unaligned(file_information as *mut u32, file_mode_flags());
            write_iosb(io_status_block, STATUS_SUCCESS, 4);
            STATUS_SUCCESS
        }
        17 => forward_fixed(17, 4), // FileAlignmentInformation
        18 => {
            // FileAllInformation: 96B fixed + 4B FileNameLength + UTF-16LE FileName
            if cap < 100 {
                write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let mut basic = [0u8; 40];
            let mut std_info = [0u8; 24];
            if crate::kernel32::file::GetFileInformationByHandleEx(
                file_handle,
                0,
                basic.as_mut_ptr(),
                40,
            ) == 0
                || crate::kernel32::file::GetFileInformationByHandleEx(
                    file_handle,
                    1,
                    std_info.as_mut_ptr(),
                    24,
                ) == 0
            {
                let st = win32_file_err_to_ntstatus(teb::last_error());
                write_iosb(io_status_block, st, 0);
                return st;
            }
            let ino = f.file().metadata().map(|m| m.ino() as i64).unwrap_or(0);
            let pos = query_pos().unwrap_or(0);
            let w = file_name_without_drive();
            let total_name_bytes = w.len() * 2;
            std::ptr::write_bytes(file_information, 0, 100);
            std::ptr::copy_nonoverlapping(basic.as_ptr(), file_information.add(0), 40);
            std::ptr::copy_nonoverlapping(std_info.as_ptr(), file_information.add(40), 24);
            std::ptr::write_unaligned(file_information.add(64) as *mut i64, ino);
            std::ptr::write_unaligned(file_information.add(72) as *mut u32, io_files::ea_size(&f));
            std::ptr::write_unaligned(file_information.add(76) as *mut u32, f.access);
            std::ptr::write_unaligned(file_information.add(80) as *mut i64, pos);
            std::ptr::write_unaligned(file_information.add(88) as *mut u32, file_mode_flags());
            std::ptr::write_unaligned(file_information.add(92) as *mut u32, 0); // AlignmentRequirement
            std::ptr::write_unaligned(file_information.add(96) as *mut u32, total_name_bytes as u32);
            let avail_bytes = (cap - 100) & !1;
            let copy_bytes = total_name_bytes.min(avail_bytes);
            if copy_bytes > 0 {
                std::ptr::copy_nonoverlapping(
                    w.as_ptr().cast::<u8>(),
                    file_information.add(100),
                    copy_bytes,
                );
            }
            let st = if copy_bytes < total_name_bytes {
                STATUS_BUFFER_OVERFLOW
            } else {
                STATUS_SUCCESS
            };
            write_iosb(io_status_block, st, 100 + copy_bytes);
            st
        }
        22 => {
            // FileStreamInformation (24 + "::$DATA" (14B) = 38 bytes for regular files)
            if cap < 24 {
                write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if crate::kernel32::file::GetFileInformationByHandleEx(
                file_handle,
                7,
                file_information,
                length,
            ) != 0
            {
                let name_bytes = std::ptr::read_unaligned(file_information.add(4) as *const u32) as usize;
                write_iosb(io_status_block, STATUS_SUCCESS, 24 + name_bytes);
                STATUS_SUCCESS
            } else {
                let st = win32_file_err_to_ntstatus(teb::last_error());
                write_iosb(io_status_block, st, 0);
                st
            }
        }
        28 => forward_fixed(8, 16), // FileCompressionInformation
        34 => {
            // FileNetworkOpenInformation (56 bytes)
            if cap < 56 {
                write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let mut basic = [0u8; 40];
            let mut std_info = [0u8; 24];
            if crate::kernel32::file::GetFileInformationByHandleEx(
                file_handle,
                0,
                basic.as_mut_ptr(),
                40,
            ) == 0
                || crate::kernel32::file::GetFileInformationByHandleEx(
                    file_handle,
                    1,
                    std_info.as_mut_ptr(),
                    24,
                ) == 0
            {
                let st = win32_file_err_to_ntstatus(teb::last_error());
                write_iosb(io_status_block, st, 0);
                return st;
            }
            std::ptr::write_bytes(file_information, 0, 56);
            std::ptr::copy_nonoverlapping(basic.as_ptr(), file_information.add(0), 32); // 4 timestamps
            std::ptr::copy_nonoverlapping(std_info.as_ptr(), file_information.add(32), 16); // AllocationSize + EndOfFile
            std::ptr::copy_nonoverlapping(basic.as_ptr().add(32), file_information.add(48), 4); // FileAttributes
            write_iosb(io_status_block, STATUS_SUCCESS, 56);
            STATUS_SUCCESS
        }
        35 => forward_fixed(9, 8),   // FileAttributeTagInformation
        43 => forward_fixed(12, 4),  // FileIoPriorityHintInformation
        55 => forward_fixed(13, 116), // FileRemoteProtocolInformation
        59 => forward_fixed(18, 24), // FileIdInformation
        71 => forward_fixed(23, 4),  // FileCaseSensitiveInformation
        _ => {
            write_iosb(io_status_block, STATUS_INVALID_INFO_CLASS, 0);
            STATUS_INVALID_INFO_CLASS
        }
    }
}

pub(crate) use self::NtSetInformationFile as nt_set_information_file;

pub unsafe extern "win64" fn NtSetInformationFile(
    file_handle: HANDLE,
    io_status_block: *mut u8,
    file_information: *const u8,
    length: u32,
    file_information_class: u32,
) -> NTSTATUS {
    if io_status_block.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(f) = crate::kernel32::file::get_file(file_handle) else {
        let st = if crate::handles::get(file_handle).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
        write_iosb(io_status_block, st, 0);
        return st;
    };
    if file_information.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    let cap = length as usize;
    let (win32_class, min_len): (u32, usize) = match file_information_class {
        4 => (0, 40),  // FileBasicInformation
        10 => (3, 20), // FileRenameInformation
        13 => (4, 1),  // FileDispositionInformation
        14 => {
            // FilePositionInformation (8 bytes: CurrentByteOffset)
            if cap < 8 {
                write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let off = std::ptr::read_unaligned(file_information as *const i64);
            if off < 0 {
                write_iosb(io_status_block, STATUS_INVALID_PARAMETER, 0);
                return STATUS_INVALID_PARAMETER;
            }
            let res = libc::lseek(f.fd(), off, libc::SEEK_SET);
            let st = if res < 0 {
                win32_file_err_to_ntstatus(errno_to_win32(last_errno()))
            } else {
                STATUS_SUCCESS
            };
            write_iosb(io_status_block, st, 0);
            return st;
        }
        19 => (5, 8),  // FileAllocationInformation
        20 => (6, 8),  // FileEndOfFileInformation
        43 => (12, 4), // FileIoPriorityHintInformation
        64 => (21, 4), // FileDispositionInformationEx
        65 => (22, 20), // FileRenameInformationEx
        71 => (23, 4), // FileCaseSensitiveInformation
        _ => {
            write_iosb(io_status_block, STATUS_INVALID_INFO_CLASS, 0);
            return STATUS_INVALID_INFO_CLASS;
        }
    };
    if cap < min_len {
        write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
        return STATUS_INFO_LENGTH_MISMATCH;
    }

    // For FileRenameInformation(Ex), normalize NT `\??\` / `\DosDevices\` target paths
    // when RootDirectory is NULL so `SetFileInformationByHandle` receives a Win32 path.
    let mut normalized_rename: Vec<u8> = Vec::new();
    let (info_ptr, info_len) = if matches!(file_information_class, 10 | 65) && cap >= 20 {
        let root_dir = std::ptr::read_unaligned(file_information.add(8) as *const HANDLE);
        let name_bytes = std::ptr::read_unaligned(file_information.add(16) as *const u32) as usize;
        if root_dir.is_null() && name_bytes >= 2 && (name_bytes & 1) == 0 && 20 + name_bytes <= cap {
            let units = read_wide_slice(file_information.add(20) as *const u16, name_bytes / 2);
            let raw = String::from_utf16_lossy(&units);
            let win = nt_path_to_win32(&raw);
            if win != raw {
                let w = to_wide(&win);
                let new_name_bytes = w.len() * 2;
                normalized_rename.resize(20 + new_name_bytes, 0);
                std::ptr::copy_nonoverlapping(file_information, normalized_rename.as_mut_ptr(), 16);
                normalized_rename[16..20].copy_from_slice(&(new_name_bytes as u32).to_le_bytes());
                std::ptr::copy_nonoverlapping(
                    w.as_ptr().cast::<u8>(),
                    normalized_rename.as_mut_ptr().add(20),
                    new_name_bytes,
                );
                (normalized_rename.as_ptr(), normalized_rename.len() as u32)
            } else {
                (file_information, length)
            }
        } else {
            (file_information, length)
        }
    } else {
        (file_information, length)
    };

    let ok = crate::kernel32::file::SetFileInformationByHandle(
        file_handle,
        win32_class,
        info_ptr,
        info_len,
    );
    let st = if ok != 0 {
        STATUS_SUCCESS
    } else {
        win32_file_err_to_ntstatus(teb::last_error())
    };
    write_iosb(io_status_block, st, 0);
    st
}

struct NtDirEntry {
    name: String,
    attrs: u32,
    create: u64,
    access: u64,
    write: u64,
    change: u64,
    size: u64,
    alloc_size: u64,
    ino: u64,
    reparse_tag: u32,
    ea_size: u32,
}

struct NtDirEnumState {
    owner: std::sync::Weak<crate::kernel32::file::FileObj>,
    mask: Option<String>,
    entries: Vec<NtDirEntry>,
    cursor: usize,
}

fn nt_dir_enums() -> &'static std::sync::Mutex<std::collections::HashMap<usize, NtDirEnumState>> {
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<usize, NtDirEnumState>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn nt_wildcard_match(pattern: &str, name: &str) -> bool {
    if pattern.is_empty() || pattern == "*" || pattern == "*.*" {
        return true;
    }
    let pat: Vec<char> = pattern.chars().flat_map(|c| c.to_lowercase()).collect();
    let txt: Vec<char> = name.chars().flat_map(|c| c.to_lowercase()).collect();
    // DOS convention: trailing ".*" matches names without a dot (e.g. "foo.*" matches "foo").
    let match_slice = |p: &[char], t: &[char]| -> bool {
        let (mut pi, mut ti) = (0usize, 0usize);
        let mut star_pi: Option<usize> = None;
        let mut star_ti: usize = 0;
        while ti < t.len() {
            if pi < p.len() && (p[pi] == '?' || p[pi] == '>' || p[pi] == t[ti]) {
                pi += 1;
                ti += 1;
            } else if pi < p.len() && (p[pi] == '*' || p[pi] == '<') {
                star_pi = Some(pi);
                star_ti = ti;
                pi += 1;
            } else if let Some(sp) = star_pi {
                pi = sp + 1;
                star_ti += 1;
                ti = star_ti;
            } else {
                return false;
            }
        }
        while pi < p.len() && (p[pi] == '*' || p[pi] == '<') {
            pi += 1;
        }
        pi == p.len()
    };
    if match_slice(&pat, &txt) {
        return true;
    }
    if !txt.contains(&'.') && pat.len() >= 2 && pat[pat.len() - 2] == '.' && pat[pat.len() - 1] == '*' {
        return match_slice(&pat[..pat.len() - 2], &txt);
    }
    false
}

unsafe fn collect_nt_dir_entries(dir_fd: i32, mask: Option<&str>) -> Result<Vec<NtDirEntry>, NTSTATUS> {
    const FILE_ATTRIBUTE_READONLY: u32 = 0x0000_0001;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x0000_0002;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
    const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x0000_0020;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

    struct DirGuard(*mut libc::DIR);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { libc::closedir(self.0) };
            }
        }
    }

    let times_of = |st: &libc::stat| -> (u64, u64, u64, u64) {
        #[cfg(target_vendor = "apple")]
        let (bsec, bnsec) = (st.st_birthtime as i64, st.st_birthtime_nsec as i64);
        #[cfg(not(target_vendor = "apple"))]
        let (bsec, bnsec) = (0i64, 0i64);
        let ctime = unix_to_filetime(st.st_ctime as i64, st.st_ctime_nsec as i64);
        let create = if bsec != 0 { unix_to_filetime(bsec, bnsec) } else { ctime };
        let access = unix_to_filetime(st.st_atime as i64, st.st_atime_nsec as i64);
        let write = unix_to_filetime(st.st_mtime as i64, st.st_mtime_nsec as i64);
        (create, access, write, ctime)
    };
    let attrs_of = |st: &libc::stat, name: &str| -> u32 {
        let mut a = if (st.st_mode & libc::S_IFMT) == libc::S_IFDIR {
            FILE_ATTRIBUTE_DIRECTORY
        } else {
            FILE_ATTRIBUTE_ARCHIVE
        };
        if (st.st_mode & 0o200) == 0 {
            a |= FILE_ATTRIBUTE_READONLY;
        }
        if name.starts_with('.') && name != "." && name != ".." {
            a |= FILE_ATTRIBUTE_HIDDEN;
        }
        a
    };

    let mut dir_st: libc::stat = std::mem::zeroed();
    if libc::fstat(dir_fd, &mut dir_st) != 0 {
        return Err(win32_file_err_to_ntstatus(errno_to_win32(last_errno())));
    }
    let live_dir_path: Option<std::path::PathBuf> = {
        #[cfg(target_vendor = "apple")]
        {
            use std::os::unix::ffi::OsStrExt;
            let mut pbuf = [0u8; libc::PATH_MAX as usize];
            if libc::fcntl(dir_fd, libc::F_GETPATH, pbuf.as_mut_ptr()) == 0 {
                let cstr = std::ffi::CStr::from_ptr(pbuf.as_ptr() as *const libc::c_char);
                Some(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(cstr.to_bytes())))
            } else {
                None
            }
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            None
        }
    };
    if live_dir_path.as_deref().is_some_and(crate::path::is_host_private_keystore_path) {
        return Err(STATUS_ACCESS_DENIED);
    }

    let dup_fd = libc::fcntl(dir_fd, libc::F_DUPFD_CLOEXEC, 0);
    if dup_fd < 0 {
        return Err(win32_file_err_to_ntstatus(errno_to_win32(last_errno())));
    }
    let dirp = libc::fdopendir(dup_fd);
    if dirp.is_null() {
        let e = last_errno();
        libc::close(dup_fd);
        return Err(win32_file_err_to_ntstatus(errno_to_win32(e)));
    }
    let _guard = DirGuard(dirp);
    libc::rewinddir(dirp);

    let mut out = Vec::new();
    let (dc, da, dw, dch) = times_of(&dir_st);
    if mask.is_none_or(|m| nt_wildcard_match(m, ".")) {
        out.push(NtDirEntry {
            name: ".".to_string(),
            attrs: FILE_ATTRIBUTE_DIRECTORY,
            create: dc,
            access: da,
            write: dw,
            change: dch,
            size: 0,
            alloc_size: 0,
            ino: dir_st.st_ino as u64,
            ea_size: io_files::directory_ea_size(&dir_st),
            reparse_tag: 0,
        });
    }
    let mut parent_st: libc::stat = std::mem::zeroed();
    let parent_st = if libc::fstatat(dir_fd, b"..\0".as_ptr() as *const libc::c_char, &mut parent_st, 0) == 0 {
        parent_st
    } else {
        dir_st
    };
    let (pc, pa, pw, pch) = times_of(&parent_st);
    if mask.is_none_or(|m| nt_wildcard_match(m, "..")) {
        out.push(NtDirEntry {
            name: "..".to_string(),
            attrs: FILE_ATTRIBUTE_DIRECTORY,
            create: pc,
            access: pa,
            write: pw,
            change: pch,
            size: 0,
            alloc_size: 0,
            ino: parent_st.st_ino as u64,
            ea_size: io_files::directory_ea_size(&parent_st),
            reparse_tag: 0,
        });
    }

    let mut children = Vec::new();
    loop {
        #[cfg(target_vendor = "apple")]
        {
            *libc::__error() = 0;
        }
        let ent = libc::readdir(dirp);
        if ent.is_null() {
            #[cfg(target_vendor = "apple")]
            let e = *libc::__error();
            #[cfg(not(target_vendor = "apple"))]
            let e = 0;
            if e != 0 {
                return Err(win32_file_err_to_ntstatus(errno_to_win32(e)));
            }
            break;
        }
        let name_cstr = std::ffi::CStr::from_ptr((*ent).d_name.as_ptr());
        if name_cstr.to_bytes() == b"." || name_cstr.to_bytes() == b".." {
            continue;
        }
        #[cfg(unix)]
        if let Some(ref base) = live_dir_path {
            use std::os::unix::ffi::OsStrExt;
            let child_path = base.join(std::ffi::OsStr::from_bytes(name_cstr.to_bytes()));
            if crate::path::is_host_private_keystore_path(&child_path) {
                continue;
            }
        }
        let name = name_cstr.to_string_lossy().into_owned();
        if let Some(m) = mask {
            if !nt_wildcard_match(m, &name) {
                continue;
            }
        }
        let mut sm: libc::stat = std::mem::zeroed();
        if libc::fstatat(dir_fd, name_cstr.as_ptr(), &mut sm, libc::AT_SYMLINK_NOFOLLOW) != 0 {
            let e = last_errno();
            if e == libc::ENOENT {
                continue;
            }
            return Err(win32_file_err_to_ntstatus(errno_to_win32(e)));
        }
        let is_symlink = (sm.st_mode & libc::S_IFMT) == libc::S_IFLNK;
        let m = if is_symlink {
            let mut target_st: libc::stat = std::mem::zeroed();
            if libc::fstatat(dir_fd, name_cstr.as_ptr(), &mut target_st, 0) == 0 {
                target_st
            } else {
                sm
            }
        } else {
            sm
        };
        let is_dir = (m.st_mode & libc::S_IFMT) == libc::S_IFDIR;
        let mut attrs = attrs_of(&m, &name);
        let reparse_tag = if is_symlink {
            attrs |= FILE_ATTRIBUTE_REPARSE_POINT;
            IO_REPARSE_TAG_SYMLINK
        } else {
            0
        };
        let (c, a, w, ch) = times_of(&m);
        let size = if is_dir { 0 } else { m.st_size.max(0) as u64 };
        let alloc_size = if is_dir { 0 } else { (m.st_blocks.max(0) as u64) * 512 };
        children.push(NtDirEntry {
            name,
            attrs,
            create: c,
            access: a,
            write: w,
            change: ch,
            size,
            alloc_size,
            ino: sm.st_ino as u64,
            ea_size: io_files::directory_ea_size(&sm),
            reparse_tag,
        });
    }
    children.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out.extend(children);
    Ok(out)
}

pub(crate) use self::NtQueryDirectoryFile as nt_query_directory_file;

pub unsafe extern "win64" fn NtQueryDirectoryFile(
    file_handle: HANDLE,
    event: HANDLE,
    _apc_routine: *const c_void,
    _apc_context: *mut c_void,
    io_status_block: *mut u8,
    file_information: *mut u8,
    length: u32,
    file_information_class: u32,
    return_single_entry: u8,
    file_name: *const UNICODE_STRING,
    restart_scan: u8,
) -> NTSTATUS {
    if io_status_block.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let ev = match validate_optional_event(event) {
        Ok(e) => e,
        Err(st) => return st,
    };
    let header_len: usize = match file_information_class {
        1 => 64,  // FileDirectoryInformation
        2 => 68,  // FileFullDirectoryInformation
        3 => 94,  // FileBothDirectoryInformation
        12 => 12, // FileNamesInformation
        37 => 104, // FileIdBothDirectoryInformation
        38 => 80, // FileIdFullDirectoryInformation
        60 => 88, // FileIdExtdDirectoryInformation
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    let cap = length as usize;
    if cap < header_len + 2 {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if file_information.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    let Some(f) = crate::kernel32::file::get_file(file_handle) else {
        return if crate::handles::get(file_handle).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
    };
    if f.kind != crate::kernel32::file::FileKind::Dir {
        return STATUS_INVALID_PARAMETER;
    }
    let req_mask = match read_unicode_string_opt(file_name) {
        Ok(Some(s)) if !s.is_empty() => Some(s),
        Ok(_) => None,
        Err(st) => return st,
    };

    let key = std::sync::Arc::as_ptr(&f) as usize;
    let mut enums = nt_dir_enums().lock().unwrap_or_else(|e| e.into_inner());
    // Prune closed directory FileObj entries to prevent unbounded growth or address reuse aliasing.
    enums.retain(|_, v| v.owner.strong_count() > 0);

    let needs_init = match enums.get(&key) {
        Some(existing) => {
            !existing.owner.upgrade().is_some_and(|o| std::sync::Arc::ptr_eq(&o, &f))
        }
        None => true,
    };
    if needs_init || restart_scan != 0 {
        let effective_mask = if needs_init {
            req_mask
        } else if req_mask.is_some() {
            req_mask
        } else {
            enums.get(&key).and_then(|s| s.mask.clone())
        };
        let entries = match collect_nt_dir_entries(f.fd(), effective_mask.as_deref()) {
            Ok(v) => v,
            Err(st) => {
                write_iosb(io_status_block, st, 0);
                return st;
            }
        };
        let is_empty = entries.is_empty();
        enums.insert(
            key,
            NtDirEnumState {
                owner: std::sync::Arc::downgrade(&f),
                mask: effective_mask,
                entries,
                cursor: 0,
            },
        );
        if needs_init && is_empty {
            if let Some(e) = ev {
                e.set();
            }
            write_iosb(io_status_block, STATUS_NO_SUCH_FILE, 0);
            return STATUS_NO_SUCH_FILE;
        }
    }

    let state = enums.get_mut(&key).unwrap();
    if state.cursor >= state.entries.len() {
        if let Some(e) = ev {
            e.set();
        }
        write_iosb(io_status_block, STATUS_NO_MORE_FILES, 0);
        return STATUS_NO_MORE_FILES;
    }

    let mut off = 0usize;
    let mut last_off: Option<usize> = None;
    let mut total_written = 0usize;
    let mut overflow = false;

    while state.cursor < state.entries.len() {
        let entry = &state.entries[state.cursor];
        let w = to_wide(&entry.name);
        let name_bytes = w.len() * 2;
        let rec_len = header_len + name_bytes;

        if off + rec_len > cap {
            if last_off.is_none() {
                // First entry does not fully fit: write truncated first entry and report STATUS_BUFFER_OVERFLOW.
                let dst = file_information;
                std::ptr::write_bytes(dst, 0, header_len);
                let copy_bytes = (cap - header_len) & !1;
                write_nt_dir_entry_header(dst, file_information_class, state.cursor as u32, entry, name_bytes as u32);
                if copy_bytes > 0 {
                    std::ptr::copy_nonoverlapping(
                        w.as_ptr().cast::<u8>(),
                        dst.add(header_len),
                        copy_bytes,
                    );
                }
                state.cursor += 1;
                total_written = header_len + copy_bytes;
                overflow = true;
            }
            break;
        }

        if let Some(prev) = last_off {
            std::ptr::write_unaligned(file_information.add(prev) as *mut u32, (off - prev) as u32);
        }
        let dst = file_information.add(off);
        std::ptr::write_bytes(dst, 0, header_len);
        write_nt_dir_entry_header(dst, file_information_class, state.cursor as u32, entry, name_bytes as u32);
        if name_bytes > 0 {
            std::ptr::copy_nonoverlapping(w.as_ptr().cast::<u8>(), dst.add(header_len), name_bytes);
        }
        last_off = Some(off);
        total_written = off + rec_len;
        state.cursor += 1;
        if return_single_entry != 0 {
            break;
        }
        let next_off = (off + rec_len + 7) & !7;
        if next_off >= cap {
            break;
        }
        off = next_off;
    }

    drop(enums);
    let st = if overflow { STATUS_BUFFER_OVERFLOW } else { STATUS_SUCCESS };
    write_iosb(io_status_block, st, total_written);
    if let Some(e) = ev {
        e.set();
    }
    st
}

unsafe fn write_nt_dir_entry_header(
    dst: *mut u8,
    info_class: u32,
    file_index: u32,
    entry: &NtDirEntry,
    name_bytes: u32,
) {
    // NextEntryOffset at +0 is already zeroed by caller.
    std::ptr::write_unaligned(dst.add(4) as *mut u32, file_index);
    if info_class == 12 {
        // FileNamesInformation: NextEntryOffset@0, FileIndex@4, FileNameLength@8, FileName@12
        std::ptr::write_unaligned(dst.add(8) as *mut u32, name_bytes);
        return;
    }
    std::ptr::write_unaligned(dst.add(8) as *mut u64, entry.create);
    std::ptr::write_unaligned(dst.add(16) as *mut u64, entry.access);
    std::ptr::write_unaligned(dst.add(24) as *mut u64, entry.write);
    std::ptr::write_unaligned(dst.add(32) as *mut u64, entry.change);
    std::ptr::write_unaligned(dst.add(40) as *mut u64, entry.size);
    std::ptr::write_unaligned(dst.add(48) as *mut u64, entry.alloc_size);
    std::ptr::write_unaligned(dst.add(56) as *mut u32, entry.attrs);
    std::ptr::write_unaligned(dst.add(60) as *mut u32, name_bytes);
    // Non-extended directory classes put a reparse tag in the EA field.
    let ea_or_tag = if entry.reparse_tag != 0 { entry.reparse_tag } else { entry.ea_size };
    match info_class {
        1 => {} // FileDirectoryInformation (header 64)
        2 | 3 => {
            // FileFullDirectoryInformation (header 68) / FileBothDirectoryInformation (header 94)
            std::ptr::write_unaligned(dst.add(64) as *mut u32, ea_or_tag);
        }
        37 => {
            // FileIdBothDirectoryInformation (header 104)
            std::ptr::write_unaligned(dst.add(64) as *mut u32, ea_or_tag);
            std::ptr::write_unaligned(dst.add(96) as *mut u64, entry.ino);
        }
        38 => {
            // FileIdFullDirectoryInformation (header 80)
            std::ptr::write_unaligned(dst.add(64) as *mut u32, ea_or_tag);
            std::ptr::write_unaligned(dst.add(72) as *mut u64, entry.ino);
        }
        60 => {
            // FileIdExtdDirectoryInformation (header 88)
            std::ptr::write_unaligned(dst.add(64) as *mut u32, entry.ea_size);
            std::ptr::write_unaligned(dst.add(68) as *mut u32, entry.reparse_tag);
            std::ptr::write_unaligned(dst.add(72) as *mut u64, entry.ino); // FileId (128-bit low 64)
        }
        _ => {}
    }
}

pub(crate) use self::NtOpenKey as nt_open_key;

pub unsafe extern "win64" fn NtOpenKey(
    key_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
) -> NTSTATUS {
    const HKEY_CLASSES_ROOT: HANDLE = 0x8000_0000usize as HANDLE;
    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
    const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;

    if key_handle.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    std::ptr::write_unaligned(key_handle, std::ptr::null_mut());
    if object_attributes.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let root_dir = std::ptr::read_unaligned((object_attributes as *const u8).add(8) as *const HANDLE);
    let name_ptr =
        std::ptr::read_unaligned((object_attributes as *const u8).add(16) as *const *const UNICODE_STRING);
    let raw = match read_unicode_string_opt(name_ptr) {
        Ok(Some(s)) => s,
        Ok(None) => return STATUS_INVALID_PARAMETER,
        Err(st) => return st,
    };
    let attrs = object_attributes_flags(object_attributes);

    let rc = if !root_dir.is_null() {
        if raw.starts_with('\\') {
            return STATUS_OBJECT_NAME_INVALID;
        }
        let sub_w = to_wide_z(&raw);
        crate::advapi32::RegOpenKeyExW(root_dir, sub_w.as_ptr(), 0, desired_access, key_handle)
    } else {
        let lower = raw.to_ascii_lowercase();
        let trimmed = lower.trim_end_matches('\\');
        if trimmed == "\\registry\\machine" {
            let empty = [0u16];
            crate::advapi32::RegOpenKeyExW(HKEY_LOCAL_MACHINE, empty.as_ptr(), 0, desired_access, key_handle)
        } else if let Some(rest) = raw
            .get("\\registry\\machine\\".len()..)
            .filter(|_| lower.starts_with("\\registry\\machine\\"))
        {
            let sub_w = to_wide_z(rest);
            crate::advapi32::RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub_w.as_ptr(), 0, desired_access, key_handle)
        } else if trimmed == "\\registry\\user" {
            let empty = [0u16];
            crate::advapi32::RegOpenKeyExW(HKEY_USERS, empty.as_ptr(), 0, desired_access, key_handle)
        } else if let Some(rest) = raw
            .get("\\registry\\user\\".len()..)
            .filter(|_| lower.starts_with("\\registry\\user\\"))
        {
            let sub_w = to_wide_z(rest);
            let r1 = crate::advapi32::RegOpenKeyExW(HKEY_USERS, sub_w.as_ptr(), 0, desired_access, key_handle);
            if r1 == err::ERROR_FILE_NOT_FOUND {
                // Map `\Registry\User\<SID>\<subpath>` or `\Registry\User\.Default\<subpath>` to HKCU.
                let after_user = rest.split_once('\\').map_or("", |(_, tail)| tail);
                let hkcu_sub = to_wide_z(after_user);
                crate::advapi32::RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    hkcu_sub.as_ptr(),
                    0,
                    desired_access,
                    key_handle,
                )
            } else {
                r1
            }
        } else if trimmed == "\\registry\\classes" {
            let empty = [0u16];
            crate::advapi32::RegOpenKeyExW(HKEY_CLASSES_ROOT, empty.as_ptr(), 0, desired_access, key_handle)
        } else if let Some(rest) = raw
            .get("\\registry\\classes\\".len()..)
            .filter(|_| lower.starts_with("\\registry\\classes\\"))
        {
            let sub_w = to_wide_z(rest);
            crate::advapi32::RegOpenKeyExW(HKEY_CLASSES_ROOT, sub_w.as_ptr(), 0, desired_access, key_handle)
        } else if !raw.starts_with('\\') {
            return STATUS_OBJECT_NAME_INVALID;
        } else {
            return STATUS_OBJECT_PATH_NOT_FOUND;
        }
    };

    if rc == err::ERROR_SUCCESS {
        if (attrs & OBJ_INHERIT) != 0 {
            let opened = std::ptr::read_unaligned(key_handle);
            crate::handles::set_flags(
                opened,
                crate::handles::HANDLE_FLAG_INHERIT,
                crate::handles::HANDLE_FLAG_INHERIT,
            );
        }
        STATUS_SUCCESS
    } else {
        match rc {
            err::ERROR_FILE_NOT_FOUND => STATUS_OBJECT_NAME_NOT_FOUND,
            err::ERROR_PATH_NOT_FOUND => STATUS_OBJECT_PATH_NOT_FOUND,
            err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
            err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
            err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
            _ => STATUS_UNSUCCESSFUL,
        }
    }
}

pub(crate) use self::NtOpenSection as nt_open_section;

pub unsafe extern "win64" fn NtOpenSection(
    section_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
) -> NTSTATUS {
    if section_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(section_handle, std::ptr::null_mut());
    if object_attributes.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(name) = object_attributes_name(object_attributes).filter(|s| !s.is_empty()) else {
        return STATUS_OBJECT_NAME_INVALID;
    };
    let handle_flags = if (object_attributes_flags(object_attributes) & OBJ_INHERIT) != 0 {
        crate::handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let mut names = crate::thread::defer_lock(crate::handles::named_objects());
    if let Some(existing) = names.get(&name) {
        if existing.has_open_handles() {
            if existing.as_any().is::<crate::kernel32::file::MappingObj>() {
                let h = crate::kernel32::file::mapping_handle(existing.clone(), desired_access, handle_flags);
                drop(names);
                std::ptr::write_unaligned(section_handle, h);
                return STATUS_SUCCESS;
            }
            drop(names);
            return STATUS_OBJECT_TYPE_MISMATCH;
        }
        names.remove(&name);
    }
    drop(names);
    STATUS_OBJECT_NAME_NOT_FOUND
}

pub(crate) use self::NtQuerySection as nt_query_section;

pub unsafe extern "win64" fn NtQuerySection(
    section_handle: HANDLE,
    section_information_class: u32,
    section_information: *mut u8,
    section_information_length: usize,
    return_length: *mut usize,
) -> NTSTATUS {
    const SECTION_QUERY: u32 = 1;
    const SECTION_BASIC_INFO_SIZE: usize = 24;
    const SECTION_IMAGE_INFO_SIZE: usize = 64;

    if let Some(status) = passive582::query(section_handle, true, section_information_class,
        section_information, section_information_length, return_length.cast()) {
        return status;
    }

    if !return_length.is_null() {
        std::ptr::write_unaligned(return_length, 0);
    }
    match section_information_class {
        0 => {
            // SectionBasicInformation (24 bytes on x64): BaseAddress@0, Attributes@8, Size@16
            if section_information_length < SECTION_BASIC_INFO_SIZE {
                if !return_length.is_null() {
                    std::ptr::write_unaligned(return_length, SECTION_BASIC_INFO_SIZE);
                }
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if section_information.is_null() {
                return STATUS_ACCESS_VIOLATION;
            }
            let Some((size, access, attributes)) = crate::kernel32::file::mapping_info(section_handle) else {
                return if crate::handles::get(section_handle).is_some() {
                    STATUS_OBJECT_TYPE_MISMATCH
                } else {
                    STATUS_INVALID_HANDLE
                };
            };
            if access & SECTION_QUERY == 0 {
                return STATUS_ACCESS_DENIED;
            }
            std::ptr::write_bytes(section_information, 0, SECTION_BASIC_INFO_SIZE);
            std::ptr::write_unaligned(section_information.add(0) as *mut usize, 0);
            std::ptr::write_unaligned(section_information.add(8) as *mut u32, attributes);
            std::ptr::write_unaligned(section_information.add(16) as *mut i64, size as i64);
            if !return_length.is_null() {
                std::ptr::write_unaligned(return_length, SECTION_BASIC_INFO_SIZE);
            }
            STATUS_SUCCESS
        }
        1 => {
            // SectionImageInformation (64 bytes on x64)
            if section_information_length < SECTION_IMAGE_INFO_SIZE {
                if !return_length.is_null() {
                    std::ptr::write_unaligned(return_length, SECTION_IMAGE_INFO_SIZE);
                }
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            if section_information.is_null() {
                return STATUS_ACCESS_VIOLATION;
            }
            let Some((_, access, _)) = crate::kernel32::file::mapping_info(section_handle) else {
                return if crate::handles::get(section_handle).is_some() {
                    STATUS_OBJECT_TYPE_MISMATCH
                } else {
                    STATUS_INVALID_HANDLE
                };
            };
            if access & SECTION_QUERY == 0 {
                return STATUS_ACCESS_DENIED;
            }
            STATUS_SECTION_NOT_IMAGE
        }
        _ => STATUS_INVALID_INFO_CLASS,
    }
}

pub(crate) use self::NtCreateTimer as nt_create_timer;

pub unsafe extern "win64" fn NtCreateTimer(
    timer_handle: *mut HANDLE,
    _desired_access: u32,
    object_attributes: *const c_void,
    timer_type: u32,
) -> NTSTATUS {
    // TIMER_TYPE: NotificationTimer = 0 (manual reset), SynchronizationTimer = 1 (auto reset).
    if timer_handle.is_null() || timer_type > 1 {
        return STATUS_INVALID_PARAMETER;
    }
    let attrs = object_attributes_flags(object_attributes);
    let handle_flags = if (attrs & OBJ_INHERIT) != 0 {
        crate::handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let manual_reset = timer_type == 0;
    let name = object_attributes_name(object_attributes).filter(|s| !s.is_empty());

    let Some(n) = name else {
        let timer = std::sync::Arc::new(crate::handles::WaitableTimer::new(manual_reset, None));
        std::ptr::write_unaligned(timer_handle, crate::handles::insert_with_flags(timer, handle_flags));
        return STATUS_SUCCESS;
    };

    let mut names = crate::thread::defer_lock(crate::handles::named_objects());
    if let Some(existing) = names.get(&n) {
        if existing.has_open_handles() {
            if !existing.as_any().is::<crate::handles::WaitableTimer>() {
                drop(names);
                std::ptr::write_unaligned(timer_handle, std::ptr::null_mut());
                return STATUS_OBJECT_TYPE_MISMATCH;
            }
            if (attrs & OBJ_OPENIF) != 0 {
                let h = crate::handles::insert_with_flags(existing.clone(), handle_flags);
                drop(names);
                std::ptr::write_unaligned(timer_handle, h);
                return STATUS_OBJECT_NAME_EXISTS;
            }
            drop(names);
            std::ptr::write_unaligned(timer_handle, std::ptr::null_mut());
            return STATUS_OBJECT_NAME_COLLISION;
        }
        names.remove(&n);
    }
    let timer: std::sync::Arc<dyn crate::handles::KObject> =
        std::sync::Arc::new(crate::handles::WaitableTimer::new(manual_reset, Some(n.clone())));
    let h = crate::handles::insert_with_flags(timer.clone(), handle_flags);
    names.insert(n, timer);
    drop(names);
    std::ptr::write_unaligned(timer_handle, h);
    STATUS_SUCCESS
}

pub(crate) use self::NtWaitForMultipleObjects32 as nt_wait_for_multiple_objects32;

pub unsafe extern "win64" fn NtWaitForMultipleObjects32(
    count: u32,
    handles32: *const i32,
    wait_type: u32,
    alertable: u8,
    timeout: *const i64,
) -> NTSTATUS {
    const MAXIMUM_WAIT_OBJECTS: usize = 64;
    if count == 0 || (count as usize) > MAXIMUM_WAIT_OBJECTS || handles32.is_null() || wait_type > 1 {
        return STATUS_INVALID_PARAMETER;
    }
    if crate::kernel32::memory::inaccessible(handles32 as usize, count as usize * 4, false).is_some()
        || (!timeout.is_null() && crate::kernel32::memory::inaccessible(timeout as usize, 8, false).is_some())
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut converted = [std::ptr::null_mut(); MAXIMUM_WAIT_OBJECTS];
    for (i, slot) in converted.iter_mut().take(count as usize).enumerate() {
        let h32 = std::ptr::read_unaligned(handles32.add(i));
        *slot = (h32 as isize) as HANDLE;
    }
    NtWaitForMultipleObjects(count, converted.as_ptr(), wait_type, alertable, timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nt_direct_entries_share_the_win64_context_and_version_targets() {
        use crate::unwind::{Context, ExceptionRecord};
        type F = *const pe_image::RuntimeFunction;
        type P = *mut c_void;
        type R = *const c_void;
        macro_rules! shared {
            ($name:ident, ($($ty:ty),*) -> $result:ty) => {{
                let _: unsafe extern "win64" fn($($ty),*) -> $result = $name;
                assert_eq!(crate::lookup("ntdll.dll", stringify!($name)), crate::lookup("kernel32.dll", stringify!($name)));
            }};
        }
        shared!(RtlAddFunctionTable, (F, u32, u64) -> u8);
        shared!(RtlAddGrowableFunctionTable, (*mut P, F, u32, u32, usize, usize) -> i32);
        shared!(RtlCaptureContext, (*mut Context) -> ());
        shared!(RtlDeleteFunctionTable, (F) -> u8);
        shared!(RtlDeleteGrowableFunctionTable, (P) -> ());
        shared!(RtlGrowFunctionTable, (P, u32) -> ());
        shared!(RtlInstallFunctionTableCallback, (u64, u64, u32, R, R, *const u16) -> u8);
        shared!(RtlLookupFunctionEntry, (u64, *mut u64, P) -> F);
        shared!(RtlRestoreContext, (*mut Context, *mut ExceptionRecord) -> ());
        shared!(RtlVirtualUnwind, (u32, u64, u64, F, *mut Context, *mut P, *mut u64, P) -> R);
        shared!(VerSetConditionMask, (u64, u32, u8) -> u64);
        // The context-capturing assembly entries are shared by address.
        for name in [
            "RtlCaptureStackBackTrace",
            "RtlUnwind",
            "RtlUnwindEx",
            "RtlAddFunctionTable",
            "RtlAddGrowableFunctionTable",
            "RtlCaptureContext",
            "RtlDeleteFunctionTable",
            "RtlDeleteGrowableFunctionTable",
            "RtlGrowFunctionTable",
            "RtlInstallFunctionTableCallback",
            "RtlLookupFunctionEntry",
            "RtlRestoreContext",
            "RtlVirtualUnwind",
            "VerSetConditionMask",
        ] {
            let direct = EXPORTS.iter().find(|e| e.name == name).unwrap();
            assert_eq!(
                crate::lookup("kernel32.dll", name),
                Some(direct.ptr.0),
                "{name}"
            );
            assert_eq!(
                crate::lookup("ntdll.dll", name),
                Some(direct.ptr.0),
                "{name}"
            );
        }
        let _: unsafe extern "win64" fn() -> u32 = NtGetCurrentProcessorNumber;
        let _: unsafe extern "win64" fn(u32, *mut u8, u32, *mut u32) -> NTSTATUS =
            RtlGetNativeSystemInformation;
        let _: unsafe extern "win64" fn(HANDLE, HANDLE) -> NTSTATUS = NtCompareObjects;
        for (name, dll, original) in [
            (
                "NtGetCurrentProcessorNumber",
                "kernel32.dll",
                "GetCurrentProcessorNumber",
            ),
            (
                "RtlGetNativeSystemInformation",
                "ntdll.dll",
                "NtQuerySystemInformation",
            ),
        ] {
            let direct = EXPORTS.iter().find(|e| e.name == name).unwrap();
            assert_eq!(crate::lookup(dll, original), Some(direct.ptr.0));
        }
    }

    #[test]
    fn rtl_version_comparisons_distinguish_bad_arguments_from_mismatches() {
        unsafe {
            let mut raw = [0x55u8; 286];
            let v = raw.as_mut_ptr().add(1).cast::<u32>();
            v.write_unaligned(284);
            let saved = teb::last_error();
            teb::set_last_error(0x7234_5678);
            assert_eq!(RtlGetVersion(v), STATUS_SUCCESS);
            let equal = VerSetConditionMask(0, 2, 1);
            assert_eq!(equal, 1 << 3);
            assert_eq!(RtlVerifyVersionInfo(v.cast(), 2, equal), STATUS_SUCCESS);
            assert_eq!(
                RtlVerifyVersionInfo(v.cast(), 2, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlVerifyVersionInfo(v.cast(), 0, equal),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlVerifyVersionInfo(v.cast(), 0x40, VerSetConditionMask(0, 0x40, 1)),
                STATUS_INVALID_PARAMETER
            );
            v.add(1).write_unaligned(teb::OS_MAJOR + 1);
            assert_eq!(
                RtlVerifyVersionInfo(v.cast(), 2, equal),
                STATUS_REVISION_MISMATCH
            );
            assert_eq!(
                RtlVerifyVersionInfo(v.cast(), 2, VerSetConditionMask(0, 2, 4)),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x7234_5678);
            teb::set_last_error(saved);
            assert_eq!([raw[0], raw[285]], [0x55; 2]);
        }
    }

    #[test]
    fn nt_query_process_and_system_share_cpu_time_and_policy_layouts() {
        use crate::handles::{CURRENT_PROCESS, CURRENT_THREAD};
        use std::ptr::null_mut;
        unsafe {
            let mut raw = [0x55u8; 14];
            let p = raw.as_mut_ptr().add(1);
            let mut returned = 0;
            assert_eq!(
                NtQueryInformationProcess(CURRENT_PROCESS, 34, p, 8, &mut returned),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(returned, 4);
            assert_eq!(
                NtQueryInformationProcess(CURRENT_PROCESS, 34, null_mut(), 4, &mut returned),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(raw, [0x55; 14]);
            assert_eq!(
                NtQueryInformationProcess(CURRENT_PROCESS, 34, p, 4, &mut returned),
                STATUS_SUCCESS
            );
            assert_eq!(p.cast::<u32>().read_unaligned(), 0x0d);
            assert_eq!(raw[5], 0x55);
            assert_eq!(
                NtQueryInformationProcess(CURRENT_PROCESS, 45, p, 3, &mut returned),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(returned, 4);
            assert_eq!(
                NtQueryInformationProcess(CURRENT_PROCESS, 45, p, 4, 1usize as _),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(p.cast::<u32>().read_unaligned(), 0x0d);
            assert_eq!(
                NtQueryInformationProcess(CURRENT_PROCESS, 45, p, 4, &mut returned),
                STATUS_SUCCESS
            );
            assert_eq!(p.cast::<u32>().read_unaligned(), crate::kernel32::process::affinity_update_mode());
            assert_eq!([raw[0], raw[5]], [0x55; 2]);
            assert_eq!(
                RtlGetNativeSystemInformation(28, p, 11, &mut returned),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(returned, 12);
            assert_eq!(
                RtlGetNativeSystemInformation(28, p, 12, &mut returned),
                STATUS_SUCCESS
            );
            assert_eq!(p.cast::<[u32; 3]>().read_unaligned(), [156_250, 156_250, 1]);
            assert_eq!([raw[0], raw[13]], [0x55; 2]);
            assert_eq!(
                NtCompareObjects(CURRENT_PROCESS, CURRENT_PROCESS),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtCompareObjects(CURRENT_PROCESS, null_mut()),
                STATUS_INVALID_HANDLE
            );
            let distinct = NtCompareObjects(CURRENT_PROCESS, CURRENT_THREAD);
            assert_eq!(distinct as u32, 0xc000_01ac);
            assert_eq!(RtlNtStatusToDosErrorNoTeb(distinct), 1656);
            for (status, dos) in [
                (0x0000_0105, 234),
                (0x0000_0107, 1301),
                (0xc000_001f, 5),
                (0xc000_002a, 158),
                (0xc000_0058, 1305),
                (0xc000_0059, 1306),
                (0xc000_0060, 1313),
                (0xc000_0073, 1332),
                (0xc000_0077, 1336),
                (0xc000_0079, 1338),
                (0xc000_0089, 1812),
                (0xc000_008a, 1813),
                (0xc000_008b, 1814),
                (0xc000_0099, 1344),
                (0xc000_00b5, 121),
                (0xc000_00cd, 68),
                (0xc000_00d4, 17),
                (0xc000_00e7, 1361),
                (0xc000_011e, 1006),
                (0xc000_0129, 565),
                (0xc000_017e, 1389),
                (0xc000_0204, 1815),
                (0xc000_0220, 1132),
                (0xc002_0017, 1722),
                (0x8007_0005, 5),
                (0xc001_0006, 6),
                (0xc007_2744, 10052),
                (0xd007_2744, 10052),
                (0xd000_0022, 5),
                (0xe007_2744, 0xe007_2744),
            ] {
                assert_eq!(ntstatus_to_win32(status), dos, "{status:#x}");
            }
        }
    }

    #[test]
    fn extended_virtual_memory_queries_validate_lengths_pointers_and_private_views() {
        use crate::handles::CURRENT_PROCESS;
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
        };
        use std::ptr::null_mut;
        unsafe {
            let base = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let mut raw = [0x5au8; 50];
            let out = raw.as_mut_ptr().add(1).cast::<c_void>();
            let mut result = [0x55u8; 10];
            let ret = result.as_mut_ptr().add(1).cast::<usize>();
            let query = |class, buf, len, size| {
                NtQueryVirtualMemory(CURRENT_PROCESS, base, class, buf, len, size)
            };
            assert_eq!(query(3, out, 23, ret), STATUS_INFO_LENGTH_MISMATCH);
            assert_eq!(
                query(6, 1usize as *mut c_void, 24, ret),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                query(3, out, 48, 1usize as *mut usize),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(result, [0x55; 10]);
            assert_eq!(raw, [0x5a; 50]);
            assert_eq!(query(3, out, 24, ret), STATUS_SUCCESS);
            assert_eq!(ret.read_unaligned(), 48);
            assert_eq!(out.cast::<usize>().read_unaligned(), base as usize);
            assert_eq!(&raw[25..], &[0x5a; 25]);
            assert_eq!(query(6, out, 48, ret), STATUS_SUCCESS);
            assert_eq!(ret.read_unaligned(), 24);
            assert_eq!(out.cast::<[usize; 3]>().read_unaligned(), [0; 3]);
            assert_eq!(&raw[25..], &[0x5a; 25]);
            assert_eq!(raw[0], 0x5a);
            assert_eq!([result[0], result[9]], [0x55; 2]);
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn etw_nt_and_win32_producers_share_activity_and_registration() {
        use std::ptr::{null, null_mut};
        type R = *const c_void;
        type P = *mut c_void;
        type G = *const u8;
        macro_rules! check {
            ($name:ident, ($($ty:ty),*) -> $ret:ty) => {{
                let _: unsafe extern "win64" fn($($ty),*) -> $ret = $name;
                let s = stringify!($name);
                let entry = EXPORTS.iter().find(|e| e.name == s).unwrap();
                assert_eq!(crate::lookup("ntdll.dll", s), Some(entry.ptr.0));
            }};
        }
        check!(EtwGetTraceEnableFlags, (u64) -> u32);
        check!(EtwGetTraceEnableLevel, (u64) -> u8);
        check!(EtwGetTraceLoggerHandle, (G) -> u64);
        check!(EtwLogTraceEvent, (u64, G) -> u32);
        check!(EtwTraceMessageVa, (u64, u32, G, u16, G) -> u32);
        // Alias the real variadic thunk. A fixed-arity adapter would drop
        // the caller's trailing pointer/size pairs on both architectures.
        #[cfg(target_arch = "x86_64")]
        check!(EtwTraceMessage, () -> ());
        #[cfg(not(target_arch = "x86_64"))]
        check!(EtwTraceMessage, (u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u32);
        check!(EtwRegisterTraceGuidsA, (R, P, G, u32, *mut u8, LPCSTR, LPCSTR, *mut u64) -> u32);
        check!(EtwRegisterTraceGuidsW, (R, P, G, u32, *mut u8, LPCWSTR, LPCWSTR, *mut u64) -> u32);
        check!(EtwUnregisterTraceGuids, (u64) -> u32);
        check!(EtwEventActivityIdControl, (u32, *mut u8) -> u32);
        check!(EtwEventRegister, (*const GUID, R, P, *mut u64) -> u32);
        check!(EtwEventUnregister, (u64) -> u32);
        check!(EtwEventEnabled, (u64, R) -> u8);
        check!(EtwEventProviderEnabled, (u64, u8, u64) -> u8);
        check!(EtwEventSetInformation, (u64, u32, R, u32) -> u32);
        check!(EtwEventWrite, (u64, R, u32, R) -> u32);
        check!(EtwEventWriteEx, (u64, R, u64, u32, G, G, u32, R) -> u32);
        check!(EtwEventWriteString, (u64, u8, u64, LPCWSTR) -> u32);
        check!(EtwEventWriteTransfer, (u64, R, G, G, u32, R) -> u32);
        unsafe {
            let last = teb::last_error();
            let mut registration = [0xacu8; 10];
            let slot = registration.as_mut_ptr().add(1).cast::<u64>();
            let control = [0x27u8; 16];
            unsafe extern "win64" fn callback(
                _code: u32, _context: *mut c_void, _len: *mut u32, _buffer: *mut c_void,
            ) -> u32 {
                0
            }
            let request = callback as *const () as *const c_void;
            assert_eq!(
                EtwRegisterTraceGuidsW(null(), null_mut(), control.as_ptr(), 0, null_mut(), null(), null(), slot),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(registration, [0xac; 10]);
            assert_eq!(
                EtwRegisterTraceGuidsW(request, null_mut(), control.as_ptr(), 0, null_mut(), null(), null(), slot),
                0
            );
            let first = slot.read_unaligned();
            assert_ne!(first, 0);
            assert_eq!(EtwUnregisterTraceGuids(first), 0);
            assert_eq!(EtwUnregisterTraceGuids(first), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                crate::advapi32::RegisterTraceGuidsA(
                    request, null_mut(), control.as_ptr(), 0, null_mut(), null(), null(), slot,
                ),
                0
            );
            assert_eq!(EtwUnregisterTraceGuids(slot.read_unaligned()), 0);
            assert_eq!([registration[0], registration[9]], [0xac; 2]);
            assert_eq!(EtwGetTraceLoggerHandle(null()), u64::MAX);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EtwGetTraceEnableFlags(0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(EtwGetTraceEnableLevel(0), 0);
            assert_eq!(EtwLogTraceEvent(0, null()), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EtwTraceMessageVa(0, 0, null(), 1, null()), err::ERROR_INVALID_HANDLE);
            teb::set_last_error(last);

            let mut id = [0x23u8; 18];
            let mut saved = [0u8; 16];
            assert_eq!(EtwEventActivityIdControl(1, saved.as_mut_ptr()), 0);
            assert_eq!(EtwEventActivityIdControl(2, id.as_mut_ptr().add(1)), 0);
            let mut shared = [0u8; 16];
            assert_eq!(
                crate::advapi32::EventActivityIdControl(1, shared.as_mut_ptr()),
                0
            );
            assert_eq!(shared, [0x23; 16]);
            assert_eq!(EtwEventActivityIdControl(4, saved.as_mut_ptr()), 0);
            assert_eq!(saved, shared);

            let mut bytes = [0x55u8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(
                EtwEventRegister(null(), null(), null_mut(), out),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(
                EtwEventRegister(id.as_ptr().add(1).cast(), null(), null_mut(), out),
                0
            );
            let h = out.read_unaligned();
            assert_ne!(h, 0);
            assert_eq!([bytes[0], bytes[9]], [0x55; 2]);
            let descriptor = [0u8; 17];
            let d = descriptor.as_ptr().add(1).cast::<c_void>();
            assert_eq!(EtwEventEnabled(h, d), 0);
            assert_eq!(EtwEventProviderEnabled(h, 5, 0), 0);
            let traits = [3u8, 0, 0];
            assert_eq!(EtwEventSetInformation(h, 2, traits.as_ptr().cast(), 3), 0);
            assert_eq!(EtwEventWrite(h, d, 0, null()), 0);
            assert_eq!(EtwEventWrite(h, d, 1, null()), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EtwEventWriteEx(h, d, 0, 0, null(), null(), 0, null()), 0);
            assert_eq!(
                EtwEventWriteEx(h, d, 0, 4, null(), null(), 0, null()),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(EtwEventWriteString(h, 5, 0, [97u16, 0].as_ptr()), 0);
            assert_eq!(crate::advapi32::EventUnregister(h), 0);
            assert_eq!(EtwEventUnregister(h), err::ERROR_INVALID_HANDLE);
            assert_eq!(EtwEventWrite(h, d, 0, null()), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn api_set_queries_are_direct_ntdll_exports_with_the_schema_entry_addresses() {
        for (name, expected) in [
            ("ApiSetQueryApiSetPresence", ApiSetQueryApiSetPresence as *const ()),
            ("ApiSetQueryApiSetPresenceEx", ApiSetQueryApiSetPresenceEx as *const ()),
        ] {
            let direct = EXPORTS.iter().find(|entry| entry.name == name).unwrap();
            assert_eq!(direct.ptr.0, expected);
            assert_eq!(crate::lookup("ntdll.dll", name), Some(expected));
            assert_eq!(crate::lookup("apisetschema.dll", name), Some(expected));
        }
    }

    #[test]
    fn ulong_memory_helpers_ignore_partial_words_on_odd_addresses() {
        unsafe {
            let mut raw = [0xcdu8; 14];
            let p = raw.as_mut_ptr().add(1).cast::<u32>();
            RtlFillMemoryUlong(p, 11, 0x1234_5678);
            assert_eq!(RtlCompareMemoryUlong(p, 12, 0x1234_5678), 8);
            assert_eq!(RtlCompareMemoryUlong(p, 7, 0x1234_5678), 4);
            assert_eq!(raw[0], 0xcd);
            assert_eq!(&raw[9..], &[0xcd; 5]);
        }
    }

    #[test]
    fn nt_create_map_unmap_section_roundtrip() {
        unsafe {
            let mut sec: HANDLE = std::ptr::null_mut();
            let max_sz: i64 = 0x10000;
            let st = NtCreateSection(
                &mut sec,
                0xF001F,
                std::ptr::null(),
                &max_sz,
                crate::kernel32::memory::PAGE_EXECUTE_READWRITE,
                0x0800_0000,
                std::ptr::null_mut(),
            );
            assert_eq!(st, STATUS_SUCCESS);
            assert!(!sec.is_null());

            let mut view1: *mut c_void = std::ptr::null_mut();
            let mut view1_sz: usize = 0;
            let st = NtMapViewOfSection(
                sec,
                crate::handles::CURRENT_PROCESS,
                &mut view1,
                0,
                0,
                std::ptr::null_mut(),
                &mut view1_sz,
                2,
                0,
                crate::kernel32::memory::PAGE_READWRITE,
            );
            assert_eq!(st, STATUS_SUCCESS);
            assert!(!view1.is_null());
            assert_eq!(view1_sz, 0x10000);

            let mut view2: *mut c_void = std::ptr::null_mut();
            let mut view2_sz: usize = 0;
            let st = NtMapViewOfSection(
                sec,
                crate::handles::CURRENT_PROCESS,
                &mut view2,
                0,
                0,
                std::ptr::null_mut(),
                &mut view2_sz,
                2,
                0,
                crate::kernel32::memory::PAGE_EXECUTE_READ,
            );
            assert_eq!(st, STATUS_SUCCESS);
            assert!(!view2.is_null());
            assert_ne!(view1, view2);

            // Dual-mapped views share backing memory.
            *(view1 as *mut u32) = 0xDEAD_BEEF;
            assert_eq!(*(view2 as *const u32), 0xDEAD_BEEF);

            assert_eq!(NtUnmapViewOfSection(crate::handles::CURRENT_PROCESS, view1), STATUS_SUCCESS);
            assert_eq!(NtUnmapViewOfSection(crate::handles::CURRENT_PROCESS, view2), STATUS_SUCCESS);
            assert_eq!(NtClose(sec), STATUS_SUCCESS);
        }
    }

    #[test]
    fn nt_get_next_thread_rejects_null_and_foreign_process() {
        unsafe {
            let mut out: HANDLE = std::ptr::null_mut();
            assert_eq!(
                NtGetNextThread(crate::handles::CURRENT_PROCESS, std::ptr::null_mut(), 0, 0, 0, std::ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtGetNextThread(0x1234 as HANDLE, std::ptr::null_mut(), 0, 0, 0, &mut out),
                STATUS_ACCESS_DENIED
            );
        }
    }

    #[test]
    fn nt_query_virtual_memory_mapped_filename() {
        crate::path::add_mount("V:\\", std::path::Path::new("/"));
        unsafe {
            // 1. File-backed section reports NT device path and STATUS_BUFFER_OVERFLOW on undersized buffer.
            let tmp = std::env::temp_dir().join(format!("win32_rt_vmname_test_{}.bin", std::process::id()));
            std::fs::write(&tmp, vec![0x5Au8; 0x2000]).unwrap();
            let win_str = format!("V:{}", tmp.to_string_lossy().replace('/', "\\"));
            let win_w = to_wide_z(&win_str);
            let fh = crate::kernel32::file::CreateFileW(
                win_w.as_ptr(),
                0x8000_0000,
                7,
                std::ptr::null_mut(),
                3,
                0,
                std::ptr::null_mut(),
            );
            assert_ne!(fh, INVALID_HANDLE_VALUE);
            let mh = crate::kernel32::file::CreateFileMappingW(
                fh,
                std::ptr::null_mut(),
                crate::kernel32::memory::PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            );
            assert!(!mh.is_null());
            let view = crate::kernel32::file::MapViewOfFile(mh, 4 /* FILE_MAP_READ */, 0, 0, 0);
            assert!(!view.is_null());

            let mut need: usize = 0;
            let mut tiny = [0u8; 16];
            let st_small = NtQueryVirtualMemory(
                crate::handles::CURRENT_PROCESS,
                (view as *const u8).add(0x123) as *const c_void,
                2,
                tiny.as_mut_ptr() as *mut c_void,
                tiny.len(),
                &mut need,
            );
            assert_eq!(st_small, STATUS_BUFFER_OVERFLOW);
            assert!(need > 16);

            let mut buf = vec![0u8; need];
            let mut got: usize = 0;
            let st_ok = NtQueryVirtualMemory(
                crate::handles::CURRENT_PROCESS,
                (view as *const u8).add(0x123) as *const c_void,
                2,
                buf.as_mut_ptr() as *mut c_void,
                buf.len(),
                &mut got,
            );
            assert_eq!(st_ok, STATUS_SUCCESS);
            assert_eq!(got, need);
            let byte_len = std::ptr::read_unaligned(buf.as_ptr() as *const u16) as usize;
            let ptr = std::ptr::read_unaligned(buf.as_ptr().add(8) as *const *const u16);
            let words: Vec<u16> = (0..byte_len / 2).map(|i| std::ptr::read_unaligned(ptr.add(i))).collect();
            let got_path = String::from_utf16_lossy(&words);
            let expected = crate::path::win32_to_nt_device_path(&win_str);
            assert_eq!(got_path, expected);

            // 2. Anonymous pagefile-backed section returns STATUS_FILE_INVALID.
            let anon_mh = crate::kernel32::file::CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                crate::kernel32::memory::PAGE_READWRITE,
                0,
                0x2000,
                std::ptr::null(),
            );
            assert!(!anon_mh.is_null());
            let anon_view = crate::kernel32::file::MapViewOfFile(anon_mh, 2, 0, 0, 0);
            assert!(!anon_view.is_null());
            let st_anon = NtQueryVirtualMemory(
                crate::handles::CURRENT_PROCESS,
                anon_view,
                2,
                buf.as_mut_ptr() as *mut c_void,
                buf.len(),
                &mut got,
            );
            assert_eq!(st_anon, STATUS_FILE_INVALID);

            // 3. Private memory returns STATUS_INVALID_ADDRESS.
            let priv_mem = crate::kernel32::memory::VirtualAlloc(
                std::ptr::null_mut(),
                0x2000,
                0x3000,
                crate::kernel32::memory::PAGE_READWRITE,
            );
            assert!(!priv_mem.is_null());
            let st_priv = NtQueryVirtualMemory(
                crate::handles::CURRENT_PROCESS,
                priv_mem,
                2,
                buf.as_mut_ptr() as *mut c_void,
                buf.len(),
                &mut got,
            );
            assert_eq!(st_priv, STATUS_INVALID_ADDRESS);

            crate::kernel32::memory::VirtualFree(priv_mem, 0, 0x8000);
            crate::kernel32::file::UnmapViewOfFile(anon_view);
            crate::kernel32::threads::CloseHandle(anon_mh);
            crate::kernel32::file::UnmapViewOfFile(view);
            crate::kernel32::threads::CloseHandle(mh);
            crate::kernel32::threads::CloseHandle(fh);
            let _ = std::fs::remove_file(&tmp);
        }
    }

    #[test]
    fn nt_delay_execution_sub_ms_and_wait_syscall_status() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        unsafe {
            assert_eq!(NtDelayExecution(0, std::ptr::null()), STATUS_INVALID_PARAMETER);

            // Sub-millisecond non-zero relative interval (-5000 * 100ns = 500 us) must sleep instead of truncating to 0.
            let sub_ms: i64 = -5_000;
            let t0 = Instant::now();
            assert_eq!(NtDelayExecution(0, &sub_ms), STATUS_SUCCESS);
            assert!(t0.elapsed() >= Duration::from_micros(100), "sub-ms NtDelayExecution truncated to 0");

            // Positive absolute FILETIME timeout on NtWaitForSingleObject (~15 ms in the future).
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            let abs_deadline = (now_filetime() as i64) + 150_000;
            let t1 = Instant::now();
            let st_abs = NtWaitForSingleObject(ev, 0, &abs_deadline);
            assert_eq!(st_abs, 0x0000_0102); // STATUS_TIMEOUT
            assert!(t1.elapsed() >= Duration::from_millis(5));

            // Direct ntsyscall NT_WAIT_FOR_SINGLE_OBJECT maps statuses cleanly.
            let zero: i64 = 0;
            let st_to = crate::ntsyscall::dispatch_nt_syscall(
                crate::ntsyscall::ssn::NT_WAIT_FOR_SINGLE_OBJECT,
                ev as u64,
                0,
                &zero as *const i64 as u64,
                0,
                0,
            );
            assert_eq!(st_to, 0x0000_0102);

            assert_eq!(crate::kernel32::threads::SetEvent(ev), TRUE);
            let st_ok = crate::ntsyscall::dispatch_nt_syscall(
                crate::ntsyscall::ssn::NT_WAIT_FOR_SINGLE_OBJECT,
                ev as u64,
                0,
                &zero as *const i64 as u64,
                0,
                0,
            );
            assert_eq!(st_ok, STATUS_SUCCESS);

            let st_bad = crate::ntsyscall::dispatch_nt_syscall(
                crate::ntsyscall::ssn::NT_WAIT_FOR_SINGLE_OBJECT,
                0xDEAD_BEEFu64,
                0,
                &zero as *const i64 as u64,
                0,
                0,
            );
            assert_eq!(st_bad, STATUS_INVALID_HANDLE);
            assert_eq!(crate::kernel32::threads::CloseHandle(ev), TRUE);

            // Direct ntsyscall NT_WAIT_FOR_SINGLE_OBJECT honors alertable=1 -> STATUS_USER_APC (0xC0).
            unsafe extern "win64" fn apc_cb(param: usize) {
                (*(param as *const AtomicBool)).store(true, Ordering::Release);
            }
            let apc_ran = std::sync::Arc::new(AtomicBool::new(false));
            let apc_flag = apc_ran.clone();
            let thr = crate::thread::spawn(
                Box::new(move || {
                    let ev2 = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
                    let cur = crate::thread::current_thread_object().unwrap();
                    crate::thread::queue_apc(&cur, apc_cb, std::sync::Arc::as_ptr(&apc_flag) as usize);
                    let wait_50ms: i64 = -500_000;
                    let st = crate::ntsyscall::dispatch_nt_syscall(
                        crate::ntsyscall::ssn::NT_WAIT_FOR_SINGLE_OBJECT,
                        ev2 as u64,
                        1, // alertable
                        &wait_50ms as *const i64 as u64,
                        0,
                        0,
                    );
                    assert_eq!(crate::kernel32::threads::CloseHandle(ev2), TRUE);
                    st as u32
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn alertable ntsyscall test thread");
            let th = crate::handles::insert(thr);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(th, 5_000), WAIT_OBJECT_0);
            let mut exit_st = 0u32;
            assert_eq!(crate::kernel32::threads::GetExitCodeThread(th, &mut exit_st), TRUE);
            assert_eq!(exit_st, 0x0000_00C0); // STATUS_USER_APC
            assert!(apc_ran.load(Ordering::Acquire));
            assert_eq!(crate::kernel32::threads::CloseHandle(th), TRUE);
        }
    }

    #[test]
    fn ntsyscall_unknown_ssn_returns_status_not_implemented() {
        unsafe {
            let st1 = crate::ntsyscall::dispatch_nt_syscall(0x0FFE, 1, 2, 3, 4, 0);
            let st2 = crate::ntsyscall::dispatch_nt_syscall(0x0FFE, 5, 6, 7, 8, 0);
            assert_eq!(st1, STATUS_NOT_IMPLEMENTED);
            assert_eq!(st2, STATUS_NOT_IMPLEMENTED);
        }
    }

    #[test]
    fn ntsyscall_wait_for_multiple_objects_semantics() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        unsafe {
            let ev0 = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let ev1 = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev0.is_null() && !ev1.is_null());
            let hs = [ev0, ev1];
            let zero: i64 = 0;

            // Stack layout for 5th arg at [rsp + 0x28]
            let mut fake_stack = [0u64; 8];
            fake_stack[5] = &zero as *const i64 as u64;
            let rsp = fake_stack.as_ptr() as u64;

            // WaitAny (wait_type = 1) with neither signaled -> STATUS_TIMEOUT
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS,
                    2,
                    hs.as_ptr() as u64,
                    1, // WaitAny
                    0, // alertable = false
                    rsp,
                ),
                STATUS_TIMEOUT
            );

            // Signal ev1 -> WaitAny returns STATUS_WAIT_0 + 1
            assert_eq!(crate::kernel32::threads::SetEvent(ev1), TRUE);
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS,
                    2,
                    hs.as_ptr() as u64,
                    1, // WaitAny
                    0,
                    rsp,
                ),
                STATUS_WAIT_0 + 1
            );

            // WaitAll (wait_type = 0) with only ev1 signaled -> STATUS_TIMEOUT
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS,
                    2,
                    hs.as_ptr() as u64,
                    0, // WaitAll
                    0,
                    rsp,
                ),
                STATUS_TIMEOUT
            );

            // Signal ev0 -> WaitAll returns STATUS_WAIT_0 (STATUS_SUCCESS)
            assert_eq!(crate::kernel32::threads::SetEvent(ev0), TRUE);
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS,
                    2,
                    hs.as_ptr() as u64,
                    0, // WaitAll
                    0,
                    rsp,
                ),
                STATUS_WAIT_0
            );

            // WaitAll with duplicate handles -> STATUS_INVALID_PARAMETER
            let dup = [ev0, ev0];
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS,
                    2,
                    dup.as_ptr() as u64,
                    0,
                    0,
                    rsp,
                ),
                STATUS_INVALID_PARAMETER
            );

            // Invalid wait_type / count / handle
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS,
                    2,
                    hs.as_ptr() as u64,
                    2,
                    0,
                    rsp,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS,
                    0,
                    hs.as_ptr() as u64,
                    1,
                    0,
                    rsp,
                ),
                STATUS_INVALID_PARAMETER
            );
            let bad_hs = [ev0, 0xDEAD_BEEF as HANDLE];
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS,
                    2,
                    bad_hs.as_ptr() as u64,
                    1,
                    0,
                    rsp,
                ),
                STATUS_INVALID_HANDLE
            );

            // Relative timeout sleeps instead of returning immediately
            assert_eq!(crate::kernel32::threads::ResetEvent(ev0), TRUE);
            assert_eq!(crate::kernel32::threads::ResetEvent(ev1), TRUE);
            let rel_5ms: i64 = -50_000;
            fake_stack[5] = &rel_5ms as *const i64 as u64;
            let rsp_rel = fake_stack.as_ptr() as u64;
            let t0 = Instant::now();
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS,
                    2,
                    hs.as_ptr() as u64,
                    1,
                    0,
                    rsp_rel,
                ),
                STATUS_TIMEOUT
            );
            assert!(t0.elapsed() >= Duration::from_millis(2));

            // Alertable WaitAny returns STATUS_USER_APC and runs queued APC
            unsafe extern "win64" fn multi_apc(param: usize) {
                (*(param as *const AtomicBool)).store(true, Ordering::Release);
            }
            let apc_ran = std::sync::Arc::new(AtomicBool::new(false));
            let apc_flag = apc_ran.clone();
            let thr = crate::thread::spawn(
                Box::new(move || {
                    let e_a = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
                    let e_b = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
                    let arr = [e_a, e_b];
                    let cur = crate::thread::current_thread_object().unwrap();
                    crate::thread::queue_apc(&cur, multi_apc, std::sync::Arc::as_ptr(&apc_flag) as usize);
                    let wait_50ms: i64 = -500_000;
                    let mut stk = [0u64; 8];
                    stk[5] = &wait_50ms as *const i64 as u64;
                    let st = crate::ntsyscall::dispatch_nt_syscall(
                        crate::ntsyscall::ssn::NT_WAIT_FOR_MULTIPLE_OBJECTS,
                        2,
                        arr.as_ptr() as u64,
                        1,
                        1, // alertable
                        stk.as_ptr() as u64,
                    );
                    assert_eq!(crate::kernel32::threads::CloseHandle(e_a), TRUE);
                    assert_eq!(crate::kernel32::threads::CloseHandle(e_b), TRUE);
                    st as u32
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn alertable multi-wait thread");
            let th = crate::handles::insert(thr);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(th, 5_000), WAIT_OBJECT_0);
            let mut exit_st = 0u32;
            assert_eq!(crate::kernel32::threads::GetExitCodeThread(th, &mut exit_st), TRUE);
            assert_eq!(exit_st, STATUS_USER_APC as u32);
            assert!(apc_ran.load(Ordering::Acquire));

            assert_eq!(crate::kernel32::threads::CloseHandle(th), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(ev0), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(ev1), TRUE);
        }
    }

    #[test]
    fn ntsyscall_release_semaphore_and_remove_io_completion() {
        unsafe {
            // --- NtReleaseSemaphore ---
            let sem = crate::kernel32::threads::CreateSemaphoreW(std::ptr::null_mut(), 0, 3, std::ptr::null());
            assert!(!sem.is_null());
            let mut prev: i32 = -1;
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_RELEASE_SEMAPHORE,
                    sem as u64,
                    2,
                    &mut prev as *mut i32 as u64,
                    0,
                    0,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(prev, 0);

            // Releasing 2 more exceeds max=3 -> STATUS_SEMAPHORE_LIMIT_EXCEEDED
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_RELEASE_SEMAPHORE,
                    sem as u64,
                    2,
                    &mut prev as *mut i32 as u64,
                    0,
                    0,
                ),
                STATUS_SEMAPHORE_LIMIT_EXCEEDED
            );

            // Invalid count <= 0 -> STATUS_INVALID_PARAMETER
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_RELEASE_SEMAPHORE,
                    sem as u64,
                    0,
                    0,
                    0,
                    0,
                ),
                STATUS_INVALID_PARAMETER
            );

            // Wrong handle type (Event) -> STATUS_OBJECT_TYPE_MISMATCH
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_RELEASE_SEMAPHORE,
                    ev as u64,
                    1,
                    0,
                    0,
                    0,
                ),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            // Invalid handle -> STATUS_INVALID_HANDLE
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_RELEASE_SEMAPHORE,
                    0xDEAD_BEEFu64,
                    1,
                    0,
                    0,
                    0,
                ),
                STATUS_INVALID_HANDLE
            );

            // --- NtRemoveIoCompletion ---
            let iocp = crate::kernel32::file::CreateIoCompletionPort(
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                0,
                0,
            );
            assert!(!iocp.is_null());

            let zero: i64 = 0;
            let mut fake_stack = [0u64; 8];
            fake_stack[5] = &zero as *const i64 as u64;
            let rsp = fake_stack.as_ptr() as u64;

            let mut key: usize = 0;
            let mut apc: *mut c_void = std::ptr::null_mut();
            let mut iosb = [0u8; 16];

            // Empty IOCP poll -> STATUS_TIMEOUT
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_REMOVE_IO_COMPLETION,
                    iocp as u64,
                    &mut key as *mut usize as u64,
                    &mut apc as *mut *mut c_void as u64,
                    iosb.as_mut_ptr() as u64,
                    rsp,
                ),
                STATUS_TIMEOUT
            );

            // Post packet and remove via direct syscall
            let ov_tag = 0x1234_5678usize as *mut crate::kernel32::file::OVERLAPPED;
            assert_eq!(
                crate::kernel32::file::PostQueuedCompletionStatus(iocp, 0x420, 0xCAFE_BABE, ov_tag),
                TRUE
            );
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_REMOVE_IO_COMPLETION,
                    iocp as u64,
                    &mut key as *mut usize as u64,
                    &mut apc as *mut *mut c_void as u64,
                    iosb.as_mut_ptr() as u64,
                    rsp,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(key, 0xCAFE_BABE);
            assert_eq!(apc as usize, 0x1234_5678);
            assert_eq!(std::ptr::read_unaligned(iosb.as_ptr() as *const i32), STATUS_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(iosb.as_ptr().add(8) as *const usize), 0x420);

            // Wrong handle type -> STATUS_OBJECT_TYPE_MISMATCH; invalid -> STATUS_INVALID_HANDLE; null iosb -> STATUS_INVALID_PARAMETER
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_REMOVE_IO_COMPLETION,
                    ev as u64,
                    &mut key as *mut usize as u64,
                    &mut apc as *mut *mut c_void as u64,
                    iosb.as_mut_ptr() as u64,
                    rsp,
                ),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_REMOVE_IO_COMPLETION,
                    0xDEAD_BEEFu64,
                    &mut key as *mut usize as u64,
                    &mut apc as *mut *mut c_void as u64,
                    iosb.as_mut_ptr() as u64,
                    rsp,
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                crate::ntsyscall::dispatch_nt_syscall(
                    crate::ntsyscall::ssn::NT_REMOVE_IO_COMPLETION,
                    iocp as u64,
                    &mut key as *mut usize as u64,
                    &mut apc as *mut *mut c_void as u64,
                    0,
                    rsp,
                ),
                STATUS_INVALID_PARAMETER
            );

            assert_eq!(crate::kernel32::threads::CloseHandle(iocp), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(ev), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(sem), TRUE);
        }
    }

    #[test]
    fn nt_query_info_classes_transactions_and_kernel_entries() {
        unsafe {
            // 1. NtQueryInformationProcess classes: VmCounters(3), PriorityClass(0x12), AffinityMask(0x15),
            // Session(0x18), Cookie(0x24), Protection(0x3D), Subsystem(0x4B), invalid handle, unknown classes.
            let mut buf = [0u8; 256];
            let mut ret = 0u32;
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 3, buf.as_mut_ptr(), 104, &mut ret), STATUS_SUCCESS);
            assert_eq!(ret, 104);
            // ProcessVmCounters VirtualSize/PeakVirtualSize reflect actual reserved virtual memory, not just RSS.
            let before_vsize = std::ptr::read_unaligned(buf.as_ptr().add(8) as *const usize);
            let before_rss = std::ptr::read_unaligned(buf.as_ptr().add(32) as *const usize);
            let reserve_sz = 64usize * 1024 * 1024;
            let reserved = crate::kernel32::memory::VirtualAlloc(
                std::ptr::null_mut(),
                reserve_sz,
                crate::kernel32::memory::MEM_RESERVE,
                crate::kernel32::memory::PAGE_NOACCESS,
            );
            assert!(!reserved.is_null());
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 3, buf.as_mut_ptr(), 104, &mut ret), STATUS_SUCCESS);
            let after_peak_vsize = std::ptr::read_unaligned(buf.as_ptr().add(0) as *const usize);
            let after_vsize = std::ptr::read_unaligned(buf.as_ptr().add(8) as *const usize);
            let after_rss = std::ptr::read_unaligned(buf.as_ptr().add(32) as *const usize);
            assert!(
                after_vsize >= before_vsize + reserve_sz - (4 * 1024 * 1024),
                "VirtualSize should include untouched 64 MiB reservation (before={before_vsize}, after={after_vsize})"
            );
            assert!(after_peak_vsize >= after_vsize);
            assert!(after_vsize > after_rss && after_rss < before_rss + reserve_sz / 2);
            assert_eq!(
                crate::kernel32::memory::VirtualFree(reserved, 0, crate::kernel32::memory::MEM_RELEASE),
                TRUE
            );
            // ProcessTimes (4) reports the process creation timestamp matching GetProcessTimes, not boot time.
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 4, buf.as_mut_ptr(), 32, &mut ret), STATUS_SUCCESS);
            assert_eq!(ret, 32);
            let nt_creation = std::ptr::read_unaligned(buf.as_ptr() as *const u64);
            let (mut ft_create, mut ft_exit, mut ft_kernel, mut ft_user) = (
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
            );
            assert_eq!(
                crate::kernel32::time::GetProcessTimes(
                    crate::handles::CURRENT_PROCESS,
                    &mut ft_create,
                    &mut ft_exit,
                    &mut ft_kernel,
                    &mut ft_user,
                ),
                TRUE
            );
            assert_eq!(nt_creation, ft_create.to_u64());
            assert_eq!(nt_creation, crate::kernel32::time::process_start_filetime());
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 0x12, buf.as_mut_ptr(), 2, &mut ret), STATUS_SUCCESS);
            assert_eq!(ret, 2);
            assert_eq!(buf[0], 1);
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 0x15, buf.as_mut_ptr(), 8, &mut ret), STATUS_SUCCESS);
            assert_ne!(std::ptr::read_unaligned(buf.as_ptr() as *const usize), 0);
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 0x18, buf.as_mut_ptr(), 4, &mut ret), STATUS_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(buf.as_ptr() as *const u32), 1);
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 0x3D, buf.as_mut_ptr(), 1, &mut ret), STATUS_SUCCESS);
            assert_eq!(ret, 1);
            assert_eq!(buf[0], 0);
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 0x4B, buf.as_mut_ptr(), 4, &mut ret), STATUS_SUCCESS);
            assert_eq!(ret, 4);
            assert_eq!(std::ptr::read_unaligned(buf.as_ptr() as *const u32), 0);
            // ProcessCommandLineInformation (0x3C) returns a UNICODE_STRING for self; ProcessTelemetryIdInformation (0x40) is unsupported.
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 0x3C, buf.as_mut_ptr(), buf.len() as u32, &mut ret), STATUS_SUCCESS);
            assert!(ret >= 18);
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 0x40, buf.as_mut_ptr(), 64, &mut ret), STATUS_INVALID_INFO_CLASS);
            assert_eq!(NtQueryInformationProcess(0xDEADusize as HANDLE, 0, buf.as_mut_ptr(), 48, &mut ret), STATUS_INVALID_HANDLE);
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 9999, buf.as_mut_ptr(), 64, &mut ret), STATUS_INVALID_INFO_CLASS);

            // Child process handles must propagate STATUS_ACCESS_DENIED for self-only queries
            // like ProcessHandleCount (0x14) rather than succeeding with a fabricated 0.
            let child_h = crate::kernel32::process::tests::make_test_child_handle(424242, "C:\\Games\\Child.exe");
            ret = 99;
            assert_eq!(NtQueryInformationProcess(child_h, 0x14, buf.as_mut_ptr(), 4, &mut ret), STATUS_ACCESS_DENIED);
            assert_eq!(ret, 0);
            assert_eq!(NtQueryInformationProcess(child_h, 3, buf.as_mut_ptr(), 104, &mut ret), STATUS_ACCESS_DENIED);
            assert_eq!(NtQueryInformationProcess(child_h, 4, buf.as_mut_ptr(), 32, &mut ret), STATUS_ACCESS_DENIED);
            assert_eq!(NtQueryInformationProcess(child_h, 0x12, buf.as_mut_ptr(), 2, &mut ret), STATUS_ACCESS_DENIED);
            assert_eq!(NtQueryInformationProcess(child_h, 0x15, buf.as_mut_ptr(), 8, &mut ret), STATUS_ACCESS_DENIED);
            // Child process queries backed by real ChildProcessObj fields (Basic, ImageFileNameWin32) still succeed,
            // without leaking parent-only ProcessBasicInformation fields (PEB, AffinityMask, BasePriority).
            assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 0, buf.as_mut_ptr(), 48, &mut ret), STATUS_SUCCESS);
            let self_aff = std::ptr::read_unaligned(buf.as_ptr().add(16) as *const usize);
            assert_eq!(self_aff, crate::kernel32::process::current_process_affinity_mask());
            assert_ne!(self_aff, 0);
            assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(24) as *const i32), 8);

            assert_eq!(NtQueryInformationProcess(child_h, 0, buf.as_mut_ptr(), 48, &mut ret), STATUS_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(8) as *const usize), 0);
            assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(16) as *const usize), 0);
            assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(24) as *const i32), 0);
            assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(32) as *const usize), 424242);
            assert_eq!(
                std::ptr::read_unaligned(buf.as_ptr().add(40) as *const usize),
                std::process::id() as usize
            );
            assert_eq!(crate::kernel32::threads::CloseHandle(child_h), TRUE);

            // 2. NtQueryInformationThread classes: ThreadBasicInformation(0), ThreadTimes(1),
            // ThreadAmILastThread(0x0C), ThreadHideFromDebugger(0x11) round-trip,
            // ThreadGroupInformation(0x1E), ThreadNameInformation(0x26), unknown classes.
            {
                let orig_proc_prio = crate::kernel32::process::GetPriorityClass(crate::handles::CURRENT_PROCESS);
                let orig_thr_prio = crate::kernel32::threads::GetThreadPriority(crate::handles::CURRENT_THREAD);
                assert_eq!(crate::kernel32::process::SetPriorityClass(crate::handles::CURRENT_PROCESS, 0x20), TRUE);
                assert_eq!(crate::kernel32::threads::SetThreadPriority(crate::handles::CURRENT_THREAD, 0), TRUE);
                assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0, buf.as_mut_ptr(), 48, &mut ret), STATUS_SUCCESS);
                assert_eq!(ret, 48);
                assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(40) as *const i32), 8);
                assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(44) as *const i32), 8);
                // Below-normal relative priority (-1) maps to absolute NT base priority 7 (never negative).
                assert_eq!(crate::kernel32::threads::SetThreadPriority(crate::handles::CURRENT_THREAD, -1), TRUE);
                assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0, buf.as_mut_ptr(), 48, &mut ret), STATUS_SUCCESS);
                assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(40) as *const i32), 7);
                assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(44) as *const i32), 7);
                // THREAD_PRIORITY_IDLE (-15) -> 1, HIGH_PRIORITY_CLASS + (-1) -> 12.
                assert_eq!(crate::kernel32::threads::SetThreadPriority(crate::handles::CURRENT_THREAD, -15), TRUE);
                assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0, buf.as_mut_ptr(), 48, &mut ret), STATUS_SUCCESS);
                assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(44) as *const i32), 1);
                assert_eq!(crate::kernel32::process::SetPriorityClass(crate::handles::CURRENT_PROCESS, 0x80), TRUE);
                assert_eq!(crate::kernel32::threads::SetThreadPriority(crate::handles::CURRENT_THREAD, -1), TRUE);
                assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0, buf.as_mut_ptr(), 48, &mut ret), STATUS_SUCCESS);
                assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(44) as *const i32), 12);
                assert_eq!(NtQueryInformationProcess(crate::handles::CURRENT_PROCESS, 0, buf.as_mut_ptr(), 48, &mut ret), STATUS_SUCCESS);
                assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(24) as *const i32), 13);
                // Restore original thread and process priorities.
                assert_eq!(crate::kernel32::threads::SetThreadPriority(crate::handles::CURRENT_THREAD, orig_thr_prio), TRUE);
                assert_eq!(crate::kernel32::process::SetPriorityClass(crate::handles::CURRENT_PROCESS, orig_proc_prio), TRUE);
            }
            assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 1, buf.as_mut_ptr(), 32, &mut ret), STATUS_SUCCESS);
            assert_eq!(ret, 32);
            // ThreadTimes on an exited thread preserves ExitTime and snapshotted CPU time.
            let worker = crate::thread::spawn(
                Box::new(|| {
                    let mut acc = 1u64;
                    let start = std::time::Instant::now();
                    while start.elapsed() < std::time::Duration::from_millis(10) {
                        for _ in 0..10_000 {
                            acc = std::hint::black_box(acc.wrapping_mul(6364136223846793005).wrapping_add(1));
                        }
                    }
                    std::hint::black_box(acc) as u32
                }),
                0,
                false,
                false,
            )
            .expect("spawn timing worker");
            let wh = crate::handles::insert(worker);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(wh, 5000), WAIT_OBJECT_0);
            let mut tbuf = [0u8; 32];
            assert_eq!(NtQueryInformationThread(wh, 1, tbuf.as_mut_ptr(), 32, &mut ret), STATUS_SUCCESS);
            assert_eq!(ret, 32);
            let t_create = std::ptr::read_unaligned(tbuf.as_ptr() as *const u64);
            let t_exit = std::ptr::read_unaligned(tbuf.as_ptr().add(8) as *const u64);
            let t_kernel = std::ptr::read_unaligned(tbuf.as_ptr().add(16) as *const u64);
            let t_user = std::ptr::read_unaligned(tbuf.as_ptr().add(24) as *const u64);
            assert!(t_create > 0);
            assert!(t_exit >= t_create, "expected ExitTime ({t_exit}) >= CreationTime ({t_create})");
            assert!(t_kernel + t_user > 0, "expected preserved CPU time after thread exit");
            assert_eq!(crate::kernel32::threads::CloseHandle(wh), TRUE);
            assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0x0C, buf.as_mut_ptr(), 4, &mut ret), STATUS_SUCCESS);
            assert_eq!(ret, 4);
            assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0x1E, buf.as_mut_ptr(), 16, &mut ret), STATUS_SUCCESS);
            // Child thread handles must NOT fall back to the parent process's affinity/state:
            // ThreadBasicInformation (0) reports real child pid/tid, while unsupported classes
            // (including ThreadGroupInformation 0x1E) fail with STATUS_NOT_SUPPORTED.
            let child_th = crate::kernel32::process::tests::make_test_child_thread_handle(424242, 424243);
            assert_eq!(NtQueryInformationThread(child_th, 0, buf.as_mut_ptr(), 48, &mut ret), STATUS_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(16) as *const usize), 424242);
            assert_eq!(std::ptr::read_unaligned(buf.as_ptr().add(24) as *const usize), 424243);
            for &(cls, sz) in &[(9u32, 8u32), (0x0C, 4), (0x11, 1), (0x1E, 16), (0x26, 64)] {
                ret = 99;
                assert_eq!(
                    NtQueryInformationThread(child_th, cls, buf.as_mut_ptr(), sz, &mut ret),
                    STATUS_NOT_SUPPORTED,
                    "child thread query class 0x{cls:x} must fail honestly with STATUS_NOT_SUPPORTED"
                );
                assert_eq!(ret, 0);
            }
            assert_eq!(crate::kernel32::threads::CloseHandle(child_th), TRUE);
            assert_ne!(std::ptr::read_unaligned(buf.as_ptr() as *const usize), 0);
            // ThreadActualBasePriority (0x19) and 0x0D remain unsupported.
            assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0x0D, buf.as_mut_ptr(), 16, &mut ret), STATUS_INVALID_INFO_CLASS);
            for class in [16, 20] {
                let me = crate::handles::CURRENT_THREAD;
                let mut odd = [0x55u8; 6];
                let result = odd.as_mut_ptr().add(1);
                ret = 43;
                assert_eq!(NtQueryInformationThread(me, class, result, 5, &mut ret), STATUS_INFO_LENGTH_MISMATCH);
                assert_eq!(ret, 43);
                assert_eq!(NtQueryInformationThread(me, class, 1usize as *mut u8, 4, &mut ret), STATUS_ACCESS_VIOLATION);
                assert_eq!(NtQueryInformationThread(me, class, result, 4, &mut ret), STATUS_SUCCESS);
                let pending = crate::kernel32::threads::thread_io_pending(crate::kernel32::threads::GetCurrentThreadId());
                assert_eq!(result.cast::<u32>().read_unaligned(), u32::from(class == 16 && pending));
                assert_eq!([odd[0], odd[5]], [0x55; 2]);
                assert_eq!(ret, 4);
            }
            assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0x19, buf.as_mut_ptr(), 16, &mut ret), STATUS_INVALID_INFO_CLASS);
            let mut hidden = 99u8;
            assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0x11, &mut hidden, 1, &mut ret), STATUS_SUCCESS);
            assert_eq!(NtSetInformationThread(crate::handles::CURRENT_THREAD, 0x11, std::ptr::null(), 0), STATUS_SUCCESS);
            assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0x11, &mut hidden, 1, &mut ret), STATUS_SUCCESS);
            assert_eq!(hidden, 1);
            assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 9999, buf.as_mut_ptr(), 16, &mut ret), STATUS_INVALID_INFO_CLASS);

            // Odd-addressed output buffer for ThreadNameInformation (0x26) must not panic on alignment.
            let name_w = to_wide_z("OddBufThread");
            assert_eq!(
                crate::kernel32::threads::SetThreadDescription(crate::handles::CURRENT_THREAD, name_w.as_ptr()),
                S_OK
            );
            let mut unaligned_buf = [0u8; 129];
            let odd_ptr = unaligned_buf.as_mut_ptr().add(1);
            assert_eq!((odd_ptr as usize) & 1, 1);
            assert_eq!(NtQueryInformationThread(crate::handles::CURRENT_THREAD, 0x26, odd_ptr, 128, &mut ret), STATUS_SUCCESS);
            let got_len = std::ptr::read_unaligned(odd_ptr as *const u16) as usize;
            assert_eq!(got_len, "OddBufThread".len() * 2);
            let mut units = vec![0u16; got_len / 2];
            std::ptr::copy_nonoverlapping(odd_ptr.add(16), units.as_mut_ptr() as *mut u8, got_len);
            assert_eq!(String::from_utf16_lossy(&units), "OddBufThread");

            // 3. NtQuerySystemInformation classes: ProcessorPerformance(8), LogicalProcessor(0x49),
            // KernelDebuggerEx(0x9F), unimplemented RegistryQuota(0x25) -> honest STATUS_INVALID_INFO_CLASS.
            let mut perf_need = 0u32;
            assert_eq!(NtQuerySystemInformation(8, std::ptr::null_mut(), 0, &mut perf_need), STATUS_INFO_LENGTH_MISMATCH);
            assert!(perf_need >= 48);
            let mut perf_buf = vec![0u8; perf_need as usize];
            assert_eq!(NtQuerySystemInformation(8, perf_buf.as_mut_ptr(), perf_need, &mut ret), STATUS_SUCCESS);
            assert_eq!(ret, perf_need);
            assert_eq!(NtQuerySystemInformation(0x9F, buf.as_mut_ptr(), 3, &mut ret), STATUS_SUCCESS);
            assert_eq!(ret, 3);
            assert_eq!(&buf[..3], &[0, 0, 0]);
            assert_eq!(NtQuerySystemInformation(0x25, buf.as_mut_ptr(), 12, &mut ret), STATUS_INVALID_INFO_CLASS);
            assert_eq!(NtQuerySystemInformation(9999, buf.as_mut_ptr(), 64, &mut ret), STATUS_INVALID_INFO_CLASS);

            // 4. Native-unsupported TxF transactions: STATUS_NOT_IMPLEMENTED / STATUS_INVALID_HANDLE.
            let mut txn: HANDLE = 0x1234usize as HANDLE;
            assert_eq!(
                NtCreateTransaction(&mut txn, 0, std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), 0, 0, 0, std::ptr::null(), std::ptr::null()),
                STATUS_NOT_IMPLEMENTED
            );
            assert!(txn.is_null());
            assert_eq!(NtCommitTransaction(std::ptr::null_mut(), 1), STATUS_INVALID_HANDLE);
            assert_eq!(NtCommitTransaction(0x1234usize as HANDLE, 1), STATUS_NOT_IMPLEMENTED);

            // 5. Kernel-to-user entry points resolve as distinct export addresses.
            let addrs = [
                KiUserExceptionDispatcher as *const () as usize,
                KiUserApcDispatcher as *const () as usize,
                KiUserCallbackDispatcher as *const () as usize,
                LdrInitializeThunk as *const () as usize,
            ];
            for i in 0..addrs.len() {
                assert_ne!(addrs[i], 0);
                for j in (i + 1)..addrs.len() {
                    assert_ne!(addrs[i], addrs[j]);
                }
            }
        }
    }

    #[test]
    fn rtl_ansi_string_init_and_unicode_conversion() {
        unsafe {
            // Unaligned ANSI_STRING / UNICODE_STRING structs must not trap.
            let mut raw_as = [0u8; std::mem::size_of::<ANSI_STRING>() + 1];
            let unaligned_as = raw_as.as_mut_ptr().add(1) as *mut ANSI_STRING;
            let text = b"DirectStorage\xC3\xA9\0";
            RtlInitAnsiString(unaligned_as, text.as_ptr());
            let parsed_as = std::ptr::read_unaligned(unaligned_as);
            assert_eq!(parsed_as.len, (text.len() - 1) as u16);
            assert_eq!(parsed_as.max, text.len() as u16);
            assert_eq!(parsed_as.buf, text.as_ptr() as *mut u8);

            // AllocateDestinationString = TRUE + RtlFreeUnicodeString round-trip.
            let mut raw_us = [0u8; std::mem::size_of::<UNICODE_STRING>() + 1];
            let unaligned_us = raw_us.as_mut_ptr().add(1) as *mut UNICODE_STRING;
            assert_eq!(RtlAnsiStringToUnicodeString(unaligned_us, unaligned_as, 1), STATUS_SUCCESS);
            let out_us = std::ptr::read_unaligned(unaligned_us);
            assert_eq!(out_us.len as usize, "DirectStorageé".encode_utf16().count() * 2);
            assert_eq!(out_us.max, out_us.len + 2);
            assert_eq!(from_wide(out_us.buf), "DirectStorageé");
            RtlFreeUnicodeString(unaligned_us);
            let freed_us = std::ptr::read_unaligned(unaligned_us);
            assert!(freed_us.buf.is_null());
            assert_eq!(freed_us.len, 0);

            // AllocateDestinationString = FALSE into unaligned caller buffer.
            let mut wide_storage = [0xAAu8; 65];
            let odd_wide = wide_storage.as_mut_ptr().add(1) as *mut u16;
            std::ptr::write_unaligned(
                unaligned_us,
                UNICODE_STRING {
                    len: 0,
                    max: 64,
                    buf: odd_wide,
                },
            );
            assert_eq!(RtlAnsiStringToUnicodeString(unaligned_us, unaligned_as, 0), STATUS_SUCCESS);
            let filled = std::ptr::read_unaligned(unaligned_us);
            assert_eq!(filled.len as usize, "DirectStorageé".encode_utf16().count() * 2);
            assert_eq!(filled.max, 64);
            assert_eq!(from_wide(filled.buf), "DirectStorageé");

            // Buffer too small returns STATUS_BUFFER_OVERFLOW without clobbering.
            let mut small_us = UNICODE_STRING {
                len: 0,
                max: 6,
                buf: odd_wide,
            };
            assert_eq!(RtlAnsiStringToUnicodeString(&mut small_us, unaligned_as, 0), STATUS_BUFFER_OVERFLOW);

            // NULL source in RtlInitAnsiString produces empty descriptor; converts to empty NUL wide string.
            RtlInitAnsiString(unaligned_as, std::ptr::null());
            let empty_as = std::ptr::read_unaligned(unaligned_as);
            assert_eq!(empty_as.len, 0);
            assert_eq!(empty_as.max, 0);
            assert!(empty_as.buf.is_null());
            assert_eq!(RtlAnsiStringToUnicodeString(unaligned_us, unaligned_as, 1), STATUS_SUCCESS);
            let empty_us = std::ptr::read_unaligned(unaligned_us);
            assert_eq!(empty_us.len, 0);
            assert_eq!(empty_us.max, 2);
            assert_eq!(std::ptr::read_unaligned(empty_us.buf), 0);
            RtlFreeUnicodeString(unaligned_us);

            // NULL dest/src returns STATUS_INVALID_PARAMETER.
            assert_eq!(RtlAnsiStringToUnicodeString(std::ptr::null_mut(), unaligned_as, 1), STATUS_INVALID_PARAMETER);
            assert_eq!(RtlAnsiStringToUnicodeString(unaligned_us, std::ptr::null(), 1), STATUS_INVALID_PARAMETER);
        }
    }

    #[test]
    fn nt_create_event_name_collision_openif_and_inherit() {
        #[repr(C)]
        struct ObjAttr {
            length: u32,
            _pad0: u32,
            root_dir: HANDLE,
            object_name: *const UNICODE_STRING,
            attributes: u32,
            _pad1: u32,
            sec_desc: *mut c_void,
            sec_qos: *mut c_void,
        }

        unsafe {
            let wide = to_wide_z("\\BaseNamedObjects\\PortFactory_NtCreateEventCollision");
            let us = UNICODE_STRING {
                len: ((wide.len() - 1) * 2) as u16,
                max: (wide.len() * 2) as u16,
                buf: wide.as_ptr() as *mut u16,
            };
            let mut oa = ObjAttr {
                length: std::mem::size_of::<ObjAttr>() as u32,
                _pad0: 0,
                root_dir: std::ptr::null_mut(),
                object_name: &us,
                attributes: OBJ_INHERIT,
                _pad1: 0,
                sec_desc: std::ptr::null_mut(),
                sec_qos: std::ptr::null_mut(),
            };

            let mut h1: HANDLE = std::ptr::null_mut();
            assert_eq!(NtCreateEvent(&mut h1, 0x1F0003, &oa as *const _ as *const c_void, 0, 1), STATUS_SUCCESS);
            assert!(!h1.is_null());
            assert_eq!(crate::handles::get_flags(h1), Some(crate::handles::HANDLE_FLAG_INHERIT));

            // Without OBJ_OPENIF, duplicate name fails with STATUS_OBJECT_NAME_COLLISION and NULL handle.
            let mut h_dup: HANDLE = 0xDEADusize as HANDLE;
            assert_eq!(
                NtCreateEvent(&mut h_dup, 0x1F0003, &oa as *const _ as *const c_void, 0, 0),
                STATUS_OBJECT_NAME_COLLISION
            );
            assert!(h_dup.is_null());

            // With OBJ_OPENIF, returns STATUS_OBJECT_NAME_EXISTS and a handle to the existing event.
            oa.attributes = OBJ_OPENIF;
            let mut h2: HANDLE = std::ptr::null_mut();
            assert_eq!(
                NtCreateEvent(&mut h2, 0x1F0003, &oa as *const _ as *const c_void, 1, 0),
                STATUS_OBJECT_NAME_EXISTS
            );
            assert!(!h2.is_null());
            assert_eq!(crate::handles::get_flags(h2), Some(0));
            assert!(std::sync::Arc::ptr_eq(
                &crate::handles::get(h1).unwrap(),
                &crate::handles::get(h2).unwrap()
            ));

            assert_eq!(NtClose(h1), STATUS_SUCCESS);
            assert_eq!(NtClose(h2), STATUS_SUCCESS);

            // Cross-type collision (existing named Mutex) fails with STATUS_OBJECT_TYPE_MISMATCH.
            let mtx_name = to_wide_z("PortFactory_NtCreateEventTypeMismatch");
            let hm = crate::kernel32::threads::CreateMutexW(std::ptr::null_mut(), FALSE, mtx_name.as_ptr());
            assert!(!hm.is_null());
            let nt_mtx_w = to_wide_z("\\BaseNamedObjects\\PortFactory_NtCreateEventTypeMismatch");
            let us_m = UNICODE_STRING {
                len: ((nt_mtx_w.len() - 1) * 2) as u16,
                max: (nt_mtx_w.len() * 2) as u16,
                buf: nt_mtx_w.as_ptr() as *mut u16,
            };
            oa.object_name = &us_m;
            oa.attributes = OBJ_OPENIF;
            let mut h_bad: HANDLE = 0xBEEFusize as HANDLE;
            assert_eq!(
                NtCreateEvent(&mut h_bad, 0x1F0003, &oa as *const _ as *const c_void, 0, 0),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert!(h_bad.is_null());
            assert_eq!(NtClose(hm), STATUS_SUCCESS);
        }
    }

    #[test]
    fn nt_open_process_thread_and_duplicate_object_semantics() {
        #[repr(C)]
        struct ClientId {
            unique_process: usize,
            unique_thread: usize,
        }
        #[repr(C)]
        struct ObjAttr {
            length: u32,
            _pad0: u32,
            root_dir: HANDLE,
            object_name: *const UNICODE_STRING,
            attributes: u32,
            _pad1: u32,
            sec_desc: *mut c_void,
            sec_qos: *mut c_void,
        }

        unsafe {
            let oa = ObjAttr {
                length: std::mem::size_of::<ObjAttr>() as u32,
                _pad0: 0,
                root_dir: std::ptr::null_mut(),
                object_name: std::ptr::null(),
                attributes: OBJ_INHERIT,
                _pad1: 0,
                sec_desc: std::ptr::null_mut(),
                sec_qos: std::ptr::null_mut(),
            };
            let oa_ptr = &oa as *const _ as *const c_void;

            // NtOpenProcess rejects zero and bogus CLIENT_IDs and zeroes *out_handle.
            let mut h: HANDLE = 0xDEADusize as HANDLE;
            let cid_zero = ClientId { unique_process: 0, unique_thread: 0 };
            assert_eq!(NtOpenProcess(&mut h, 0x1000, oa_ptr, &cid_zero as *const _ as *const c_void), STATUS_INVALID_CID);
            assert!(h.is_null());

            h = 0xDEADusize as HANDLE;
            let cid_bad = ClientId { unique_process: 0xDEAD_BEEF, unique_thread: 0 };
            assert_eq!(NtOpenProcess(&mut h, 0x1000, oa_ptr, &cid_bad as *const _ as *const c_void), STATUS_INVALID_CID);
            assert!(h.is_null());

            // NtOpenProcess on current PID produces a real closable handle with OBJ_INHERIT applied.
            let cid_self = ClientId { unique_process: std::process::id() as usize, unique_thread: 0 };
            assert_eq!(NtOpenProcess(&mut h, 0x1000, oa_ptr, &cid_self as *const _ as *const c_void), STATUS_SUCCESS);
            assert!(!h.is_null());
            assert_ne!(h, crate::handles::CURRENT_PROCESS);
            assert_eq!(crate::handles::get_flags(h), Some(crate::handles::HANDLE_FLAG_INHERIT));
            assert_eq!(NtClose(h), STATUS_SUCCESS);

            // NtOpenThread validates both PID (if nonzero) and TID.
            let cur_tid = teb::thread_id() as usize;
            let cid_mismatch = ClientId { unique_process: 0xDEAD_BEEF, unique_thread: cur_tid };
            h = 0xDEADusize as HANDLE;
            assert_eq!(NtOpenThread(&mut h, 0x40, oa_ptr, &cid_mismatch as *const _ as *const c_void), STATUS_INVALID_CID);
            assert!(h.is_null());

            let cid_bad_tid = ClientId { unique_process: 0, unique_thread: 0xDEAD_BEEF };
            h = 0xDEADusize as HANDLE;
            assert_eq!(NtOpenThread(&mut h, 0x40, oa_ptr, &cid_bad_tid as *const _ as *const c_void), STATUS_INVALID_CID);
            assert!(h.is_null());

            let cid_thr = ClientId { unique_process: 0, unique_thread: cur_tid };
            assert_eq!(NtOpenThread(&mut h, 0x40, oa_ptr, &cid_thr as *const _ as *const c_void), STATUS_SUCCESS);
            assert!(!h.is_null());
            assert_ne!(h, crate::handles::CURRENT_THREAD);
            assert_eq!(crate::kernel32::threads::GetThreadId(h), cur_tid as u32);
            assert_eq!(NtClose(h), STATUS_SUCCESS);

            // NtDuplicateObject zeroes *target_handle on invalid handle and accepts NULL target_handle.
            h = 0xBEEFusize as HANDLE;
            assert_eq!(
                NtDuplicateObject(
                    crate::handles::CURRENT_PROCESS,
                    0x1234_5678usize as HANDLE,
                    crate::handles::CURRENT_PROCESS,
                    &mut h,
                    0,
                    0,
                    0,
                ),
                STATUS_INVALID_HANDLE
            );
            assert!(h.is_null());
            assert_eq!(
                NtDuplicateObject(
                    crate::handles::CURRENT_PROCESS,
                    crate::handles::CURRENT_PROCESS,
                    crate::handles::CURRENT_PROCESS,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDuplicateObject(
                    crate::handles::CURRENT_PROCESS,
                    crate::handles::CURRENT_PROCESS,
                    crate::handles::CURRENT_PROCESS,
                    &mut h,
                    0,
                    OBJ_INHERIT,
                    0,
                ),
                STATUS_SUCCESS
            );
            assert_ne!(h, crate::handles::CURRENT_PROCESS);
            assert_eq!(crate::handles::get_flags(h), Some(crate::handles::HANDLE_FLAG_INHERIT));
            assert_eq!(NtClose(h), STATUS_SUCCESS);
        }
    }

    #[test]
    fn free_virtual_memory_guards_slots_inside_the_released_allocation() {
        use crate::handles::CURRENT_PROCESS;
        use crate::kernel32::memory::{
            VirtualAlloc, MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
        };
        unsafe {
            let allocation = VirtualAlloc(std::ptr::null_mut(), 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!allocation.is_null());
            let output = allocation.cast::<u8>().add(0x8001);
            let address = output.cast::<*mut c_void>();
            let size = output.add(8).cast::<usize>();
            address.write_unaligned(allocation);
            size.write_unaligned(0);
            assert_eq!(NtFreeVirtualMemory(CURRENT_PROCESS, address, size, MEM_RELEASE), STATUS_ACCESS_VIOLATION);
            assert_eq!(NtFreeVirtualMemory(CURRENT_PROCESS, address, size, MEM_DECOMMIT), STATUS_ACCESS_VIOLATION);
            assert_eq!(address.read_unaligned(), allocation);
            assert_eq!(size.read_unaligned(), 0);
            size.write_unaligned(0x1000);
            assert_eq!(NtFreeVirtualMemory(CURRENT_PROCESS, address, size, MEM_DECOMMIT), STATUS_SUCCESS);
            assert_eq!(address.read_unaligned(), allocation);
            assert_eq!(size.read_unaligned(), 0x1000);
            let mut base = allocation;
            let mut total = 0usize;
            assert_eq!(NtFreeVirtualMemory(CURRENT_PROCESS, &mut base, &mut total, MEM_RELEASE), STATUS_SUCCESS);
        }
    }

    #[test]
    fn protect_virtual_memory_checks_inout_pages_before_mutation() {
        use crate::handles::CURRENT_PROCESS;
        use crate::kernel32::memory::{
            read_guest_io_bytes, VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_READONLY, PAGE_READWRITE,
        };
        unsafe {
            let allocation = VirtualAlloc(std::ptr::null_mut(), 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!allocation.is_null());
            let base = allocation.cast::<u8>();
            let address = base.add(1).cast::<*mut c_void>();
            let size = base.add(9).cast::<usize>();
            let mut old = 0x5555_5555;
            let protect = |a, n, prev| NtProtectVirtualMemory(CURRENT_PROCESS, a, n, PAGE_READONLY, prev);

            address.write_unaligned(base.add(159).cast());
            size.write_unaligned(83);
            assert_eq!(protect(1usize as *mut *mut c_void, size, &mut old), STATUS_ACCESS_VIOLATION);
            assert_eq!(protect(address, 1usize as *mut usize, &mut old), STATUS_ACCESS_VIOLATION);
            assert_eq!(protect(address, size, &mut old), STATUS_ACCESS_VIOLATION);
            assert_eq!(old, 0x5555_5555);
            assert_eq!(size.read_unaligned(), 83);
            let target = base.add(0x1000);
            address.write_unaligned(target.add(12).cast());
            assert_eq!(protect(address, size, &mut old), STATUS_SUCCESS);
            assert_eq!(old, PAGE_READWRITE);
            // Read through the same 4 KiB guest staging interface that
            // tolerates an adjacent subpage sharing this 16 KiB host page.
            let mut result = [0u8; 16];
            read_guest_io_bytes(base.add(1), &mut result).unwrap();
            assert_eq!(usize::from_le_bytes(result[..8].try_into().unwrap()), target as usize);
            assert_eq!(usize::from_le_bytes(result[8..].try_into().unwrap()), 0x1000);
            assert_ne!(VirtualFree(allocation, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn nt_virtual_memory_alignment_and_status_semantics() {
        use crate::kernel32::memory::{
            MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY, PAGE_READWRITE,
        };
        unsafe {
            let cur = crate::handles::CURRENT_PROCESS;

            // Reject invalid process handle and invalid protection.
            let mut base: *mut c_void = std::ptr::null_mut();
            let mut sz: usize = 0x10000;
            assert_eq!(
                NtAllocateVirtualMemory(std::ptr::null_mut(), &mut base, 0, &mut sz, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtAllocateVirtualMemory(cur, &mut base, 0, &mut sz, MEM_RESERVE | MEM_COMMIT, 0),
                STATUS_INVALID_PAGE_PROTECTION
            );

            // Reserve + commit 0x10000 bytes.
            base = std::ptr::null_mut();
            sz = 0x10000;
            assert_eq!(
                NtAllocateVirtualMemory(cur, &mut base, 0, &mut sz, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE),
                STATUS_SUCCESS
            );
            assert!(!base.is_null());
            assert_eq!(sz, 0x10000);

            // Conflicting reserve at same base returns STATUS_CONFLICTING_ADDRESSES.
            let mut conflict_base = base;
            let mut conflict_sz = 0x10000usize;
            assert_eq!(
                NtAllocateVirtualMemory(cur, &mut conflict_base, 0, &mut conflict_sz, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE),
                STATUS_CONFLICTING_ADDRESSES
            );

            // NtProtectVirtualMemory rounds base down and size up to page boundaries, validates old_protect.
            let mut p_base = (base as *mut u8).add(0x1FFF) as *mut c_void;
            let mut p_sz: usize = 2;
            let mut old_prot: u32 = 0;
            assert_eq!(
                NtProtectVirtualMemory(cur, &mut p_base, &mut p_sz, PAGE_READONLY, std::ptr::null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtProtectVirtualMemory(cur, &mut p_base, &mut p_sz, PAGE_READONLY, &mut old_prot),
                STATUS_SUCCESS
            );
            assert_eq!(p_base, (base as *mut u8).add(0x1000) as *mut c_void);
            assert_eq!(p_sz, 0x2000);
            assert_eq!(old_prot, PAGE_READWRITE);

            // NtFreeVirtualMemory(MEM_DECOMMIT) spanning two pages updates base/size to [0x1000, 0x3000).
            let mut f_base = (base as *mut u8).add(0x1FFF) as *mut c_void;
            let mut f_sz: usize = 2;
            assert_eq!(NtFreeVirtualMemory(cur, &mut f_base, &mut f_sz, MEM_DECOMMIT), STATUS_SUCCESS);
            assert_eq!(f_base, (base as *mut u8).add(0x1000) as *mut c_void);
            assert_eq!(f_sz, 0x2000);

            // Protecting decommitted pages returns STATUS_NOT_COMMITTED.
            assert_eq!(
                NtProtectVirtualMemory(cur, &mut f_base, &mut f_sz, PAGE_READWRITE, &mut old_prot),
                STATUS_NOT_COMMITTED
            );

            // MEM_DECOMMIT / MEM_RELEASE with size == 0 at non-base page fails with STATUS_FREE_VM_NOT_AT_BASE
            // without modifying caller's base/size.
            let mut nb_base = (base as *mut u8).add(0x1001) as *mut c_void;
            let mut nb_sz: usize = 0;
            assert_eq!(NtFreeVirtualMemory(cur, &mut nb_base, &mut nb_sz, MEM_DECOMMIT), STATUS_FREE_VM_NOT_AT_BASE);
            assert_eq!(nb_base, (base as *mut u8).add(0x1001) as *mut c_void);
            assert_eq!(nb_sz, 0);
            assert_eq!(NtFreeVirtualMemory(cur, &mut nb_base, &mut nb_sz, MEM_RELEASE), STATUS_FREE_VM_NOT_AT_BASE);

            // MEM_RELEASE with size == 0 at base + 0xFFF rounds down to base and reports full size.
            let mut rel_base = (base as *mut u8).add(0xFFF) as *mut c_void;
            let mut rel_sz: usize = 0;
            assert_eq!(NtFreeVirtualMemory(cur, &mut rel_base, &mut rel_sz, MEM_RELEASE), STATUS_SUCCESS);
            assert_eq!(rel_base, base);
            assert_eq!(rel_sz, 0x10000);

            // Double release returns STATUS_MEMORY_NOT_ALLOCATED.
            rel_sz = 0;
            assert_eq!(NtFreeVirtualMemory(cur, &mut rel_base, &mut rel_sz, MEM_RELEASE), STATUS_MEMORY_NOT_ALLOCATED);
        }
    }

    #[test]
    fn nt_file_root_dir_dispositions_offsets_and_event_semantics() {
        #[repr(C)]
        struct ObjAttr {
            length: u32,
            _pad0: u32,
            root_dir: HANDLE,
            object_name: *const UNICODE_STRING,
            attributes: u32,
            _pad1: u32,
            sec_desc: *mut c_void,
            sec_qos: *mut c_void,
        }

        crate::path::add_mount("U:\\", std::path::Path::new("/"));
        let dir = std::env::temp_dir().join(format!("win32_rt_ntfile_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir_win = format!("\\??\\U:{}", dir.to_string_lossy().replace('/', "\\"));
        let dir_w = to_wide_z(&dir_win);
        let dir_us = UNICODE_STRING {
            len: ((dir_w.len() - 1) * 2) as u16,
            max: (dir_w.len() * 2) as u16,
            buf: dir_w.as_ptr() as *mut u16,
        };
        let oa_dir = ObjAttr {
            length: std::mem::size_of::<ObjAttr>() as u32,
            _pad0: 0,
            root_dir: std::ptr::null_mut(),
            object_name: &dir_us,
            attributes: 0,
            _pad1: 0,
            sec_desc: std::ptr::null_mut(),
            sec_qos: std::ptr::null_mut(),
        };

        unsafe {
            let mut iosb = [0u8; 16];
            let mut hdir: HANDLE = std::ptr::null_mut();
            // Opening a directory with FILE_NON_DIRECTORY_FILE fails with STATUS_FILE_IS_A_DIRECTORY.
            assert_eq!(
                NtCreateFile(&mut hdir, 0x8010_0000, &oa_dir as *const _ as *const c_void, iosb.as_mut_ptr(), std::ptr::null(), 0, 7, 1, 0x40, std::ptr::null_mut(), 0),
                STATUS_FILE_IS_A_DIRECTORY
            );
            assert!(hdir.is_null());

            // Opening a directory with FILE_DIRECTORY_FILE succeeds with FILE_OPENED (1).
            assert_eq!(
                NtCreateFile(&mut hdir, 0x8010_0000, &oa_dir as *const _ as *const c_void, iosb.as_mut_ptr(), std::ptr::null(), 0, 7, 1, 0x01, std::ptr::null_mut(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(std::ptr::read_unaligned(iosb.as_ptr().add(8) as *const usize), 1);

            // Relative create under RootDirectory: leading '\' is rejected with STATUS_OBJECT_NAME_INVALID.
            let bad_rel_w = to_wide_z("\\child.txt");
            let bad_rel_us = UNICODE_STRING { len: ((bad_rel_w.len() - 1) * 2) as u16, max: (bad_rel_w.len() * 2) as u16, buf: bad_rel_w.as_ptr() as *mut u16 };
            let oa_bad_rel = ObjAttr { root_dir: hdir, object_name: &bad_rel_us, ..oa_dir };
            let mut hfile: HANDLE = std::ptr::null_mut();
            assert_eq!(
                NtCreateFile(&mut hfile, 0xC010_0000, &oa_bad_rel as *const _ as *const c_void, iosb.as_mut_ptr(), std::ptr::null(), 0x80, 7, 2, 0x40, std::ptr::null_mut(), 0),
                STATUS_OBJECT_NAME_INVALID
            );

            // Invalid create_disposition > 5 fails with STATUS_INVALID_PARAMETER.
            let rel_w = to_wide_z("child.txt");
            let rel_us = UNICODE_STRING { len: ((rel_w.len() - 1) * 2) as u16, max: (rel_w.len() * 2) as u16, buf: rel_w.as_ptr() as *mut u16 };
            let oa_rel = ObjAttr { root_dir: hdir, object_name: &rel_us, attributes: OBJ_INHERIT, ..oa_dir };
            assert_eq!(
                NtCreateFile(&mut hfile, 0xC010_0000, &oa_rel as *const _ as *const c_void, iosb.as_mut_ptr(), std::ptr::null(), 0x80, 7, 9, 0x40, std::ptr::null_mut(), 0),
                STATUS_INVALID_PARAMETER
            );

            // Relative FILE_OPEN_IF on new file reports FILE_CREATED (2) and applies OBJ_INHERIT.
            assert_eq!(
                NtCreateFile(&mut hfile, 0xC010_0000, &oa_rel as *const _ as *const c_void, iosb.as_mut_ptr(), std::ptr::null(), 0x80, 7, 3, 0x40, std::ptr::null_mut(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(std::ptr::read_unaligned(iosb.as_ptr().add(8) as *const usize), 2);
            assert_eq!(crate::handles::get_flags(hfile), Some(crate::handles::HANDLE_FLAG_INHERIT));

            // NtWriteFile with event + FILE_WRITE_TO_END_OF_FILE (-1) appends and signals event.
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let off0: i64 = 0;
            assert_eq!(
                NtWriteFile(hfile, ev, std::ptr::null(), std::ptr::null_mut(), iosb.as_mut_ptr(), b"hello".as_ptr() as *const c_void, 5, &off0, std::ptr::null()),
                STATUS_SUCCESS
            );
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let off_eof: i64 = -1;
            assert_eq!(
                NtWriteFile(hfile, ev, std::ptr::null(), std::ptr::null_mut(), iosb.as_mut_ptr(), b"-world".as_ptr() as *const c_void, 6, &off_eof, std::ptr::null()),
                STATUS_SUCCESS
            );
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), WAIT_OBJECT_0);

            // NtReadFile rejects -1 and < -2 offsets with STATUS_INVALID_PARAMETER, and reads full payload at 0.
            let mut rbuf = [0u8; 16];
            assert_eq!(
                NtReadFile(hfile, std::ptr::null_mut(), std::ptr::null(), std::ptr::null_mut(), iosb.as_mut_ptr(), rbuf.as_mut_ptr() as *mut c_void, 16, &off_eof, std::ptr::null()),
                STATUS_INVALID_PARAMETER
            );
            let bad_off: i64 = -5;
            assert_eq!(
                NtReadFile(hfile, std::ptr::null_mut(), std::ptr::null(), std::ptr::null_mut(), iosb.as_mut_ptr(), rbuf.as_mut_ptr() as *mut c_void, 16, &bad_off, std::ptr::null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtReadFile(hfile, ev, std::ptr::null(), std::ptr::null_mut(), iosb.as_mut_ptr(), rbuf.as_mut_ptr() as *mut c_void, 11, &off0, std::ptr::null()),
                STATUS_SUCCESS
            );
            assert_eq!(&rbuf[..11], b"hello-world");

            // NtQueryFullAttributesFile works via RootDirectory and reports STATUS_OBJECT_PATH_NOT_FOUND for missing parent.
            let mut full_info = [0u8; 56];
            assert_eq!(NtQueryFullAttributesFile(&oa_rel as *const _ as *const c_void, full_info.as_mut_ptr()), STATUS_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(full_info.as_ptr().add(40) as *const u64), 11);

            let missing_dir_w = to_wide_z("no_such_dir\\file.txt");
            let missing_dir_us = UNICODE_STRING { len: ((missing_dir_w.len() - 1) * 2) as u16, max: (missing_dir_w.len() * 2) as u16, buf: missing_dir_w.as_ptr() as *mut u16 };
            let oa_missing_parent = ObjAttr { root_dir: hdir, object_name: &missing_dir_us, ..oa_dir };
            assert_eq!(
                NtQueryAttributesFile(&oa_missing_parent as *const _ as *const c_void, full_info.as_mut_ptr()),
                STATUS_OBJECT_PATH_NOT_FOUND
            );

            // Opening regular file with FILE_DIRECTORY_FILE fails with STATUS_NOT_A_DIRECTORY.
            let mut hbad: HANDLE = std::ptr::null_mut();
            assert_eq!(
                NtCreateFile(&mut hbad, 0x8010_0000, &oa_rel as *const _ as *const c_void, iosb.as_mut_ptr(), std::ptr::null(), 0, 7, 1, 0x01, std::ptr::null_mut(), 0),
                STATUS_NOT_A_DIRECTORY
            );

            assert_eq!(NtClose(ev), STATUS_SUCCESS);
            assert_eq!(NtClose(hfile), STATUS_SUCCESS);
            assert_eq!(NtClose(hdir), STATUS_SUCCESS);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rtl_ntstatus_to_dos_error_teb_and_get_version_unaligned() {
        unsafe {
            // RtlNtStatusToDosError updates TEB->LastStatusValue, whereas RtlNtStatusToDosErrorNoTeb does not.
            teb::set_last_status(0);
            assert_eq!(RtlNtStatusToDosErrorNoTeb(STATUS_FILE_IS_A_DIRECTORY), err::ERROR_ACCESS_DENIED);
            assert_eq!(teb::last_status(), 0);

            assert_eq!(RtlNtStatusToDosError(STATUS_NOT_A_DIRECTORY), 267);
            assert_eq!(teb::last_status(), STATUS_NOT_A_DIRECTORY as u32);
            assert_eq!(RtlNtStatusToDosError(STATUS_OBJECT_NAME_EXISTS), 698);
            assert_eq!(teb::last_status(), STATUS_OBJECT_NAME_EXISTS as u32);
            assert_eq!(RtlNtStatusToDosError(STATUS_FREE_VM_NOT_AT_BASE), err::ERROR_INVALID_ADDRESS);
            assert_eq!(RtlNtStatusToDosError(STATUS_UNABLE_TO_FREE_VM), err::ERROR_INVALID_PARAMETER);

            // RtlGetVersion validates NULL and handles unaligned buffers + zeroes wReserved (offset 283).
            assert_eq!(RtlGetVersion(std::ptr::null_mut()), STATUS_INVALID_PARAMETER);
            let mut raw = [0xAAu8; 285];
            let unaligned = raw.as_mut_ptr().add(1) as *mut u32;
            std::ptr::write_unaligned(unaligned, 284u32);
            assert_eq!(RtlGetVersion(unaligned), STATUS_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(unaligned.add(1)), teb::OS_MAJOR);
            assert_eq!(std::ptr::read_unaligned(unaligned.add(2)), teb::OS_MINOR);
            assert_eq!(std::ptr::read_unaligned(unaligned.add(3)), teb::OS_BUILD);
            assert_eq!(raw[1 + 282], 1); // VER_NT_WORKSTATION
            assert_eq!(raw[1 + 283], 0); // wReserved cleared
        }
    }
}
