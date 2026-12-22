//! advapi32.dll
//!
//! * ETW: process-local providers, real-time trace sessions and consumers.
//! * Event log: guest-local records, notification and sequential/seek readers.
//! * Registry: guest key and value storage, enumeration and change notifications.
//! * Tokens/privileges: process and thread tokens with `GetTokenInformation`
//!   queries, per-token restrictions and adjustments of existing guest rights.
//! * `GetUserNameW`: the host user.
//! * CAPI (`Crypt*`): provider containers, hashing (MD2/MD4/MD5/SHA-1/256/384/512),
//!   symmetric & RSA keys, blobs (`PUBLICKEYBLOB`, `PRIVATEKEYBLOB`, `SIMPLEBLOB`,
//!   `PLAINTEXTKEYBLOB`), encrypt/decrypt, sign/verify, and key derivation backed by
//!   `misc::bcrypt` (CommonCrypto + Security.framework).
//! * Credential manager (`Cred*`): DPAPI-encrypted local/enterprise vault + session store.

use crate::handles;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[path = "advapi32/guest_io.rs"]
mod guest_io;
pub(crate) use self::guest_io::guest_log_input;

#[path = "advapi32/object_security.rs"]
mod object_security;
// @exports GetFileSecurityA GetFileSecurityW SetFileSecurityA SetFileSecurityW
// @exports GetKernelObjectSecurity SetKernelObjectSecurity RegGetKeySecurity RegSetKeySecurity
// @exports QueryServiceObjectSecurity SetServiceObjectSecurity GetSecurityInfo SetSecurityInfo
// @exports GetNamedSecurityInfoA GetNamedSecurityInfoW SetNamedSecurityInfoA SetNamedSecurityInfoW
// @exports GetSecurityInfoExA GetSecurityInfoExW GetNamedSecurityInfoExA GetNamedSecurityInfoExW
// @exports TreeSetNamedSecurityInfoW TreeResetNamedSecurityInfoW
pub use self::object_security::*;

#[path = "advapi32/registry_hives.rs"]
mod registry_hives;
// @exports RegLoadMUIStringA RegDisableReflectionKey RegEnableReflectionKey RegQueryReflectionKey
// @exports RegCreateKeyTransactedA RegCreateKeyTransactedW RegLoadAppKeyA RegLoadAppKeyW RegLoadKeyA
// @exports RegLoadKeyW RegUnLoadKeyA RegUnLoadKeyW RegReplaceKeyA RegReplaceKeyW RegRestoreKeyA
// @exports RegRestoreKeyW RegSaveKeyExA RegSaveKeyExW RegSaveKeyA RegSaveKeyW
pub use self::registry_hives::*;

#[path = "advapi32/dde_identity.rs"]
mod dde_identity;
pub(crate) use self::dde_identity::DdeIdentity;

#[path = "advapi32/token_state.rs"]
mod token_state;
// @exports SetThreadToken ImpersonateSelf ImpersonateAnonymousToken AdjustTokenPrivileges
// @exports AdjustTokenGroups CreateRestrictedToken SetTokenInformation
pub use self::token_state::*;

#[path = "advapi32/token_native.rs"]
mod token_native;
pub(crate) use self::token_native::{compare_guest_tokens, prepare_token_duplicate};

#[path = "advapi32/administration.rs"]
mod administration;
// @exports AbortSystemShutdownA AbortSystemShutdownW InitiateShutdownA InitiateShutdownW
// @exports InitiateSystemShutdownExA InitiateSystemShutdownExW InitiateSystemShutdownA
// @exports InitiateSystemShutdownW NotifyBootConfigStatus QueryWindows31FilesMigration
// @exports SynchronizeWindows31FilesAndWindowsNTRegistry LogonUserA LogonUserW
// @exports CreateProcessWithTokenW CreateProcessWithLogonW
pub use self::administration::*;

#[path = "advapi32/audit.rs"]
mod audit;
// @exports AccessCheckAndAuditAlarmA ObjectCloseAuditAlarmA ObjectOpenAuditAlarmA
// @exports ObjectPrivilegeAuditAlarmA PrivilegedServiceAuditAlarmA AccessCheckAndAuditAlarmW
// @exports ObjectCloseAuditAlarmW ObjectOpenAuditAlarmW ObjectPrivilegeAuditAlarmW
// @exports PrivilegedServiceAuditAlarmW ObjectDeleteAuditAlarmW
pub use self::audit::*;

#[path = "advapi32/audit_policy.rs"]
mod audit_policy;
// @exports AuditComputeEffectivePolicyBySid AuditComputeEffectivePolicyByToken
// @exports AuditEnumerateCategories AuditEnumeratePerUserPolicy AuditEnumerateSubCategories
// @exports AuditFree AuditLookupCategoryGuidFromCategoryId AuditLookupCategoryIdFromCategoryGuid
// @exports AuditLookupCategoryNameA AuditLookupCategoryNameW
// @exports AuditLookupSubCategoryNameA AuditLookupSubCategoryNameW
// @exports AuditQueryGlobalSaclA AuditQueryGlobalSaclW AuditQueryPerUserPolicy
// @exports AuditQuerySecurity AuditQuerySystemPolicy
// @exports AuditSetGlobalSaclA AuditSetGlobalSaclW AuditSetPerUserPolicy
// @exports AuditSetSecurity AuditSetSystemPolicy
pub use self::audit_policy::*;

#[path = "advapi32/service_config.rs"]
mod service_config;
// @exports ChangeServiceConfigW ChangeServiceConfigA ChangeServiceConfig2A ChangeServiceConfig2W
// @exports StartServiceW StartServiceA
// @exports I_ScSetServiceBitsA I_ScSetServiceBitsW
pub use self::service_config::*;

#[path = "advapi32/efs.rs"]
mod efs;
// @exports EncryptFileA EncryptFileW DecryptFileA DecryptFileW OpenEncryptedFileRawA
// @exports OpenEncryptedFileRawW ReadEncryptedFileRaw WriteEncryptedFileRaw CloseEncryptedFileRaw
pub use self::efs::*;

#[path = "advapi32/provider_options.rs"]
mod provider_options;
// @exports CryptSetProvParam
pub use self::provider_options::*;

#[path = "advapi32/wait_chain.rs"]
mod wait_chain;
// @exports RegisterWaitChainCOMCallback OpenThreadWaitChainSession CloseThreadWaitChainSession
// @exports GetThreadWaitChain
pub use self::wait_chain::*;

#[path = "advapi32/safer.rs"]
mod safer;
// @exports SaferGetPolicyInformation SaferCreateLevel SaferCloseLevel SaferSetLevelInformation
// @exports SaferComputeTokenFromLevel SaferiIsExecutableFileType SaferIdentifyLevel
pub use self::safer::*;

#[path = "advapi32/credential_protection.rs"]
mod credential_protection;
// @exports CredProtectA CredProtectW CredUnprotectA CredUnprotectW CredIsProtectedA CredIsProtectedW
pub use self::credential_protection::*;

#[path = "advapi32/credential_session.rs"]
mod credential_session;
// @exports CredMarshalCredentialA CredUnmarshalCredentialA CredIsMarshaledCredentialA
// @exports CredMarshalCredentialW CredUnmarshalCredentialW CredIsMarshaledCredentialW CredReadA
// @exports CredWriteA CredDeleteA CredGetSessionTypes CredEnumerateA CredReadDomainCredentialsA
// @exports CredEnumerateW CredReadDomainCredentialsW
// @exports CredWriteDomainCredentialsA CredWriteDomainCredentialsW
// @exports CredFindBestCredentialA CredFindBestCredentialW CredGetTargetInfoA CredGetTargetInfoW
pub use self::credential_session::*;

#[path = "advapi32/conditional.rs"]
mod conditional;
// @exports AddConditionalAce
pub use self::conditional::*;

#[path = "advapi32/sid.rs"]
mod sid;
// @exports AllocateAndInitializeSid AreAllAccessesGranted AreAnyAccessesGranted
// @exports ConvertSidToStringSidA ConvertSidToStringSidW ConvertStringSidToSidA
// @exports ConvertStringSidToSidW CopySid CreateWellKnownSid EqualDomainSid EqualPrefixSid EqualSid
// @exports FreeSid GetLengthSid GetSidIdentifierAuthority GetSidLengthRequired GetSidSubAuthority
// @exports GetSidSubAuthorityCount GetWindowsAccountDomainSid InitializeSid IsValidSid
// @exports IsWellKnownSid MapGenericMask
pub use self::sid::{
    AllocateAndInitializeSid, AreAllAccessesGranted, AreAnyAccessesGranted, ConvertSidToStringSidA,
    ConvertSidToStringSidW, ConvertStringSidToSidA, ConvertStringSidToSidW, CopySid,
    CreateWellKnownSid, EqualDomainSid, EqualPrefixSid, EqualSid, FreeSid, GetLengthSid,
    GetSidIdentifierAuthority, GetSidLengthRequired, GetSidSubAuthority, GetSidSubAuthorityCount,
    GetWindowsAccountDomainSid, InitializeSid, IsValidSid, IsWellKnownSid, MapGenericMask,
};

#[path = "advapi32/registry_info.rs"]
mod registry_info;
#[path = "advapi32/registration.rs"]
pub(crate) mod registration;
pub(crate) use self::registry_info::{
    registry_key_info, registry_native_open, registry_value_batch, registry_value_info,
    registry_values_snapshot, win31_ini_mappings, RegistryKeyInfo,
};

#[path = "advapi32/registry_native_write.rs"]
mod registry_native_write;
pub(crate) use self::registry_native_write::{
    registry_native_access, registry_native_key, registry_native_rxact_commit,
    registry_native_set_time, registry_native_watch, RxactCommitAction, RxactCommitError,
};

#[path = "advapi32/registry_helpers.rs"]
mod registry_helpers;
// @exports RegCreateKeyW RegCreateKeyA RegEnumKeyW RegEnumKeyA RegOpenCurrentUser RegConnectRegistryW
// @exports RegConnectRegistryA RegSetKeyValueW RegSetKeyValueA RegDeleteKeyValueW RegDeleteKeyValueA
// @exports RegRenameKey
// @exports RegSetValueW RegSetValueA RegQueryValueW RegQueryValueA RegCopyTreeA RegCopyTreeW
pub use self::registry_helpers::{
    RegConnectRegistryA, RegConnectRegistryW, RegCopyTreeA, RegCopyTreeW, RegCreateKeyA, RegCreateKeyW,
    RegDeleteKeyValueA, RegDeleteKeyValueW, RegEnumKeyA, RegEnumKeyW, RegOpenCurrentUser, RegQueryValueA,
    RegQueryValueW, RegRenameKey, RegSetKeyValueA, RegSetKeyValueW, RegSetValueA, RegSetValueW,
};

#[path = "advapi32/registry_extra.rs"]
mod registry_extra;
// @exports RegDisablePredefinedCache RegLoadMUIStringW RegOpenUserClassesRoot RegOverridePredefKey
pub use self::registry_extra::{
    RegDisablePredefinedCache, RegLoadMUIStringW, RegOpenUserClassesRoot, RegOverridePredefKey,
};

#[path = "advapi32/providers.rs"]
mod providers;
// @exports CryptContextAddRef CryptHashSessionKey CryptReleaseContext SystemFunction040
// @exports SystemFunction041
pub use self::providers::{
    CryptContextAddRef, CryptHashSessionKey, CryptReleaseContext, SystemFunction040,
    SystemFunction041,
};

#[path = "advapi32/acl.rs"]
mod acl;
// @exports AddAccessAllowedAce AddAccessAllowedAceEx AddAccessAllowedObjectAce AddAccessDeniedAce
// @exports AddAccessDeniedAceEx AddAccessDeniedObjectAce AddAce AddAuditAccessAce
// @exports AddAuditAccessAceEx AddAuditAccessObjectAce AddMandatoryAce DeleteAce FindFirstFreeAce
// @exports GetAce GetAclInformation GetAuditedPermissionsFromAclA GetAuditedPermissionsFromAclW
// @exports GetEffectiveRightsFromAclA GetEffectiveRightsFromAclW InitializeAcl IsValidAcl
// @exports SetAclInformation SetEntriesInAclA SetEntriesInAclW
pub use self::acl::{
    AddAccessAllowedAce, AddAccessAllowedAceEx, AddAccessAllowedObjectAce, AddAccessDeniedAce,
    AddAccessDeniedAceEx, AddAccessDeniedObjectAce, AddAce, AddAuditAccessAce, AddAuditAccessAceEx,
    AddAuditAccessObjectAce, AddMandatoryAce, DeleteAce, FindFirstFreeAce, GetAce,
    GetAclInformation, GetAuditedPermissionsFromAclA, GetAuditedPermissionsFromAclW,
    GetEffectiveRightsFromAclA, GetEffectiveRightsFromAclW, InitializeAcl, IsValidAcl,
    SetAclInformation, SetEntriesInAclA, SetEntriesInAclW,
};

#[path = "advapi32/perf.rs"]
mod perf;
// @exports PerfAddCounters PerfCloseQueryHandle PerfCreateInstance PerfDeleteInstance
// @exports PerfOpenQueryHandle PerfQueryCounterData PerfSetCounterRefValue PerfSetCounterSetInfo
// @exports PerfSetULongCounterValue PerfSetULongLongCounterValue PerfStartProvider
// @exports PerfStartProviderEx PerfStopProvider
pub use self::perf::{
    PerfAddCounters, PerfCloseQueryHandle, PerfCreateInstance, PerfDeleteInstance,
    PerfOpenQueryHandle, PerfQueryCounterData, PerfSetCounterRefValue, PerfSetCounterSetInfo,
    PerfSetULongCounterValue, PerfSetULongLongCounterValue, PerfStartProvider, PerfStartProviderEx,
    PerfStopProvider,
};

#[path = "advapi32/trustee.rs"]
mod trustee;
// @exports BuildExplicitAccessWithNameA BuildSecurityDescriptorA BuildTrusteeWithNameA
// @exports BuildTrusteeWithNameW BuildTrusteeWithObjectsAndNameA BuildTrusteeWithObjectsAndNameW
// @exports BuildTrusteeWithObjectsAndSidA BuildTrusteeWithObjectsAndSidW BuildTrusteeWithSidA
// @exports BuildTrusteeWithSidW GetExplicitEntriesFromAclA GetExplicitEntriesFromAclW
// @exports GetTrusteeFormA GetTrusteeFormW GetTrusteeNameA GetTrusteeNameW GetTrusteeTypeA
// @exports GetTrusteeTypeW LookupSecurityDescriptorPartsA LookupSecurityDescriptorPartsW
pub use self::trustee::{
    BuildExplicitAccessWithNameA, BuildSecurityDescriptorA, BuildTrusteeWithNameA,
    BuildTrusteeWithNameW, BuildTrusteeWithObjectsAndNameA, BuildTrusteeWithObjectsAndNameW,
    BuildTrusteeWithObjectsAndSidA, BuildTrusteeWithObjectsAndSidW, BuildTrusteeWithSidA,
    BuildTrusteeWithSidW, GetExplicitEntriesFromAclA, GetExplicitEntriesFromAclW, GetTrusteeFormA,
    GetTrusteeFormW, GetTrusteeNameA, GetTrusteeNameW, GetTrusteeTypeA, GetTrusteeTypeW,
    LookupSecurityDescriptorPartsA, LookupSecurityDescriptorPartsW,
};

#[path = "advapi32/names.rs"]
mod names;
// @exports IsTokenRestricted LookupAccountNameA LookupAccountNameW LookupAccountSidA
// @exports LookupAccountSidLocalA LookupAccountSidLocalW LookupAccountSidW
// @exports LookupPrivilegeDisplayNameA LookupPrivilegeDisplayNameW LookupPrivilegeNameA
// @exports LookupPrivilegeNameW LookupPrivilegeValueA LookupPrivilegeValueW LsaNtStatusToWinError
pub use self::names::{
    IsTokenRestricted, LookupAccountNameA, LookupAccountNameW, LookupAccountSidA,
    LookupAccountSidLocalA, LookupAccountSidLocalW, LookupAccountSidW, LookupPrivilegeDisplayNameA,
    LookupPrivilegeDisplayNameW, LookupPrivilegeNameA, LookupPrivilegeNameW, LookupPrivilegeValueA,
    LookupPrivilegeValueW, LsaNtStatusToWinError,
};

#[path = "advapi32/descriptor.rs"]
pub(crate) mod descriptor;
// @exports GetPrivateObjectSecurity GetSecurityDescriptorControl GetSecurityDescriptorDacl
// @exports GetSecurityDescriptorGroup GetSecurityDescriptorLength GetSecurityDescriptorOwner
// @exports GetSecurityDescriptorSacl InitializeSecurityDescriptor IsValidSecurityDescriptor
// @exports MakeAbsoluteSD MakeSelfRelativeSD SetSecurityDescriptorControl
// @exports SetSecurityDescriptorDacl SetSecurityDescriptorGroup SetSecurityDescriptorOwner
// @exports SetSecurityDescriptorSacl
pub use self::descriptor::{
    GetPrivateObjectSecurity, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    GetSecurityDescriptorGroup, GetSecurityDescriptorLength, GetSecurityDescriptorOwner,
    GetSecurityDescriptorSacl, InitializeSecurityDescriptor, IsValidSecurityDescriptor,
    MakeAbsoluteSD, MakeSelfRelativeSD, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
    SetSecurityDescriptorGroup, SetSecurityDescriptorOwner, SetSecurityDescriptorSacl,
};

#[path = "advapi32/eventmore.rs"]
mod eventmore;
// @exports GetSiteSidFromToken
pub use self::eventmore::GetSiteSidFromToken;

#[path = "advapi32/eventlog.rs"]
mod eventlog;
// @exports BackupEventLogA BackupEventLogW OpenBackupEventLogA OpenBackupEventLogW
// @exports ClearEventLogA ClearEventLogW CloseEventLog DeregisterEventSource
// @exports ElfDeregisterEventSource ElfRegisterEventSourceW ElfReportEventW
// @exports GetEventLogInformation GetNumberOfEventLogRecords GetOldestEventLogRecord
// @exports NotifyChangeEventLog OpenEventLogA OpenEventLogW ReadEventLogA ReadEventLogW
// @exports RegisterEventSourceA RegisterEventSourceW ReportEventA ReportEventW
pub use self::eventlog::{
    BackupEventLogA, BackupEventLogW, OpenBackupEventLogA, OpenBackupEventLogW,
    ClearEventLogA, ClearEventLogW, CloseEventLog, DeregisterEventSource, ElfDeregisterEventSource,
    ElfRegisterEventSourceW, ElfReportEventW, GetEventLogInformation,
    GetNumberOfEventLogRecords, GetOldestEventLogRecord, NotifyChangeEventLog, OpenEventLogA,
    OpenEventLogW, ReadEventLogA, ReadEventLogW, RegisterEventSourceA, RegisterEventSourceW,
    ReportEventA, ReportEventW,
};

#[path = "advapi32/etw.rs"]
mod etw;
pub(crate) use self::etw::trace_mixed_dpi;
// @exports CloseTrace ControlTraceA ControlTraceW EnableTrace EnableTraceEx EnableTraceEx2
// @exports EnumerateTraceGuids EnumerateTraceGuidsEx EventActivityIdControl EventEnabled
// @exports EventProviderEnabled EventRegister EventSetInformation EventUnregister EventWriteEx
// @exports EventWriteString EventWriteTransfer FlushTraceA FlushTraceW OpenTraceA OpenTraceW
// @exports ProcessTrace QueryAllTracesA QueryAllTracesW QueryTraceA QueryTraceW StartTraceA
// @exports StartTraceW StopTraceA StopTraceW TraceSetInformation UpdateTraceA UpdateTraceW
pub use self::etw::{
    CloseTrace, ControlTraceA, ControlTraceW, EnableTrace, EnableTraceEx, EnableTraceEx2,
    EnumerateTraceGuids, EnumerateTraceGuidsEx, EventActivityIdControl, EventEnabled,
    EventProviderEnabled, EventRegister, EventSetInformation, EventUnregister, EventWriteEx,
    EventWriteString, EventWriteTransfer, FlushTraceA, FlushTraceW, OpenTraceA, OpenTraceW,
    ProcessTrace, QueryAllTracesA, QueryAllTracesW, QueryTraceA, QueryTraceW, StartTraceA,
    StartTraceW, StopTraceA, StopTraceW, TraceSetInformation, UpdateTraceA, UpdateTraceW,
};
pub(crate) use self::etw::{query_realtime_consumer, query_trace_processing_handle, trace_query_information};

// @exports CreateTraceInstanceId SetTraceCallback RemoveTraceCallback WmiEnumerateGuids WmiOpenBlock
// @exports WmiCloseBlock WmiQueryGuidInformation WmiMofEnumerateResourcesA WmiMofEnumerateResourcesW
// @exports WmiFreeBuffer WmiNotificationRegistrationA WmiNotificationRegistrationW
// @exports WmiDevInstToInstanceNameA WmiFileHandleToInstanceNameA WmiQueryAllDataA
// @exports WmiQuerySingleInstanceA WmiSetSingleInstanceA WmiSetSingleItemA WmiExecuteMethodA
// @exports WmiDevInstToInstanceNameW WmiFileHandleToInstanceNameW WmiQueryAllDataW
// @exports WmiQuerySingleInstanceW WmiSetSingleInstanceW WmiSetSingleItemW WmiExecuteMethodW
pub use self::etw::wmi::{
    CreateTraceInstanceId, RemoveTraceCallback, SetTraceCallback, WmiCloseBlock,
    WmiDevInstToInstanceNameA, WmiDevInstToInstanceNameW, WmiEnumerateGuids, WmiExecuteMethodA,
    WmiExecuteMethodW, WmiFileHandleToInstanceNameA, WmiFileHandleToInstanceNameW, WmiFreeBuffer,
    WmiMofEnumerateResourcesA, WmiMofEnumerateResourcesW, WmiNotificationRegistrationA,
    WmiNotificationRegistrationW, WmiOpenBlock, WmiQueryAllDataA, WmiQueryAllDataW,
    WmiQueryGuidInformation, WmiQuerySingleInstanceA, WmiQuerySingleInstanceW,
    WmiSetSingleInstanceA, WmiSetSingleInstanceW, WmiSetSingleItemA, WmiSetSingleItemW,
};

// @exports GetTraceEnableFlags GetTraceEnableLevel GetTraceLoggerHandle RegisterTraceGuidsA
// @exports TraceEvent TraceEventInstance TraceMessage TraceMessageVa
pub use self::etw::classic::{
    GetTraceEnableFlags, GetTraceEnableLevel, GetTraceLoggerHandle, RegisterTraceGuidsA,
    TraceEvent, TraceEventInstance, TraceMessage, TraceMessageVa,
};
pub(crate) use self::etw::classic::{
    classic_register, classic_register_host, classic_unregister, classic_unregister_guest,
    trace_classic_header, ClassicLogger, EnablePolicy,
};

#[path = "advapi32/sddl.rs"]
mod sddl;
pub use self::sddl::{
    ConvertSDToStringSDRootDomainW, ConvertStringSDToSDDomainA, ConvertStringSDToSDDomainW,
    ConvertStringSDToSDRootDomainW,
};
// @exports ConvertSecurityDescriptorToStringSecurityDescriptorA
// @exports ConvertSecurityDescriptorToStringSecurityDescriptorW
// @exports ConvertStringSecurityDescriptorToSecurityDescriptorA
// @exports ConvertStringSecurityDescriptorToSecurityDescriptorW
pub use self::sddl::{
    ConvertSecurityDescriptorToStringSecurityDescriptorA,
    ConvertSecurityDescriptorToStringSecurityDescriptorW,
    ConvertStringSecurityDescriptorToSecurityDescriptorA,
    ConvertStringSecurityDescriptorToSecurityDescriptorW,
};

#[path = "advapi32/hardware.rs"]
mod hardware;
pub(crate) use self::hardware::{current_hw_profile_id, hardware_profile_name};
// @exports GetCurrentHwProfileA GetCurrentHwProfileW
pub use self::hardware::{
    GetCurrentHwProfileA, GetCurrentHwProfileW,
};

#[path = "advapi32/service_query.rs"]
mod service_query;
// @exports EnumDependentServicesA EnumDependentServicesW EnumServiceGroupA EnumServiceGroupW
// @exports EnumServicesStatusA EnumServicesStatusExA
// @exports EnumServicesStatusExW EnumServicesStatusW GetServiceDisplayNameA GetServiceDisplayNameW
// @exports GetServiceKeyNameA GetServiceKeyNameW QueryServiceConfig2A QueryServiceConfig2W
// @exports QueryServiceConfigA QueryServiceConfigW LockServiceDatabase UnlockServiceDatabase
// @exports QueryServiceLockStatusA QueryServiceLockStatusW
pub use self::service_query::{
    EnumDependentServicesA, EnumDependentServicesW, EnumServiceGroupA, EnumServiceGroupW,
    EnumServicesStatusA, EnumServicesStatusExA, EnumServicesStatusExW, EnumServicesStatusW,
    GetServiceDisplayNameA, GetServiceDisplayNameW, GetServiceKeyNameA, GetServiceKeyNameW,
    LockServiceDatabase, QueryServiceConfig2A, QueryServiceConfig2W, QueryServiceConfigA,
    QueryServiceConfigW, QueryServiceLockStatusA, QueryServiceLockStatusW, UnlockServiceDatabase,
};
pub(crate) use self::service_notify::{
    subscribe_change as subscribe_service_change_notifications,
    unsubscribe_change as unsubscribe_service_change_notifications,
};

#[path = "advapi32/policy.rs"]
mod policy;
// @exports LsaICLookupNames LsaICLookupSids
pub use crate::misc::sechost::{LsaICLookupNames, LsaICLookupSids};
// @exports LsaCreateAccount LsaAddPrivilegesToAccount LsaRemovePrivilegesFromAccount LsaSetSystemAccessAccount
// @exports LsaCreateSecret LsaDelete LsaOpenSecret LsaQuerySecret
// @exports LsaCreateTrustedDomain LsaOpenTrustedDomain LsaQueryInfoTrustedDomain LsaSetInformationTrustedDomain
// @exports LsaClose LsaEnumeratePrivileges LsaFreeMemory LsaLookupNames LsaLookupNames2
// @exports LsaLookupPrivilegeDisplayName
// @exports LsaLookupPrivilegeName LsaLookupSids LsaOpenPolicy
// @exports LsaRegisterPolicyChangeNotification LsaUnregisterPolicyChangeNotification LsaGetUserName
// @exports LsaQueryInformationPolicy LsaSetInformationPolicy LsaEnumerateAccountRights
// @exports LsaEnumerateAccountsWithUserRight LsaEnumerateAccounts LsaEnumerateTrustedDomains
// @exports LsaOpenAccount LsaGetSystemAccessAccount LsaEnumeratePrivilegesOfAccount
// @exports LsaEnumerateTrustedDomainsEx LsaAddAccountRights LsaRemoveAccountRights
// @exports LsaRetrievePrivateData LsaStorePrivateData LsaSetSecret LsaQueryTrustedDomainInfo
// @exports LsaQueryTrustedDomainInfoByName LsaOpenTrustedDomainByName LsaSetTrustedDomainInformation
// @exports LsaSetTrustedDomainInfoByName LsaDeleteTrustedDomain LsaCreateTrustedDomainEx
pub use self::policy::*;

#[path = "advapi32/private_object.rs"]
pub(crate) mod private_object;
// @exports ConvertToAutoInheritPrivateObjectSecurity CreatePrivateObjectSecurity
// @exports CreatePrivateObjectSecurityEx CreatePrivateObjectSecurityWithMultipleInheritance
// @exports DestroyPrivateObjectSecurity SetPrivateObjectSecurity SetPrivateObjectSecurityEx
pub use self::private_object::{
    ConvertToAutoInheritPrivateObjectSecurity, CreatePrivateObjectSecurity,
    CreatePrivateObjectSecurityEx, CreatePrivateObjectSecurityWithMultipleInheritance,
    DestroyPrivateObjectSecurity, SetPrivateObjectSecurity, SetPrivateObjectSecurityEx,
};

#[path = "advapi32/access.rs"]
mod access;
pub(crate) use self::access::{access_check, labeled_user_object_check, privilege_check, user_object_check};
// @exports AccessCheck AccessCheckByType
pub use self::access::{
    AccessCheck, AccessCheckByType,
};

#[path = "advapi32/encryption_status.rs"]
mod encryption_status;
// @exports FileEncryptionStatusA FileEncryptionStatusW
pub use self::encryption_status::{
    FileEncryptionStatusA, FileEncryptionStatusW,
};

#[path = "advapi32/service_more.rs"]
mod service_more;
// @exports WaitServiceState NotifyServiceStatusChange I_QueryTagInformation
pub use self::service_more::{I_QueryTagInformation, NotifyServiceStatusChange, WaitServiceState};

#[path = "advapi32/service_notify.rs"]
mod service_notify;
// @exports NotifyServiceStatusChangeW
pub use self::service_notify::{
    NotifyServiceStatusChangeW,
};

// Wine 12 dlls/advapi32/advapi32.spec forwards only these spellings to
// the providers below. Share their Win64 entry points and registration
// state, including classic trace handles created through NTDLL.
// @exports EventWrite RegisterTraceGuidsW UnregisterTraceGuids
pub use crate::ntdll::{
    EtwEventWrite as EventWrite, EtwRegisterTraceGuidsW as RegisterTraceGuidsW,
    EtwUnregisterTraceGuids as UnregisterTraceGuids,
};
// @exports SystemFunction003 SystemFunction006 SystemFunction007 SystemFunction008 SystemFunction009
pub use crate::misc::cryptbase::SystemFunction003;
pub use crate::misc::cryptsp::{SystemFunction006, SystemFunction007, SystemFunction008, SystemFunction009};

pub static EXPORTS: &[crate::Export] = include!(concat!(env!("OUT_DIR"), "/advapi32_exports.rs"));

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_NOT_FOUND: u32 = 1168;
const ERROR_NOT_ALL_ASSIGNED: u32 = 1300;
const ERROR_NO_SUCH_PRIVILEGE: u32 = 1313;

fn err<T>(e: u32, v: T) -> T {
    crate::teb::set_last_error(e);
    v
}

// Wine 12.0-rc2 imports the first entry from kernelbase and forwards the
// second to kernel32. All three DLLs read the guest registry's same DST data.
// @exports EnumDynamicTimeZoneInformation GetDynamicTimeZoneInformationEffectiveYears
pub use crate::misc::kernelbase::EnumDynamicTimeZoneInformation;
pub use crate::kernel32::time::GetDynamicTimeZoneInformationEffectiveYears;

/// The Win32 wrapper widens the native BOOLEAN result to BOOL.
pub unsafe extern "win64" fn IsTextUnicode(data: *const c_void, bytes: i32, tests: *mut i32) -> BOOL {
    crate::ntdll::RtlIsTextUnicode(data, bytes, tests) as BOOL
}

// -------------------------------------------------------------- registry

const HKEY_CLASSES_ROOT: usize = 0x8000_0000;
const HKEY_CURRENT_CONFIG: usize = 0x8000_0005;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_DATATYPE_MISMATCH: u32 = 1629;
const ERROR_UNSUPPORTED_TYPE: u32 = 1630;
const REG_CREATED_NEW_KEY: u32 = 1;
const REG_OPENED_EXISTING_KEY: u32 = 2;
const REG_NONE: u32 = 0;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;
const REG_QWORD: u32 = 11;

const RRF_RT_REG_NONE: u32 = 0x0000_0001;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;
const RRF_RT_REG_BINARY: u32 = 0x0000_0008;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
const RRF_RT_REG_MULTI_SZ: u32 = 0x0000_0020;
const RRF_RT_REG_QWORD: u32 = 0x0000_0040;
const RRF_RT_DWORD: u32 = RRF_RT_REG_BINARY | RRF_RT_REG_DWORD;
const RRF_RT_QWORD: u32 = RRF_RT_REG_BINARY | RRF_RT_REG_QWORD;
const RRF_RT_ANY: u32 = 0x0000_FFFF;
const RRF_SUBKEY_WOW6464KEY: u32 = 0x0001_0000;
const RRF_SUBKEY_WOW6432KEY: u32 = 0x0002_0000;
const RRF_NOEXPAND: u32 = 0x1000_0000;
const RRF_ZEROONFAILURE: u32 = 0x2000_0000;

// All open handles to one registry key share its live path. Deleting an
// entry retires that identity, so re-creating the same path cannot revive
// stale handles held by a registry stream or by another guest thread.
type RegPath = std::sync::RwLock<Option<String>>;

struct RegKey {
    path: Arc<RegPath>,
    access: u32,
    // NtNotifyChangeKey binds its filter at first successful registration.
    // A signaled event is one-shot, while this filter survives rearming.
    native_filter: std::sync::OnceLock<(bool, u32)>,
}

const ERROR_KEY_DELETED: u32 = 1018;
const ERROR_CHILD_MUST_BE_VOLATILE: u32 = 1021;

impl handles::KObject for RegKey {
    fn type_name(&self) -> &'static str {
        "RegKey"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[derive(Clone)]
struct RegValue {
    name: String,
    ty: u32,
    data: Vec<u8>,
}

fn read_sysctl_string(name: &std::ffi::CStr) -> Option<String> {
    let mut len: libc::size_t = 0;
    if unsafe { libc::sysctlbyname(name.as_ptr(), std::ptr::null_mut(), &mut len, std::ptr::null_mut(), 0) } != 0
        || len == 0
    {
        return None;
    }
    let mut buf = vec![0u8; len];
    if unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    let end = buf[..len].iter().position(|&b| b == 0).unwrap_or(len);
    let s = String::from_utf8_lossy(&buf[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

const REG_NOTIFY_CHANGE_NAME: u32 = 0x0000_0001;
const REG_NOTIFY_CHANGE_ATTRIBUTES: u32 = 0x0000_0002;
const REG_NOTIFY_CHANGE_LAST_SET: u32 = 0x0000_0004;
const REG_NOTIFY_CHANGE_SECURITY: u32 = 0x0000_0008;
const REG_NOTIFY_THREAD_AGNOSTIC: u32 = 0x1000_0000;

struct RegWatcher {
    // A single NT request may also watch one key in a different hive.
    // Either branch retires the whole registration exactly once.
    secondary: Option<String>,
    // Present only when the subordinate is supplied as a direct open
    // key (RootDirectory and empty name), not its temporary lookup handle.
    secondary_handle: Option<usize>,
    key_handle: usize,
    path: String,
    watch_subtree: bool,
    filter: u32,
    event: Arc<handles::Event>,
}

struct Registry {
    keys: std::collections::BTreeMap<String, std::collections::BTreeMap<String, RegValue>>,
    /// Original-case leaf key name keyed by lowercased full registry path.
    key_names: std::collections::BTreeMap<String, String>,
    metadata: std::collections::BTreeMap<String, registry_info::Metadata>,
    watchers: Vec<RegWatcher>,
    open_paths: std::collections::BTreeMap<String, std::sync::Weak<RegPath>>,
}

fn path_matches_watch(watch_path: &str, watch_subtree: bool, changed_path: &str) -> bool {
    if changed_path == watch_path {
        return true;
    }
    if watch_subtree {
        if let Some(rest) = changed_path.strip_prefix(watch_path) {
            return rest.starts_with('\\');
        }
    }
    false
}

fn parent_reg_path(path: &str) -> Option<&str> {
    path.rsplit_once('\\').map(|(p, _)| p)
}

fn signal_reg_events(events: Vec<Arc<handles::Event>>) {
    for ev in events {
        ev.set();
    }
}

impl Registry {
    fn open_key(&mut self, name: &str, access: u32) -> Arc<RegKey> {
        let slot = self.open_paths.entry(name.to_owned()).or_default();
        let path = slot.upgrade().unwrap_or_else(|| {
            let path = Arc::new(RegPath::new(Some(name.to_owned())));
            *slot = Arc::downgrade(&path);
            path
        });
        Arc::new(RegKey { path, access, native_filter: Default::default() })
    }

    fn retire_key(&mut self, name: &str) {
        if let Some(path) = self.open_paths.remove(name).and_then(|weak| weak.upgrade()) {
            *path.write().unwrap() = None;
        }
    }

    fn take_triggered(&mut self, changed_paths: &[&str], mask: u32) -> Vec<Arc<handles::Event>> {
        let mut fired = crate::misc::userenv::policy_events(changed_paths);
        let mut i = 0;
        while i < self.watchers.len() {
            let w = &self.watchers[i];
            let matched = (w.filter & mask) != 0
                && changed_paths
                    .iter()
                    .any(|p| {
                        path_matches_watch(&w.path, w.watch_subtree, p)
                            || w.secondary.as_ref().is_some_and(|other| {
                                path_matches_watch(other, w.watch_subtree, p)
                            })
                    });
            if matched {
                fired.push(self.watchers.swap_remove(i).event);
            } else {
                i += 1;
            }
        }
        fired
    }

    // Retired identities cannot receive future notifications. Complete
    // pending requests before a new key can occupy the same path.
    fn take_retired_watches(&mut self, events: &mut Vec<Arc<handles::Event>>) {
        let mut i = 0;
        while i < self.watchers.len() {
            let watch = &self.watchers[i];
            if !self.keys.contains_key(&watch.path)
                || watch.secondary.as_ref().is_some_and(|k| !self.keys.contains_key(k))
            {
                events.push(self.watchers.swap_remove(i).event);
            } else {
                i += 1;
            }
        }
    }

    fn take_key_closed(&mut self, key_handle: usize) -> Vec<Arc<handles::Event>> {
        let mut fired = Vec::new();
        let mut i = 0;
        while i < self.watchers.len() {
            let watch = &self.watchers[i];
            if watch.key_handle == key_handle || watch.secondary_handle == Some(key_handle) {
                fired.push(self.watchers.swap_remove(i).event);
            } else {
                i += 1;
            }
        }
        fired
    }

    fn new() -> Self {
        let mut keys = std::collections::BTreeMap::new();
        for root in ["hkcr", "hkcu", "hklm", "hku", "hkpd", "hkcc"] {
            keys.insert(root.to_string(), std::collections::BTreeMap::new());
        }
        let mut reg = Self {
            keys,
            key_names: std::collections::BTreeMap::new(),
            metadata: std::collections::BTreeMap::new(),
            watchers: Vec::new(),
            open_paths: std::collections::BTreeMap::new(),
        };
        // Wine 12.0-rc2 dlls/msi/msiserver.idl, coclass MsiInstaller.
        // The built-in COM class has a single unversioned ProgID.
        reg.seed_sz(
            r"HKCR\WindowsInstaller.Installer\CLSID",
            "",
            "{000C1090-0000-0000-C000-000000000046}",
        );
        reg.seed_sz(
            r"HKCR\CLSID\{000C1090-0000-0000-C000-000000000046}\ProgID",
            "",
            "WindowsInstaller.Installer",
        );
        // Pre-populate standard .NET Framework 4.8 & .NET 8.0 keys so games, launchers,
        // and installers checking for .NET prerequisites succeed automatically.
        for sub in [
            "hklm\\software\\microsoft\\net framework setup\\ndp\\v4\\full",
            "hklm\\software\\microsoft\\net framework setup\\ndp\\v4\\client",
            "hklm\\software\\wow6432node\\microsoft\\net framework setup\\ndp\\v4\\full",
            "hklm\\software\\wow6432node\\microsoft\\net framework setup\\ndp\\v4\\client",
        ] {
            reg.seed_dword(sub, "Install", 1);
            reg.seed_dword(sub, "Release", 528040); // .NET Framework 4.8
            reg.seed_sz(sub, "Version", "4.8.04084");
            reg.seed_sz(
                sub,
                "InstallPath",
                "C:\\Windows\\Microsoft.NET\\Framework64\\v4.0.30319\\",
            );
        }
        reg.seed_sz(
            "hklm\\software\\microsoft\\.netframework",
            "InstallRoot",
            "C:\\Windows\\Microsoft.NET\\Framework64\\",
        );
        reg.seed_sz(
            "hklm\\software\\dotnet\\setup\\installedversions\\x64",
            "InstallLocation",
            "C:\\Program Files\\dotnet\\",
        );
        reg.seed_dword(
            "hklm\\software\\dotnet\\setup\\installedversions\\x64\\sharedhost",
            "Version",
            1,
        );
        // Pre-populate Valve Steam ActiveProcess & SteamPath keys so Steamworks SDK
        // and DRM-free / Steam-stub games detect an active, logged-in Steam client.
        reg.seed_dword("hkcu\\software\\valve\\steam\\activeprocess", "pid", 4242);
        reg.seed_dword(
            "hkcu\\software\\valve\\steam\\activeprocess",
            "ActiveUser",
            0x0000_001A,
        );
        reg.seed_dword(
            "hkcu\\software\\valve\\steam\\activeprocess",
            "Universe",
            1,
        );
        reg.seed_sz(
            "hkcu\\software\\valve\\steam\\activeprocess",
            "SteamClientDll64",
            "C:\\Program Files (x86)\\Steam\\steamclient64.dll",
        );
        reg.seed_sz(
            "hkcu\\software\\valve\\steam",
            "SteamPath",
            "C:/Program Files (x86)/Steam",
        );
        reg.seed_sz(
            "hkcu\\software\\valve\\steam",
            "SteamExe",
            "C:/Program Files (x86)/Steam/steam.exe",
        );
        // Visual C++ 2015-2022 Redistributable (14.40) keys checked by Unreal/Capcom/EA launchers
        for vc_sub in [
            "hklm\\software\\microsoft\\visualstudio\\14.0\\vc\\runtimes\\x64",
            "hklm\\software\\wow6432node\\microsoft\\visualstudio\\14.0\\vc\\runtimes\\x64",
        ] {
            reg.seed_dword(vc_sub, "Installed", 1);
            reg.seed_dword(vc_sub, "Major", 14);
            reg.seed_dword(vc_sub, "Minor", 40);
            reg.seed_dword(vc_sub, "Bld", 33810);
        }
        reg.seed_sz(
            "hklm\\software\\dotnet\\setup\\installedversions\\x64\\sharedhost",
            "Path",
            "C:\\Program Files\\dotnet\\",
        );
        // DirectX End-User Runtime (June 2010) keys checked by Steam installscript.vdf & launchers
        for dx_sub in [
            "hklm\\software\\microsoft\\directx",
            "hklm\\software\\wow6432node\\microsoft\\directx",
        ] {
            reg.seed_sz(dx_sub, "Version", "4.09.00.0904");
            reg.seed_dword(dx_sub, "Installed", 1);
        }
        // Standard Windows 10 22H2 OS version, Cryptography, BIOS, and CPU hardware keys
        // queried by games, telemetry libraries, and launchers.
        let win_nt = "hklm\\software\\microsoft\\windows nt\\currentversion";
        reg.seed_sz(win_nt, "ProductName", "Windows 10 Pro");
        reg.seed_sz(win_nt, "EditionID", "Professional");
        reg.seed_sz(win_nt, "CurrentVersion", "6.3");
        reg.seed_dword(win_nt, "CurrentMajorVersionNumber", 10);
        reg.seed_dword(win_nt, "CurrentMinorVersionNumber", 0);
        reg.seed_sz(win_nt, "CurrentBuild", "19045");
        reg.seed_sz(win_nt, "CurrentBuildNumber", "19045");
        reg.seed_dword(win_nt, "UBR", 5011);
        reg.seed_sz(win_nt, "DisplayVersion", "22H2");
        reg.seed_sz(win_nt, "ReleaseId", "2009");
        reg.seed_sz(win_nt, "InstallationType", "Client");
        reg.seed_sz(win_nt, "SystemRoot", "C:\\Windows");
        reg.seed_sz(win_nt, "PathName", "C:\\Windows");
        reg.seed_sz(win_nt, "RegisteredOwner", "Player");

        reg.seed_sz(
            "hklm\\software\\microsoft\\cryptography",
            "MachineGuid",
            "7a2f1e04-8b5c-4d3a-9e12-6f4b8c2a1d90",
        );

        let hw_model = read_sysctl_string(c"hw.model").unwrap_or_else(|| "Apple Silicon".to_string());
        let cpu_brand = read_sysctl_string(c"machdep.cpu.brand_string")
            .unwrap_or_else(|| "Apple Silicon M-Series".to_string());

        let bios = "hklm\\hardware\\description\\system\\bios";
        reg.seed_sz(bios, "BIOSVendor", "Apple Inc.");
        reg.seed_sz(bios, "BIOSVersion", "1.0");
        reg.seed_sz(bios, "BIOSReleaseDate", "01/01/2024");
        reg.seed_sz(bios, "SystemManufacturer", "Apple Inc.");
        reg.seed_sz(bios, "SystemProductName", &hw_model);
        reg.seed_sz(bios, "SystemFamily", "Mac");
        reg.seed_sz(bios, "BaseBoardManufacturer", "Apple Inc.");
        reg.seed_sz(bios, "BaseBoardProduct", &hw_model);
        reg.seed_dword(bios, "EnclosureType", 3); // SMBIOS Desktop

        let ncpu = crate::process::num_cpus().max(1);
        for idx in 0..ncpu {
            let cpu_key = format!("hklm\\hardware\\description\\system\\centralprocessor\\{idx}");
            reg.seed_sz(&cpu_key, "ProcessorNameString", &cpu_brand);
            reg.seed_sz(&cpu_key, "VendorIdentifier", "GenuineIntel");
            reg.seed_sz(&cpu_key, "Identifier", "Intel64 Family 6 Model 142 Stepping 10");
            reg.seed_dword(&cpu_key, "~MHz", 3200);
            reg.seed_dword(&cpu_key, "FeatureSet", 0x3F3F_FFFF);
            reg.seed_binary(&cpu_key, "Update Revision", &[0, 0, 0, 0, 1, 0, 0, 0]);
        }

        let appmodel = "hklm\\software\\microsoft\\windows\\currentversion\\appmodelunlock";
        reg.seed_dword(appmodel, "AllowDevelopmentWithoutDevLicense", 0);
        reg.seed_dword(appmodel, "AllowAllTrustedApps", 1);

        // Standard Windows Display Adapter class registry key queried by games,
        // DXDiag/WMI-style hardware probes, and driver-version gates.
        let (gpu_name, gpu_dev_id, gpu_vram) = match crate::d3d12::mtl::device() {
            Some(d) => (d.name.as_str(), d.pci_device_id(), d.reported_vram()),
            None => ("Apple Silicon GPU", 0xc140, 8u64 << 30),
        };
        let matching_dev_id = format!(
            "pci\\ven_{:04x}&dev_{:04x}",
            crate::dxgi::adapter::reported_vendor_id(),
            gpu_dev_id
        );
        let disp_class = "hklm\\system\\currentcontrolset\\control\\class\\{4d36e968-e325-11ce-bfc1-08002be10318}";
        // Class metadata from Wine 12.0-rc2 loader/wine.inf.in [ControlClass],
        // Copyright 2004 Chris Morgan, Brian Vincent, Alexandre Julliard
        // (LGPL-2.1-or-later). A class registration creates no device.
        reg.seed_sz(disp_class, "Class", "Display");
        reg.seed_sz(disp_class, "", "Display adapters");
        // CM_CRP_DEVTYPE, Wine 12 dlls/cfgmgr32/tests/cfgmgr32.c.
        reg.seed_dword(disp_class, "DevType", 0x23); // FILE_DEVICE_VIDEO
        let hid_class = r"hklm\system\currentcontrolset\control\class\{745a17a0-74d3-11d0-b6fe-00a0c90f57da}";
        reg.seed_sz(hid_class, "Class", "HIDClass");
        reg.seed_sz(hid_class, "", "Human Interface Devices");
        let disp_adapter = format!("{disp_class}\\0000");
        reg.seed_sz(&disp_adapter, "DriverVersion", crate::dxgi::adapter::reported_driver_version_str());
        reg.seed_sz(&disp_adapter, "DriverDate", crate::dxgi::adapter::UMD_DRIVER_DATE_STR);
        // Windows FILETIME for 2026-11-01 00:00:00 UTC (matches DriverDate "11-01-2026").
        reg.seed_binary(&disp_adapter, "DriverDateData", &134_379_648_000_000_000u64.to_le_bytes());
        reg.seed_sz(&disp_adapter, "DriverDesc", gpu_name);
        reg.seed_sz(&disp_adapter, "ProviderName", crate::dxgi::adapter::reported_vendor_name());
        reg.seed_sz(&disp_adapter, "MatchingDeviceId", &matching_dev_id);
        reg.seed_sz(&disp_adapter, "HardwareInformation.AdapterString", gpu_name);
        reg.seed_sz(&disp_adapter, "HardwareInformation.ChipType", gpu_name);
        reg.seed_qword(&disp_adapter, "HardwareInformation.qwMemorySize", gpu_vram);
        reg.seed_dword(
            &disp_adapter,
            "HardwareInformation.MemorySize",
            gpu_vram.min(u32::MAX as u64) as u32,
        );

        // Standard Windows US-English keyboard layout key (`00000409`) queried by
        // input libraries mapping HKL -> keyboard layout DLL / display name.
        let kbd_us = "hklm\\system\\currentcontrolset\\control\\keyboard layouts\\00000409";
        reg.seed_sz(kbd_us, "Layout File", "KBDUS.DLL");
        reg.seed_sz(kbd_us, "Layout Text", "US");
        reg.seed_sz(kbd_us, "Layout Display Name", "US");

        // Seed the same guest-visible time zone data used by the time APIs.
        // Explicit application overrides are loaded afterwards.
        crate::kernel32::time::for_each_zone_value(|path, name, ty, data| {
            let key = path.to_ascii_lowercase();
            if !reg.keys.contains_key(&key) {
                reg.ensure_hierarchy(path);
            }
            reg.keys.entry(key).or_default().insert(
                name.to_ascii_lowercase(),
                RegValue { name: name.to_owned(), ty, data: data.to_vec() },
            );
        });

        // Load the registry manifest generated from installscript.vdf.
        reg.load_external_tsv();
        reg
    }

    fn load_external_tsv(&mut self) {
        let candidates = [
            std::env::var_os("PORT_REGISTRY_TSV"),
            std::env::var_os("AW2_REGISTRY_TSV"),
            Some("steam_registry.tsv".into()),
        ];
        for path in candidates.into_iter().flatten() {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() < 4 || cols[0].eq_ignore_ascii_case("key_path") {
                    continue;
                }
                let key_path = cols[0].trim().replace('/', "\\").to_ascii_lowercase();
                let val_name = cols[1].trim();
                let val_type = cols[2].trim().to_ascii_uppercase();
                let val_data = cols[3].trim();
                if val_type == "REG_DWORD" || val_type == "DWORD" {
                    let parsed = if let Some(hex) = val_data.strip_prefix("0x") {
                        u32::from_str_radix(hex, 16).unwrap_or(0)
                    } else {
                        val_data.parse::<u32>().unwrap_or(0)
                    };
                    self.seed_dword(&key_path, val_name, parsed);
                } else {
                    self.seed_sz(&key_path, val_name, val_data);
                }
            }
            break;
        }
    }

    fn ensure_hierarchy(&mut self, path: &str) {
        let mut cur = String::new();
        for seg in path.split('\\').filter(|s| !s.is_empty()) {
            if !cur.is_empty() {
                cur.push('\\');
            }
            cur.push_str(&seg.to_ascii_lowercase());
            self.keys.entry(cur.clone()).or_default();
            self.key_names.entry(cur.clone()).or_insert_with(|| seg.to_string());
        }
    }

    fn seed_dword(&mut self, key_path: &str, name: &str, val: u32) {
        self.ensure_hierarchy(key_path);
        let vals = self.keys.entry(key_path.to_ascii_lowercase()).or_default();
        vals.insert(
            name.to_ascii_lowercase(),
            RegValue {
                name: name.to_string(),
                ty: REG_DWORD,
                data: val.to_le_bytes().to_vec(),
            },
        );
    }

    fn seed_qword(&mut self, key_path: &str, name: &str, val: u64) {
        self.ensure_hierarchy(key_path);
        let vals = self.keys.entry(key_path.to_ascii_lowercase()).or_default();
        vals.insert(
            name.to_ascii_lowercase(),
            RegValue {
                name: name.to_string(),
                ty: REG_QWORD,
                data: val.to_le_bytes().to_vec(),
            },
        );
    }

    fn seed_sz(&mut self, key_path: &str, name: &str, val: &str) {
        self.ensure_hierarchy(key_path);
        let wide = crate::strings::to_wide_z(val);
        let bytes: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();
        let vals = self.keys.entry(key_path.to_ascii_lowercase()).or_default();
        vals.insert(
            name.to_ascii_lowercase(),
            RegValue {
                name: name.to_string(),
                ty: REG_SZ,
                data: bytes,
            },
        );
    }

    fn seed_binary(&mut self, key_path: &str, name: &str, data: &[u8]) {
        self.ensure_hierarchy(key_path);
        let vals = self.keys.entry(key_path.to_ascii_lowercase()).or_default();
        vals.insert(
            name.to_ascii_lowercase(),
            RegValue {
                name: name.to_string(),
                ty: 3, // REG_BINARY
                data: data.to_vec(),
            },
        );
    }
}

fn registry() -> &'static std::sync::Mutex<Registry> {
    static REG: std::sync::OnceLock<std::sync::Mutex<Registry>> = std::sync::OnceLock::new();
    REG.get_or_init(|| std::sync::Mutex::new(Registry::new()))
}

fn predefined_name(h: HANDLE) -> Option<&'static str> {
    let v = h as usize;
    // HKEYs are either zero-extended or sign-extended 32-bit values in 0x8000_0000..=0x8000_0005.
    let lo = v as u32 as usize;
    let hi = v >> 32;
    if !(hi == 0 || hi == 0xFFFF_FFFF) || !(HKEY_CLASSES_ROOT..=HKEY_CURRENT_CONFIG).contains(&lo) {
        return None;
    }
    Some(["HKCR", "HKCU", "HKLM", "HKU", "HKPD", "HKCC"][lo - HKEY_CLASSES_ROOT])
}

fn resolve_key_path(h: HANDLE) -> Result<String, u32> {
    resolve_key_with_access(h, 0)
}

// Open handles retain their requested access. Predefined roots, GENERIC_ALL
// and MAXIMUM_ALLOWED are unrestricted in this process-local registry.
fn resolve_key_with_access(h: HANDLE, required: u32) -> Result<String, u32> {
    let key = if let Some(root) = predefined_name(h) {
        match registry_extra::overridden_key(h) {
            Some(key) => key,
            None => return Ok(root.to_ascii_lowercase()),
        }
    } else {
        handles::get_as::<RegKey>(h).ok_or(ERROR_INVALID_HANDLE)?
    };
    let path = key.path.read().unwrap().clone().ok_or(ERROR_KEY_DELETED)?;
    let mut access = key.access;
    if access & (0x1000_0000 | 0x0200_0000) != 0 {
        access |= 0x000f_003f;
    }
    if access & (0x8000_0000 | 0x2000_0000) != 0 {
        access |= 0x0002_0019; // GENERIC_READ and GENERIC_EXECUTE map to KEY_READ.
    }
    if access & 0x4000_0000 != 0 {
        access |= 0x0002_0006; // GENERIC_WRITE maps to KEY_WRITE.
    }
    if access & required != required {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(path)
}

/// Unlike RegGetKeySecurity, preserve the distinction between an unconfigured
/// key and a stored descriptor that happens to look like the default.
pub(crate) fn registry_key_security(h: HANDLE) -> Result<Option<Vec<u8>>, u32> {
    let reg = registry().lock().unwrap();
    let name = resolve_key_with_access(h, 0x0002_0000)?; // READ_CONTROL
    if !reg.keys.contains_key(&name) {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    Ok(reg.metadata.get(&name)
        .and_then(|m| m.security.as_ref())
        .map(|sd| sd.selected(7))) // owner, primary group and DACL
}

/// A policy is tied to the live key, even when a replacement at the same
/// path has byte-for-byte identical security.
pub(crate) struct RegistrySecuritySnapshot {
    key: Arc<RegPath>,
    pub(crate) descriptor: Vec<u8>,
}

impl PartialEq for RegistrySecuritySnapshot {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.key, &other.key) && self.descriptor == other.descriptor
    }
}

/// Read machine policy under a single registry lock. A caller denied access
/// to the key must still be subject to its DACL, not a weaker parent policy.
pub(crate) fn machine_security_snapshot(paths: &[String]) -> Option<RegistrySecuritySnapshot> {
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    // Policy belongs to the machine hive, independent of the caller's
    // RegOverridePredefKey mapping. Registry metadata uses lowercase roots.
    let root = predefined_name(configured_hive(true))?.to_ascii_lowercase();
    for path in paths {
        let name = join_reg_path(&root, path);
        if let Some(sd) = reg.metadata.get(&name).and_then(|m| m.security.as_ref()) {
            let descriptor = sd.selected(7);
            let key = Arc::clone(&reg.open_key(&name, 0).path);
            return Some(RegistrySecuritySnapshot { key, descriptor });
        }
    }
    None
}

fn join_reg_path(base: &str, sub: &str) -> String {
    let mut out = base.to_string();
    for seg in sub.split(['\\', '/']).filter(|s| !s.is_empty()) {
        if !out.is_empty() {
            out.push('\\');
        }
        out.push_str(&seg.to_ascii_lowercase());
    }
    out
}

fn key_desc(h: HANDLE) -> String {
    if let Some(root) = predefined_name(h) {
        return root.to_string();
    }
    if let Some(k) = handles::get_as::<RegKey>(h) {
        return k.path.read().unwrap().clone().unwrap_or_else(|| "<deleted>".to_owned());
    }
    format!("{h:p}")
}

pub unsafe extern "win64" fn RegOpenKeyExW(key: HANDLE, sub: LPCWSTR, _opts: u32, sam: u32, out: *mut HANDLE) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let base = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let sub_str = crate::strings::from_wide_opt(sub).unwrap_or_default();
    if sub_str.is_empty() && predefined_name(key).is_some() {
        std::ptr::write_unaligned(out, key);
        return ERROR_SUCCESS;
    }
    let full = join_reg_path(&base, &sub_str);
    let mut reg = registry().lock().unwrap();
    if reg.keys.contains_key(&full) {
        let opened = reg.open_key(&full, sam);
        drop(reg);
        std::ptr::write_unaligned(out, handles::insert(opened));
        return ERROR_SUCCESS;
    }
    log::debug!("RegOpenKeyExW({}\\{sub_str}) -> ERROR_FILE_NOT_FOUND", key_desc(key));
    ERROR_FILE_NOT_FOUND
}

pub unsafe extern "win64" fn RegOpenKeyExA(key: HANDLE, sub: LPCSTR, opts: u32, sam: u32, out: *mut HANDLE) -> u32 {
    let w = crate::strings::from_ansi_opt(sub).map(|s| crate::strings::to_wide_z(&s));
    RegOpenKeyExW(key, w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), opts, sam, out)
}

pub unsafe extern "win64" fn RegCreateKeyExW(key: HANDLE, sub: LPCWSTR, _r: u32, class: LPWSTR, opts: u32, sam: u32, _sa: *mut c_void, out: *mut HANDLE, disp: *mut u32) -> u32 {
    create_registry_key(key, sub, class, Some(opts & 1 != 0), sam, out, disp)
}

// Guest convenience APIs without a persistence option may create descendants
// inside a volatile registry tree. Inherit the immediate parent's lifetime
// under the same lock as creation, without relaxing explicit Ex or NT calls.
pub(crate) unsafe fn registry_create_inheriting(key: HANDLE, sub: LPCWSTR, sam: u32, out: *mut HANDLE) -> u32 {
    registry_create_inheriting_with_disposition(key, sub, sam, out, std::ptr::null_mut())
}

// The installer journal must learn whether it owns a new key atomically.
// A separate open probe could race creation and cause rollback to remove
// a pre-existing key.
pub(crate) unsafe fn registry_create_inheriting_with_disposition(
    key: HANDLE, sub: LPCWSTR, sam: u32, out: *mut HANDLE, disp: *mut u32,
) -> u32 {
    create_registry_key(key, sub, std::ptr::null_mut(), None, sam, out, disp)
}

unsafe fn create_registry_key(
    key: HANDLE, sub: LPCWSTR, class: LPWSTR, requested_volatile: Option<bool>, sam: u32,
    out: *mut HANDLE, disp: *mut u32,
) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if !disp.is_null() {
        std::ptr::write_unaligned(disp, 0);
    }
    let base = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let sub_str = crate::strings::from_wide_opt(sub).unwrap_or_default();
    let class = crate::strings::from_wide_opt(class).unwrap_or_default();
    if class.encode_utf16().count() > (u16::MAX / 2) as usize {
        return ERROR_INVALID_PARAMETER;
    }
    let mut cur = base;
    let mut created_parents: Vec<String> = Vec::new();
    let mut reg = registry().lock().unwrap();
    if !reg.keys.contains_key(&cur) {
        return ERROR_KEY_DELETED;
    }
    let mut existed = true;
    for seg in sub_str.split(['\\', '/']).filter(|s| !s.is_empty()) {
        let parent = cur.clone();
        cur.push('\\');
        cur.push_str(&seg.to_ascii_lowercase());
        existed = reg.keys.contains_key(&cur);
        if !existed {
            // Reject before inserting the first missing component. Every
            // subsequent parent in this request has this same lifetime.
            let parent_volatile = reg.metadata.get(&parent).is_some_and(|m| m.volatile);
            let volatile = requested_volatile.unwrap_or(parent_volatile);
            if !volatile && parent_volatile {
                return ERROR_CHILD_MUST_BE_VOLATILE;
            }
            reg.record_write(&parent);
            created_parents.push(parent);
            reg.keys.insert(cur.clone(), std::collections::BTreeMap::new());
            reg.key_names.insert(cur.clone(), seg.to_string());
            reg.record_write(&cur);
            reg.metadata.entry(cur.clone()).or_default().volatile = volatile;
        }
    }
    if !existed && !class.is_empty() {
        reg.metadata.entry(cur.clone()).or_default().class = class;
    }
    // Match the observed parent path of every newly created key (including intermediates)
    // in a single pass under the registry lock so each one-shot watcher fires at most once,
    // no-op reopens fire nothing, and direct vs subtree filters remain exact.
    let fired = if !created_parents.is_empty() {
        let refs: Vec<&str> = created_parents.iter().map(String::as_str).collect();
        reg.take_triggered(&refs, REG_NOTIFY_CHANGE_NAME)
    } else {
        Vec::new()
    };
    let opened = reg.open_key(&cur, sam);
    drop(reg);
    signal_reg_events(fired);
    if !disp.is_null() {
        std::ptr::write_unaligned(disp, if existed { REG_OPENED_EXISTING_KEY } else { REG_CREATED_NEW_KEY });
    }
    std::ptr::write_unaligned(out, handles::insert(opened));
    log::debug!("RegCreateKeyExW({}\\{sub_str}) -> {cur} (existed={existed})", key_desc(key));
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegCloseKey(key: HANDLE) -> u32 {
    if predefined_name(key).is_some() {
        ERROR_SUCCESS
    } else if handles::get_as::<RegKey>(key).is_some() && handles::close(key) {
        let fired = registry().lock().unwrap().take_key_closed(key as usize);
        signal_reg_events(fired);
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

/// Convert UTF-16LE registry string bytes (`REG_SZ`, `REG_EXPAND_SZ`, `REG_MULTI_SZ`)
/// to ANSI/UTF-8 bytes while preserving embedded and trailing NUL terminators.
fn reg_wide_bytes_to_ansi(ty: u32, raw: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if ty != REG_SZ && ty != REG_EXPAND_SZ && ty != REG_MULTI_SZ {
        return std::borrow::Cow::Borrowed(raw);
    }
    let u16s: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let s = String::from_utf16_lossy(&u16s);
    std::borrow::Cow::Owned(s.into_bytes())
}

/// Convert ANSI/UTF-8 registry string bytes to UTF-16LE bytes while respecting `raw.len()`
/// and preserving embedded/trailing NULs (including `REG_MULTI_SZ` double-NUL lists).
fn reg_ansi_bytes_to_wide(raw: &[u8]) -> Vec<u8> {
    let s = String::from_utf8_lossy(raw);
    let mut out = Vec::with_capacity(raw.len() * 2);
    for w in s.encode_utf16() {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

/// Format stored registry value bytes for `RegGetValueW`/`RegGetValueA`:
/// handles `REG_EXPAND_SZ` expansion (unless `RRF_NOEXPAND`) and guaranteed
/// NUL termination for `REG_SZ`, `REG_EXPAND_SZ`, and `REG_MULTI_SZ`.
fn format_reg_get_value_bytes(ty: u32, raw: &[u8], flags: u32, as_ansi: bool) -> (u32, Vec<u8>) {
    let expand = ty == REG_EXPAND_SZ && (flags & RRF_NOEXPAND) == 0;
    let out_ty = if expand { REG_SZ } else { ty };
    match out_ty {
        REG_SZ | REG_EXPAND_SZ => {
            let u16s: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let first_nul = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
            let mut text = String::from_utf16_lossy(&u16s[..first_nul]);
            if expand {
                text = crate::kernel32::process::expand_env(&text);
            }
            if as_ansi {
                let mut bytes = text.into_bytes();
                bytes.push(0);
                (out_ty, bytes)
            } else {
                let mut bytes = Vec::with_capacity((text.len() + 1) * 2);
                for w in text.encode_utf16() {
                    bytes.extend_from_slice(&w.to_le_bytes());
                }
                bytes.extend_from_slice(&0u16.to_le_bytes());
                (out_ty, bytes)
            }
        }
        REG_MULTI_SZ => {
            if as_ansi {
                let mut bytes = reg_wide_bytes_to_ansi(REG_MULTI_SZ, raw).into_owned();
                if bytes.is_empty() {
                    bytes.push(0);
                } else if !bytes.ends_with(&[0, 0]) {
                    if !bytes.ends_with(&[0]) {
                        bytes.push(0);
                    }
                    if bytes.len() > 1 {
                        bytes.push(0);
                    }
                }
                (out_ty, bytes)
            } else {
                let mut bytes = raw[..(raw.len() & !1)].to_vec();
                if bytes.is_empty() {
                    bytes.extend_from_slice(&[0, 0]);
                } else if !bytes.ends_with(&[0, 0, 0, 0]) {
                    if !bytes.ends_with(&[0, 0]) {
                        bytes.extend_from_slice(&[0, 0]);
                    }
                    if bytes.len() > 2 {
                        bytes.extend_from_slice(&[0, 0]);
                    }
                }
                (out_ty, bytes)
            }
        }
        _ => (out_ty, raw.to_vec()),
    }
}

unsafe fn query_value_bytes(path: &str, name: &str, ty: *mut u32, data: *mut u8, len: *mut u32, as_ansi: bool) -> u32 {
    if !data.is_null() && len.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let reg = registry().lock().unwrap();
    let Some(vals) = reg.keys.get(path) else {
        return ERROR_FILE_NOT_FOUND;
    };
    let Some(val) = vals.get(&name.to_ascii_lowercase()) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if !ty.is_null() {
        std::ptr::write_unaligned(ty, val.ty);
    }
    let bytes = if as_ansi {
        reg_wide_bytes_to_ansi(val.ty, &val.data)
    } else {
        std::borrow::Cow::Borrowed(&val.data[..])
    };
    let needed = bytes.len() as u32;
    if data.is_null() {
        if !len.is_null() {
            std::ptr::write_unaligned(len, needed);
        }
        return ERROR_SUCCESS;
    }
    let cap = std::ptr::read_unaligned(len);
    std::ptr::write_unaligned(len, needed);
    if cap < needed {
        return ERROR_MORE_DATA;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
    }
    ERROR_SUCCESS
}

unsafe fn reg_get_value_inner(
    key: HANDLE,
    sub_str: &str,
    name_str: &str,
    flags: u32,
    ty: *mut u32,
    data: *mut u8,
    len: *mut u32,
    as_ansi: bool,
) -> u32 {
    let base = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    if !data.is_null() && len.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if (flags & (RRF_SUBKEY_WOW6464KEY | RRF_SUBKEY_WOW6432KEY))
        == (RRF_SUBKEY_WOW6464KEY | RRF_SUBKEY_WOW6432KEY)
    {
        return ERROR_INVALID_PARAMETER;
    }
    let type_mask = flags & RRF_RT_ANY;
    // Per Microsoft Learn (RegGetValue): specifying RRF_RT_REG_EXPAND_SZ without
    // RRF_NOEXPAND is invalid unless RRF_RT_ANY is requested.
    if (type_mask & RRF_RT_REG_EXPAND_SZ) != 0
        && (flags & RRF_NOEXPAND) == 0
        && type_mask != RRF_RT_ANY
    {
        return ERROR_INVALID_PARAMETER;
    }
    let orig_cap = if !data.is_null() {
        std::ptr::read_unaligned(len)
    } else {
        0
    };
    let zero_buf = || {
        if (flags & RRF_ZEROONFAILURE) != 0 && !data.is_null() && orig_cap > 0 {
            std::ptr::write_bytes(data, 0, orig_cap as usize);
        }
    };

    let full = join_reg_path(&base, sub_str);
    let stored = {
        let reg = registry().lock().unwrap();
        reg.keys
            .get(&full)
            .and_then(|vals| vals.get(&name_str.to_ascii_lowercase()))
            .cloned()
    };
    let Some(val) = stored else {
        zero_buf();
        return ERROR_FILE_NOT_FOUND;
    };

    let (out_ty, formatted) = format_reg_get_value_bytes(val.ty, &val.data, flags, as_ansi);
    let restrict = if type_mask == 0 { RRF_RT_ANY } else { type_mask };
    let bit = match out_ty {
        REG_NONE => RRF_RT_REG_NONE,
        REG_SZ => RRF_RT_REG_SZ,
        REG_EXPAND_SZ => RRF_RT_REG_EXPAND_SZ,
        REG_BINARY => RRF_RT_REG_BINARY,
        REG_DWORD => RRF_RT_REG_DWORD,
        REG_MULTI_SZ => RRF_RT_REG_MULTI_SZ,
        REG_QWORD => RRF_RT_REG_QWORD,
        _ => 0,
    };
    let type_ok = restrict == RRF_RT_ANY || (bit != 0 && (restrict & bit) != 0);
    let size_mismatch = if type_ok && out_ty == REG_BINARY && restrict != RRF_RT_ANY {
        let want_dword = (restrict & RRF_RT_DWORD) == RRF_RT_DWORD && (restrict & RRF_RT_REG_QWORD) == 0;
        let want_qword = (restrict & RRF_RT_QWORD) == RRF_RT_QWORD && (restrict & RRF_RT_REG_DWORD) == 0;
        (want_dword && formatted.len() != 4) || (want_qword && formatted.len() != 8)
    } else {
        false
    };

    let needed = formatted.len() as u32;
    if !ty.is_null() {
        std::ptr::write_unaligned(ty, out_ty);
    }
    if !len.is_null() {
        std::ptr::write_unaligned(len, needed);
    }

    if !type_ok {
        if (flags & RRF_ZEROONFAILURE) != 0 {
            zero_buf();
        } else if !data.is_null() && orig_cap >= needed && !formatted.is_empty() {
            std::ptr::copy_nonoverlapping(formatted.as_ptr(), data, formatted.len());
        }
        return ERROR_UNSUPPORTED_TYPE;
    }
    if size_mismatch {
        if (flags & RRF_ZEROONFAILURE) != 0 {
            zero_buf();
        } else if !data.is_null() && orig_cap >= needed && !formatted.is_empty() {
            std::ptr::copy_nonoverlapping(formatted.as_ptr(), data, formatted.len());
        }
        return ERROR_DATATYPE_MISMATCH;
    }
    if data.is_null() {
        return ERROR_SUCCESS;
    }
    if orig_cap < needed {
        zero_buf();
        return ERROR_MORE_DATA;
    }
    if !formatted.is_empty() {
        std::ptr::copy_nonoverlapping(formatted.as_ptr(), data, formatted.len());
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegQueryValueExW(key: HANDLE, name: LPCWSTR, reserved: *mut u32, ty: *mut u32, data: *mut u8, len: *mut u32) -> u32 {
    if !reserved.is_null() || (!data.is_null() && len.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let path = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let name_str = crate::strings::from_wide_opt(name).unwrap_or_default();
    let rc = query_value_bytes(&path, &name_str, ty, data, len, false);
    if rc != ERROR_SUCCESS {
        log::debug!("RegQueryValueExW({path}, {name_str:?}) -> {rc}");
    }
    rc
}

pub unsafe extern "win64" fn RegQueryValueExA(key: HANDLE, name: LPCSTR, reserved: *mut u32, ty: *mut u32, data: *mut u8, len: *mut u32) -> u32 {
    if !reserved.is_null() || (!data.is_null() && len.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let path = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let name_str = crate::strings::from_ansi_opt(name).unwrap_or_default();
    let rc = query_value_bytes(&path, &name_str, ty, data, len, true);
    if rc != ERROR_SUCCESS {
        log::debug!("RegQueryValueExA({path}, {name_str:?}) -> {rc}");
    }
    rc
}

#[repr(C)]
pub struct VALENTW {
    pub ve_valuename: LPWSTR,
    pub ve_valuelen: u32,
    pub _pad0: u32,
    pub ve_valueptr: usize,
    pub ve_type: u32,
    pub _pad1: u32,
}

#[repr(C)]
pub struct VALENTA {
    pub ve_valuename: LPSTR,
    pub ve_valuelen: u32,
    pub _pad0: u32,
    pub ve_valueptr: usize,
    pub ve_type: u32,
    pub _pad1: u32,
}

pub unsafe extern "win64" fn RegQueryMultipleValuesW(
    key: HANDLE,
    val_list: *mut VALENTW,
    num_vals: u32,
    buf: *mut u8,
    totsize: *mut u32,
) -> u32 {
    let path = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    if val_list.is_null() || totsize.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(totsize) as usize;
    let mut need: usize = 0;
    let mut items: Vec<(u32, Vec<u8>)> = Vec::with_capacity(num_vals as usize);
    for i in 0..num_vals as usize {
        let ent = std::ptr::read_unaligned(val_list.add(i));
        let name = crate::strings::from_wide_opt(ent.ve_valuename).unwrap_or_default();
        let mut ty = 0u32;
        let mut len = 0u32;
        let rc = query_value_bytes(&path, &name, &mut ty, std::ptr::null_mut(), &mut len, false);
        if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
            return rc;
        }
        let mut data = vec![0u8; len as usize];
        let mut len2 = len;
        let rc2 = query_value_bytes(&path, &name, &mut ty, data.as_mut_ptr(), &mut len2, false);
        if rc2 != ERROR_SUCCESS {
            return rc2;
        }
        need += data.len();
        items.push((ty, data));
    }
    std::ptr::write_unaligned(totsize, need as u32);
    if buf.is_null() || cap < need {
        return ERROR_MORE_DATA;
    }
    let mut off = 0usize;
    for (i, (ty, data)) in items.into_iter().enumerate() {
        let mut ent = std::ptr::read_unaligned(val_list.add(i));
        let dst = buf.add(off);
        std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        ent.ve_valuelen = data.len() as u32;
        ent.ve_valueptr = dst as usize;
        ent.ve_type = ty;
        std::ptr::write_unaligned(val_list.add(i), ent);
        off += data.len();
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegQueryMultipleValuesA(
    key: HANDLE,
    val_list: *mut VALENTA,
    num_vals: u32,
    buf: *mut u8,
    totsize: *mut u32,
) -> u32 {
    let path = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    if val_list.is_null() || totsize.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(totsize) as usize;
    let mut need: usize = 0;
    let mut items: Vec<(u32, Vec<u8>)> = Vec::with_capacity(num_vals as usize);
    for i in 0..num_vals as usize {
        let ent = std::ptr::read_unaligned(val_list.add(i));
        let name = crate::strings::from_ansi_opt(ent.ve_valuename).unwrap_or_default();
        let mut ty = 0u32;
        let mut len = 0u32;
        let rc = query_value_bytes(&path, &name, &mut ty, std::ptr::null_mut(), &mut len, true);
        if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
            return rc;
        }
        let mut data = vec![0u8; len as usize];
        let mut len2 = len;
        let rc2 = query_value_bytes(&path, &name, &mut ty, data.as_mut_ptr(), &mut len2, true);
        if rc2 != ERROR_SUCCESS {
            return rc2;
        }
        need += data.len();
        items.push((ty, data));
    }
    std::ptr::write_unaligned(totsize, need as u32);
    if buf.is_null() || cap < need {
        return ERROR_MORE_DATA;
    }
    let mut off = 0usize;
    for (i, (ty, data)) in items.into_iter().enumerate() {
        let mut ent = std::ptr::read_unaligned(val_list.add(i));
        let dst = buf.add(off);
        std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        ent.ve_valuelen = data.len() as u32;
        ent.ve_valueptr = dst as usize;
        ent.ve_type = ty;
        std::ptr::write_unaligned(val_list.add(i), ent);
        off += data.len();
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegDeleteKeyW(key: HANDLE, sub: LPCWSTR) -> u32 {
    RegDeleteKeyExW(key, sub, 0, 0)
}

pub unsafe extern "win64" fn RegDeleteKeyA(key: HANDLE, sub: LPCSTR) -> u32 {
    let w = crate::strings::from_ansi_opt(sub).map(|s| crate::strings::to_wide_z(&s));
    RegDeleteKeyExW(key, w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), 0, 0)
}

pub unsafe extern "win64" fn RegDeleteKeyExA(key: HANDLE, sub: LPCSTR, sam: u32, r: u32) -> u32 {
    let w = crate::strings::from_ansi_opt(sub).map(|s| crate::strings::to_wide_z(&s));
    RegDeleteKeyExW(key, w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), sam, r)
}

pub unsafe extern "win64" fn RegDeleteTreeA(key: HANDLE, sub: LPCSTR) -> u32 {
    let w = crate::strings::from_ansi_opt(sub).map(|s| crate::strings::to_wide_z(&s));
    RegDeleteTreeW(key, w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()))
}

pub unsafe extern "win64" fn RegGetValueW(key: HANDLE, sub: LPCWSTR, name: LPCWSTR, flags: u32, ty: *mut u32, data: *mut c_void, len: *mut u32) -> u32 {
    let sub_str = crate::strings::from_wide_opt(sub).unwrap_or_default();
    let name_str = crate::strings::from_wide_opt(name).unwrap_or_default();
    let rc = reg_get_value_inner(key, &sub_str, &name_str, flags, ty, data as *mut u8, len, false);
    if rc != ERROR_SUCCESS {
        log::debug!("RegGetValueW({}, {sub_str:?}, {name_str:?}, flags={flags:#x}) -> {rc}", key_desc(key));
    }
    rc
}

pub unsafe extern "win64" fn RegSetValueExW(key: HANDLE, name: LPCWSTR, _r: u32, ty: u32, data: *const u8, len: u32) -> u32 {
    let mut reg = registry().lock().unwrap();
    let path = match resolve_key_with_access(key, 2 /* KEY_SET_VALUE */) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let name_str = crate::strings::from_wide_opt(name).unwrap_or_default();
    let bytes = if data.is_null() || len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(data, len as usize).to_vec()
    };
    let Some(vals) = reg.keys.get_mut(&path) else {
        return ERROR_KEY_DELETED;
    };
    vals.insert(name_str.to_ascii_lowercase(), RegValue { name: name_str.clone(), ty, data: bytes });
    reg.record_write(&path);
    let fired = reg.take_triggered(&[&path], REG_NOTIFY_CHANGE_LAST_SET);
    drop(reg);
    signal_reg_events(fired);
    log::debug!("RegSetValueExW({path}, {name_str:?}, ty={ty}, len={len}) -> ERROR_SUCCESS");
    ERROR_SUCCESS
}

/// Publish related guest settings together. Readers and key watchers should
/// see either the previous set or all the new values.
pub(crate) fn set_registry_dwords(key: HANDLE, entries: &[(&str, u32)]) -> Result<(), u32> {
    let mut reg = registry().lock().unwrap();
    let path = resolve_key_with_access(key, 2 /* KEY_SET_VALUE */)?;
    let values = reg.keys.get_mut(&path).ok_or(ERROR_KEY_DELETED)?;
    for &(name, value) in entries {
        values.insert(name.to_ascii_lowercase(), RegValue {
            name: name.to_owned(),
            ty: REG_DWORD,
            data: value.to_le_bytes().to_vec(),
        });
    }
    reg.record_write(&path);
    let fired = reg.take_triggered(&[&path], REG_NOTIFY_CHANGE_LAST_SET);
    drop(reg);
    signal_reg_events(fired);
    Ok(())
}

/// Publish a bounded registry queue entry and its processing command together.
/// The timestamp reader runs under the registry lock and must not reenter it.
/// Return displaced names for file cleanup only after both writes commit.
pub(crate) fn publish_registry_queue_entry(
    queue: HANDLE,
    entry: (&str, u32, Vec<u8>),
    command_key: HANDLE,
    command: (&str, u32, Vec<u8>),
    limit: usize,
    timestamp: impl Fn(u32, &[u8]) -> Option<u64>,
) -> Result<Vec<String>, u32> {
    use crate::types::err::ERROR_NOT_ENOUGH_QUOTA;
    let mut reg = registry().lock().unwrap();
    let path = resolve_key_with_access(queue, 3 /* KEY_QUERY_VALUE | KEY_SET_VALUE */)?;
    let run = resolve_key_with_access(command_key, 2 /* KEY_SET_VALUE */)?;
    if path == run {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !reg.keys.contains_key(&run) {
        return Err(ERROR_KEY_DELETED);
    }
    let values = reg.keys.get_mut(&path).ok_or(ERROR_KEY_DELETED)?;
    let index = entry.0.to_ascii_lowercase();
    let mut removed = Vec::new();
    if limit == 0 || values.len() > 4096 {
        return Err(ERROR_NOT_ENOUGH_QUOTA);
    }
    if values.len() - usize::from(values.contains_key(&index)) >= limit {
        let mut ranked = Vec::with_capacity(values.len());
        for (key, value) in values.iter() {
            if key != &index {
                if key.len() > 32768 {
                    return Err(ERROR_NOT_ENOUGH_QUOTA);
                }
                ranked.push((timestamp(value.ty, &value.data), key));
            }
        }
        ranked.sort_unstable();
        let mut evict = Vec::new();
        let mut remaining = ranked.len();
        for (time, key) in ranked {
            if time.is_some() && remaining < limit {
                break;
            }
            evict.push(key.clone());
            remaining -= 1;
        }
        for key in evict {
            removed.push(values.remove(&key).unwrap().name);
        }
    }
    values.insert(
        index,
        RegValue {
            name: entry.0.into(),
            ty: entry.1,
            data: entry.2,
        },
    );
    reg.keys.get_mut(&run).unwrap().insert(
        command.0.to_ascii_lowercase(),
        RegValue {
            name: command.0.into(),
            ty: command.1,
            data: command.2,
        },
    );
    reg.record_write(&path);
    reg.record_write(&run);
    let fired = reg.take_triggered(&[&path, &run], REG_NOTIFY_CHANGE_LAST_SET);
    drop(reg);
    signal_reg_events(fired);
    Ok(removed)
}

/// Publish a prevalidated batch under a single child of a live registry key.
/// The final check may link preallocated storage, but must never call the
/// guest or reenter the registry. No fallible operation follows it.
pub(crate) fn set_registry_child_values(
    key: HANDLE,
    child: &str,
    values: Vec<(String, u32, Vec<u8>)>,
    before_commit: impl FnOnce() -> Result<(), u32>,
) -> Result<(), u32> {
    if child.is_empty() || child.contains(['\\', '/', '\0']) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut reg = registry().lock().unwrap();
    let parent = resolve_key_with_access(key, 4 /* KEY_CREATE_SUB_KEY */)?;
    if !reg.keys.contains_key(&parent) {
        return Err(ERROR_KEY_DELETED);
    }
    let path = join_reg_path(&parent, child);
    let create = !reg.keys.contains_key(&path);
    let (target, access) = if create { (&parent, 4) } else { (&path, 2) };
    if let Some(sd) = reg.metadata.get(target).and_then(|m| m.security.as_ref()) {
        user_object_check(&sd.selected(7), access, [0x20019, 0x20006, 0x20019, 0xf003f])?;
    }
    before_commit()?;
    let mut fired = Vec::new();
    if create {
        let volatile = reg.metadata.get(&parent).is_some_and(|m| m.volatile);
        reg.metadata.entry(path.clone()).or_default().volatile = volatile;
        reg.key_names.insert(path.clone(), child.to_owned());
        reg.record_write(&parent);
        fired = reg.take_triggered(&[&parent], REG_NOTIFY_CHANGE_NAME);
    }
    let vals = reg.keys.entry(path.clone()).or_default();
    for (name, ty, data) in values {
        vals.insert(name.to_ascii_lowercase(), RegValue { name, ty, data });
    }
    reg.record_write(&path);
    fired.extend(reg.take_triggered(&[&path], REG_NOTIFY_CHANGE_LAST_SET));
    drop(reg);
    signal_reg_events(fired);
    Ok(())
}

/// Replace a versioned index and rename its binary values atomically. Both
/// the original index and every destination are checked under the write lock.
pub(crate) fn migrate_registry_index(
    key: HANDLE,
    source: &str,
    expected: &[u8],
    target: &str,
    index: Vec<u8>,
    moves: &[(String, String)],
    item_limit: usize,
    mut budget: usize,
) -> Result<(), u32> {
    use crate::types::err::{ERROR_ALREADY_EXISTS, ERROR_INVALID_DATA, ERROR_NOT_ENOUGH_MEMORY};
    let mut reg = registry().lock().unwrap();
    let path = resolve_key_with_access(key, 3 /* KEY_QUERY_VALUE | KEY_SET_VALUE */)?;
    let vals = reg.keys.get_mut(&path).ok_or(ERROR_KEY_DELETED)?;
    let src = source.to_ascii_lowercase();
    let dst = target.to_ascii_lowercase();
    let old = vals.get(&src).ok_or(ERROR_FILE_NOT_FOUND)?;
    if old.ty != REG_SZ || old.data != expected {
        return Err(ERROR_INVALID_DATA);
    }
    let mut seen = std::collections::BTreeSet::from([src.clone(), dst.clone()]);
    if src == dst || vals.contains_key(&dst) {
        return Err(ERROR_ALREADY_EXISTS);
    }
    for (from, to) in moves {
        let from = from.to_ascii_lowercase();
        let to = to.to_ascii_lowercase();
        let item = vals.get(&from).ok_or(ERROR_FILE_NOT_FOUND)?;
        if item.ty != REG_BINARY || !seen.insert(from) || !seen.insert(to.clone()) {
            return Err(ERROR_INVALID_DATA);
        }
        if vals.contains_key(&to) {
            return Err(ERROR_ALREADY_EXISTS);
        }
        if item.data.len() > item_limit {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        budget = budget.checked_sub(item.data.len()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    }
    for (from, to) in moves {
        let mut item = vals.remove(&from.to_ascii_lowercase()).unwrap();
        item.name = to.clone();
        vals.insert(to.to_ascii_lowercase(), item);
    }
    vals.remove(&src);
    vals.insert(dst, RegValue { name: target.to_owned(), ty: REG_BINARY, data: index });
    reg.record_write(&path);
    let fired = reg.take_triggered(&[&path], REG_NOTIFY_CHANGE_LAST_SET);
    drop(reg);
    signal_reg_events(fired);
    Ok(())
}

pub unsafe extern "win64" fn RegFlushKey(key: HANDLE) -> u32 {
    resolve_key_path(key).map_or_else(|e| e, |_| ERROR_SUCCESS)
}

pub unsafe extern "win64" fn RegNotifyChangeKeyValue(
    key: HANDLE,
    watch_subtree: BOOL,
    filter: u32,
    event: HANDLE,
    async_flag: BOOL,
) -> u32 {
    // A root remap retires the previous watcher set under the same lock.
    let mut reg = registry().lock().unwrap();
    let path = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let valid_mask = REG_NOTIFY_CHANGE_NAME
        | REG_NOTIFY_CHANGE_ATTRIBUTES
        | REG_NOTIFY_CHANGE_LAST_SET
        | REG_NOTIFY_CHANGE_SECURITY
        | REG_NOTIFY_THREAD_AGNOSTIC;
    let notify_bits = filter & !REG_NOTIFY_THREAD_AGNOSTIC;
    if notify_bits == 0 || (filter & !valid_mask) != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let ev = if async_flag != 0 {
        let Some(ev) = handles::get_as::<handles::Event>(event) else {
            return ERROR_INVALID_PARAMETER;
        };
        ev
    } else {
        Arc::new(handles::Event::new(true, false, None))
    };
    reg.watchers.push(RegWatcher {
        secondary: None,
        secondary_handle: None,
        key_handle: key as usize,
        path,
        watch_subtree: watch_subtree != 0,
        filter: notify_bits,
        event: Arc::clone(&ev),
    });
    drop(reg);
    if async_flag == 0 {
        let obj: Arc<dyn handles::KObject> = ev;
        let _ = handles::wait_for(&[obj], false, INFINITE, false);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegDeleteKeyExW(key: HANDLE, sub: LPCWSTR, _sam: u32, _r: u32) -> u32 {
    let mut reg = registry().lock().unwrap();
    let base = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let Some(sub_str) = crate::strings::from_wide_opt(sub) else {
        return ERROR_INVALID_PARAMETER;
    };
    let full = join_reg_path(&base, &sub_str);
    // Wine 12.0-rc2 dlls/kernelbase/registry.c RegDeleteKeyExW opens the
    // named target separately with DELETE, including when the name is "".
    // The supplied handle is the lookup root and need not itself grant DELETE.
    // Never allow a hive or a path made only of separators to be retired.
    if parent_reg_path(&full).is_none() || (full == base && !sub_str.is_empty()) {
        return ERROR_ACCESS_DENIED;
    }
    if !reg.keys.contains_key(&full) {
        return ERROR_FILE_NOT_FOUND;
    }
    // Windows NT RegDeleteKey/RegDeleteKeyEx refuses to delete a key that still has subkeys.
    if !direct_subkeys(&reg, &full).is_empty() {
        return ERROR_ACCESS_DENIED;
    }
    reg.retire_key(&full);
    reg.keys.remove(&full);
    reg.key_names.remove(&full);
    reg.metadata.remove(&full);
    let mut fired = if let Some(parent) = parent_reg_path(&full) {
        reg.record_write(parent);
        reg.take_triggered(&[&full, parent], REG_NOTIFY_CHANGE_NAME)
    } else {
        reg.take_triggered(&[&full], REG_NOTIFY_CHANGE_NAME)
    };
    reg.take_retired_watches(&mut fired);
    drop(reg);
    signal_reg_events(fired);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegDeleteTreeW(key: HANDLE, sub: LPCWSTR) -> u32 {
    let sub = crate::strings::from_wide_opt(sub).unwrap_or_default();
    delete_tree_if(key, &sub, |_, _| true)
}

/// Delete an instance only while its originally opened child still owns the
/// specified REG_SZ. Re-check both under the lock that retires the keys.
pub(crate) fn delete_tree_if_child_string(
    root: HANDLE, sub: &str, child: HANDLE, leaf: &str, name: &str, expected: &str,
) -> u32 {
    if sub.is_empty() || leaf.is_empty() || leaf.contains(['\\', '/']) {
        return ERROR_INVALID_PARAMETER;
    }
    let expected: Vec<_> = expected.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    delete_tree_if(root, sub, |reg, full| {
        // An overridden machine root may be a read-only handle. Resolve its
        // grant under the same registry lock as the identity comparison.
        if resolve_key_with_access(root, 0x0001_000b).is_err() {
            return false;
        }
        let Ok(path) = resolve_key_with_access(child, 1) else { return false };
        path == join_reg_path(full, leaf)
            && reg.keys.get(&path)
                .and_then(|values| values.get(&name.to_ascii_lowercase()))
                .is_some_and(|value| value.ty == REG_SZ && value.data == expected)
    })
}

fn delete_tree_if(
    key: HANDLE, sub_str: &str, matches: impl FnOnce(&Registry, &str) -> bool,
) -> u32 {
    let mut reg = registry().lock().unwrap();
    let base = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let full = join_reg_path(&base, sub_str);
    let prefix = format!("{full}\\");
    // A path containing only separators must never retire the caller's own
    // key. In particular, do not delete or recursively clear an entire hive.
    if parent_reg_path(&full).is_none() || (full == base && !sub_str.is_empty()) {
        return ERROR_ACCESS_DENIED;
    }
    if full == base {
        if let Err(error) = resolve_key_with_access(key, 0x000b /* QUERY | SET | ENUMERATE */) {
            return error;
        }
    }
    if !reg.keys.contains_key(&full) || !matches(&reg, &full) {
        return ERROR_FILE_NOT_FOUND;
    }
    let retired: Vec<_> = reg.open_paths.keys()
        .filter(|k| k.starts_with(&prefix) || (!sub_str.is_empty() && *k == &full))
        .cloned().collect();
    for name in retired {
        reg.retire_key(&name);
    }
    reg.keys.retain(|k, _| !k.starts_with(&prefix));
    reg.key_names.retain(|k, _| !k.starts_with(&prefix));
    reg.metadata.retain(|k, _| !k.starts_with(&prefix));
    if !sub_str.is_empty() {
        reg.keys.remove(&full);
        reg.key_names.remove(&full);
        reg.metadata.remove(&full);
        if let Some(parent) = parent_reg_path(&full) {
            reg.record_write(parent);
        }
    } else if let Some(vals) = reg.keys.get_mut(&full) {
        vals.clear();
        reg.record_write(&full);
    }
    let mut fired = if let Some(parent) = parent_reg_path(&full) {
        reg.take_triggered(&[&full, parent], REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET)
    } else {
        reg.take_triggered(&[&full], REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET)
    };
    reg.take_retired_watches(&mut fired);
    drop(reg);
    signal_reg_events(fired);
    ERROR_SUCCESS
}

fn direct_subkeys(reg: &Registry, path: &str) -> Vec<String> {
    let prefix = format!("{path}\\");
    let mut subkeys = Vec::new();
    for k in reg.keys.keys() {
        if let Some(rest) = k.strip_prefix(&prefix) {
            if !rest.is_empty() && !rest.contains('\\') {
                let display = reg.key_names.get(k).cloned().unwrap_or_else(|| rest.to_string());
                subkeys.push(display);
            }
        }
    }
    subkeys
}

/// Count live registry payload for GetSystemRegistryQuota. Names are
/// counted UTF-16 strings. Count each key component once, and stored value
/// bytes verbatim, including terminators only if present in the data.
pub(crate) fn guest_registry_bytes() -> usize {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let name_size = |s: &str| s.encode_utf16().count().saturating_mul(2);
    reg.keys.iter().fold(0usize, |bytes, (path, values)| {
        let name = reg.key_names.get(path).map(String::as_str)
            .unwrap_or_else(|| path.rsplit('\\').next().unwrap_or(path));
        let keys = bytes.saturating_add(name_size(name));
        let keys = keys.saturating_add(reg.metadata.get(path).map_or(0, |m| name_size(&m.class)));
        values.values().fold(keys, |size, value| {
            size.saturating_add(name_size(&value.name)).saturating_add(value.data.len())
        })
    })
}

fn configured_hive(machine: bool) -> HANDLE {
    if machine { 0x8000_0002usize as HANDLE } else { 0x8000_0001usize as HANDLE }
}

/// Win11 ntoskrnl!ExQueryFastCacheDevLicense (a27fe0, a28064, a282cc)
/// reads the fixed machine hive, independent of RegOverridePredefKey.
/// Resolve both values under one lock. Missing or invalid small values
/// yield the 0xffff fallback; an oversized query fails instead.
pub(crate) fn guest_developer_mode() -> bool {
    let reg = registry().lock().unwrap();
    let values = [
        r"hklm\software\policies\microsoft\windows\appx",
        r"hklm\software\microsoft\windows\currentversion\appmodelunlock",
    ].map(|path| reg.keys.get(path)?.get("allowdevelopmentwithoutdevlicense"));
    developer_mode_enabled(values)
}

fn developer_mode_enabled(values: [Option<&RegValue>; 2]) -> bool {
    for v in values.into_iter().flatten() {
        if v.data.len() > 12 {
            return false;
        }
        if v.ty == 4 && v.data.len() >= 4 {
            match u32::from_le_bytes(v.data[..4].try_into().unwrap()) {
                0 => return false,
                1 => return true,
                _ => {}
            }
        }
    }
    false
}

/// Read related HKCU values and optionally replace them as one transaction.
/// `validate` runs after access checks, under the registry lock. It may check
/// or publish a captured output, but cannot call the guest or reenter the registry.
pub(crate) fn user_value_transaction<T>(
    entries: &[(&str, &str, Option<(u32, &[u8])>)],
    insert_only: bool,
    validate: impl FnOnce(&[Option<(u32, &[u8])>]) -> Result<T, u32>,
) -> Result<T, u32> {
    value_transaction(false, entries, insert_only, validate)
}

/// Same transaction for guest HKLM. Both the effective caller and process
/// must have at least medium integrity; low-integrity brokering is unavailable.
pub(crate) fn machine_value_transaction<T>(
    entries: &[(&str, &str, Option<(u32, &[u8])>)],
    validate: impl FnOnce(&[Option<(u32, &[u8])>]) -> Result<T, u32>,
) -> Result<T, u32> {
    value_transaction(true, entries, false, validate)
}

fn machine_writer() -> Result<token_state::State, u32> {
    let caller = TokenObj::resolve(-6isize as HANDLE, 8)?;
    if caller.anonymous {
        return Err(ERROR_ACCESS_DENIED);
    }
    if caller.token_type == TOKEN_IMPERSONATION && caller.imp_level < SECURITY_IMPERSONATION {
        return Err(1346); // ERROR_BAD_IMPERSONATION_LEVEL
    }
    let effective = caller.snapshot();
    let process = TokenObj::resolve(-4isize as HANDLE, 8)?.snapshot();
    for state in [&process, &effective] {
        let sid = state.integrity();
        if sid.len() != 12 || sid[..8] != [1, 1, 0, 0, 0, 0, 0, 16]
            || u32::from_le_bytes(sid[8..].try_into().unwrap()) < 0x2000
        {
            return Err(ERROR_ACCESS_DENIED);
        }
    }
    Ok(effective)
}

fn value_transaction<T>(
    machine: bool,
    entries: &[(&str, &str, Option<(u32, &[u8])>)],
    insert_only: bool,
    validate: impl FnOnce(&[Option<(u32, &[u8])>]) -> Result<T, u32>,
) -> Result<T, u32> {
    let mut reg = registry().lock().unwrap();
    // Use one effective identity for every DACL in a machine write.
    let writer = (machine && entries.iter().any(|e| e.2.is_some()))
        .then(machine_writer).transpose()?;
    let root = resolve_key_with_access(configured_hive(machine), 1)?;
    if !reg.keys.contains_key(&root) {
        return Err(ERROR_KEY_DELETED);
    }
    let mut current = Vec::with_capacity(entries.len());
    let mut create = std::collections::BTreeMap::new();
    let mut writes = Vec::new();
    let check = |path: &str, rights| -> Result<(), u32> {
        if let Some(sd) = reg.metadata.get(path).and_then(|m| m.security.as_ref()) {
            let map = [0x20019, 0x20006, 0x20019, 0xf003f];
            if let Some(state) = &writer {
                access::check_snapshot(&sd.selected(7), rights, map, 0x2000, state)?;
            } else {
                user_object_check(&sd.selected(7), rights, map)?;
            }
        }
        Ok(())
    };
    for &(sub, name, replacement) in entries {
        let path = join_reg_path(&root, sub);
        let index = name.to_ascii_lowercase();
        let prior = reg.keys.get(&path).and_then(|k| k.get(&index));
        current.push(prior.map(|v| (v.ty, v.data.as_slice())));
        let Some((ty, data)) = replacement.filter(|_| !insert_only || prior.is_none()) else {
            check(&path, 1)?;
            continue;
        };
        check(&path, 3)?;
        let mut parent = root.clone();
        for part in sub.split('\\') {
            if part.is_empty() || part.contains(['/', '\0']) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let child = join_reg_path(&parent, part);
            if !reg.keys.contains_key(&child) {
                check(&parent, 4)?;
                create.insert(child.clone(), part.to_owned());
            }
            parent = child;
        }
        writes.push((path, index, RegValue { name: name.into(), ty, data: data.to_vec() }));
    }
    if !writes.is_empty() {
        let access = if create.is_empty() { 3 } else { 7 };
        if resolve_key_with_access(configured_hive(machine), access)? != root {
            return Err(ERROR_KEY_DELETED);
        }
    }
    let result = validate(&current)?;
    let mut events = Vec::new();
    for (path, name) in create {
        let parent = parent_reg_path(&path).unwrap();
        let volatile = reg.metadata.get(parent).is_some_and(|m| m.volatile);
        reg.keys.entry(path.clone()).or_default();
        reg.key_names.insert(path.clone(), name);
        reg.metadata.entry(path.clone()).or_default().volatile = volatile;
        reg.record_write(parent);
        reg.record_write(&path);
        events.extend(reg.take_triggered(&[parent], REG_NOTIFY_CHANGE_NAME));
    }
    for (path, index, value) in writes {
        reg.keys.get_mut(&path).unwrap().insert(index, value);
        reg.record_write(&path);
        events.extend(reg.take_triggered(&[&path], REG_NOTIFY_CHANGE_LAST_SET));
    }
    drop(reg);
    signal_reg_events(events);
    Ok(result)
}

/// Borrow a single view of HKLM, including any guest override, for linked
/// metadata reads. No callbacks or other registry calls inside `read`.
pub(crate) struct RegistryRead<'a> {
    reg: &'a Registry,
    root: String,
}

impl RegistryRead<'_> {
    pub(crate) fn value(&self, sub: &str, field: &str) -> Option<(u32, &[u8])> {
        let values = self.reg.keys.get(&join_reg_path(&self.root, sub))?;
        let value = values.get(&field.to_ascii_lowercase())?;
        Some((value.ty, &value.data))
    }

    pub(crate) fn children(&self, sub: &str, limit: usize) -> Result<Vec<String>, u32> {
        let prefix = format!("{}\\", join_reg_path(&self.root, sub));
        let mut result = Vec::new();
        let mut budget = 64 * 1024;
        for (i, (key, _)) in self.reg.keys.range(prefix.clone()..).enumerate() {
            let Some(name) = key.strip_prefix(&prefix) else { break };
            if i >= 65_536 {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            if name.is_empty() || name.contains('\\') { continue; }
            if result.len() == limit || name.len() > budget {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            budget -= name.len();
            result.push(name.to_owned());
        }
        Ok(result)
    }
}

pub(crate) fn with_machine_registry<T>(read: impl FnOnce(&RegistryRead<'_>) -> T) -> Result<T, u32> {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let root = resolve_key_with_access(configured_hive(true), 1 | 8)?;
    Ok(read(&RegistryRead { reg: &reg, root }))
}

/// Read a guest DWORD without expanding the value or coercing another type.
pub(crate) fn registry_dword(machine: bool, sub: &str, field: &str) -> Result<Option<u32>, u32> {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let root = resolve_key_with_access(configured_hive(machine), 1 /* KEY_QUERY_VALUE */)?;
    let key = join_reg_path(&root, sub);
    let Some(value) = reg.keys.get(&key).and_then(|values| values.get(&field.to_ascii_lowercase())) else {
        return Ok(None);
    };
    if value.ty != REG_DWORD || value.data.len() != 4 {
        return Err(crate::types::err::ERROR_INVALID_DATA);
    }
    Ok(Some(u32::from_le_bytes(value.data.as_slice().try_into().unwrap())))
}

/// Snapshot a guest REG_MULTI_SZ under the selected HKLM/HKCU view. The
/// consumer interprets terminators and empty entries according to its API.
pub(crate) fn registry_multi_string(machine: bool, sub: &str, field: &str) -> Result<Option<Vec<u16>>, u32> {
    const KEY_QUERY_VALUE: u32 = 1;
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let root = resolve_key_with_access(configured_hive(machine), KEY_QUERY_VALUE)?;
    let key = join_reg_path(&root, sub);
    let Some(value) = reg.keys.get(&key).and_then(|values| values.get(&field.to_ascii_lowercase())) else {
        return Ok(None);
    };
    if value.ty != REG_MULTI_SZ || value.data.len() & 1 != 0 {
        return Err(crate::types::err::ERROR_INVALID_DATA);
    }
    Ok(Some(value.data.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect()))
}

/// Snapshot only direct store names. Keep the predefined hive resolution
/// and traversal together so that a concurrent remap cannot mix namespaces.
pub(crate) fn system_certificate_store_names(machine: bool) -> Result<Vec<String>, u32> {
    const KEY_ENUMERATE_SUB_KEYS: u32 = 8;
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let root = resolve_key_with_access(configured_hive(machine), KEY_ENUMERATE_SUB_KEYS)?;
    let path = join_reg_path(&root, r"Software\Microsoft\SystemCertificates");
    Ok(direct_subkeys(&reg, &path))
}

pub unsafe extern "win64" fn RegEnumKeyExW(key: HANDLE, idx: u32, name: LPWSTR, cch: *mut u32, _r: *mut u32, class: LPWSTR, ccls: *mut u32, ft: *mut u64) -> u32 {
    registry_info::enumerate(key, idx, true, name.cast(), cch, class.cast(), ccls, ft)
}

pub unsafe extern "win64" fn RegEnumKeyExA(key: HANDLE, idx: u32, name: LPSTR, cch: *mut u32, _r: *mut u32, class: LPSTR, ccls: *mut u32, ft: *mut u64) -> u32 {
    registry_info::enumerate(key, idx, false, name.cast(), cch, class.cast(), ccls, ft)
}

pub unsafe extern "win64" fn RegEnumValueW(
    key: HANDLE,
    idx: u32,
    name: LPWSTR,
    cch: *mut u32,
    _r: *mut u32,
    ty: *mut u32,
    data: *mut u8,
    cb: *mut u32,
) -> u32 {
    let path = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    if cch.is_null() || name.is_null() || (!data.is_null() && cb.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let reg = registry().lock().unwrap();
    let Some(vals) = reg.keys.get(&path) else {
        return ERROR_NO_MORE_ITEMS;
    };
    let Some((_, val)) = vals.iter().nth(idx as usize) else {
        return ERROR_NO_MORE_ITEMS;
    };
    let wide: Vec<u16> = val.name.encode_utf16().collect();
    let cap = std::ptr::read_unaligned(cch) as usize;
    if cap <= wide.len() {
        return ERROR_MORE_DATA;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), name.cast::<u8>(), wide.len() * 2);
    std::ptr::write_unaligned(name.add(wide.len()), 0);
    std::ptr::write_unaligned(cch, wide.len() as u32);
    if !ty.is_null() {
        std::ptr::write_unaligned(ty, val.ty);
    }
    if !cb.is_null() {
        let needed = val.data.len() as u32;
        if !data.is_null() {
            if std::ptr::read_unaligned(cb) < needed {
                std::ptr::write_unaligned(cb, needed);
                return ERROR_MORE_DATA;
            }
            if !val.data.is_empty() {
                std::ptr::copy_nonoverlapping(val.data.as_ptr(), data, val.data.len());
            }
        }
        std::ptr::write_unaligned(cb, needed);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegEnumValueA(
    key: HANDLE,
    idx: u32,
    name: LPSTR,
    cch: *mut u32,
    _r: *mut u32,
    ty: *mut u32,
    data: *mut u8,
    cb: *mut u32,
) -> u32 {
    let path = match resolve_key_path(key) {
        Ok(path) => path,
        Err(error) => return error,
    };
    if cch.is_null() || name.is_null() || (!data.is_null() && cb.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let reg = registry().lock().unwrap();
    let Some(vals) = reg.keys.get(&path) else {
        return ERROR_NO_MORE_ITEMS;
    };
    let Some((_, val)) = vals.iter().nth(idx as usize) else {
        return ERROR_NO_MORE_ITEMS;
    };
    let name_bytes = val.name.as_bytes();
    let cap = std::ptr::read_unaligned(cch) as usize;
    if cap <= name_bytes.len() {
        return ERROR_MORE_DATA;
    }
    std::ptr::copy_nonoverlapping(name_bytes.as_ptr(), name, name_bytes.len());
    *name.add(name_bytes.len()) = 0;
    std::ptr::write_unaligned(cch, name_bytes.len() as u32);
    if !ty.is_null() {
        std::ptr::write_unaligned(ty, val.ty);
    }
    if !cb.is_null() {
        let val_bytes = reg_wide_bytes_to_ansi(val.ty, &val.data);
        let needed = val_bytes.len() as u32;
        if !data.is_null() {
            if std::ptr::read_unaligned(cb) < needed {
                std::ptr::write_unaligned(cb, needed);
                return ERROR_MORE_DATA;
            }
            if !val_bytes.is_empty() {
                std::ptr::copy_nonoverlapping(val_bytes.as_ptr(), data, val_bytes.len());
            }
        }
        std::ptr::write_unaligned(cb, needed);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegQueryInfoKeyW(
    key: HANDLE,
    class: LPWSTR,
    ccls: *mut u32,
    _r: *mut u32,
    subkeys: *mut u32,
    max_subkey: *mut u32,
    max_class: *mut u32,
    values: *mut u32,
    max_value_name: *mut u32,
    max_value_len: *mut u32,
    sec_desc: *mut u32,
    ft: *mut u64,
) -> u32 {
    registry_info::query(
        key, true, class.cast(), ccls, subkeys, max_subkey, max_class, values,
        max_value_name, max_value_len, sec_desc, ft,
    )
}

// ------------------------------------------------------- tokens / privs

static NEXT_LUID: AtomicU64 = AtomicU64::new(0x1000);

const TOKEN_PRIMARY: u32 = 1;
const TOKEN_IMPERSONATION: u32 = 2;
const SECURITY_IMPERSONATION: u32 = 2;
const ERROR_NO_SUCH_LOGON_SESSION: u32 = 1312;
const ERROR_PRIVILEGE_NOT_HELD: u32 = 1314;

const SE_GROUP_MANDATORY: u32 = 0x0000_0001;
const SE_GROUP_ENABLED_BY_DEFAULT: u32 = 0x0000_0002;
const SE_GROUP_ENABLED: u32 = 0x0000_0004;
const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;
const SE_GROUP_INTEGRITY_ENABLED: u32 = 0x0000_0040;
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;
const SE_PRIVILEGE_ENABLED_BY_DEFAULT: u32 = 0x0000_0001;
const SE_PRIVILEGE_ENABLED: u32 = 0x0000_0002;
const TOKEN_MANDATORY_POLICY_NO_WRITE_UP: u32 = 1;
const TOKEN_DEFAULT_DACL: [u8; 8] = [ACL_REVISION, 0, 8, 0, 0, 0, 0, 0];

#[derive(Clone)]
struct TokenObj {
    token_type: u32,
    imp_level: u32,
    access: u32,
    token_id: u64,
    auth_id: u64,
    state: Arc<std::sync::Mutex<token_state::State>>,
    anonymous: bool,
}

impl handles::KObject for TokenObj {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn type_name(&self) -> &'static str {
        "Token"
    }
}

impl TokenObj {
    fn access_mask(request: u32) -> u32 {
        const TOKEN_ALL_ACCESS: u32 = 0x000f_01ff;
        if request & (0x0200_0000 | 0x1000_0000) != 0 {
            return TOKEN_ALL_ACCESS;
        }
        let mut mask = request & 0x0fff_ffff;
        for (generic, rights) in [(0x8000_0000, 0x2_0008), (0x4000_0000, 0x2_00e0), (0x2000_0000, 0x2_0000)] {
            if request & generic != 0 {
                mask |= rights;
            }
        }
        mask
    }

    fn resolve(h: HANDLE, required_access: u32) -> Result<Self, u32> {
        let raw = h as isize;
        // Windows 8+ pseudo-token handles: GetCurrentProcessToken (-4),
        // GetCurrentThreadToken (-5), GetCurrentThreadEffectiveToken (-6).
        // Per Windows docs, all three grant TOKEN_QUERY | TOKEN_QUERY_SOURCE (0x0018);
        // -5 fails with ERROR_NO_TOKEN (1008) when the thread is not impersonating, while
        // -6 returns the active thread impersonation token or falls back to the process token.
        let query = 0x0018;
        let tok = if raw == -4 {
            (*new_process_token_handle(query)).clone()
        } else if raw == -5 || raw == -6 {
            if let Some(active) = current_thread_impersonation_token() {
                if active.anonymous { return Err(1347); } // ERROR_CANT_OPEN_ANONYMOUS
                Self { access: query, ..(*active).clone() }
            } else if raw == -5 {
                return Err(1008); // ERROR_NO_TOKEN
            } else {
                (*new_process_token_handle(query)).clone()
            }
        } else if let Some(tok) = handles::get_as::<Self>(h) {
            (*tok).clone()
        } else if handles::get(h).is_some_and(|o| o.type_name() == "Token") {
            (*new_process_token_handle(0x000f_01ff)).clone()
        } else {
            return Err(ERROR_INVALID_HANDLE);
        };
        if tok.access & required_access != required_access {
            return Err(ERROR_ACCESS_DENIED);
        }
        Ok(tok)
    }
}

fn new_process_token_handle(access: u32) -> Arc<TokenObj> {
    static PROCESS: std::sync::OnceLock<TokenObj> = std::sync::OnceLock::new();
    let root = PROCESS.get_or_init(|| TokenObj {
        token_type: TOKEN_PRIMARY,
        imp_level: SECURITY_IMPERSONATION,
        access: 0,
        token_id: NEXT_LUID.fetch_add(1, Ordering::Relaxed),
        auth_id: 0x3e7,
        state: Arc::new(std::sync::Mutex::new(token_state::State::process())),
        anonymous: false,
    });
    Arc::new(TokenObj { access, ..root.clone() })
}

fn new_token_obj(token_type: u32, imp_level: u32, access: u32) -> Arc<TokenObj> {
    let root = new_process_token_handle(access);
    root.duplicate(token_type, imp_level, access, root.snapshot())
}

fn build_sid(authority: u8, subs: &[u32]) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + 4 * subs.len());
    v.push(1); // SID_REVISION
    v.push(subs.len() as u8);
    v.extend_from_slice(&[0, 0, 0, 0, 0, authority]);
    for &s in subs {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

fn token_is_elevated(state: &token_state::State) -> bool {
    let admin = build_sid(5, &[32, 544]);
    !state.filtered && state.groups.iter().any(|(sid, flags)| {
        sid == &admin && flags & (SE_GROUP_ENABLED | 16) == SE_GROUP_ENABLED
    })
}

// SetSystemTime and SetLocalTime require the calling process to hold
// SeSystemtimePrivilege, even when disabled. Both temporary activation
// and clock updates are outside the guest runtime.
pub(crate) fn has_systemtime_privilege() -> bool {
    token_default_privileges().iter().any(|&(luid, _)| luid == 12)
}

// RtlNewInstanceSecurityObject compares the same ModifiedId returned by
// GetTokenInformation(TokenStatistics). Query access is required in both.
pub(crate) fn token_modified_id(token: HANDLE) -> Result<u64, u32> {
    TokenObj::resolve(token, 0x0008).map(|tok| tok.snapshot().modified_id)
}

pub(crate) fn token_user_sid() -> Vec<u8> {
    // S-1-5-1000 (consistent with existing TokenUser SID layout)
    build_sid(5, &[1000])
}

pub(crate) const ACCOUNT_DOMAIN_SUBS: [u32; 4] = [21, 1000, 2000, 3000];

/// TokenUser for NtOpenThreadToken(OpenAsSelf=TRUE), with process fallback
/// only when there is no thread token. Keep the token private to this query.
pub(crate) fn effective_user_sid() -> Result<Vec<u8>, NTSTATUS> {
    let token = current_thread_impersonation_token()
        .unwrap_or_else(|| new_process_token_handle(0x0008));
    if token.anonymous || (token.token_type == TOKEN_IMPERSONATION && token.imp_level == 0) {
        return Err(0xc000_00a6u32 as i32); // STATUS_CANT_OPEN_ANONYMOUS
    }
    // All supported non-anonymous duplicates have the same TokenUser SID.
    Ok(token_user_sid())
}

fn token_primary_group_sid() -> Vec<u8> {
    // S-1-5-32-545 (BUILTIN\Users)
    build_sid(5, &[32, 545])
}

fn token_integrity_sid() -> Vec<u8> {
    // The standard guest is a member of BUILTIN\Users at medium integrity.
    build_sid(16, &[0x2000])
}

fn token_default_groups() -> Vec<(Vec<u8>, u32)> {
    let std_attrs = SE_GROUP_MANDATORY | SE_GROUP_ENABLED_BY_DEFAULT | SE_GROUP_ENABLED;
    vec![
        (build_sid(5, &[32, 545]), std_attrs), // BUILTIN\Users
        (build_sid(1, &[0]), std_attrs),       // Everyone (World)
        (build_sid(5, &[4]), std_attrs),       // Interactive
        (build_sid(5, &[11]), std_attrs),      // Authenticated Users
        (build_sid(5, &[5, 0, 1]), std_attrs | SE_GROUP_LOGON_ID), // Logon SID
        (token_integrity_sid(), SE_GROUP_INTEGRITY | SE_GROUP_INTEGRITY_ENABLED),
    ]
}

fn token_default_privileges() -> Vec<(u64, u32)> {
    // Standard Windows user token always holds SeChangeNotifyPrivilege (23) enabled by default.
    vec![(23u64, SE_PRIVILEGE_ENABLED_BY_DEFAULT | SE_PRIVILEGE_ENABLED)]
}

fn sid_hash_byte(sid: &[u8]) -> u8 {
    if sid.len() < 8 {
        return 0;
    }
    let sub_count = sid[1] as usize;
    if sub_count > 0 && sid.len() >= 8 + sub_count * 4 {
        // Low byte of the final SubAuthority (little-endian u32), matching Windows RtlSidHashInitialize.
        sid[8 + (sub_count - 1) * 4]
    } else {
        sid[7]
    }
}

fn populate_sid_hash(hash_out: &mut [u64; 32], sids: &[(Vec<u8>, u32)]) {
    for (i, (sid, _)) in sids.iter().take(64).enumerate() {
        let b = sid_hash_byte(sid);
        let bit = 1u64 << i;
        hash_out[(b & 0x0F) as usize] |= bit;
        hash_out[16 + ((b >> 4) as usize)] |= bit;
    }
}

unsafe fn write_token_groups(groups: &[(Vec<u8>, u32)], buf: *mut u8, buf_len: u32, ret_len: *mut u32) -> BOOL {
    // TOKEN_GROUPS on x64: DWORD GroupCount (offset 0), 4-byte pad, SID_AND_ATTRIBUTES[N] (offset 8, 16 bytes each)
    let header_sz = 8usize;
    let entries_sz = groups.len() * 16;
    let sids_sz: usize = groups.iter().map(|(s, _)| s.len()).sum();
    let need = (header_sz + entries_sz + sids_sz) as u32;
    std::ptr::write_unaligned(ret_len, need);
    if buf.is_null() || buf_len < need {
        return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    std::ptr::write_bytes(buf, 0, need as usize);
    std::ptr::write_unaligned(buf as *mut u32, groups.len() as u32);
    let mut sid_off = header_sz + entries_sz;
    for (i, (sid, attrs)) in groups.iter().enumerate() {
        let dst = buf.add(sid_off);
        std::ptr::copy_nonoverlapping(sid.as_ptr(), dst, sid.len());
        let ent = buf.add(header_sz + i * 16);
        std::ptr::write_unaligned(ent as *mut usize, dst as usize);
        std::ptr::write_unaligned(ent.add(8) as *mut u32, *attrs);
        sid_off += sid.len();
    }
    TRUE
}

unsafe fn write_u32_token_info(val: u32, buf: *mut u8, buf_len: u32, ret_len: *mut u32) -> BOOL {
    std::ptr::write_unaligned(ret_len, 4);
    if buf.is_null() || buf_len < 4 {
        return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    std::ptr::write_unaligned(buf as *mut u32, val);
    TRUE
}

pub unsafe extern "win64" fn AllocateLocallyUniqueId(luid: *mut u64) -> BOOL {
    if luid.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    luid.write_unaligned(NEXT_LUID.fetch_add(1, Ordering::Relaxed));
    TRUE
}

pub unsafe extern "win64" fn PrivilegeCheck(token: HANDLE, privs: *mut c_void, result: *mut BOOL) -> BOOL {
    match privilege_check(token, privs.cast(), result.cast(), true) {
        Ok(()) => TRUE,
        Err(code) => err(code, FALSE),
    }
}

pub unsafe extern "win64" fn OpenProcessToken(process: HANDLE, access: u32, out: *mut HANDLE) -> BOOL {
    if out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if !trustee::valid_outputs(&[(out as usize, 8)]) {
        return err(crate::types::err::ERROR_NOACCESS, FALSE);
    }
    if !crate::kernel32::process::is_self(process) {
        return err(ERROR_INVALID_HANDLE, FALSE);
    }
    let access = TokenObj::access_mask(access);
    std::ptr::write_unaligned(out, handles::insert(new_process_token_handle(access)));
    TRUE
}

fn thread_impersonation_tokens() -> &'static std::sync::Mutex<std::collections::HashMap<u32, Arc<TokenObj>>> {
    static TOKENS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u32, Arc<TokenObj>>>> =
        std::sync::OnceLock::new();
    TOKENS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

struct ThreadImpersonationCleanup(std::cell::Cell<u32>);

impl Drop for ThreadImpersonationCleanup {
    fn drop(&mut self) {
        let tid = self.0.replace(0);
        if tid != 0 {
            thread_impersonation_tokens()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&tid);
        }
    }
}

thread_local! {
    static THREAD_IMPERSONATION_CLEANUP: ThreadImpersonationCleanup =
        const { ThreadImpersonationCleanup(std::cell::Cell::new(0)) };
}

/// win32k GetProcessLuid uses the recipient's impersonation token only
/// at SecurityImpersonation or above. All guest windows share one process.
pub(crate) fn window_logon_id(tid: u32) -> u64 {
    let id = thread_impersonation_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&tid)
        .filter(|t| t.imp_level >= SECURITY_IMPERSONATION)
        .map(|t| t.auth_id);
    id.unwrap_or_else(|| new_process_token_handle(0).auth_id)
}

fn current_thread_impersonation_token() -> Option<Arc<TokenObj>> {
    let tid = unsafe { crate::kernel32::threads::GetCurrentThreadId() };
    thread_impersonation_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&tid)
        .cloned()
}

fn set_current_thread_impersonation_token(tok: Option<Arc<TokenObj>>) {
    let tid = unsafe { crate::kernel32::threads::GetCurrentThreadId() };
    let mut map = thread_impersonation_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match tok {
        Some(t) => {
            map.insert(tid, t);
            let _ = THREAD_IMPERSONATION_CLEANUP.try_with(|c| c.0.set(tid));
        }
        None => {
            map.remove(&tid);
            let _ = THREAD_IMPERSONATION_CLEANUP.try_with(|c| c.0.set(0));
        }
    }
}

pub unsafe extern "win64" fn OpenThreadToken(
    thread: HANDLE,
    access: u32,
    _open_as_self: BOOL,
    out: *mut HANDLE,
) -> BOOL {
    if out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if !trustee::valid_outputs(&[(out as usize, 8)]) {
        return err(crate::types::err::ERROR_NOACCESS, FALSE);
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let tid = crate::kernel32::threads::GetThreadId(thread);
    if tid == 0 {
        return err(ERROR_INVALID_HANDLE, FALSE);
    }
    let active = thread_impersonation_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&tid)
        .cloned();
    let Some(tok) = active else {
        // ERROR_NO_TOKEN = 1008 when thread is not impersonating.
        return err(1008, FALSE);
    };
    if tok.anonymous {
        return err(1347, FALSE); // ERROR_CANT_OPEN_ANONYMOUS
    }
    let h = handles::insert(Arc::new(TokenObj {
        access: TokenObj::access_mask(access),
        ..(*tok).clone()
    }));
    std::ptr::write_unaligned(out, h);
    TRUE
}

pub unsafe extern "win64" fn GetTokenInformation(
    token: HANDLE,
    info_class: u32,
    buf: *mut u8,
    buf_len: u32,
    ret_len: *mut u32,
) -> BOOL {
    if ret_len.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if !trustee::valid_outputs(&[(ret_len as usize, 4), (buf as usize, buf_len as usize)]) {
        return err(crate::types::err::ERROR_NOACCESS, FALSE);
    }
    // TokenSource (7) requires TOKEN_QUERY_SOURCE (0x0010); all other classes require TOKEN_QUERY (0x0008).
    let required_access = if info_class == 7 { 0x0010 } else { 0x0008 };
    let tok = match TokenObj::resolve(token, required_access) {
        Ok(t) => t,
        Err(e) => {
            std::ptr::write_unaligned(ret_len, 0);
            return err(e, FALSE);
        }
    };
    let state = tok.snapshot();
    match info_class {
        // TokenUser (1): TOKEN_USER { SID_AND_ATTRIBUTES { PSID @0, DWORD Attrs @8 } } + user SID
        1 => {
            let sid = token_user_sid();
            let need = (16 + sid.len()) as u32;
            std::ptr::write_unaligned(ret_len, need);
            if buf.is_null() || buf_len < need {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            std::ptr::write_bytes(buf, 0, need as usize);
            let dst = buf.add(16);
            std::ptr::copy_nonoverlapping(sid.as_ptr(), dst, sid.len());
            std::ptr::write_unaligned(buf as *mut usize, dst as usize);
            buf.add(8).cast::<u32>().write_unaligned(state.user_attrs);
            TRUE
        }
        // TokenGroups (2): TOKEN_GROUPS
        2 => {
            write_token_groups(&state.groups, buf, buf_len, ret_len)
        }
        // TokenPrivileges (3): TOKEN_PRIVILEGES { DWORD PrivilegeCount; LUID_AND_ATTRIBUTES[N] (12 bytes each) }
        3 => {
            let privs = &state.privileges;
            let need = (4 + privs.len() * 12) as u32;
            std::ptr::write_unaligned(ret_len, need);
            if buf.is_null() || buf_len < need {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            std::ptr::write_bytes(buf, 0, need as usize);
            std::ptr::write_unaligned(buf as *mut u32, privs.len() as u32);
            for (i, &(luid, attrs)) in privs.iter().enumerate() {
                let ent = buf.add(4 + i * 12);
                std::ptr::write_unaligned(ent as *mut u64, luid);
                std::ptr::write_unaligned(ent.add(8) as *mut u32, attrs);
            }
            TRUE
        }
        // TokenOwner (4): TOKEN_OWNER { PSID Owner } + user SID
        4 => {
            let sid = state.owner;
            let need = (8 + sid.len()) as u32;
            std::ptr::write_unaligned(ret_len, need);
            if buf.is_null() || buf_len < need {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            let dst = buf.add(8);
            std::ptr::copy_nonoverlapping(sid.as_ptr(), dst, sid.len());
            std::ptr::write_unaligned(buf as *mut usize, dst as usize);
            TRUE
        }
        // TokenPrimaryGroup (5): TOKEN_PRIMARY_GROUP { PSID PrimaryGroup } + primary group SID
        5 => {
            let sid = state.primary_group;
            let need = (8 + sid.len()) as u32;
            std::ptr::write_unaligned(ret_len, need);
            if buf.is_null() || buf_len < need {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            let dst = buf.add(8);
            std::ptr::copy_nonoverlapping(sid.as_ptr(), dst, sid.len());
            std::ptr::write_unaligned(buf as *mut usize, dst as usize);
            TRUE
        }
        // TokenDefaultDacl may point to a variable-sized ACL or a null DACL.
        6 => {
            let need = 8 + state.dacl.len() as u32;
            ret_len.write_unaligned(need);
            if buf.is_null() || buf_len < need {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            let acl = if state.dacl.is_empty() {
                std::ptr::null_mut()
            } else {
                let acl = buf.add(8);
                std::ptr::copy_nonoverlapping(state.dacl.as_ptr(), acl, state.dacl.len());
                acl
            };
            buf.cast::<*mut u8>().write_unaligned(acl);
            TRUE
        }
        // TokenSource (7): TOKEN_SOURCE { CHAR SourceName[8]; LUID SourceIdentifier } (16 bytes)
        7 => {
            let need = 16u32;
            std::ptr::write_unaligned(ret_len, need);
            if buf.is_null() || buf_len < need {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            std::ptr::write_bytes(buf, 0, 16);
            std::ptr::copy_nonoverlapping(b"User32\0\0".as_ptr(), buf, 8);
            std::ptr::write_unaligned(buf.add(8) as *mut u64, tok.auth_id);
            TRUE
        }
        // TokenType (8): TOKEN_TYPE (TokenPrimary=1 or TokenImpersonation=2)
        8 => write_u32_token_info(tok.token_type, buf, buf_len, ret_len),
        // TokenImpersonationLevel (9): valid only for impersonation tokens; primary tokens return ERROR_INVALID_PARAMETER on Windows.
        9 => {
            if tok.token_type != TOKEN_IMPERSONATION {
                std::ptr::write_unaligned(ret_len, 0);
                return err(ERROR_INVALID_PARAMETER, FALSE);
            }
            write_u32_token_info(tok.imp_level, buf, buf_len, ret_len)
        }
        // TokenStatistics (10): TOKEN_STATISTICS (56 bytes on x64)
        10 => {
            let need = 56u32;
            std::ptr::write_unaligned(ret_len, need);
            if buf.is_null() || buf_len < need {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            std::ptr::write_bytes(buf, 0, 56);
            std::ptr::write_unaligned(buf.add(0) as *mut u64, tok.token_id);
            std::ptr::write_unaligned(buf.add(8) as *mut u64, tok.auth_id);
            std::ptr::write_unaligned(buf.add(16) as *mut i64, i64::MAX); // ExpirationTime (no expiry)
            std::ptr::write_unaligned(buf.add(24) as *mut u32, tok.token_type);
            std::ptr::write_unaligned(buf.add(28) as *mut u32, tok.imp_level);
            std::ptr::write_unaligned(buf.add(32) as *mut u32, 4096); // DynamicCharged
            std::ptr::write_unaligned(buf.add(36) as *mut u32, 4096); // DynamicAvailable
            std::ptr::write_unaligned(buf.add(40) as *mut u32, state.groups.len() as u32);
            std::ptr::write_unaligned(buf.add(44) as *mut u32, state.privileges.len() as u32);
            std::ptr::write_unaligned(buf.add(48) as *mut u64, state.modified_id);
            TRUE
        }
        // TokenRestrictedSids (11): TOKEN_GROUPS
        11 => write_token_groups(&state.restricted, buf, buf_len, ret_len),
        // TokenSessionId (12) -> 1
        12 => write_u32_token_info(1, buf, buf_len, ret_len),
        // TokenGroupsAndPrivileges (13) includes embedded restricted SIDs.
        13 => token_state::composite(&tok, &state, false, buf, buf_len, ret_len),
        // TokenSessionReference (14): reserved; Windows returns ERROR_INVALID_PARAMETER.
        14 => {
            std::ptr::write_unaligned(ret_len, 0);
            err(ERROR_INVALID_PARAMETER, FALSE)
        }
        // TokenSandBoxInert (15) -> 0
        15 => write_u32_token_info(0, buf, buf_len, ret_len),
        // TokenAuditPolicy (16): requires SeSecurityPrivilege; standard user gets ERROR_PRIVILEGE_NOT_HELD.
        16 => {
            std::ptr::write_unaligned(ret_len, 0);
            err(ERROR_PRIVILEGE_NOT_HELD, FALSE)
        }
        // TokenOrigin (17): TOKEN_ORIGIN { LUID OriginatingLogonSession } (8 bytes)
        17 => {
            std::ptr::write_unaligned(ret_len, 8);
            if buf.is_null() || buf_len < 8 {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            std::ptr::write_unaligned(buf as *mut u64, tok.auth_id);
            TRUE
        }
        // TokenElevationType (18): TokenElevationTypeDefault (1)
        18 => write_u32_token_info(1, buf, buf_len, ret_len),
        // TokenLinkedToken (19): non-split (default) token has no linked UAC token -> ERROR_NO_SUCH_LOGON_SESSION (1312)
        19 => {
            std::ptr::write_unaligned(ret_len, 0);
            err(ERROR_NO_SUCH_LOGON_SESSION, FALSE)
        }
        // TokenElevation (20): based on the guest administrator group
        20 => write_u32_token_info(token_is_elevated(&state) as u32, buf, buf_len, ret_len),
        // TokenHasRestrictions and TokenAccessInformation.
        21 => write_u32_token_info(state.filtered as u32, buf, buf_len, ret_len),
        22 => token_state::composite(&tok, &state, true, buf, buf_len, ret_len),
        // TokenVirtualizationAllowed (23) -> 0
        23 => write_u32_token_info(0, buf, buf_len, ret_len),
        // TokenVirtualizationEnabled (24) -> 0
        24 => write_u32_token_info(0, buf, buf_len, ret_len),
        // TokenIntegrityLevel (25): TOKEN_MANDATORY_LABEL from the current group list
        25 => {
            let sid = state.integrity();
            let need = (16 + sid.len()) as u32;
            std::ptr::write_unaligned(ret_len, need);
            if buf.is_null() || buf_len < need {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            std::ptr::write_bytes(buf, 0, need as usize);
            let dst = buf.add(16);
            std::ptr::copy_nonoverlapping(sid.as_ptr(), dst, sid.len());
            std::ptr::write_unaligned(buf as *mut usize, dst as usize);
            std::ptr::write_unaligned(buf.add(8) as *mut u32, SE_GROUP_INTEGRITY);
            TRUE
        }
        // TokenUIAccess (26) -> 0
        26 => write_u32_token_info(0, buf, buf_len, ret_len),
        // TokenMandatoryPolicy (27) -> TOKEN_MANDATORY_POLICY_NO_WRITE_UP (1)
        27 => write_u32_token_info(state.mandatory_policy, buf, buf_len, ret_len),
        // TokenLogonSid is a subset of the token's actual groups.
        28 => {
            let logon = state.groups.iter().filter(|(_, attrs)| attrs & SE_GROUP_LOGON_ID == SE_GROUP_LOGON_ID)
                .cloned().collect::<Vec<_>>();
            write_token_groups(&logon, buf, buf_len, ret_len)
        }
        // TokenIsAppContainer (29) -> 0
        29 => write_u32_token_info(0, buf, buf_len, ret_len),
        // TokenCapabilities (30): empty TOKEN_GROUPS
        30 => write_token_groups(&[], buf, buf_len, ret_len),
        // TokenAppContainerSid (31): TOKEN_APPCONTAINER_INFORMATION { PSID TokenAppContainer = NULL } (8 bytes)
        31 => {
            std::ptr::write_unaligned(ret_len, 8);
            if buf.is_null() || buf_len < 8 {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            std::ptr::write_unaligned(buf as *mut usize, 0);
            TRUE
        }
        // TokenAppContainerNumber (32) -> 0
        32 => write_u32_token_info(0, buf, buf_len, ret_len),
        // TokenUserClaimAttributes (33), TokenDeviceClaimAttributes (34),
        // TokenRestrictedUserClaimAttributes (35), TokenRestrictedDeviceClaimAttributes (36),
        // TokenSecurityAttributes (39), TokenSingletonAttributes (43):
        // CLAIM_SECURITY_ATTRIBUTES_INFORMATION / TOKEN_SECURITY_ATTRIBUTES_INFORMATION (16 bytes on x64):
        // { WORD Version=1, WORD Reserved=0, DWORD AttributeCount=0, PVOID pAttributeV1=NULL }
        33 | 34 | 35 | 36 | 39 | 43 => {
            std::ptr::write_unaligned(ret_len, 16);
            if buf.is_null() || buf_len < 16 {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            std::ptr::write_bytes(buf, 0, 16);
            std::ptr::write_unaligned(buf as *mut u16, 1); // Version = 1
            TRUE
        }
        // TokenDeviceGroups (37), TokenRestrictedDeviceGroups (38): empty TOKEN_GROUPS
        37 | 38 => write_token_groups(&[], buf, buf_len, ret_len),
        // TokenIsRestricted (40) tests the restricting SID list.
        40 => write_u32_token_info(!state.restricted.is_empty() as u32, buf, buf_len, ret_len),
        // TokenProcessTrustLevel (41): PSID = NULL (8 bytes)
        41 => {
            std::ptr::write_unaligned(ret_len, 8);
            if buf.is_null() || buf_len < 8 {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            std::ptr::write_unaligned(buf as *mut usize, 0);
            TRUE
        }
        // TokenPrivateNameSpace (42) -> 0
        42 => write_u32_token_info(0, buf, buf_len, ret_len),
        // TokenBnoIsolation (44): TOKEN_BNO_ISOLATION_INFORMATION { PWSTR IsolationPrefix=NULL, BOOLEAN IsolationEnabled=0 } (16 bytes)
        44 => {
            std::ptr::write_unaligned(ret_len, 16);
            if buf.is_null() || buf_len < 16 {
                return err(crate::types::err::ERROR_INSUFFICIENT_BUFFER, FALSE);
            }
            std::ptr::write_bytes(buf, 0, 16);
            TRUE
        }
        // TokenChildProcessFlags (45), TokenIsLessPrivilegedAppContainer (46),
        // TokenIsSandboxed (47), TokenIsAppSilo (48) -> 0
        45 | 46 | 47 | 48 => write_u32_token_info(0, buf, buf_len, ret_len),
        // Invalid / out-of-range TOKEN_INFORMATION_CLASS: Windows returns FALSE with ERROR_INVALID_PARAMETER.
        _ => {
            std::ptr::write_unaligned(ret_len, 0);
            err(ERROR_INVALID_PARAMETER, FALSE)
        }
    }
}

pub unsafe extern "win64" fn DuplicateToken(existing: HANDLE, imp_level: u32, out: *mut HANDLE) -> BOOL {
    DuplicateTokenEx(existing, 0x0c, std::ptr::null_mut(), imp_level, TOKEN_IMPERSONATION, out)
}

pub unsafe extern "win64" fn DuplicateTokenEx(
    existing: HANDLE,
    access: u32,
    _attr: *mut c_void,
    imp_level: u32,
    token_type: u32,
    out: *mut HANDLE,
) -> BOOL {
    if out.is_null() || !matches!(token_type, TOKEN_PRIMARY | TOKEN_IMPERSONATION) || imp_level > 3 {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if !trustee::valid_outputs(&[(out as usize, 8)]) {
        return err(crate::types::err::ERROR_NOACCESS, FALSE);
    }
    let original = match TokenObj::resolve(existing, 0x0002) {
        Ok(t) => t,
        Err(e) => return err(e, FALSE),
    };
    if original.token_type == TOKEN_IMPERSONATION && imp_level > original.imp_level {
        return err(1346, FALSE);
    }
    let new_access = if access == 0 { original.access } else { TokenObj::access_mask(access) };
    std::ptr::write_unaligned(out, handles::insert(original.duplicate(token_type, imp_level, new_access, original.snapshot())));
    TRUE
}

pub unsafe extern "win64" fn ImpersonateLoggedOnUser(token: HANDLE) -> BOOL {
    let original = match TokenObj::resolve(token, 0x0008 /* TOKEN_QUERY */) {
        Ok(t) => t,
        Err(e) => return err(e, FALSE),
    };
    let required = if original.token_type == TOKEN_IMPERSONATION {
        0x0004 // TOKEN_IMPERSONATE
    } else {
        0x0002 // TOKEN_DUPLICATE
    };
    if (original.access & required) != required {
        return err(ERROR_ACCESS_DENIED, FALSE);
    }
    let imp_level = if original.token_type == TOKEN_IMPERSONATION {
        original.imp_level
    } else {
        SECURITY_IMPERSONATION
    };
    if imp_level < SECURITY_IMPERSONATION {
        return err(1346, FALSE); // ERROR_BAD_IMPERSONATION_LEVEL
    }
    let imp = Arc::new(TokenObj {
        token_type: TOKEN_IMPERSONATION,
        imp_level,
        ..original
    });
    set_current_thread_impersonation_token(Some(imp));
    TRUE
}

pub unsafe extern "win64" fn ImpersonateNamedPipeClient(h_named_pipe: HANDLE) -> BOOL {
    const ERROR_INVALID_FUNCTION: u32 = 1;
    const ERROR_CANNOT_IMPERSONATE: u32 = 1368;

    let Some(file_obj) = crate::kernel32::file::get_file(h_named_pipe) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    if file_obj.kind != crate::kernel32::file::FileKind::Pipe {
        return err(ERROR_INVALID_FUNCTION, FALSE);
    }
    if file_obj.fd() < 0 {
        return err(ERROR_CANNOT_IMPERSONATE, FALSE);
    }
    let imp = new_token_obj(
        TOKEN_IMPERSONATION,
        SECURITY_IMPERSONATION,
        TokenObj::access_mask(0x000F_01FF),
    );
    set_current_thread_impersonation_token(Some(imp));
    TRUE
}

pub unsafe extern "win64" fn RevertToSelf() -> BOOL {
    set_current_thread_impersonation_token(None);
    TRUE
}

/// Well-known privilege LUIDs (winnt.h SE_*_PRIVILEGE values).
const PRIVILEGES: &[(&str, u32)] = &[
    ("SeCreateTokenPrivilege", 2),
    ("SeAssignPrimaryTokenPrivilege", 3),
    ("SeLockMemoryPrivilege", 4),
    ("SeIncreaseQuotaPrivilege", 5),
    ("SeMachineAccountPrivilege", 6),
    ("SeTcbPrivilege", 7),
    ("SeSecurityPrivilege", 8),
    ("SeTakeOwnershipPrivilege", 9),
    ("SeLoadDriverPrivilege", 10),
    ("SeSystemProfilePrivilege", 11),
    ("SeSystemtimePrivilege", 12),
    ("SeProfileSingleProcessPrivilege", 13),
    ("SeIncreaseBasePriorityPrivilege", 14),
    ("SeCreatePagefilePrivilege", 15),
    ("SeCreatePermanentPrivilege", 16),
    ("SeBackupPrivilege", 17),
    ("SeRestorePrivilege", 18),
    ("SeShutdownPrivilege", 19),
    ("SeDebugPrivilege", 20),
    ("SeAuditPrivilege", 21),
    ("SeSystemEnvironmentPrivilege", 22),
    ("SeChangeNotifyPrivilege", 23),
    ("SeRemoteShutdownPrivilege", 24),
    ("SeUndockPrivilege", 25),
    ("SeSyncAgentPrivilege", 26),
    ("SeEnableDelegationPrivilege", 27),
    ("SeManageVolumePrivilege", 28),
    ("SeImpersonatePrivilege", 29),
    ("SeCreateGlobalPrivilege", 30),
    ("SeTrustedCredManAccessPrivilege", 31),
    ("SeRelabelPrivilege", 32),
    ("SeIncreaseWorkingSetPrivilege", 33),
    ("SeTimeZonePrivilege", 34),
    ("SeCreateSymbolicLinkPrivilege", 35),
    ("SeDelegateSessionUserImpersonatePrivilege", 36),
];

// Wine 12.0-rc2 dlls/advapi32/advapi.c, Copyright 1995 Sven Verdoolaege
// (LGPL-2.1-or-later). Use the built-in MSI resolver directly. Its optional
// argument-offset output is not exposed by this three-parameter interface.
pub unsafe extern "win64" fn CommandLineFromMsiDescriptor(
    descriptor: LPCWSTR,
    out: LPWSTR,
    len: *mut u32,
) -> u32 {
    crate::misc::msi::MsiProvideComponentFromDescriptorW(descriptor, out, len, std::ptr::null_mut())
}

// ------------------------------------------------------------------ user

fn host_user() -> String {
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_name.is_null() {
            return std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned();
        }
    }
    std::env::var("USER").unwrap_or_else(|_| "player".into())
}

/// `*size` is in characters and includes the terminator on success.
pub unsafe extern "win64" fn GetUserNameW(buf: LPWSTR, size: *mut u32) -> BOOL {
    if size.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let w = crate::strings::to_wide_z(&host_user());
    if buf.is_null() || (*size as usize) < w.len() {
        *size = w.len() as u32;
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    std::ptr::copy_nonoverlapping(w.as_ptr(), buf, w.len());
    *size = w.len() as u32;
    TRUE
}

pub unsafe extern "win64" fn GetUserNameA(buf: LPSTR, size: *mut u32) -> BOOL {
    if size.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let u = host_user();
    let needed = (u.len() + 1) as u32;
    if buf.is_null() || *size < needed {
        *size = needed;
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    crate::strings::write_ansi_trunc(&u, buf, *size as usize);
    *size = needed;
    TRUE
}

/// `BuildExplicitAccessWithNameW`: initializes a 48-byte `EXPLICIT_ACCESS_W`
/// (`accctrl.h`, x64) with `TRUSTEE_IS_NAME` (1) and `TRUSTEE_IS_UNKNOWN` (0).
pub unsafe extern "win64" fn BuildExplicitAccessWithNameW(
    p_explicit_access: *mut u8,
    p_trustee_name: LPWSTR,
    access_permissions: u32,
    access_mode: u32,
    inheritance: u32,
) {
    if p_explicit_access.is_null() {
        return;
    }
    std::ptr::write_bytes(p_explicit_access, 0, 48);
    std::ptr::write_unaligned(p_explicit_access as *mut u32, access_permissions);
    std::ptr::write_unaligned(p_explicit_access.add(4) as *mut u32, access_mode);
    std::ptr::write_unaligned(p_explicit_access.add(8) as *mut u32, inheritance);
    // TRUSTEE_W starts at +16: pMultipleTrustee@16, MultipleTrusteeOperation@24,
    // TrusteeForm@28 (= 1 TRUSTEE_IS_NAME), TrusteeType@32 (= 0 TRUSTEE_IS_UNKNOWN),
    // ptstrName@40.
    std::ptr::write_unaligned(p_explicit_access.add(28) as *mut u32, 1u32);
    std::ptr::write_unaligned(p_explicit_access.add(40) as *mut LPWSTR, p_trustee_name);
}

const SE_OWNER_DEFAULTED: u16 = 0x0001;
const SE_GROUP_DEFAULTED: u16 = 0x0002;
const SE_DACL_PRESENT: u16 = 0x0004;
const SE_DACL_DEFAULTED: u16 = 0x0008;
const SE_SACL_PRESENT: u16 = 0x0010;
const SE_SACL_DEFAULTED: u16 = 0x0020;
const SE_SELF_RELATIVE: u16 = 0x8000;

use crate::types::err::ERROR_NONE_MAPPED;
const ERROR_INVALID_SID: u32 = 1337;
const ERROR_INVALID_SECURITY_DESCR: u32 = 1338;

const TRUSTEE_IS_SID: u32 = 0;
const TRUSTEE_IS_NAME: u32 = 1;

const NOT_USED_ACCESS: u32 = 0;
const GRANT_ACCESS: u32 = 1;
const SET_ACCESS: u32 = 2;
const DENY_ACCESS: u32 = 3;
const REVOKE_ACCESS: u32 = 4;
const SET_AUDIT_SUCCESS: u32 = 5;
const SET_AUDIT_FAILURE: u32 = 6;

const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;
const SYSTEM_AUDIT_ACE_TYPE: u8 = 2;
const SUCCESSFUL_ACCESS_ACE_FLAG: u8 = 0x40;
const FAILED_ACCESS_ACE_FLAG: u8 = 0x80;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedAce {
    ace_type: u8,
    ace_flags: u8,
    mask: u32,
    sid: Vec<u8>,
    /// Verbatim payload (after the 4-byte ACE_HEADER) for non-standard ACE types.
    raw_body: Option<Vec<u8>>,
}

unsafe fn read_sid_bytes(ptr: *const u8) -> Result<Vec<u8>, u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_SID);
    }
    let rev = std::ptr::read_unaligned(ptr);
    let sub_count = std::ptr::read_unaligned(ptr.add(1));
    if rev != 1 || sub_count > 15 {
        return Err(ERROR_INVALID_SID);
    }
    let len = 8 + 4 * (sub_count as usize);
    Ok(std::slice::from_raw_parts(ptr, len).to_vec())
}

fn parse_string_sid(s: &str) -> Option<Vec<u8>> {
    let rest = s.strip_prefix("S-").or_else(|| s.strip_prefix("s-"))?;
    let mut parts = rest.split('-');
    let rev: u8 = parts.next()?.parse().ok()?;
    if rev != 1 {
        return None;
    }
    let auth_str = parts.next()?;
    let auth: u64 = if let Some(hex) = auth_str
        .strip_prefix("0x")
        .or_else(|| auth_str.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()?
    } else {
        auth_str.parse().ok()?
    };
    if auth > 0x0000_FFFF_FFFF_FFFF {
        return None;
    }
    let mut subs = Vec::new();
    for p in parts {
        if subs.len() >= 15 {
            return None;
        }
        subs.push(p.parse::<u32>().ok()?);
    }
    let mut out = Vec::with_capacity(8 + subs.len() * 4);
    out.push(1);
    out.push(subs.len() as u8);
    out.extend_from_slice(&auth.to_be_bytes()[2..8]);
    for sub in subs {
        out.extend_from_slice(&sub.to_le_bytes());
    }
    Some(out)
}

fn resolve_account_name_to_sid(name: &str) -> Result<Vec<u8>, u32> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if let Some(sid) = parse_string_sid(trimmed) {
        return Ok(sid);
    }
    if let Some((sid, _, _)) = names::known_account(trimmed) {
        return Ok(sid);
    }
    // Never accept a mismatched qualified domain just because the unqualified
    // name or SDDL alias would be recognized.
    let upper = trimmed.to_ascii_uppercase();
    let short = upper.strip_prefix(".\\").unwrap_or(upper.as_str());
    match short {
        "EVERYONE" | "WORLD" | "WD" => Ok(build_sid(1, &[0])),
        "CURRENT_USER" => Ok(token_user_sid()),
        "SYSTEM" | "LOCAL SYSTEM" | "SY" => Ok(build_sid(5, &[18])),
        "LOCAL SERVICE" | "LS" => Ok(build_sid(5, &[19])),
        "NETWORK SERVICE" | "NS" => Ok(build_sid(5, &[20])),
        "AUTHENTICATED USERS" | "AU" => Ok(build_sid(5, &[11])),
        "INTERACTIVE" | "IU" => Ok(build_sid(5, &[4])),
        "ANONYMOUS LOGON" | "AN" => Ok(build_sid(5, &[7])),
        "ADMINISTRATORS" | "BA" => Ok(build_sid(5, &[32, 544])),
        "USERS" | "BU" => Ok(build_sid(5, &[32, 545])),
        "GUESTS" | "BG" => Ok(build_sid(5, &[32, 546])),
        "CREATOR OWNER" | "CO" => Ok(build_sid(3, &[0])),
        "CREATOR GROUP" | "CG" => Ok(build_sid(3, &[1])),
        _ => {
            if let Ok(cur_user) = std::env::var("USER") {
                if !cur_user.is_empty() && short.eq_ignore_ascii_case(&cur_user) {
                    return Ok(token_user_sid());
                }
            }
            Err(ERROR_NONE_MAPPED)
        }
    }
}

/// Resolve the x64 TRUSTEE_A/W layout. Only the name form requires decoding.
unsafe fn resolve_trustee(trustee: *const u8, ansi: bool) -> Result<Vec<u8>, u32> {
    if trustee.is_null() || crate::kernel32::memory::inaccessible(trustee as usize, 32, false).is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let p_mult = std::ptr::read_unaligned(trustee as *const usize);
    let mult_op = std::ptr::read_unaligned(trustee.add(8) as *const u32);
    if p_mult != 0 || mult_op != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let form = std::ptr::read_unaligned(trustee.add(12) as *const u32);
    let name_or_sid = std::ptr::read_unaligned(trustee.add(24) as *const usize);
    match form {
        TRUSTEE_IS_SID => {
            let sid = name_or_sid as *const u8;
            if crate::ntdll::RtlValidSid(sid) == 0
                || crate::kernel32::memory::inaccessible(name_or_sid, crate::ntdll::RtlLengthSid(sid) as usize, false).is_some()
            {
                return Err(ERROR_INVALID_SID);
            }
            read_sid_bytes(sid)
        }
        TRUSTEE_IS_NAME => {
            if !acl::readable_name(name_or_sid as *const u8, ansi) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let name = if ansi {
                crate::strings::from_ansi(name_or_sid as LPCSTR)
            } else {
                crate::strings::from_wide(name_or_sid as LPCWSTR)
            };
            resolve_account_name_to_sid(&name)
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

const ACL_REVISION: u8 = 2;
const ACL_REVISION_DS: u8 = 4;
const INHERITED_ACE: u8 = 0x10;

fn ace_requires_ds_revision(ace_type: u8) -> bool {
    // Object-specific ACE types (ACCESS_ALLOWED_OBJECT_ACE_TYPE..SYSTEM_ALARM_OBJECT_ACE_TYPE,
    // plus their CALLBACK_OBJECT variants) require ACL_REVISION_DS (4) per Win32 ACL spec.
    matches!(ace_type, 5..=8 | 11 | 12 | 15 | 16)
}

fn is_deny_ace_type(ace_type: u8) -> bool {
    // ACCESS_DENIED_ACE_TYPE (1), ACCESS_DENIED_OBJECT_ACE_TYPE (6),
    // ACCESS_DENIED_CALLBACK_ACE_TYPE (10), ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE (12).
    matches!(ace_type, ACCESS_DENIED_ACE_TYPE | 6 | 10 | 12)
}

unsafe fn parse_acl_bytes(ptr: *const u8) -> Result<(u8, Vec<ParsedAce>), u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let rev = std::ptr::read_unaligned(ptr);
    let acl_size = std::ptr::read_unaligned(ptr.add(2) as *const u16) as usize;
    let ace_count = std::ptr::read_unaligned(ptr.add(4) as *const u16) as usize;
    if !(ACL_REVISION..=ACL_REVISION_DS).contains(&rev)
        || acl_size < 8
        || ace_count > (acl_size - 8) / 4
    {
        return Err(ERROR_INVALID_SECURITY_DESCR);
    }
    let mut aces = Vec::with_capacity(ace_count);
    let mut off = 8usize;
    for _ in 0..ace_count {
        if off + 4 > acl_size {
            return Err(ERROR_INVALID_SECURITY_DESCR);
        }
        let ace_ptr = ptr.add(off);
        let ace_type = std::ptr::read_unaligned(ace_ptr);
        let ace_flags = std::ptr::read_unaligned(ace_ptr.add(1));
        let ace_size = std::ptr::read_unaligned(ace_ptr.add(2) as *const u16) as usize;
        if ace_size < 4 || ace_size % 4 != 0 || off + ace_size > acl_size {
            return Err(ERROR_INVALID_SECURITY_DESCR);
        }
        match ace_type {
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_DENIED_ACE_TYPE | SYSTEM_AUDIT_ACE_TYPE => {
                if ace_size < 16 {
                    return Err(ERROR_INVALID_SECURITY_DESCR);
                }
                // A corrupt SID count must never make us read past this ACE.
                if 16 + 4 * usize::from(ace_ptr.add(9).read()) > ace_size {
                    return Err(ERROR_INVALID_SECURITY_DESCR);
                }
                let mask = std::ptr::read_unaligned(ace_ptr.add(4) as *const u32);
                let sid = read_sid_bytes(ace_ptr.add(8))?;
                aces.push(ParsedAce {
                    ace_type,
                    ace_flags,
                    mask,
                    sid,
                    raw_body: None,
                });
            }
            _ => {
                let body = std::slice::from_raw_parts(ace_ptr.add(4), ace_size - 4).to_vec();
                aces.push(ParsedAce {
                    ace_type,
                    ace_flags,
                    mask: 0,
                    sid: Vec::new(),
                    raw_body: Some(body),
                });
            }
        }
        off += ace_size;
    }
    Ok((rev, aces))
}

fn serialize_acl(base_rev: u8, aces: &[ParsedAce]) -> Result<Vec<u8>, u32> {
    if aces.len() > u16::MAX as usize {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut out = vec![0u8; 8];
    for ace in aces {
        let start = out.len();
        out.push(ace.ace_type);
        out.push(ace.ace_flags);
        out.extend_from_slice(&0u16.to_le_bytes()); // AceSize placeholder
        if let Some(body) = &ace.raw_body {
            out.extend_from_slice(body);
        } else {
            out.extend_from_slice(&ace.mask.to_le_bytes());
            out.extend_from_slice(&ace.sid);
        }
        while out.len() % 4 != 0 {
            out.push(0);
        }
        let ace_size = out.len() - start;
        if out.len() > u16::MAX as usize {
            return Err(ERROR_INVALID_PARAMETER);
        }
        out[start + 2..start + 4].copy_from_slice(&(ace_size as u16).to_le_bytes());
    }
    let total_len = out.len() as u16;
    let rev = if base_rev == ACL_REVISION_DS
        || aces.iter().any(|a| ace_requires_ds_revision(a.ace_type))
    {
        ACL_REVISION_DS
    } else {
        base_rev.max(ACL_REVISION)
    };
    out[0] = rev;
    out[1] = 0;
    out[2..4].copy_from_slice(&total_len.to_le_bytes());
    out[4..6].copy_from_slice(&(aces.len() as u16).to_le_bytes());
    out[6..8].copy_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

// SECURITY_DESCRIPTOR_RELATIVE stores DWORD offsets, including when the
// input SID or ACL itself was not aligned. A present NULL ACL has offset 0.
fn pack_relative_parts(control: u16, parts: &[Vec<u8>; 4], order: &[usize]) -> Vec<u8> {
    let mut bytes = vec![0u8; 20];
    bytes[0] = 1;
    bytes[2..4].copy_from_slice(&(control | SE_SELF_RELATIVE).to_le_bytes());
    for &i in order {
        let part = &parts[i];
        if !part.is_empty() {
            let offset = bytes.len() as u32;
            bytes[4 + 4 * i..8 + 4 * i].copy_from_slice(&offset.to_le_bytes());
            bytes.extend_from_slice(part);
            bytes.resize(bytes.len().next_multiple_of(4), 0);
        }
    }
    bytes
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn BuildSecurityDescriptorW(
    p_owner: *const u8,
    p_group: *const u8,
    c_access_entries: u32,
    p_access_entries: *const u8,
    c_audit_entries: u32,
    p_audit_entries: *const u8,
    p_old_sd: *const u8,
    p_size_new_sd: *mut u32,
    p_new_sd: *mut *mut c_void,
) -> u32 {
    build_security_descriptor(
        p_owner, p_group, c_access_entries, p_access_entries, c_audit_entries, p_audit_entries,
        p_old_sd, p_size_new_sd, p_new_sd, false,
    )
}

#[allow(clippy::too_many_arguments)]
unsafe fn build_security_descriptor(
    p_owner: *const u8,
    p_group: *const u8,
    c_access_entries: u32,
    p_access_entries: *const u8,
    c_audit_entries: u32,
    p_audit_entries: *const u8,
    p_old_sd: *const u8,
    p_size_new_sd: *mut u32,
    p_new_sd: *mut *mut c_void,
    ansi: bool,
) -> u32 {
    use acl::MergeTarget;
    use crate::kernel32::memory::inaccessible;
    if p_size_new_sd.is_null()
        || p_new_sd.is_null()
        || inaccessible(p_size_new_sd as usize, 4, true).is_some()
        || inaccessible(p_new_sd as usize, std::mem::size_of::<*mut c_void>(), true).is_some()
        || (c_access_entries > 0 && p_access_entries.is_null())
        || (c_audit_entries > 0 && p_audit_entries.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }

    // Wine 12.0-rc2 dlls/advapi32/security.c, BuildSecurityDescriptorW
    // accepts a self-relative old descriptor. Snapshot all four components
    // before building or publishing anything, including the nested ACLs.
    let (mut control, mut parts) = if p_old_sd.is_null() {
        (0, Default::default())
    } else {
        match descriptor::read_parts(p_old_sd) {
            Some((flags, bytes)) if flags & SE_SELF_RELATIVE != 0 => (flags & !0x4000, bytes),
            _ => return ERROR_INVALID_SECURITY_DESCR,
        }
    };
    for (i, trustee, defaulted) in [
        (0, p_owner, SE_OWNER_DEFAULTED),
        (1, p_group, SE_GROUP_DEFAULTED),
    ] {
        if !trustee.is_null() {
            parts[i] = match resolve_trustee(trustee, ansi) {
                Ok(sid) => sid,
                Err(e) => return e,
            };
            control &= !defaulted;
        }
    }
    for (i, count, entries, kind, present, defaulted) in [
        (3, c_access_entries, p_access_entries, MergeTarget::DescriptorAccess, SE_DACL_PRESENT, SE_DACL_DEFAULTED),
        (2, c_audit_entries, p_audit_entries, MergeTarget::DescriptorAudit, SE_SACL_PRESENT, SE_SACL_DEFAULTED),
    ] {
        if count != 0 {
            let old = if parts[i].is_empty() { std::ptr::null() } else { parts[i].as_ptr() };
            parts[i] = match acl::merge_entries(count, entries, old, ansi, kind) {
                Ok(bytes) => bytes,
                Err(e) => return e,
            };
            control = (control | present) & !defaulted;
        }
    }

    let buf = pack_relative_parts(control, &parts, &[0, 1, 2, 3]);
    let sd = crate::heap::alloc(buf.len(), false) as *mut u8;
    if sd.is_null() {
        return crate::types::err::ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::copy_nonoverlapping(buf.as_ptr(), sd, buf.len());
    std::ptr::write_unaligned(p_new_sd, sd as *mut c_void);
    std::ptr::write_unaligned(p_size_new_sd, buf.len() as u32);
    0 // ERROR_SUCCESS
}

pub unsafe extern "win64" fn CheckTokenMembership(token: HANDLE, sid: *const c_void, is_member: *mut BOOL) -> BOOL {
    access::check_membership(token, sid.cast(), is_member)
}

pub unsafe extern "win64" fn RegOpenKeyW(key: HANDLE, sub: LPCWSTR, out: *mut HANDLE) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if sub.is_null() || sub.read_unaligned() == 0 {
        out.write_unaligned(key);
        return ERROR_SUCCESS;
    }
    RegOpenKeyExW(key, sub, 0, 0x0200_0000 /* MAXIMUM_ALLOWED */, out)
}

pub unsafe extern "win64" fn RegOpenKeyA(key: HANDLE, sub: LPCSTR, out: *mut HANDLE) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if sub.is_null() || sub.read_unaligned() == 0 {
        out.write_unaligned(key);
        return ERROR_SUCCESS;
    }
    RegOpenKeyExA(key, sub, 0, 0x0200_0000 /* MAXIMUM_ALLOWED */, out)
}

pub unsafe extern "win64" fn RegCreateKeyExA(
    key: HANDLE,
    sub: LPCSTR,
    r: u32,
    class: LPSTR,
    opts: u32,
    sam: u32,
    sa: *mut c_void,
    out: *mut HANDLE,
    disp: *mut u32,
) -> u32 {
    let mut class = crate::strings::from_ansi_opt(class).map(|s| crate::strings::to_wide_z(&s));
    let w = crate::strings::from_ansi_opt(sub).map(|s| crate::strings::to_wide_z(&s));
    RegCreateKeyExW(
        key,
        w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        r,
        class.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        opts,
        sam,
        sa,
        out,
        disp,
    )
}

pub unsafe extern "win64" fn RegSetValueExA(
    key: HANDLE,
    name: LPCSTR,
    r: u32,
    ty: u32,
    data: *const u8,
    len: u32,
) -> u32 {
    let w_name = crate::strings::from_ansi_opt(name).map(|s| crate::strings::to_wide_z(&s));
    if (ty == REG_SZ || ty == REG_EXPAND_SZ || ty == REG_MULTI_SZ) && !data.is_null() && len > 0 {
        let raw = std::slice::from_raw_parts(data, len as usize);
        let w_bytes = reg_ansi_bytes_to_wide(raw);
        return RegSetValueExW(
            key,
            w_name.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            r,
            ty,
            w_bytes.as_ptr(),
            w_bytes.len() as u32,
        );
    }
    RegSetValueExW(
        key,
        w_name.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        r,
        ty,
        data,
        len,
    )
}

pub unsafe extern "win64" fn RegDeleteValueW(key: HANDLE, name: LPCWSTR) -> u32 {
    let mut reg = registry().lock().unwrap();
    let path = match resolve_key_with_access(key, 2 /* KEY_SET_VALUE */) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let name_str = crate::strings::from_wide_opt(name)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if let Some(vals) = reg.keys.get_mut(&path) {
        if vals.remove(&name_str).is_some() {
            reg.record_write(&path);
            let fired = reg.take_triggered(&[&path], REG_NOTIFY_CHANGE_LAST_SET);
            drop(reg);
            signal_reg_events(fired);
            return ERROR_SUCCESS;
        }
    }
    ERROR_FILE_NOT_FOUND
}

pub unsafe extern "win64" fn RegDeleteValueA(key: HANDLE, name: LPCSTR) -> u32 {
    let w = crate::strings::from_ansi_opt(name).map(|s| crate::strings::to_wide_z(&s));
    RegDeleteValueW(key, w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()))
}

pub unsafe extern "win64" fn RegGetValueA(
    key: HANDLE,
    sub: LPCSTR,
    name: LPCSTR,
    flags: u32,
    ty: *mut u32,
    data: *mut c_void,
    len: *mut u32,
) -> u32 {
    let sub_str = crate::strings::from_ansi_opt(sub).unwrap_or_default();
    let name_str = crate::strings::from_ansi_opt(name).unwrap_or_default();
    reg_get_value_inner(key, &sub_str, &name_str, flags, ty, data as *mut u8, len, true)
}

pub unsafe extern "win64" fn RegQueryInfoKeyA(
    key: HANDLE,
    class: LPSTR,
    ccls: *mut u32,
    _r: *mut u32,
    subkeys: *mut u32,
    max_subkey: *mut u32,
    max_class: *mut u32,
    values: *mut u32,
    max_value_name: *mut u32,
    max_value_len: *mut u32,
    sec_desc: *mut u32,
    ft: *mut u64,
) -> u32 {
    registry_info::query(
        key, false, class.cast(), ccls, subkeys, max_subkey, max_class, values,
        max_value_name, max_value_len, sec_desc, ft,
    )
}

// ------------------------------------------------------- profile directory queries

fn user_profile_dir() -> String {
    if let Some(p) = crate::process::get_env("USERPROFILE").filter(|s| !s.is_empty()) {
        return p;
    }
    let user = crate::process::get_env("USERNAME")
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "player".into());
    format!(r"C:\users\{user}")
}

pub unsafe extern "win64" fn GetUserProfileDirectoryW(
    h_token: HANDLE,
    lp_profile_dir: LPWSTR,
    lpcch_size: *mut u32,
) -> BOOL {
    if lpcch_size.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if let Err(code) = TokenObj::resolve(h_token, 0x0008 /* TOKEN_QUERY */) {
        return err(code, FALSE);
    }
    let dir = user_profile_dir();
    let units = dir.encode_utf16().count() + 1;
    let needed = units as u32;
    let cap = std::ptr::read_unaligned(lpcch_size);
    if lp_profile_dir.is_null() || cap < needed {
        std::ptr::write_unaligned(lpcch_size, needed);
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    crate::strings::write_wide_z(lp_profile_dir, units, &dir);
    std::ptr::write_unaligned(lpcch_size, needed);
    TRUE
}

pub unsafe extern "win64" fn GetUserProfileDirectoryA(
    h_token: HANDLE,
    lp_profile_dir: LPSTR,
    lpcch_size: *mut u32,
) -> BOOL {
    if lpcch_size.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if let Err(code) = TokenObj::resolve(h_token, 0x0008 /* TOKEN_QUERY */) {
        return err(code, FALSE);
    }
    let dir = user_profile_dir();
    let needed = dir.len() as u32 + 1;
    let cap = std::ptr::read_unaligned(lpcch_size);
    if lp_profile_dir.is_null() || cap < needed {
        std::ptr::write_unaligned(lpcch_size, needed);
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    std::ptr::copy_nonoverlapping(dir.as_ptr(), lp_profile_dir, dir.len());
    *lp_profile_dir.add(dir.len()) = 0;
    std::ptr::write_unaligned(lpcch_size, needed);
    TRUE
}

// ------------------------------------------------------- User-mode Service Control Manager & Dispatcher

const ERROR_INVALID_SERVICE_CONTROL: u32 = 1052;
const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;
const ERROR_SERVICE_EXISTS: u32 = 1073;
const ERROR_INVALID_DATA: u32 = 13;

const SERVICE_WIN32_OWN_PROCESS: u32 = 0x10;
const SERVICE_STOPPED: u32 = 1;
const SERVICE_CONTROL_STOP: u32 = 1;
const SERVICE_CONTROL_PAUSE: u32 = 2;
const SERVICE_CONTROL_CONTINUE: u32 = 3;
const SERVICE_CONTROL_INTERROGATE: u32 = 4;
const SERVICE_CONTROL_SHUTDOWN: u32 = 5;
const SERVICE_ACCEPT_STOP: u32 = 0x1;
const SERVICE_ACCEPT_PAUSE_CONTINUE: u32 = 0x2;
const SERVICE_ACCEPT_SHUTDOWN: u32 = 0x4;
const SERVICE_CONFIG_DESCRIPTION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SERVICE_STATUS {
    pub dwServiceType: u32,
    pub dwCurrentState: u32,
    pub dwControlsAccepted: u32,
    pub dwWin32ExitCode: u32,
    pub dwServiceSpecificExitCode: u32,
    pub dwCheckPoint: u32,
    pub dwWaitHint: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct SERVICE_STATUS_PROCESS {
    pub dwServiceType: u32,
    pub dwCurrentState: u32,
    pub dwControlsAccepted: u32,
    pub dwWin32ExitCode: u32,
    pub dwServiceSpecificExitCode: u32,
    pub dwCheckPoint: u32,
    pub dwWaitHint: u32,
    pub dwProcessId: u32,
    pub dwServiceFlags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SERVICE_TABLE_ENTRYW {
    pub lpServiceName: LPWSTR,
    pub lpServiceProc: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SERVICE_TABLE_ENTRYA {
    pub lpServiceName: LPSTR,
    pub lpServiceProc: usize,
}

#[derive(Clone, Copy)]
enum ServiceHandler {
    Legacy(usize),
    Ex(usize, usize),
}

struct ServiceEntry {
    service_bits: std::sync::atomic::AtomicU32,
    run: std::sync::Mutex<Option<ServiceRun>>,
    security: std::sync::Mutex<Option<object_security::Security>>,
    // A stable resume cursor survives records being removed between pages.
    sequence: u32,
    name: String,
    config: std::sync::Mutex<service_config::Config>,
    status: std::sync::Mutex<SERVICE_STATUS>,
    notifications: std::sync::Mutex<service_notify::Notifications>,
    handler: std::sync::Mutex<Option<ServiceHandler>>,
}

impl ServiceEntry {
    fn new(name: String, display_name: String, binary_path: String, service_type: u32, start_type: u32, error_control: u32) -> Self {
        static SEQUENCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        Self {
            sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
            run: std::sync::Mutex::default(),
            service_bits: std::sync::atomic::AtomicU32::new(0),
            security: std::sync::Mutex::default(),
            name,
            config: std::sync::Mutex::new(service_config::Config {
                display_name, binary_path, start_type, error_control,
                service_type: if service_type == 0 { SERVICE_WIN32_OWN_PROCESS } else { service_type },
                ..Default::default()
            }),
            notifications: std::sync::Mutex::default(),
            status: std::sync::Mutex::new(SERVICE_STATUS {
                dwServiceType: if service_type == 0 { SERVICE_WIN32_OWN_PROCESS } else { service_type },
                dwCurrentState: SERVICE_STOPPED,
                ..Default::default()
            }),
            handler: std::sync::Mutex::new(None),
        }
    }
}

struct ScmObj { access: u32 }
impl handles::KObject for ScmObj {
    fn type_name(&self) -> &'static str {
        "SCManager"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

struct ServiceHandleObj {
    access: u32,
    entry: Arc<ServiceEntry>,
}
impl handles::KObject for ServiceHandleObj {
    fn type_name(&self) -> &'static str {
        "Service"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

struct ServiceStatusHandleObj {
    entry: Arc<ServiceEntry>,
}

pub(crate) fn service_status_handle_name(handle: HANDLE) -> Option<String> {
    let sh = handles::get_as::<ServiceStatusHandleObj>(handle)?;
    let entry = &sh.entry;
    let table = services().lock().unwrap();
    Arc::ptr_eq(table.get(&entry.name.to_ascii_lowercase())?, entry)
        .then(|| entry.name.clone())
}
impl handles::KObject for ServiceStatusHandleObj {
    fn type_name(&self) -> &'static str {
        "ServiceStatusHandle"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn services() -> &'static std::sync::Mutex<std::collections::HashMap<String, Arc<ServiceEntry>>> {
    static SVCS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Arc<ServiceEntry>>>> =
        std::sync::OnceLock::new();
    SVCS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[derive(Clone, Copy)]
pub(crate) struct ServiceRun {
    pub start_secs: u32,
    pub permission_errors: u32,
}

/// Keep measured counters on the service object. Recreating a service with
/// the same name or restarting it must not preserve the previous run.
pub(crate) fn guest_server_run(permission_error: bool) -> Option<ServiceRun> {
    let entry = services().lock().unwrap().get("lanmanserver")?.clone();
    let mut run = entry.run.lock().unwrap();
    let current = run.as_mut()?;
    if permission_error {
        current.permission_errors = current.permission_errors.saturating_add(1);
    }
    Some(*current)
}

pub(crate) fn guest_workstation_run() -> Option<ServiceRun> {
    let entry = services().lock().unwrap().get("lanmanworkstation")?.clone();
    let run = *entry.run.lock().unwrap();
    run
}

/// Only active, local guest services can advertise guest server flags.
pub(crate) fn guest_service_bits() -> u32 {
    services().lock().unwrap().values().fold(0, |bits, entry| {
        bits | entry.service_bits.load(Ordering::Acquire)
    })
}

pub unsafe extern "win64" fn SetServiceBits(
    status_handle: HANDLE,
    bits: u32,
    set: BOOL,
    _immediate: BOOL,
) -> BOOL {
    // lmserver.h reserves these flags. The local NetServerGetInfo snapshot
    // has no deferred network propagation, so both update modes are visible
    // immediately and the flags are retired when the service stops.
    if bits & 0xc00f_3f7b != 0 {
        return err(ERROR_INVALID_DATA, FALSE);
    }
    let Some(service) = handles::get_as::<ServiceStatusHandleObj>(status_handle) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    let entry = &service.entry;
    let table = services().lock().unwrap();
    if !table.get(&entry.name.to_ascii_lowercase()).is_some_and(|obj| Arc::ptr_eq(obj, entry)) {
        return err(service_notify::ERROR_SERVICE_MARKED_FOR_DELETE, FALSE);
    }
    let status = entry.status.lock().unwrap();
    if status.dwCurrentState == SERVICE_STOPPED {
        return err(ERROR_SERVICE_NOT_ACTIVE, FALSE);
    }
    if set != FALSE {
        entry.service_bits.fetch_or(bits, Ordering::AcqRel);
    } else {
        entry.service_bits.fetch_and(!bits, Ordering::AcqRel);
    }
    TRUE
}

/// PowerSettingRegisterNotification takes an SC_HANDLE from OpenService,
/// unlike user32's RegisterPowerSettingNotification status handle. Resolve
/// the live guest handler for each notification without extending the lifetime
/// of the service or holding locks across delivery.
pub(crate) fn power_event_handler(
    handle: HANDLE,
) -> Result<Arc<dyn Fn() -> Option<(usize, usize)> + Send + Sync>, u32> {
    const SERVICE_ACCEPT_POWEREVENT: u32 = 0x40;
    service_event_handler(handle, SERVICE_ACCEPT_POWEREVENT)
}

pub(crate) fn service_sequence(handle: HANDLE) -> Option<u32> {
    let object = handles::get_as::<ServiceHandleObj>(handle)?;
    let entry = &object.entry;
    let table = services().lock().unwrap();
    Arc::ptr_eq(table.get(&entry.name.to_ascii_lowercase())?, entry).then_some(entry.sequence)
}

pub(crate) fn service_event_handler(
    handle: HANDLE, required: u32,
) -> Result<Arc<dyn Fn() -> Option<(usize, usize)> + Send + Sync>, u32> {
    const SERVICE_RUNNING: u32 = 4;
    let object = handles::get_as::<ServiceHandleObj>(handle).ok_or(ERROR_INVALID_HANDLE)?;
    let weak = Arc::downgrade(&object.entry);
    let name = object.entry.name.to_ascii_lowercase();
    Ok(Arc::new(move || {
        let entry = weak.upgrade()?;
        if !Arc::ptr_eq(services().lock().unwrap().get(&name)?, &entry) {
            return None;
        }
        let status = *entry.status.lock().unwrap();
        if status.dwCurrentState != SERVICE_RUNNING || status.dwControlsAccepted & required != required {
            return None;
        }
        let handler = *entry.handler.lock().unwrap();
        match handler {
            Some(ServiceHandler::Ex(proc, context)) if proc != 0 => Some((proc, context)),
            _ => None,
        }
    }))
}

static DISPATCHER_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn get_or_create_service(name: &str) -> Arc<ServiceEntry> {
    let key = name.to_ascii_lowercase();
    let mut map = services().lock().unwrap();
    map.entry(key)
        .or_insert_with(|| {
            Arc::new(ServiceEntry::new(
                name.to_string(),
                name.to_string(),
                String::new(),
                SERVICE_WIN32_OWN_PROCESS,
                3, // SERVICE_DEMAND_START
                1, // SERVICE_ERROR_NORMAL
            ))
        })
        .clone()
}

fn is_local_machine(machine: Option<&str>) -> bool {
    match machine {
        None => true,
        Some(m) => {
            let t = m.trim().trim_start_matches('\\');
            t.is_empty()
                || t == "."
                || t.eq_ignore_ascii_case("localhost")
                || t.eq_ignore_ascii_case(&crate::config::app_config().computer_name)
        }
    }
}

pub unsafe extern "win64" fn OpenSCManagerW(
    machine_name: LPCWSTR,
    _database_name: LPCWSTR,
    desired_access: u32,
) -> HANDLE {
    let m = crate::strings::from_wide_opt(machine_name);
    if !is_local_machine(m.as_deref()) {
        return err(ERROR_ACCESS_DENIED, std::ptr::null_mut());
    }
    handles::insert(Arc::new(ScmObj { access: desired_access }))
}

pub unsafe extern "win64" fn OpenSCManagerA(
    machine_name: LPCSTR,
    _database_name: LPCSTR,
    desired_access: u32,
) -> HANDLE {
    let w = crate::strings::from_ansi_opt(machine_name).map(|s| crate::strings::to_wide_z(&s));
    OpenSCManagerW(w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), std::ptr::null(), desired_access)
}

pub unsafe extern "win64" fn CreateServiceW(
    h_sc_manager: HANDLE,
    service_name: LPCWSTR,
    display_name: LPCWSTR,
    desired_access: u32,
    service_type: u32,
    start_type: u32,
    error_control: u32,
    binary_path: LPCWSTR,
    load_order_group: LPCWSTR,
    _tag_id: *mut u32,
    dependencies: LPCWSTR,
    _service_start_name: LPCWSTR,
    _password: LPCWSTR,
) -> HANDLE {
    if handles::get_as::<ScmObj>(h_sc_manager).is_none() {
        return err(ERROR_INVALID_HANDLE, std::ptr::null_mut());
    }
    let Some(name) = crate::strings::from_wide_opt(service_name).filter(|s| !s.is_empty()) else {
        return err(ERROR_INVALID_PARAMETER, std::ptr::null_mut());
    };
    let disp = crate::strings::from_wide_opt(display_name)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| name.clone());
    let bin = crate::strings::from_wide_opt(binary_path).unwrap_or_default();
    // Preserve query metadata in the existing guest-only record. The account
    // and password fields are not retained or inspected.
    let group = crate::strings::from_wide_opt(load_order_group).unwrap_or_default();
    let deps = match service_query::dependencies(dependencies.cast(), true) {
        Ok(names) => names,
        Err(code) => return err(code, std::ptr::null_mut()),
    };
    let key = name.to_ascii_lowercase();
    let mut map = services().lock().unwrap();
    if map.contains_key(&key) {
        return err(ERROR_SERVICE_EXISTS, std::ptr::null_mut());
    }
    let mut metadata = ServiceEntry::new(name, disp, bin, service_type, start_type, error_control);
    metadata.config.get_mut().unwrap().load_group = group;
    metadata.config.get_mut().unwrap().dependencies = deps;
    let entry = Arc::new(metadata);
    map.insert(key, Arc::clone(&entry));
    drop(map);
    service_notify::notify_database_change(0x80); // SERVICE_NOTIFY_CREATED
    handles::insert(Arc::new(ServiceHandleObj { entry, access: desired_access }))
}

pub unsafe extern "win64" fn CreateServiceA(
    h_sc_manager: HANDLE,
    service_name: LPCSTR,
    display_name: LPCSTR,
    desired_access: u32,
    service_type: u32,
    start_type: u32,
    error_control: u32,
    binary_path: LPCSTR,
    load_order_group: LPCSTR,
    tag_id: *mut u32,
    dependencies: LPCSTR,
    _service_start_name: LPCSTR,
    _password: LPCSTR,
) -> HANDLE {
    let wn = crate::strings::from_ansi_opt(service_name).map(|s| crate::strings::to_wide_z(&s));
    let wd = crate::strings::from_ansi_opt(display_name).map(|s| crate::strings::to_wide_z(&s));
    let wb = crate::strings::from_ansi_opt(binary_path).map(|s| crate::strings::to_wide_z(&s));
    let group = crate::strings::from_ansi_opt(load_order_group).map(|s| crate::strings::to_wide_z(&s));
    let deps = match service_query::ansi_dependencies(dependencies) {
        Ok(names) => names,
        Err(code) => return err(code, std::ptr::null_mut()),
    };
    CreateServiceW(
        h_sc_manager,
        wn.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        wd.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        desired_access,
        service_type,
        start_type,
        error_control,
        wb.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        group.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        tag_id,
        deps.as_ptr(),
        std::ptr::null(),
        std::ptr::null(),
    )
}

pub unsafe extern "win64" fn OpenServiceW(
    h_sc_manager: HANDLE,
    service_name: LPCWSTR,
    desired_access: u32,
) -> HANDLE {
    if handles::get_as::<ScmObj>(h_sc_manager).is_none() {
        return err(ERROR_INVALID_HANDLE, std::ptr::null_mut());
    }
    let Some(name) = crate::strings::from_wide_opt(service_name).filter(|s| !s.is_empty()) else {
        return err(ERROR_INVALID_PARAMETER, std::ptr::null_mut());
    };
    let key = name.to_ascii_lowercase();
    let entry = services().lock().unwrap().get(&key).cloned();
    match entry {
        Some(entry) => handles::insert(Arc::new(ServiceHandleObj { entry, access: desired_access })),
        None => err(ERROR_SERVICE_DOES_NOT_EXIST, std::ptr::null_mut()),
    }
}

pub unsafe extern "win64" fn OpenServiceA(
    h_sc_manager: HANDLE,
    service_name: LPCSTR,
    desired_access: u32,
) -> HANDLE {
    let w = crate::strings::from_ansi_opt(service_name).map(|s| crate::strings::to_wide_z(&s));
    OpenServiceW(h_sc_manager, w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), desired_access)
}

pub unsafe extern "win64" fn CloseServiceHandle(h_sc_object: HANDLE) -> BOOL {
    let closed = if let Some(svc) = handles::get_as::<ServiceHandleObj>(h_sc_object) {
        service_notify::close(h_sc_object, &svc)
    } else {
        handles::get_as::<ScmObj>(h_sc_object).is_some() && handles::close(h_sc_object)
    };
    if closed { TRUE } else { err(ERROR_INVALID_HANDLE, FALSE) }
}

pub unsafe extern "win64" fn DeleteService(h_service: HANDLE) -> BOOL {
    let Some(svc) = handles::get_as::<ServiceHandleObj>(h_service) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    let name = svc.entry.name.to_ascii_lowercase();
    let mut table = services().lock().unwrap();
    if !table.get(&name).is_some_and(|live| Arc::ptr_eq(live, &svc.entry)) {
        return err(service_notify::ERROR_SERVICE_MARKED_FOR_DELETE, FALSE);
    }
    table.remove(&name);
    drop(table);
    service_config::removed(&svc.entry);
    service_notify::removed(&svc.entry);
    service_notify::notify_database_change(0x100); // SERVICE_NOTIFY_DELETED
    TRUE
}

pub unsafe extern "win64" fn RegisterServiceCtrlHandlerW(
    service_name: LPCWSTR,
    handler_proc: *const c_void,
) -> HANDLE {
    let Some(name) = crate::strings::from_wide_opt(service_name).filter(|s| !s.is_empty()) else {
        return err(ERROR_INVALID_PARAMETER, std::ptr::null_mut());
    };
    if handler_proc.is_null() {
        return err(ERROR_INVALID_PARAMETER, std::ptr::null_mut());
    }
    let entry = get_or_create_service(&name);
    *entry.handler.lock().unwrap() = Some(ServiceHandler::Legacy(handler_proc as usize));
    handles::insert(Arc::new(ServiceStatusHandleObj { entry }))
}

pub unsafe extern "win64" fn RegisterServiceCtrlHandlerA(
    service_name: LPCSTR,
    handler_proc: *const c_void,
) -> HANDLE {
    let w = crate::strings::from_ansi_opt(service_name).map(|s| crate::strings::to_wide_z(&s));
    RegisterServiceCtrlHandlerW(w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), handler_proc)
}

pub unsafe extern "win64" fn RegisterServiceCtrlHandlerExW(
    service_name: LPCWSTR,
    handler_proc: *const c_void,
    context: *mut c_void,
) -> HANDLE {
    let Some(name) = crate::strings::from_wide_opt(service_name).filter(|s| !s.is_empty()) else {
        return err(ERROR_INVALID_PARAMETER, std::ptr::null_mut());
    };
    if handler_proc.is_null() {
        return err(ERROR_INVALID_PARAMETER, std::ptr::null_mut());
    }
    let entry = get_or_create_service(&name);
    *entry.handler.lock().unwrap() = Some(ServiceHandler::Ex(handler_proc as usize, context as usize));
    handles::insert(Arc::new(ServiceStatusHandleObj { entry }))
}

pub unsafe extern "win64" fn RegisterServiceCtrlHandlerExA(
    service_name: LPCSTR,
    handler_proc: *const c_void,
    context: *mut c_void,
) -> HANDLE {
    let w = crate::strings::from_ansi_opt(service_name).map(|s| crate::strings::to_wide_z(&s));
    RegisterServiceCtrlHandlerExW(w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), handler_proc, context)
}

pub unsafe extern "win64" fn SetServiceStatus(
    h_service_status: HANDLE,
    lp_service_status: *const SERVICE_STATUS,
) -> BOOL {
    if lp_service_status.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(sh) = handles::get_as::<ServiceStatusHandleObj>(h_service_status) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    let st = std::ptr::read_unaligned(lp_service_status);
    service_notify::update(&sh.entry, st);
    TRUE
}

pub unsafe extern "win64" fn QueryServiceStatus(
    h_service: HANDLE,
    lp_service_status: *mut SERVICE_STATUS,
) -> BOOL {
    if lp_service_status.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(svc) = handles::get_as::<ServiceHandleObj>(h_service) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    let st = *svc.entry.status.lock().unwrap();
    std::ptr::write_unaligned(lp_service_status, st);
    TRUE
}

fn process_status(st: SERVICE_STATUS) -> SERVICE_STATUS_PROCESS {
    SERVICE_STATUS_PROCESS {
        dwServiceType: st.dwServiceType,
        dwCurrentState: st.dwCurrentState,
        dwControlsAccepted: st.dwControlsAccepted,
        dwWin32ExitCode: st.dwWin32ExitCode,
        dwServiceSpecificExitCode: st.dwServiceSpecificExitCode,
        dwCheckPoint: st.dwCheckPoint,
        dwWaitHint: st.dwWaitHint,
        dwProcessId: if st.dwCurrentState == SERVICE_STOPPED { 0 } else { std::process::id() },
        dwServiceFlags: 0,
    }
}

pub unsafe extern "win64" fn QueryServiceStatusEx(
    h_service: HANDLE,
    info_level: u32,
    lp_buffer: *mut u8,
    cb_buf_size: u32,
    pcb_bytes_needed: *mut u32,
) -> BOOL {
    if pcb_bytes_needed.is_null() || info_level != 0 {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(svc) = handles::get_as::<ServiceHandleObj>(h_service) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    let need = std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32;
    std::ptr::write_unaligned(pcb_bytes_needed, need);
    if lp_buffer.is_null() || cb_buf_size < need {
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    let st = *svc.entry.status.lock().unwrap();
    let ssp = process_status(st);
    std::ptr::write_unaligned(lp_buffer as *mut SERVICE_STATUS_PROCESS, ssp);
    TRUE
}

pub unsafe extern "win64" fn ControlService(
    h_service: HANDLE,
    dw_control: u32,
    lp_service_status: *mut SERVICE_STATUS,
) -> BOOL {
    let output_valid = || !lp_service_status.is_null() && crate::kernel32::memory::inaccessible(
        lp_service_status as usize, std::mem::size_of::<SERVICE_STATUS>(), true,
    ).is_none();
    if !output_valid() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(svc) = handles::get_as::<ServiceHandleObj>(h_service) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    if svc.entry.handler.lock().unwrap().is_none() {
        return err(ERROR_SERVICE_NOT_ACTIVE, FALSE);
    }
    let cur = *svc.entry.status.lock().unwrap();
    let accepted = match dw_control {
        SERVICE_CONTROL_INTERROGATE | 128..=255 => true,
        SERVICE_CONTROL_STOP => (cur.dwControlsAccepted & SERVICE_ACCEPT_STOP) != 0,
        SERVICE_CONTROL_PAUSE | SERVICE_CONTROL_CONTINUE => (cur.dwControlsAccepted & SERVICE_ACCEPT_PAUSE_CONTINUE) != 0,
        SERVICE_CONTROL_SHUTDOWN => (cur.dwControlsAccepted & SERVICE_ACCEPT_SHUTDOWN) != 0,
        _ => true,
    };
    if !accepted {
        return err(ERROR_INVALID_SERVICE_CONTROL, FALSE);
    }
    if dw_control == 0x60 {
        let forward = crate::misc::sechost::should_forward_low_resources(&svc.entry.name);
        if !output_valid() {
            return err(ERROR_INVALID_PARAMETER, FALSE);
        }
        if !forward {
            lp_service_status.write_unaligned(*svc.entry.status.lock().unwrap());
            return TRUE;
        }
        if !services().lock().unwrap().get(&svc.entry.name.to_ascii_lowercase())
            .is_some_and(|e| Arc::ptr_eq(e, &svc.entry)) {
            return err(ERROR_SERVICE_NOT_ACTIVE, FALSE);
        }
    }
    // The notification callback may have replaced or removed the handler.
    let Some(handler) = *svc.entry.handler.lock().unwrap() else {
        return err(ERROR_SERVICE_NOT_ACTIVE, FALSE);
    };
    // Invoke handler with NO locks held so handler can call SetServiceStatus re-entrantly.
    match handler {
        ServiceHandler::Legacy(proc_addr) => {
            crate::call_guest8(proc_addr, dw_control as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        ServiceHandler::Ex(proc_addr, ctx) => {
            let rc = crate::call_guest8(proc_addr, dw_control as u64, 0, 0, ctx as u64, 0, 0, 0, 0) as u32;
            if rc != ERROR_SUCCESS {
                if !output_valid() { return err(ERROR_INVALID_PARAMETER, FALSE); }
                let updated = *svc.entry.status.lock().unwrap();
                std::ptr::write_unaligned(lp_service_status, updated);
                return err(rc, FALSE);
            }
        }
    }
    if !output_valid() { return err(ERROR_INVALID_PARAMETER, FALSE); }
    let updated = *svc.entry.status.lock().unwrap();
    std::ptr::write_unaligned(lp_service_status, updated);
    TRUE
}

pub(crate) unsafe fn control_service_ex(
    h_service: HANDLE,
    dw_control: u32,
    dw_info_level: u32,
    p_control_params: *mut u8,
    wide: bool,
) -> BOOL {
    const SERVICE_CONTROL_STATUS_REASON_INFO: u32 = 1;
    const SERVICE_CONTROL_STOP_REASON_MAX_CHARS: usize = 127;
    const SERVICE_STOP_ACCESS: u32 = 0x0020;
    const SERVICE_PAUSE_CONTINUE_ACCESS: u32 = 0x0040;
    const SERVICE_INTERROGATE_ACCESS: u32 = 0x0080;
    const SERVICE_USER_DEFINED_ACCESS: u32 = 0x0100;
    const ERROR_INVALID_LEVEL: u32 = 124;
    const PARAMS_SIZE: usize = 56; // sizeof(SERVICE_CONTROL_STATUS_REASON_PARAMSA/W) on Win64

    if dw_info_level != SERVICE_CONTROL_STATUS_REASON_INFO {
        return err(ERROR_INVALID_LEVEL, FALSE);
    }
    if p_control_params.is_null()
        || crate::kernel32::memory::inaccessible(p_control_params as usize, PARAMS_SIZE, true)
            .is_some()
    {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(svc) = handles::get_as::<ServiceHandleObj>(h_service) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    let required_access = match dw_control {
        SERVICE_CONTROL_STOP => SERVICE_STOP_ACCESS,
        SERVICE_CONTROL_PAUSE | SERVICE_CONTROL_CONTINUE | 6..=10 => SERVICE_PAUSE_CONTINUE_ACCESS,
        SERVICE_CONTROL_INTERROGATE => SERVICE_INTERROGATE_ACCESS,
        128..=255 => SERVICE_USER_DEFINED_ACCESS,
        _ => return err(ERROR_INVALID_PARAMETER, FALSE),
    };
    if !service_query::may_read(svc.access, required_access) {
        return err(ERROR_ACCESS_DENIED, FALSE);
    }
    if dw_control == SERVICE_CONTROL_STOP {
        let comment_ptr =
            std::ptr::read_unaligned(p_control_params.add(8) as *const usize) as *const u8;
        if !comment_ptr.is_null() {
            if guest_io::name(comment_ptr, wide, SERVICE_CONTROL_STOP_REASON_MAX_CHARS).is_err() {
                return err(ERROR_INVALID_PARAMETER, FALSE);
            }
        }
    }
    let handler = *svc.entry.handler.lock().unwrap();
    let Some(handler) = handler else {
        return err(ERROR_SERVICE_NOT_ACTIVE, FALSE);
    };
    let cur = *svc.entry.status.lock().unwrap();
    if cur.dwCurrentState == SERVICE_STOPPED {
        return err(ERROR_SERVICE_NOT_ACTIVE, FALSE);
    }
    let accepted = match dw_control {
        SERVICE_CONTROL_INTERROGATE | 128..=255 => true,
        SERVICE_CONTROL_STOP => (cur.dwControlsAccepted & SERVICE_ACCEPT_STOP) != 0,
        SERVICE_CONTROL_PAUSE | SERVICE_CONTROL_CONTINUE => {
            (cur.dwControlsAccepted & SERVICE_ACCEPT_PAUSE_CONTINUE) != 0
        }
        SERVICE_CONTROL_SHUTDOWN => (cur.dwControlsAccepted & SERVICE_ACCEPT_SHUTDOWN) != 0,
        _ => true,
    };
    if !accepted {
        return err(ERROR_INVALID_SERVICE_CONTROL, FALSE);
    }
    match handler {
        ServiceHandler::Legacy(proc_addr) => {
            crate::call_guest8(proc_addr, dw_control as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        ServiceHandler::Ex(proc_addr, ctx) => {
            let rc = crate::call_guest8(
                proc_addr,
                dw_control as u64,
                0,
                0,
                ctx as u64,
                0,
                0,
                0,
                0,
            ) as u32;
            let updated = process_status(*svc.entry.status.lock().unwrap());
            std::ptr::write_unaligned(
                p_control_params.add(16) as *mut SERVICE_STATUS_PROCESS,
                updated,
            );
            if rc != ERROR_SUCCESS {
                return err(rc, FALSE);
            }
            return TRUE;
        }
    }
    let updated = process_status(*svc.entry.status.lock().unwrap());
    std::ptr::write_unaligned(
        p_control_params.add(16) as *mut SERVICE_STATUS_PROCESS,
        updated,
    );
    TRUE
}

pub(crate) unsafe fn query_service_dynamic_information(
    status_handle: HANDLE,
    info_level: u32,
    dynamic_info: *mut *mut c_void,
) -> BOOL {
    const SERVICE_DYNAMIC_INFORMATION_LEVEL_START_REASON: u32 = 1;
    const SERVICE_START_REASON_DEMAND: u32 = 0x0000_0001;
    const SERVICE_START_REASON_AUTO: u32 = 0x0000_0002;
    const SERVICE_START_REASON_DELAYEDAUTO: u32 = 0x0000_0010;

    if info_level != SERVICE_DYNAMIC_INFORMATION_LEVEL_START_REASON
        || dynamic_info.is_null()
        || crate::kernel32::memory::inaccessible(dynamic_info as usize, 8, true).is_some()
    {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(service) = handles::get_as::<ServiceStatusHandleObj>(status_handle) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    let entry = &service.entry;
    {
        let table = services().lock().unwrap();
        if !table
            .get(&entry.name.to_ascii_lowercase())
            .is_some_and(|obj| Arc::ptr_eq(obj, entry))
        {
            return err(service_notify::ERROR_SERVICE_MARKED_FOR_DELETE, FALSE);
        }
    }
    let reason = {
        let cfg = entry.config.lock().unwrap();
        if cfg.start_type == 2 {
            if cfg.delayed {
                SERVICE_START_REASON_DELAYEDAUTO
            } else {
                SERVICE_START_REASON_AUTO
            }
        } else {
            SERVICE_START_REASON_DEMAND
        }
    };
    let buf = crate::kernel32::memory::LocalAlloc(0, 4);
    if buf.is_null() {
        return err(crate::types::err::ERROR_NOT_ENOUGH_MEMORY, FALSE);
    }
    std::ptr::write_unaligned(buf as *mut u32, reason);
    std::ptr::write_unaligned(dynamic_info, buf);
    TRUE
}

fn sanitize_service_component(name: &str) -> Option<String> {
    if name.is_empty()
        || name.len() > 256
        || name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return None;
    }
    Some(
        name.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect(),
    )
}

pub(crate) unsafe fn get_service_directory(
    status_handle: HANDLE,
    dir_type: u32,
    path_buffer: *mut u16,
    path_buffer_len: u32,
    required_len: *mut u32,
) -> u32 {
    if dir_type != 0 // ServiceDirectoryPersistentState
        || required_len.is_null()
        || crate::kernel32::memory::inaccessible(required_len as usize, 4, true).is_some()
        || (path_buffer_len != 0
            && (path_buffer.is_null()
                || crate::kernel32::memory::inaccessible(
                    path_buffer as usize,
                    (path_buffer_len as usize).saturating_mul(2),
                    true,
                )
                .is_some()))
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(service) = handles::get_as::<ServiceStatusHandleObj>(status_handle) else {
        return ERROR_INVALID_HANDLE;
    };
    let entry = &service.entry;
    {
        let table = services().lock().unwrap();
        if !table
            .get(&entry.name.to_ascii_lowercase())
            .is_some_and(|obj| Arc::ptr_eq(obj, entry))
        {
            return service_notify::ERROR_SERVICE_MARKED_FOR_DELETE;
        }
    }
    let Some(clean) = sanitize_service_component(&entry.name) else {
        return ERROR_INVALID_PARAMETER;
    };
    let win_path = format!("C:\\ProgramData\\Services\\{clean}\\State");
    let Some(host_dir) = crate::path::to_host(&win_path) else {
        return crate::types::err::ERROR_PATH_NOT_FOUND;
    };
    if let Err(e) = std::fs::create_dir_all(&host_dir) {
        return guest_io::io_error(e);
    }
    let units = crate::strings::to_wide_z(&win_path);
    std::ptr::write_unaligned(required_len, units.len() as u32);
    if path_buffer.is_null() || (path_buffer_len as usize) < units.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(path_buffer.add(i), u);
    }
    ERROR_SUCCESS
}

pub(crate) unsafe fn get_service_registry_state_key(
    status_handle: HANDLE,
    state_type: u32,
    access_mask: u32,
    out_key: *mut HANDLE,
) -> u32 {
    let leaf = match state_type {
        0 => "Parameters", // ServiceRegistryStateParameters
        1 => "State",      // ServiceRegistryStatePersistent
        _ => return ERROR_INVALID_PARAMETER,
    };
    if out_key.is_null()
        || crate::kernel32::memory::inaccessible(out_key as usize, 8, true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(service) = handles::get_as::<ServiceStatusHandleObj>(status_handle) else {
        return ERROR_INVALID_HANDLE;
    };
    let entry = &service.entry;
    {
        let table = services().lock().unwrap();
        if !table
            .get(&entry.name.to_ascii_lowercase())
            .is_some_and(|obj| Arc::ptr_eq(obj, entry))
        {
            return service_notify::ERROR_SERVICE_MARKED_FOR_DELETE;
        }
    }
    let Some(clean) = sanitize_service_component(&entry.name) else {
        return ERROR_INVALID_PARAMETER;
    };
    let subkey = format!("SYSTEM\\CurrentControlSet\\Services\\{clean}\\{leaf}");
    let subkey_w = crate::strings::to_wide_z(&subkey);
    let hklm = 0x8000_0002usize as HANDLE;
    RegCreateKeyExW(
        hklm,
        subkey_w.as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        access_mask,
        std::ptr::null_mut(),
        out_key,
        std::ptr::null_mut(),
    )
}

pub(crate) fn build_well_known_sid(authority: u8, subs: &[u32]) -> Vec<u8> {
    build_sid(authority, subs)
}

pub(crate) unsafe fn read_guest_sid(ptr: *const u8) -> Result<Vec<u8>, u32> {
    if ptr.is_null() || crate::kernel32::memory::inaccessible(ptr as usize, 8, false).is_some() {
        return Err(ERROR_INVALID_SID);
    }
    let rev = std::ptr::read_unaligned(ptr);
    let sub_count = std::ptr::read_unaligned(ptr.add(1));
    if rev != 1 || sub_count > 15 {
        return Err(ERROR_INVALID_SID);
    }
    let len = 8 + 4 * (sub_count as usize);
    if crate::kernel32::memory::inaccessible(ptr as usize, len, false).is_some() {
        return Err(ERROR_INVALID_SID);
    }
    let mut out = vec![0u8; len];
    for (i, b) in out.iter_mut().enumerate() {
        *b = std::ptr::read_unaligned(ptr.add(i));
    }
    Ok(out)
}

fn dispatch_service_entries(entries: Vec<(String, usize, bool)>) -> BOOL {
    if entries.is_empty() {
        return err(ERROR_INVALID_DATA, FALSE);
    }
    if DISPATCHER_RUNNING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return err(ERROR_SERVICE_ALREADY_RUNNING, FALSE);
    }
    struct DispatchGuard;
    impl Drop for DispatchGuard {
        fn drop(&mut self) {
            DISPATCHER_RUNNING.store(false, Ordering::Release);
        }
    }
    let _guard = DispatchGuard;
    if let Some(result) = service_config::dispatch_shared(&entries) {
        return result;
    }

    let mut threads: Vec<Arc<dyn handles::KObject>> = Vec::with_capacity(entries.len());
    for (name, proc_addr, wide) in entries {
        let _ = get_or_create_service(&name);
        let spawned = crate::thread::spawn(
            Box::new(move || unsafe {
                if wide {
                    let mut wname = crate::strings::to_wide_z(&name);
                    let mut argv: [*mut u16; 2] = [wname.as_mut_ptr(), std::ptr::null_mut()];
                    crate::call_guest8(proc_addr, 1, argv.as_mut_ptr() as u64, 0, 0, 0, 0, 0, 0);
                } else {
                    let mut aname = name.into_bytes();
                    aname.push(0);
                    let mut argv: [*mut u8; 2] = [aname.as_mut_ptr(), std::ptr::null_mut()];
                    crate::call_guest8(proc_addr, 1, argv.as_mut_ptr() as u64, 0, 0, 0, 0, 0, 0);
                }
                0
            }),
            0,
            false,
            false,
        );
        match spawned {
            Ok(t) => threads.push(t),
            Err(e) => {
                let code = e.raw_os_error().map(errno_to_win32).unwrap_or(ERROR_ACCESS_DENIED);
                if !threads.is_empty() {
                    let _ = handles::wait_for(&threads, true, INFINITE, false);
                }
                return err(code, FALSE);
            }
        }
    }
    let _ = handles::wait_for(&threads, true, INFINITE, false);
    TRUE
}

pub unsafe extern "win64" fn StartServiceCtrlDispatcherW(
    service_start_table: *const SERVICE_TABLE_ENTRYW,
) -> BOOL {
    if service_start_table.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut entries = Vec::new();
    let mut i = 0usize;
    loop {
        let ent = std::ptr::read_unaligned(service_start_table.add(i));
        if ent.lpServiceName.is_null() && ent.lpServiceProc == 0 {
            break;
        }
        if ent.lpServiceProc == 0 {
            return err(ERROR_INVALID_DATA, FALSE);
        }
        let name = crate::strings::from_wide_opt(ent.lpServiceName).unwrap_or_default();
        entries.push((name, ent.lpServiceProc, true));
        i += 1;
        if i >= 256 {
            break;
        }
    }
    dispatch_service_entries(entries)
}

pub unsafe extern "win64" fn StartServiceCtrlDispatcherA(
    service_start_table: *const SERVICE_TABLE_ENTRYA,
) -> BOOL {
    if service_start_table.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut entries = Vec::new();
    let mut i = 0usize;
    loop {
        let ent = std::ptr::read_unaligned(service_start_table.add(i));
        if ent.lpServiceName.is_null() && ent.lpServiceProc == 0 {
            break;
        }
        if ent.lpServiceProc == 0 {
            return err(ERROR_INVALID_DATA, FALSE);
        }
        let name = crate::strings::from_ansi_opt(ent.lpServiceName).unwrap_or_default();
        entries.push((name, ent.lpServiceProc, false));
        i += 1;
        if i >= 256 {
            break;
        }
    }
    dispatch_service_entries(entries)
}

// ------------------------------------------------------- CAPI / Cred*

use crate::misc::bcrypt::{CipherMode as BcCipherMode, Digest as BcDigest, IncrementalDigest, Rc4State, RsaKey, SymAlg};

const CALG_MD2: u32 = 0x0000_8001;
const CALG_MD4: u32 = 0x0000_8002;
const CALG_MD5: u32 = 0x0000_8003;
const CALG_SHA1: u32 = 0x0000_8004;
const CALG_SHA_256: u32 = 0x0000_800C;
const CALG_SHA_384: u32 = 0x0000_800D;
const CALG_SHA_512: u32 = 0x0000_800E;

const CALG_DES: u32 = 0x0000_6601;
const CALG_RC2: u32 = 0x0000_6602;
const CALG_3DES: u32 = 0x0000_6603;
const CALG_3DES_112: u32 = 0x0000_6609;
const CALG_AES_128: u32 = 0x0000_660E;
const CALG_AES_192: u32 = 0x0000_660F;
const CALG_AES_256: u32 = 0x0000_6610;
const CALG_AES: u32 = 0x0000_6611;
const CALG_RC4: u32 = 0x0000_6801;
const CALG_RSA_SIGN: u32 = 0x0000_2400;
const CALG_RSA_KEYX: u32 = 0x0000_A400;

const AT_KEYEXCHANGE: u32 = 1;
const AT_SIGNATURE: u32 = 2;

const HP_ALGID: u32 = 0x0001;
const HP_HASHVAL: u32 = 0x0002;
const HP_HASHSIZE: u32 = 0x0004;

const KP_IV: u32 = 1;
const KP_SALT: u32 = 2;
const KP_PADDING: u32 = 3;
const KP_MODE: u32 = 4;
const KP_MODE_BITS: u32 = 5;
const KP_PERMISSIONS: u32 = 6;
const KP_ALGID: u32 = 7;
const KP_BLOCKLEN: u32 = 8;
const KP_KEYLEN: u32 = 9;
const KP_SALT_EX: u32 = 10;
const KP_EFFECTIVE_KEYLEN: u32 = 19;

const CRYPT_MODE_CBC: u32 = 1;
const CRYPT_MODE_ECB: u32 = 2;
const CRYPT_MODE_CFB: u32 = 4;

const PKCS5_PADDING: u32 = 1;

const CRYPT_ENCRYPT: u32 = 0x0000_0001;
const CRYPT_DECRYPT: u32 = 0x0000_0002;
const CRYPT_EXPORT: u32 = 0x0000_0004;
const CRYPT_READ: u32 = 0x0000_0008;
const CRYPT_WRITE: u32 = 0x0000_0010;
const CRYPT_MAC: u32 = 0x0000_0020;
const CRYPT_EXPORT_KEY: u32 = 0x0000_0040;
const CRYPT_IMPORT_KEY: u32 = 0x0000_0080;

const CRYPT_EXPORTABLE: u32 = 0x0000_0001;
const CRYPT_CREATE_SALT: u32 = 0x0000_0004;
const CRYPT_NO_SALT: u32 = 0x0000_0010;
const CRYPT_NOHASHOID: u32 = 0x0000_0001;
const CRYPT_OAEP: u32 = 0x0000_0040;
const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
const CRYPT_NEWKEYSET: u32 = 0x0000_0008;
const CRYPT_DELETEKEYSET: u32 = 0x0000_0010;
const CRYPT_MACHINE_KEYSET: u32 = 0x0000_0020;

const SIMPLEBLOB: u32 = 0x1;
const PUBLICKEYBLOB: u32 = 0x6;
const PRIVATEKEYBLOB: u32 = 0x7;
const PLAINTEXTKEYBLOB: u32 = 0x8;
const CUR_BLOB_VERSION: u8 = 2;

const PP_IMPTYPE: u32 = 3;
const PP_NAME: u32 = 4;
const PP_VERSION: u32 = 5;
const PP_CONTAINER: u32 = 6;
const PP_PROVTYPE: u32 = 16;
const PP_KEYSET_TYPE: u32 = 27;

const NTE_BAD_UID: u32 = 0x8009_0001;
const NTE_BAD_HASH: u32 = 0x8009_0002;
const NTE_BAD_KEY: u32 = 0x8009_0003;
const NTE_BAD_LEN: u32 = 0x8009_0004;
const NTE_BAD_DATA: u32 = 0x8009_0005;
const NTE_BAD_SIGNATURE: u32 = 0x8009_0006;
const NTE_BAD_VER: u32 = 0x8009_0007;
const NTE_BAD_ALGID: u32 = 0x8009_0008;
const NTE_BAD_FLAGS: u32 = 0x8009_0009;
const NTE_BAD_TYPE: u32 = 0x8009_000A;
const NTE_BAD_KEY_STATE: u32 = 0x8009_000B;
const NTE_NO_KEY: u32 = 0x8009_000D;
const NTE_EXISTS: u32 = 0x8009_000F;
const NTE_PERM: u32 = 0x8009_0010;
const NTE_BAD_KEYSET: u32 = 0x8009_0016;
const NTE_FAIL: u32 = 0x8009_0020;

const CAPI_STORE_MAGIC_V1: &[u8; 8] = b"PFCAPI01";
const CAPI_STORE_MAGIC_V2: &[u8; 8] = b"PFCAPI02";
const CAPI_ENVELOPE_MAGIC: &[u8; 8] = b"PFCAPIE1";

type CapiDiskKey = (u32, String, String);
type CapiCacheKey = (bool, u32, String, String);

fn capi_default_provider_name(prov_type: u32) -> &'static str {
    match prov_type {
        1 => "Microsoft Strong Cryptographic Provider",
        24 => "Microsoft Enhanced RSA and AES Cryptographic Provider",
        _ => "Microsoft Enhanced RSA and AES Cryptographic Provider",
    }
}

fn capi_provider_default_rc_key_len(prov_name: &str) -> usize {
    if prov_name.to_ascii_lowercase().starts_with("microsoft base cryptographic provider") {
        5 // 40-bit default for Microsoft Base Cryptographic Provider
    } else {
        16 // 128-bit default for Strong / Enhanced / AES providers
    }
}

fn capi_provider_default_rc2_effective_bits(prov_name: &str, key_len: usize) -> u32 {
    let lower = prov_name.to_ascii_lowercase();
    // Per Microsoft Learn (CryptSetKeyParam KP_EFFECTIVE_KEYLEN):
    // Microsoft Enhanced Cryptographic Provider (v1.0) defaults RC2 effective
    // key length to 40 bits for backward compatibility with the Base provider,
    // unlike Strong and Enhanced RSA/AES providers which default to key_len * 8.
    if lower.starts_with("microsoft base cryptographic provider")
        || lower.starts_with("microsoft enhanced cryptographic provider")
    {
        40
    } else {
        (key_len * 8) as u32
    }
}

#[derive(Clone)]
struct StoredUserKey {
    key: RsaKey,
    exportable: bool,
}

#[derive(Clone, Default)]
struct CapiContainerKeys {
    keyx: Option<StoredUserKey>,
    sign: Option<StoredUserKey>,
}

struct CapiProvider {
    client_window: usize,
    refs: u32,
    prov_type: u32,
    prov_name: String,
    container: String,
    machine_keyset: bool,
    ephemeral: bool,
    ephemeral_keys: CapiContainerKeys,
}

#[derive(Clone)]
struct CapiHash {
    h_prov: usize,
    alg_id: u32,
    digest: BcDigest,
    state: IncrementalDigest,
    override_val: Option<Vec<u8>>,
}

#[derive(Clone)]
enum CapiKeyMaterial {
    Rsa {
        key: RsaKey,
    },
    Symmetric {
        alg: SymAlg,
        key: Vec<u8>,
        salt: Vec<u8>,
        mode: BcCipherMode,
        padding: u32,
        effective_key_len: u32,
        iv: Vec<u8>,
        running_iv: Vec<u8>,
        msg_block_len: u32,
        rc4: Option<Rc4State>,
    },
}

#[derive(Clone)]
struct CapiKey {
    alg_id: u32,
    exportable: bool,
    permissions: u32,
    material: CapiKeyMaterial,
}

static NEXT_CAPI_HANDLE: AtomicU64 = AtomicU64::new(0xC000_0001);

fn capi_providers() -> &'static std::sync::Mutex<std::collections::HashMap<usize, CapiProvider>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, CapiProvider>>> =
        std::sync::OnceLock::new();
    M.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn capi_containers() -> &'static std::sync::Mutex<std::collections::HashMap<CapiCacheKey, CapiContainerKeys>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<CapiCacheKey, CapiContainerKeys>>> =
        std::sync::OnceLock::new();
    M.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn capi_hashes() -> &'static std::sync::Mutex<std::collections::HashMap<usize, CapiHash>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, CapiHash>>> =
        std::sync::OnceLock::new();
    M.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn capi_keys() -> &'static std::sync::Mutex<std::collections::HashMap<usize, CapiKey>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, CapiKey>>> =
        std::sync::OnceLock::new();
    M.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn capi_alg_to_digest(alg_id: u32) -> Option<BcDigest> {
    match alg_id {
        CALG_MD2 => Some(BcDigest::Md2),
        CALG_MD4 => Some(BcDigest::Md4),
        CALG_MD5 => Some(BcDigest::Md5),
        CALG_SHA1 => Some(BcDigest::Sha1),
        CALG_SHA_256 => Some(BcDigest::Sha256),
        CALG_SHA_384 => Some(BcDigest::Sha384),
        CALG_SHA_512 => Some(BcDigest::Sha512),
        _ => None,
    }
}

fn capi_alg_to_sym(alg_id: u32) -> Option<(SymAlg, usize)> {
    match alg_id {
        CALG_AES_128 => Some((SymAlg::Aes, 16)),
        CALG_AES_192 => Some((SymAlg::Aes, 24)),
        CALG_AES_256 => Some((SymAlg::Aes, 32)),
        CALG_AES => Some((SymAlg::Aes, 16)),
        CALG_3DES => Some((SymAlg::Des3, 24)),
        CALG_3DES_112 => Some((SymAlg::Des3_112, 16)),
        CALG_DES => Some((SymAlg::Des, 8)),
        CALG_RC2 => Some((SymAlg::Rc2, 16)),
        CALG_RC4 => Some((SymAlg::Rc4, 16)),
        _ => None,
    }
}

/// Algorithm identifiers accepted by the runtime's software RSA/AES
/// provider. Key-spec selectors are not algorithm identifiers.
pub(crate) fn default_provider_supports(alg: u32) -> bool {
    capi_alg_to_digest(alg).is_some()
        || capi_alg_to_sym(alg).is_some()
        || matches!(alg, CALG_RSA_KEYX | CALG_RSA_SIGN)
}

fn capi_valid_sym_key_len(alg_id: u32, sym_alg: SymAlg, cb_key: usize) -> bool {
    match sym_alg {
        SymAlg::Aes => match alg_id {
            CALG_AES_128 => cb_key == 16,
            CALG_AES_192 => cb_key == 24,
            CALG_AES_256 => cb_key == 32,
            _ => matches!(cb_key, 16 | 24 | 32),
        },
        SymAlg::Des => cb_key == 8,
        SymAlg::Des3_112 => cb_key == 16,
        SymAlg::Des3 => cb_key == 24,
        SymAlg::Rc2 => (1..=128).contains(&cb_key),
        SymAlg::Rc4 => (1..=256).contains(&cb_key),
    }
}

fn capi_default_permissions(exportable: bool) -> u32 {
    let base = CRYPT_ENCRYPT
        | CRYPT_DECRYPT
        | CRYPT_READ
        | CRYPT_WRITE
        | CRYPT_MAC
        | CRYPT_EXPORT_KEY
        | CRYPT_IMPORT_KEY;
    if exportable { base | CRYPT_EXPORT } else { base }
}

fn capi_effective_sym_key(alg: SymAlg, key: &[u8], salt: &[u8]) -> Vec<u8> {
    if matches!(alg, SymAlg::Rc2 | SymAlg::Rc4) && !salt.is_empty() {
        let mut out = Vec::with_capacity(key.len() + salt.len());
        out.extend_from_slice(key);
        out.extend_from_slice(salt);
        out
    } else {
        key.to_vec()
    }
}

unsafe fn capi_salt_from_flags(
    alg: SymAlg,
    key_len: usize,
    dw_flags: u32,
    hash_tail: Option<&[u8]>,
) -> Result<Vec<u8>, u32> {
    let no_salt = (dw_flags & CRYPT_NO_SALT) != 0;
    let create_salt = (dw_flags & CRYPT_CREATE_SALT) != 0;
    if no_salt && create_salt {
        return Err(NTE_BAD_FLAGS);
    }
    if !matches!(alg, SymAlg::Rc2 | SymAlg::Rc4) || no_salt {
        return Ok(Vec::new());
    }
    if create_salt {
        let salt_len = 16usize.saturating_sub(key_len);
        if salt_len == 0 {
            return Ok(Vec::new());
        }
        let mut salt = vec![0u8; salt_len];
        if let Some(tail) = hash_tail {
            let n = tail.len().min(salt_len);
            salt[..n].copy_from_slice(&tail[..n]);
        } else if !crate::det_entropy::fill(salt.as_mut_ptr(), salt.len()) {
            libc::arc4random_buf(salt.as_mut_ptr() as *mut c_void, salt.len());
        }
        return Ok(salt);
    }
    // Microsoft Learn (Salt Value Functionality): 40-bit RC2/RC4 keys receive an 11-byte
    // zero salt by default unless CRYPT_NO_SALT is requested.
    if key_len == 5 {
        Ok(vec![0u8; 11])
    } else {
        Ok(Vec::new())
    }
}

fn capi_pkcs5_pad(data: &[u8], bs: usize) -> Vec<u8> {
    let pad = bs - (data.len() % bs);
    let mut out = Vec::with_capacity(data.len() + pad);
    out.extend_from_slice(data);
    out.resize(data.len() + pad, pad as u8);
    out
}

fn capi_pkcs5_unpad(mut data: Vec<u8>, bs: usize) -> Result<Vec<u8>, u32> {
    if data.is_empty() || data.len() % bs != 0 {
        return Err(NTE_BAD_DATA);
    }
    let pad = *data.last().unwrap() as usize;
    if pad == 0 || pad > bs || pad > data.len() {
        return Err(NTE_BAD_DATA);
    }
    if data[data.len() - pad..].iter().any(|&b| b as usize != pad) {
        return Err(NTE_BAD_DATA);
    }
    data.truncate(data.len() - pad);
    Ok(data)
}

fn capi_wrap_sym_bytes(sym_key: &CapiKey, encrypt: bool, data: &[u8]) -> Result<Vec<u8>, u32> {
    let required = if encrypt {
        CRYPT_ENCRYPT | CRYPT_EXPORT_KEY
    } else {
        CRYPT_DECRYPT | CRYPT_IMPORT_KEY
    };
    if (sym_key.permissions & required) != required {
        return Err(NTE_PERM);
    }
    let CapiKeyMaterial::Symmetric {
        alg,
        key,
        salt,
        mode,
        padding,
        effective_key_len,
        iv,
        msg_block_len,
        ..
    } = &sym_key.material
    else {
        return Err(NTE_BAD_KEY);
    };
    let eff_key = capi_effective_sym_key(*alg, key, salt);
    if *alg == SymAlg::Rc4 {
        return Ok(Rc4State::new(&eff_key).apply(data));
    }
    let bs = alg.block_size();
    let use_pkcs7 = *padding == PKCS5_PADDING;
    if (*mode != BcCipherMode::Cfb || (!encrypt && use_pkcs7)) && (!encrypt || !use_pkcs7) && data.len() % bs != 0 {
        return Err(NTE_BAD_DATA);
    }
    let mut iv_work = iv.clone();
    if *mode == BcCipherMode::Cfb && use_pkcs7 {
        if encrypt {
            let padded = capi_pkcs5_pad(data, bs);
            return crate::misc::bcrypt::sym_crypt_block_mode(
                *alg,
                *mode,
                true,
                false,
                &eff_key,
                *effective_key_len,
                &mut iv_work,
                *msg_block_len as usize,
                &padded,
            )
            .map_err(|_| NTE_BAD_DATA);
        }
        let plain = crate::misc::bcrypt::sym_crypt_block_mode(
            *alg,
            *mode,
            false,
            false,
            &eff_key,
            *effective_key_len,
            &mut iv_work,
            *msg_block_len as usize,
            data,
        )
        .map_err(|_| NTE_BAD_DATA)?;
        return capi_pkcs5_unpad(plain, bs);
    }
    crate::misc::bcrypt::sym_crypt_block_mode(
        *alg,
        *mode,
        encrypt,
        use_pkcs7,
        &eff_key,
        *effective_key_len,
        &mut iv_work,
        *msg_block_len as usize,
        data,
    )
    .map_err(|_| NTE_BAD_DATA)
}

fn capi_sym_key(
    prov_name: &str,
    alg_id: u32,
    alg: SymAlg,
    key: Vec<u8>,
    salt: Vec<u8>,
    exportable: bool,
) -> CapiKey {
    let bs = alg.block_size();
    let mode = if alg == SymAlg::Rc4 { BcCipherMode::Na } else { BcCipherMode::Cbc };
    let eff = if alg == SymAlg::Rc2 {
        capi_provider_default_rc2_effective_bits(prov_name, key.len())
    } else {
        0
    };
    let eff_key = capi_effective_sym_key(alg, &key, &salt);
    let rc4 = (alg == SymAlg::Rc4).then(|| Rc4State::new(&eff_key));
    CapiKey {
        alg_id,
        exportable,
        permissions: capi_default_permissions(exportable),
        material: CapiKeyMaterial::Symmetric {
            alg,
            key,
            salt,
            mode,
            padding: PKCS5_PADDING,
            effective_key_len: eff,
            iv: vec![0u8; bs],
            running_iv: vec![0u8; bs],
            // Microsoft Learn (CryptSetKeyParam KP_MODE_BITS): CAPI CFB defaults to 8-bit (1-byte) feedback.
            msg_block_len: 1,
            rc4,
        },
    }
}

fn capi_store_lock(machine_keyset: bool) -> &'static std::sync::Mutex<()> {
    static USER_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    static MACHINE_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    if machine_keyset {
        MACHINE_LOCK.get_or_init(|| std::sync::Mutex::new(()))
    } else {
        USER_LOCK.get_or_init(|| std::sync::Mutex::new(()))
    }
}

struct CapiStoreGuard {
    _mem: std::sync::MutexGuard<'static, ()>,
    flock_file: std::fs::File,
}

impl Drop for CapiStoreGuard {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        unsafe {
            libc::flock(self.flock_file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn acquire_capi_store_lock(machine_keyset: bool) -> std::io::Result<CapiStoreGuard> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;

    let mem = capi_store_lock(machine_keyset).lock().unwrap();
    let lock_path = capi_store_path(machine_keyset)
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no parent"))?
        .join(".containers.lock");
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .open(&lock_path)?;
    let _ = std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600));
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc == 0 {
            break;
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    Ok(CapiStoreGuard { _mem: mem, flock_file: file })
}

fn capi_store_user() -> String {
    let raw = crate::process::get_env("USERNAME")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("USER").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "player".to_string());
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "player".to_string()
    } else {
        clean
    }
}

fn capi_store_path(machine_keyset: bool) -> std::path::PathBuf {
    let dir = crate::path::capi_keystore_dir();
    if machine_keyset {
        dir.join("machine_containers.bin")
    } else {
        let user = capi_store_user();
        dir.join(format!("user_{user}_containers.bin"))
    }
}

fn capi_secret_path(machine_keyset: bool) -> std::path::PathBuf {
    let dir = crate::path::capi_keystore_dir();
    if machine_keyset {
        dir.join("machine.key")
    } else {
        let user = capi_store_user();
        dir.join(format!("user_{user}.key"))
    }
}

fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Load or atomically generate a 32-byte provider-only host secret stored with
/// `0600` permissions in the host-private `.capi-keystore` directory (outside
/// all guest `C:\` mounts and unreachable from guest-callable `CryptUnprotectData`).
fn load_or_create_capi_secret(machine_keyset: bool) -> std::io::Result<[u8; 32]> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let path = capi_secret_path(machine_keyset);
    if let Ok(mut bytes) = std::fs::read(&path) {
        if bytes.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            zeroize_bytes(&mut bytes);
            return Ok(key);
        }
        zeroize_bytes(&mut bytes);
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "CAPI provider host secret has invalid length",
        ));
    }

    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "CAPI secret path has no parent")
    })?;
    std::fs::create_dir_all(parent)?;
    let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));

    let mut secret = [0u8; 32];
    unsafe {
        libc::arc4random_buf(secret.as_mut_ptr() as *mut c_void, secret.len());
    }
    let mut rnd = [0u8; 8];
    unsafe {
        libc::arc4random_buf(rnd.as_mut_ptr() as *mut c_void, rnd.len());
    }
    let suffix = u64::from_le_bytes(rnd);
    let tmp_name = format!(
        ".{}.tmp.{}.{suffix:016x}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("capi.key"),
        std::process::id()
    );
    let tmp_path = parent.join(tmp_name);

    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?;
        f.write_all(&secret)?;
        f.sync_all()?;
    }

    // Use hard_link so racing processes never overwrite an already-created secret.
    match std::fs::hard_link(&tmp_path, &path) {
        Ok(()) => {
            let _ = std::fs::remove_file(&tmp_path);
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            Ok(secret)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(&tmp_path);
            zeroize_bytes(&mut secret);
            let mut bytes = std::fs::read(&path)?;
            if bytes.len() != 32 {
                zeroize_bytes(&mut bytes);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "CAPI provider host secret has invalid length",
                ));
            }
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            zeroize_bytes(&mut bytes);
            Ok(key)
        }
        Err(_) => {
            let _ = std::fs::remove_file(&tmp_path);
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(mut f) => {
                    f.write_all(&secret)?;
                    f.sync_all()?;
                    Ok(secret)
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    zeroize_bytes(&mut secret);
                    let mut bytes = std::fs::read(&path)?;
                    if bytes.len() != 32 {
                        zeroize_bytes(&mut bytes);
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "CAPI provider host secret has invalid length",
                        ));
                    }
                    let mut key = [0u8; 32];
                    key.copy_from_slice(&bytes);
                    zeroize_bytes(&mut bytes);
                    Ok(key)
                }
                Err(e) => {
                    zeroize_bytes(&mut secret);
                    Err(e)
                }
            }
        }
    }
}

fn capi_hmac_sha256(key: &[u8; 32], msg: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }
    let mut inner = IncrementalDigest::new(BcDigest::Sha256);
    inner.update(&ipad);
    inner.update(msg);
    let inner_digest = inner.finalize_clone();
    let mut outer = IncrementalDigest::new(BcDigest::Sha256);
    outer.update(&opad);
    outer.update(&inner_digest);
    let out_vec = outer.finalize_clone();
    let mut out = [0u8; 32];
    out.copy_from_slice(&out_vec[..32]);
    zeroize_bytes(&mut ipad);
    zeroize_bytes(&mut opad);
    out
}

fn capi_store_aad(machine_keyset: bool) -> Vec<u8> {
    let mut aad = Vec::with_capacity(48);
    aad.extend_from_slice(CAPI_ENVELOPE_MAGIC);
    aad.push(machine_keyset as u8);
    if machine_keyset {
        aad.extend_from_slice(b"machine");
    } else {
        aad.extend_from_slice(b"user:");
        aad.extend_from_slice(capi_store_user().as_bytes());
    }
    aad
}

fn derive_capi_store_key(machine_keyset: bool, aad: &[u8]) -> std::io::Result<[u8; 32]> {
    let mut master = load_or_create_capi_secret(machine_keyset)?;
    let mut info = Vec::with_capacity(32 + aad.len());
    info.extend_from_slice(b"port-factory-capi-keystore-v1:");
    info.extend_from_slice(aad);
    let key = capi_hmac_sha256(&master, &info);
    zeroize_bytes(&mut master);
    Ok(key)
}

fn seal_capi_store(machine_keyset: bool, plain: &[u8]) -> std::io::Result<Vec<u8>> {
    let aad = capi_store_aad(machine_keyset);
    let mut key = derive_capi_store_key(machine_keyset, &aad)?;
    let mut nonce = [0u8; 12];
    unsafe {
        libc::arc4random_buf(nonce.as_mut_ptr() as *mut c_void, nonce.len());
    }
    let res = crate::misc::bcrypt::aes_gcm_crypt(true, &key, &nonce, &aad, plain, 16, None);
    zeroize_bytes(&mut key);
    let (ct, tag) = res.map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::Other, "AES-GCM protection of CAPI key store failed")
    })?;
    let mut env = Vec::with_capacity(8 + 1 + 12 + ct.len() + 16);
    env.extend_from_slice(CAPI_ENVELOPE_MAGIC);
    env.push(machine_keyset as u8);
    env.extend_from_slice(&nonce);
    env.extend_from_slice(&ct);
    env.extend_from_slice(&tag);
    Ok(env)
}

fn unseal_capi_store(machine_keyset: bool, env: &[u8]) -> std::io::Result<Vec<u8>> {
    const HDR_LEN: usize = 8 + 1 + 12;
    const TAG_LEN: usize = 16;
    if env.len() < HDR_LEN + TAG_LEN || &env[..8] != CAPI_ENVELOPE_MAGIC || env[8] != (machine_keyset as u8) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid CAPI provider keystore envelope",
        ));
    }
    let nonce = &env[9..21];
    let ct = &env[HDR_LEN..env.len() - TAG_LEN];
    let tag = &env[env.len() - TAG_LEN..];
    let aad = capi_store_aad(machine_keyset);
    let mut key = derive_capi_store_key(machine_keyset, &aad)?;
    let res = crate::misc::bcrypt::aes_gcm_crypt(false, &key, nonce, &aad, ct, TAG_LEN, Some(tag));
    zeroize_bytes(&mut key);
    let (plain, _) = res.map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "failed to authenticate CAPI key store")
    })?;
    Ok(plain)
}

fn encode_capi_containers(map: &std::collections::HashMap<CapiDiskKey, CapiContainerKeys>) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(CAPI_STORE_MAGIC_V2);
    out.extend_from_slice(&(map.len() as u32).to_le_bytes());
    let push_opt_key = |out: &mut Vec<u8>, opt: &Option<StoredUserKey>, alg_id: u32| {
        if let Some(sk) = opt {
            if let Some(blob) = sk.key.to_capi_private_blob(alg_id) {
                out.push(1);
                out.push(sk.exportable as u8);
                out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
                out.extend_from_slice(&blob);
                return;
            }
        }
        out.push(0);
    };
    for ((prov_type, prov_key, name), keys) in map {
        out.extend_from_slice(&prov_type.to_le_bytes());
        let pb = prov_key.as_bytes();
        out.extend_from_slice(&(pb.len() as u32).to_le_bytes());
        out.extend_from_slice(pb);
        let nb = name.as_bytes();
        out.extend_from_slice(&(nb.len() as u32).to_le_bytes());
        out.extend_from_slice(nb);
        push_opt_key(&mut out, &keys.keyx, CALG_RSA_KEYX);
        push_opt_key(&mut out, &keys.sign, CALG_RSA_SIGN);
    }
    out
}

fn decode_capi_containers(data: &[u8]) -> Option<std::collections::HashMap<CapiDiskKey, CapiContainerKeys>> {
    if data.len() < 12 {
        return None;
    }
    let has_prov_name = if &data[..8] == CAPI_STORE_MAGIC_V2 {
        true
    } else if &data[..8] == CAPI_STORE_MAGIC_V1 {
        false
    } else {
        return None;
    };
    let mut pos = 8usize;
    let read_u32 = |pos: &mut usize| -> Option<u32> {
        let end = pos.checked_add(4)?;
        let v = u32::from_le_bytes(data.get(*pos..end)?.try_into().ok()?);
        *pos = end;
        Some(v)
    };
    let read_opt_key = |pos: &mut usize| -> Option<Option<StoredUserKey>> {
        let tag = *data.get(*pos)?;
        *pos += 1;
        match tag {
            0 => Some(None),
            1 => {
                let exp = *data.get(*pos)? != 0;
                *pos += 1;
                let len = read_u32(pos)? as usize;
                let end = pos.checked_add(len)?;
                let blob = data.get(*pos..end)?;
                *pos = end;
                let (rsa, _, is_priv) = RsaKey::from_capi_blob(blob)?;
                if !is_priv {
                    return None;
                }
                Some(Some(StoredUserKey { key: rsa, exportable: exp }))
            }
            _ => None,
        }
    };
    let count = read_u32(&mut pos)? as usize;
    let mut map = std::collections::HashMap::with_capacity(count.min(256));
    for _ in 0..count {
        let prov_type = read_u32(&mut pos)?;
        let prov_key = if has_prov_name {
            let plen = read_u32(&mut pos)? as usize;
            let end = pos.checked_add(plen)?;
            let s = String::from_utf8(data.get(pos..end)?.to_vec()).ok()?;
            pos = end;
            s
        } else {
            capi_default_provider_name(prov_type).to_ascii_lowercase()
        };
        let nlen = read_u32(&mut pos)? as usize;
        let end = pos.checked_add(nlen)?;
        let name = String::from_utf8(data.get(pos..end)?.to_vec()).ok()?;
        pos = end;
        let keyx = read_opt_key(&mut pos)?;
        let sign = read_opt_key(&mut pos)?;
        map.insert((prov_type, prov_key, name), CapiContainerKeys { keyx, sign });
    }
    Some(map)
}

unsafe fn load_persisted_capi_containers(
    machine_keyset: bool,
) -> std::io::Result<std::collections::HashMap<CapiDiskKey, CapiContainerKeys>> {
    let path = capi_store_path(machine_keyset);
    let enc = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(std::collections::HashMap::new()),
        Err(e) => return Err(e),
    };
    let mut plain = unseal_capi_store(machine_keyset, &enc)?;
    let decoded = decode_capi_containers(&plain);
    zeroize_bytes(&mut plain);
    decoded.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "corrupt CAPI key store"))
}

unsafe fn save_persisted_capi_containers(
    machine_keyset: bool,
    map: &std::collections::HashMap<CapiDiskKey, CapiContainerKeys>,
) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let path = capi_store_path(machine_keyset);
    let parent = path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no parent"))?;
    std::fs::create_dir_all(parent)?;
    let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));

    let mut raw = encode_capi_containers(map);
    let enc = seal_capi_store(machine_keyset, &raw);
    zeroize_bytes(&mut raw);
    let enc = enc?;

    let mut rnd = [0u8; 8];
    libc::arc4random_buf(rnd.as_mut_ptr() as *mut c_void, rnd.len());
    let suffix = u64::from_le_bytes(rnd);
    let tmp_path = parent.join(format!(".containers.bin.tmp.{}.{suffix:016x}", std::process::id()));
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?;
        f.write_all(&enc)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp_path, &path)?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    Ok(())
}

unsafe fn store_container_user_key(h_prov: usize, key_spec: u32, rsa: RsaKey, exportable: bool) -> Result<(), u32> {
    let mut provs = capi_providers().lock().unwrap();
    let Some(prov) = provs.get_mut(&h_prov) else {
        return Err(NTE_BAD_UID);
    };
    let stored = StoredUserKey { key: rsa, exportable };
    if prov.ephemeral {
        if key_spec == AT_SIGNATURE {
            prov.ephemeral_keys.sign = Some(stored);
        } else {
            prov.ephemeral_keys.keyx = Some(stored);
        }
        return Ok(());
    }
    let machine = prov.machine_keyset;
    let prov_key = prov.prov_name.to_ascii_lowercase();
    let disk_key = (prov.prov_type, prov_key.clone(), prov.container.clone());
    let cache_key = (machine, prov.prov_type, prov_key, prov.container.clone());
    drop(provs);
    let _guard = acquire_capi_store_lock(machine).map_err(|_| NTE_FAIL)?;
    let mut disk = load_persisted_capi_containers(machine).map_err(|_| NTE_FAIL)?;
    let entry = disk.entry(disk_key).or_default();
    if key_spec == AT_SIGNATURE {
        entry.sign = Some(stored.clone());
    } else {
        entry.keyx = Some(stored.clone());
    }
    save_persisted_capi_containers(machine, &disk).map_err(|_| NTE_FAIL)?;
    let mut mem = capi_containers().lock().unwrap();
    let mem_entry = mem.entry(cache_key).or_default();
    if key_spec == AT_SIGNATURE {
        mem_entry.sign = Some(stored);
    } else {
        mem_entry.keyx = Some(stored);
    }
    Ok(())
}

unsafe fn load_container_user_key(h_prov: usize, key_spec: u32) -> Result<Option<StoredUserKey>, u32> {
    let provs = capi_providers().lock().unwrap();
    let Some(prov) = provs.get(&h_prov) else {
        return Err(NTE_BAD_UID);
    };
    if prov.ephemeral {
        let k = if key_spec == AT_SIGNATURE {
            prov.ephemeral_keys.sign.clone()
        } else {
            prov.ephemeral_keys.keyx.clone()
        };
        return Ok(k);
    }
    let machine = prov.machine_keyset;
    let prov_key = prov.prov_name.to_ascii_lowercase();
    let disk_key = (prov.prov_type, prov_key.clone(), prov.container.clone());
    let cache_key = (machine, prov.prov_type, prov_key, prov.container.clone());
    drop(provs);
    {
        let containers = capi_containers().lock().unwrap();
        if let Some(c) = containers.get(&cache_key) {
            let k = if key_spec == AT_SIGNATURE { c.sign.clone() } else { c.keyx.clone() };
            if k.is_some() {
                return Ok(k);
            }
        }
    }
    // Load from persisted DPAPI-encrypted store (handles cross-process / post-restart access).
    let _guard = acquire_capi_store_lock(machine).map_err(|_| NTE_FAIL)?;
    let disk = load_persisted_capi_containers(machine).map_err(|_| NTE_FAIL)?;
    let found = disk.get(&disk_key).cloned();
    if let Some(ref c) = found {
        capi_containers().lock().unwrap().insert(cache_key, c.clone());
    }
    Ok(found.and_then(|c| if key_spec == AT_SIGNATURE { c.sign } else { c.keyx }))
}

fn capi_hash_value(h: &CapiHash) -> Vec<u8> {
    if let Some(ref ov) = h.override_val {
        ov.clone()
    } else {
        h.state.finalize_clone()
    }
}

unsafe fn crypt_acquire_context_impl(
    ph_prov: *mut usize,
    container: Option<String>,
    provider: Option<String>,
    dw_prov_type: u32,
    dw_flags: u32,
) -> BOOL {
    // Constrained guest software may still request an ephemeral verification
    // context. It cannot acquire or delete a persisted key container.
    if dw_flags & CRYPT_VERIFYCONTEXT == 0 || dw_flags & (CRYPT_NEWKEYSET | CRYPT_DELETEKEYSET) != 0 {
        if let Err(code) = safer::data_access() {
            return err(code, FALSE);
        }
    }
    let cname = container.unwrap_or_default();
    let prov_name = match provider.filter(|s| !s.is_empty()) {
        Some(name) => name,
        None => match crate::misc::cryptsp::acquire_provider_name(dw_prov_type) {
            Ok(Some(name)) => name.to_owned(),
            Ok(None) => capi_default_provider_name(dw_prov_type).to_owned(),
            Err(code) => return err(code, FALSE),
        },
    };
    let prov_key = prov_name.to_ascii_lowercase();
    let machine = (dw_flags & CRYPT_MACHINE_KEYSET) != 0;
    if (dw_flags & CRYPT_DELETEKEYSET) != 0 {
        let disk_key = (dw_prov_type, prov_key.clone(), cname.clone());
        let cache_key = (machine, dw_prov_type, prov_key, cname);
        let Ok(_guard) = acquire_capi_store_lock(machine) else {
            return err(NTE_FAIL, FALSE);
        };
        let mut disk = match load_persisted_capi_containers(machine) {
            Ok(d) => d,
            Err(_) => return err(NTE_FAIL, FALSE),
        };
        let removed_disk = disk.remove(&disk_key).is_some();
        let removed_mem = capi_containers().lock().unwrap().remove(&cache_key).is_some();
        if removed_disk && save_persisted_capi_containers(machine, &disk).is_err() {
            return err(NTE_FAIL, FALSE);
        }
        if !ph_prov.is_null() {
            std::ptr::write_unaligned(ph_prov, 0);
        }
        return if removed_disk || removed_mem { TRUE } else { err(NTE_BAD_KEYSET, FALSE) };
    }
    if ph_prov.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let ephemeral = (dw_flags & CRYPT_VERIFYCONTEXT) != 0;
    if !ephemeral {
        let disk_key = (dw_prov_type, prov_key.clone(), cname.clone());
        let cache_key = (machine, dw_prov_type, prov_key, cname.clone());
        let Ok(_guard) = acquire_capi_store_lock(machine) else {
            return err(NTE_FAIL, FALSE);
        };
        let mut disk = match load_persisted_capi_containers(machine) {
            Ok(d) => d,
            Err(_) => return err(NTE_FAIL, FALSE),
        };
        if (dw_flags & CRYPT_NEWKEYSET) != 0 {
            if disk.contains_key(&disk_key) {
                return err(NTE_EXISTS, FALSE);
            }
            disk.insert(disk_key, CapiContainerKeys::default());
            if save_persisted_capi_containers(machine, &disk).is_err() {
                return err(NTE_FAIL, FALSE);
            }
            capi_containers().lock().unwrap().insert(cache_key, CapiContainerKeys::default());
        } else {
            let existed = disk.contains_key(&disk_key);
            let entry = disk.entry(disk_key).or_default().clone();
            if !existed && save_persisted_capi_containers(machine, &disk).is_err() {
                return err(NTE_FAIL, FALSE);
            }
            capi_containers().lock().unwrap().insert(cache_key, entry);
        }
    }
    let h = NEXT_CAPI_HANDLE.fetch_add(1, Ordering::Relaxed) as usize;
    let prov = CapiProvider {
        client_window: provider_options::default_window(),
        refs: 1,
        prov_type: dw_prov_type,
        prov_name,
        container: cname,
        machine_keyset: machine,
        ephemeral,
        ephemeral_keys: CapiContainerKeys::default(),
    };
    capi_providers().lock().unwrap().insert(h, prov);
    std::ptr::write_unaligned(ph_prov, h);
    TRUE
}

pub unsafe extern "win64" fn CryptAcquireContextW(
    ph_prov: *mut usize,
    sz_container: LPCWSTR,
    sz_provider: LPCWSTR,
    dw_prov_type: u32,
    dw_flags: u32,
) -> BOOL {
    crypt_acquire_context_impl(
        ph_prov,
        crate::strings::from_wide_opt(sz_container),
        crate::strings::from_wide_opt(sz_provider),
        dw_prov_type,
        dw_flags,
    )
}

pub unsafe extern "win64" fn CryptAcquireContextA(
    ph_prov: *mut usize,
    sz_container: LPCSTR,
    sz_provider: LPCSTR,
    dw_prov_type: u32,
    dw_flags: u32,
) -> BOOL {
    crypt_acquire_context_impl(
        ph_prov,
        crate::strings::from_ansi_opt(sz_container),
        crate::strings::from_ansi_opt(sz_provider),
        dw_prov_type,
        dw_flags,
    )
}

pub unsafe extern "win64" fn CryptGetProvParam(
    h_prov: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    _dw_flags: u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let provs = capi_providers().lock().unwrap();
    let Some(prov) = provs.get(&h_prov) else {
        return err(NTE_BAD_UID, FALSE);
    };
    let bytes: Vec<u8> = match dw_param {
        PP_NAME => {
            let mut v = prov.prov_name.as_bytes().to_vec();
            v.push(0);
            v
        }
        PP_CONTAINER => {
            let mut v = prov.container.as_bytes().to_vec();
            v.push(0);
            v
        }
        PP_PROVTYPE => prov.prov_type.to_le_bytes().to_vec(),
        PP_KEYSET_TYPE => (if prov.machine_keyset { CRYPT_MACHINE_KEYSET } else { 0u32 }).to_le_bytes().to_vec(),
        PP_VERSION => 0x0000_0200u32.to_le_bytes().to_vec(),
        PP_IMPTYPE => 2u32.to_le_bytes().to_vec(), // CRYPT_IMPL_SOFTWARE
        _ => return err(NTE_BAD_TYPE, FALSE),
    };
    let need = bytes.len() as u32;
    if pb_data.is_null() {
        std::ptr::write_unaligned(pdw_data_len, need);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pdw_data_len);
    std::ptr::write_unaligned(pdw_data_len, need);
    if cap < need {
        return err(ERROR_MORE_DATA, FALSE);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pb_data, bytes.len());
    TRUE
}

pub unsafe extern "win64" fn CryptCreateHash(
    h_prov: usize,
    alg_id: u32,
    _h_key: usize,
    _dw_flags: u32,
    ph_hash: *mut usize,
) -> BOOL {
    if ph_hash.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if !capi_providers().lock().unwrap().contains_key(&h_prov) {
        return err(NTE_BAD_UID, FALSE);
    }
    let Some(digest) = capi_alg_to_digest(alg_id) else {
        return err(NTE_BAD_ALGID, FALSE);
    };
    let h = NEXT_CAPI_HANDLE.fetch_add(1, Ordering::Relaxed) as usize;
    capi_hashes().lock().unwrap().insert(
        h,
        CapiHash {
            h_prov,
            alg_id,
            digest,
            state: IncrementalDigest::new(digest),
            override_val: None,
        },
    );
    std::ptr::write_unaligned(ph_hash, h);
    TRUE
}

pub unsafe extern "win64" fn CryptDuplicateHash(
    h_hash: usize,
    _pdw_reserved: *const u32,
    _dw_flags: u32,
    ph_hash: *mut usize,
) -> BOOL {
    if ph_hash.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut hashes = capi_hashes().lock().unwrap();
    let Some(orig) = hashes.get(&h_hash).cloned() else {
        return err(NTE_BAD_HASH, FALSE);
    };
    let h = NEXT_CAPI_HANDLE.fetch_add(1, Ordering::Relaxed) as usize;
    hashes.insert(h, orig);
    std::ptr::write_unaligned(ph_hash, h);
    TRUE
}

pub unsafe extern "win64" fn CryptHashData(
    h_hash: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    _dw_flags: u32,
) -> BOOL {
    if dw_data_len > 0 && pb_data.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut hashes = capi_hashes().lock().unwrap();
    let Some(h) = hashes.get_mut(&h_hash) else {
        return err(NTE_BAD_HASH, FALSE);
    };
    if dw_data_len > 0 {
        let slice = std::slice::from_raw_parts(pb_data, dw_data_len as usize);
        h.state.update(slice);
        h.override_val = None;
    }
    TRUE
}

pub unsafe extern "win64" fn CryptGetHashParam(
    h_hash: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    _dw_flags: u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let hashes = capi_hashes().lock().unwrap();
    let Some(h) = hashes.get(&h_hash) else {
        return err(NTE_BAD_HASH, FALSE);
    };
    let bytes: Vec<u8> = match dw_param {
        HP_ALGID => h.alg_id.to_le_bytes().to_vec(),
        HP_HASHSIZE => (h.digest.len() as u32).to_le_bytes().to_vec(),
        HP_HASHVAL => capi_hash_value(h),
        _ => return err(NTE_BAD_TYPE, FALSE),
    };
    let need = bytes.len() as u32;
    if pb_data.is_null() {
        std::ptr::write_unaligned(pdw_data_len, need);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pdw_data_len);
    std::ptr::write_unaligned(pdw_data_len, need);
    if cap < need {
        return err(ERROR_MORE_DATA, FALSE);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pb_data, bytes.len());
    TRUE
}

pub unsafe extern "win64" fn CryptSetHashParam(
    h_hash: usize,
    dw_param: u32,
    pb_data: *const u8,
    _dw_flags: u32,
) -> BOOL {
    if pb_data.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut hashes = capi_hashes().lock().unwrap();
    let Some(h) = hashes.get_mut(&h_hash) else {
        return err(NTE_BAD_HASH, FALSE);
    };
    if dw_param == HP_HASHVAL {
        let len = h.digest.len();
        h.override_val = Some(std::slice::from_raw_parts(pb_data, len).to_vec());
        return TRUE;
    }
    err(NTE_BAD_TYPE, FALSE)
}

pub unsafe extern "win64" fn CryptDestroyHash(h_hash: usize) -> BOOL {
    if capi_hashes().lock().unwrap().remove(&h_hash).is_some() {
        TRUE
    } else {
        err(NTE_BAD_HASH, FALSE)
    }
}

pub unsafe extern "win64" fn CryptGenKey(
    h_prov: usize,
    alg_id: u32,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    if ph_key.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    std::ptr::write_unaligned(ph_key, 0);
    let prov_name = {
        let provs = capi_providers().lock().unwrap();
        let Some(p) = provs.get(&h_prov) else {
            return err(NTE_BAD_UID, FALSE);
        };
        p.prov_name.clone()
    };
    let exportable = (dw_flags & CRYPT_EXPORTABLE) != 0;
    let req_bits = dw_flags >> 16;

    // Asymmetric RSA key generation (AT_KEYEXCHANGE / AT_SIGNATURE / CALG_RSA_KEYX / CALG_RSA_SIGN)
    if matches!(alg_id, AT_KEYEXCHANGE | AT_SIGNATURE | CALG_RSA_KEYX | CALG_RSA_SIGN) {
        let bits = if req_bits == 0 { 2048 } else { req_bits };
        if !(1024..=4096).contains(&bits) || bits % 64 != 0 {
            return err(NTE_BAD_FLAGS, FALSE);
        }
        let Ok(rsa) = RsaKey::generate(bits) else {
            return err(NTE_BAD_FLAGS, FALSE);
        };
        let (key_spec, canonical_alg) = if matches!(alg_id, AT_SIGNATURE | CALG_RSA_SIGN) {
            (AT_SIGNATURE, CALG_RSA_SIGN)
        } else {
            (AT_KEYEXCHANGE, CALG_RSA_KEYX)
        };
        if let Err(e) = store_container_user_key(h_prov, key_spec, rsa.clone(), exportable) {
            return err(e, FALSE);
        }
        let h = NEXT_CAPI_HANDLE.fetch_add(1, Ordering::Relaxed) as usize;
        capi_keys().lock().unwrap().insert(
            h,
            CapiKey {
                alg_id: canonical_alg,
                exportable,
                permissions: capi_default_permissions(exportable),
                material: CapiKeyMaterial::Rsa { key: rsa },
            },
        );
        std::ptr::write_unaligned(ph_key, h);
        return TRUE;
    }

    // Symmetric session key generation
    let Some((sym_alg, default_len)) = capi_alg_to_sym(alg_id) else {
        return err(NTE_BAD_ALGID, FALSE);
    };
    let key_len = match sym_alg {
        SymAlg::Aes => match alg_id {
            CALG_AES_128 => 16,
            CALG_AES_192 => 24,
            CALG_AES_256 => 32,
            CALG_AES => match req_bits {
                0 | 128 => 16,
                192 => 24,
                256 => 32,
                _ => return err(NTE_BAD_FLAGS, FALSE),
            },
            _ => default_len,
        },
        SymAlg::Des => 8,
        SymAlg::Des3_112 => 16,
        SymAlg::Des3 => 24,
        SymAlg::Rc2 => {
            if req_bits == 0 {
                capi_provider_default_rc_key_len(&prov_name)
            } else if req_bits % 8 == 0 && (40..=1024).contains(&req_bits) {
                (req_bits / 8) as usize
            } else {
                return err(NTE_BAD_FLAGS, FALSE);
            }
        }
        SymAlg::Rc4 => {
            if req_bits == 0 {
                capi_provider_default_rc_key_len(&prov_name)
            } else if req_bits % 8 == 0 && (40..=2048).contains(&req_bits) {
                (req_bits / 8) as usize
            } else {
                return err(NTE_BAD_FLAGS, FALSE);
            }
        }
    };
    let mut raw = vec![0u8; key_len];
    if !crate::det_entropy::fill(raw.as_mut_ptr(), raw.len()) {
        libc::arc4random_buf(raw.as_mut_ptr() as *mut c_void, raw.len());
    }
    let canonical_alg = if alg_id == CALG_AES {
        match key_len {
            16 => CALG_AES_128,
            24 => CALG_AES_192,
            _ => CALG_AES_256,
        }
    } else {
        alg_id
    };
    let salt = match capi_salt_from_flags(sym_alg, key_len, dw_flags, None) {
        Ok(s) => s,
        Err(e) => return err(e, FALSE),
    };
    let k = capi_sym_key(&prov_name, canonical_alg, sym_alg, raw, salt, exportable);
    let h = NEXT_CAPI_HANDLE.fetch_add(1, Ordering::Relaxed) as usize;
    capi_keys().lock().unwrap().insert(h, k);
    std::ptr::write_unaligned(ph_key, h);
    TRUE
}

pub unsafe extern "win64" fn CryptDeriveKey(
    h_prov: usize,
    alg_id: u32,
    h_base_data: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    if ph_key.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    std::ptr::write_unaligned(ph_key, 0);
    let prov_name = {
        let provs = capi_providers().lock().unwrap();
        let Some(p) = provs.get(&h_prov) else {
            return err(NTE_BAD_UID, FALSE);
        };
        p.prov_name.clone()
    };
    let Some((sym_alg, default_len)) = capi_alg_to_sym(alg_id) else {
        return err(NTE_BAD_ALGID, FALSE);
    };
    let (digest, hash_val) = {
        let hashes = capi_hashes().lock().unwrap();
        let Some(h) = hashes.get(&h_base_data) else {
            return err(NTE_BAD_HASH, FALSE);
        };
        (h.digest, capi_hash_value(h))
    };
    let req_bits = dw_flags >> 16;
    let key_len = match sym_alg {
        SymAlg::Aes => match alg_id {
            CALG_AES_128 => 16,
            CALG_AES_192 => 24,
            CALG_AES_256 => 32,
            CALG_AES => match req_bits {
                0 | 128 => 16,
                192 => 24,
                256 => 32,
                _ => return err(NTE_BAD_FLAGS, FALSE),
            },
            _ => default_len,
        },
        SymAlg::Des => 8,
        SymAlg::Des3_112 => 16,
        SymAlg::Des3 => 24,
        SymAlg::Rc2 | SymAlg::Rc4 => {
            if req_bits == 0 {
                capi_provider_default_rc_key_len(&prov_name)
            } else if req_bits % 8 == 0 && (40..=128).contains(&req_bits) {
                (req_bits / 8) as usize
            } else {
                return err(NTE_BAD_FLAGS, FALSE);
            }
        }
    };

    // Microsoft Learn CryptDeriveKey algorithm:
    // - SHA-2 family (SHA-256/384/512): truncate raw hash directly to key_len bytes.
    // - Legacy hashes (MD2/MD4/MD5/SHA-1): if hash_len < key_len (or for 3DES/AES),
    //   expand via H(0x36^64 XOR hash) || H(0x5C^64 XOR hash).
    let is_sha2 = matches!(digest, BcDigest::Sha256 | BcDigest::Sha384 | BcDigest::Sha512);
    let derived = if is_sha2 && hash_val.len() >= key_len {
        hash_val[..key_len].to_vec()
    } else if !is_sha2 && (hash_val.len() < key_len || matches!(sym_alg, SymAlg::Aes | SymAlg::Des3 | SymAlg::Des3_112)) {
        let mut buf1 = [0x36u8; 64];
        let mut buf2 = [0x5Cu8; 64];
        for (i, &b) in hash_val.iter().take(64).enumerate() {
            buf1[i] ^= b;
            buf2[i] ^= b;
        }
        let mut exp = digest.hash(&buf1);
        exp.extend_from_slice(&digest.hash(&buf2));
        if exp.len() < key_len {
            return err(NTE_BAD_LEN, FALSE);
        }
        exp[..key_len].to_vec()
    } else {
        hash_val[..key_len].to_vec()
    };

    let exportable = (dw_flags & CRYPT_EXPORTABLE) != 0;
    let hash_tail = hash_val.get(key_len..).unwrap_or(&[]);
    let salt = match capi_salt_from_flags(sym_alg, key_len, dw_flags, Some(hash_tail)) {
        Ok(s) => s,
        Err(e) => return err(e, FALSE),
    };
    let k = capi_sym_key(&prov_name, alg_id, sym_alg, derived, salt, exportable);
    let h = NEXT_CAPI_HANDLE.fetch_add(1, Ordering::Relaxed) as usize;
    capi_keys().lock().unwrap().insert(h, k);
    std::ptr::write_unaligned(ph_key, h);
    TRUE
}

pub unsafe extern "win64" fn CryptGetUserKey(
    h_prov: usize,
    dw_key_spec: u32,
    ph_user_key: *mut usize,
) -> BOOL {
    if ph_user_key.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    std::ptr::write_unaligned(ph_user_key, 0);
    if !matches!(dw_key_spec, AT_KEYEXCHANGE | AT_SIGNATURE) {
        return err(NTE_BAD_TYPE, FALSE);
    }
    let stored = match load_container_user_key(h_prov, dw_key_spec) {
        Ok(Some(k)) => k,
        Ok(None) => return err(NTE_NO_KEY, FALSE),
        Err(e) => return err(e, FALSE),
    };
    let alg_id = if dw_key_spec == AT_SIGNATURE { CALG_RSA_SIGN } else { CALG_RSA_KEYX };
    let h = NEXT_CAPI_HANDLE.fetch_add(1, Ordering::Relaxed) as usize;
    capi_keys().lock().unwrap().insert(
        h,
        CapiKey {
            alg_id,
            exportable: stored.exportable,
            permissions: capi_default_permissions(stored.exportable),
            material: CapiKeyMaterial::Rsa { key: stored.key },
        },
    );
    std::ptr::write_unaligned(ph_user_key, h);
    TRUE
}

pub unsafe extern "win64" fn CryptDuplicateKey(
    h_key: usize,
    _pdw_reserved: *const u32,
    _dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    if ph_key.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut keys = capi_keys().lock().unwrap();
    let Some(orig) = keys.get(&h_key).cloned() else {
        return err(NTE_BAD_KEY, FALSE);
    };
    let h = NEXT_CAPI_HANDLE.fetch_add(1, Ordering::Relaxed) as usize;
    keys.insert(h, orig);
    std::ptr::write_unaligned(ph_key, h);
    TRUE
}

pub unsafe extern "win64" fn CryptDestroyKey(h_key: usize) -> BOOL {
    if capi_keys().lock().unwrap().remove(&h_key).is_some() {
        TRUE
    } else {
        err(NTE_BAD_KEY, FALSE)
    }
}

pub unsafe extern "win64" fn CryptGetKeyParam(
    h_key: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    _dw_flags: u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let keys = capi_keys().lock().unwrap();
    let Some(k) = keys.get(&h_key) else {
        return err(NTE_BAD_KEY, FALSE);
    };
    if (k.permissions & CRYPT_READ) == 0 {
        return err(NTE_PERM, FALSE);
    }
    let bytes: Vec<u8> = match (dw_param, &k.material) {
        (KP_ALGID, _) => k.alg_id.to_le_bytes().to_vec(),
        (KP_PERMISSIONS, _) => k.permissions.to_le_bytes().to_vec(),
        (KP_BLOCKLEN, CapiKeyMaterial::Rsa { key, .. }) => (key.bits() as u32).to_le_bytes().to_vec(),
        (KP_KEYLEN, CapiKeyMaterial::Rsa { key, .. }) => (key.bits() as u32).to_le_bytes().to_vec(),
        (KP_BLOCKLEN, CapiKeyMaterial::Symmetric { alg, .. }) => ((alg.block_size() * 8) as u32).to_le_bytes().to_vec(),
        (KP_KEYLEN, CapiKeyMaterial::Symmetric { key, .. }) => ((key.len() * 8) as u32).to_le_bytes().to_vec(),
        (KP_IV, CapiKeyMaterial::Symmetric { iv, alg, .. }) if alg.block_size() > 0 => iv.clone(),
        (KP_SALT, CapiKeyMaterial::Symmetric { salt, .. }) => salt.clone(),
        (KP_MODE, CapiKeyMaterial::Symmetric { mode, .. }) => {
            let m = match mode {
                BcCipherMode::Ecb => CRYPT_MODE_ECB,
                BcCipherMode::Cfb => CRYPT_MODE_CFB,
                _ => CRYPT_MODE_CBC,
            };
            m.to_le_bytes().to_vec()
        }
        (KP_PADDING, CapiKeyMaterial::Symmetric { padding, .. }) => padding.to_le_bytes().to_vec(),
        (KP_MODE_BITS, CapiKeyMaterial::Symmetric { msg_block_len, .. }) => (*msg_block_len * 8).to_le_bytes().to_vec(),
        (KP_EFFECTIVE_KEYLEN, CapiKeyMaterial::Symmetric { alg: SymAlg::Rc2, effective_key_len, key, .. }) => {
            let v = if *effective_key_len == 0 { (key.len() * 8) as u32 } else { *effective_key_len };
            v.to_le_bytes().to_vec()
        }
        _ => return err(NTE_BAD_TYPE, FALSE),
    };
    let need = bytes.len() as u32;
    if pb_data.is_null() {
        std::ptr::write_unaligned(pdw_data_len, need);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pdw_data_len);
    std::ptr::write_unaligned(pdw_data_len, need);
    if cap < need {
        return err(ERROR_MORE_DATA, FALSE);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pb_data, bytes.len());
    TRUE
}

pub unsafe extern "win64" fn CryptSetKeyParam(
    h_key: usize,
    dw_param: u32,
    pb_data: *const u8,
    _dw_flags: u32,
) -> BOOL {
    if pb_data.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut keys = capi_keys().lock().unwrap();
    let Some(k) = keys.get_mut(&h_key) else {
        return err(NTE_BAD_KEY, FALSE);
    };
    if (k.permissions & CRYPT_WRITE) == 0 {
        return err(NTE_PERM, FALSE);
    }
    if dw_param == KP_PERMISSIONS {
        let new_perms = std::ptr::read_unaligned(pb_data as *const u32);
        // Windows CAPI only permits restricting existing key permissions, never adding new ones.
        if (new_perms & !k.permissions) != 0 {
            return err(NTE_BAD_FLAGS, FALSE);
        }
        k.permissions = new_perms;
        return TRUE;
    }
    let CapiKeyMaterial::Symmetric {
        alg,
        ref mut salt,
        ref mut mode,
        ref mut padding,
        ref mut effective_key_len,
        ref mut iv,
        ref mut running_iv,
        ref mut msg_block_len,
        ref mut rc4,
        ..
    } = k.material
    else {
        return err(NTE_BAD_TYPE, FALSE);
    };
    match dw_param {
        KP_IV => {
            let bs = alg.block_size();
            if bs == 0 {
                return err(NTE_BAD_TYPE, FALSE);
            }
            let slice = std::slice::from_raw_parts(pb_data, bs);
            *iv = slice.to_vec();
            *running_iv = slice.to_vec();
            TRUE
        }
        KP_SALT => {
            if !matches!(alg, SymAlg::Rc2 | SymAlg::Rc4) {
                return err(NTE_BAD_TYPE, FALSE);
            }
            let len = if salt.is_empty() { 11 } else { salt.len() };
            *salt = std::slice::from_raw_parts(pb_data, len).to_vec();
            *rc4 = None;
            TRUE
        }
        KP_SALT_EX => {
            if !matches!(alg, SymAlg::Rc2 | SymAlg::Rc4) {
                return err(NTE_BAD_TYPE, FALSE);
            }
            // CRYPT_DATA_BLOB on x64: cbData (u32) at offset 0, pbData (*const u8) at offset 8.
            let cb_salt = std::ptr::read_unaligned(pb_data as *const u32) as usize;
            let salt_ptr = std::ptr::read_unaligned(pb_data.add(8) as *const *const u8);
            if cb_salt > 24 || (cb_salt > 0 && salt_ptr.is_null()) {
                return err(NTE_BAD_DATA, FALSE);
            }
            *salt = if cb_salt == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(salt_ptr, cb_salt).to_vec()
            };
            *rc4 = None;
            TRUE
        }
        KP_MODE => {
            let m = std::ptr::read_unaligned(pb_data as *const u32);
            match m {
                CRYPT_MODE_CBC => *mode = BcCipherMode::Cbc,
                CRYPT_MODE_ECB => *mode = BcCipherMode::Ecb,
                CRYPT_MODE_CFB => *mode = BcCipherMode::Cfb,
                _ => return err(NTE_BAD_DATA, FALSE),
            }
            TRUE
        }
        KP_PADDING => {
            let p = std::ptr::read_unaligned(pb_data as *const u32);
            // Microsoft Learn (CryptSetKeyParam): Microsoft-supplied CSPs only support PKCS5_PADDING.
            if p != PKCS5_PADDING {
                return err(NTE_BAD_DATA, FALSE);
            }
            *padding = p;
            TRUE
        }
        KP_MODE_BITS => {
            let bits = std::ptr::read_unaligned(pb_data as *const u32);
            let bs = alg.block_size() as u32;
            if bits == 0 || bits % 8 != 0 || bits / 8 > bs {
                return err(NTE_BAD_DATA, FALSE);
            }
            *msg_block_len = bits / 8;
            TRUE
        }
        KP_EFFECTIVE_KEYLEN if alg == SymAlg::Rc2 => {
            let bits = std::ptr::read_unaligned(pb_data as *const u32);
            if !(40..=1024).contains(&bits) {
                return err(NTE_BAD_DATA, FALSE);
            }
            *effective_key_len = bits;
            TRUE
        }
        _ => err(NTE_BAD_TYPE, FALSE),
    }
}

pub unsafe extern "win64" fn CryptExportKey(
    h_key: usize,
    h_exp_key: usize,
    dw_blob_type: u32,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let keys = capi_keys().lock().unwrap();
    let Some(k) = keys.get(&h_key) else {
        return err(NTE_BAD_KEY, FALSE);
    };
    let blob: Vec<u8> = match (dw_blob_type, &k.material) {
        (PUBLICKEYBLOB, CapiKeyMaterial::Rsa { key, .. }) => {
            let Some(b) = key.to_capi_public_blob(k.alg_id) else {
                return err(NTE_BAD_KEY, FALSE);
            };
            b
        }
        (PRIVATEKEYBLOB, CapiKeyMaterial::Rsa { key, .. }) => {
            if !k.exportable {
                return err(NTE_BAD_KEY_STATE, FALSE);
            }
            if (k.permissions & CRYPT_EXPORT) == 0 {
                return err(NTE_PERM, FALSE);
            }
            let Some(plain) = key.to_capi_private_blob(k.alg_id) else {
                return err(NTE_BAD_KEY_STATE, FALSE);
            };
            if h_exp_key == 0 {
                plain
            } else {
                let Some(exp_k) = keys.get(&h_exp_key) else {
                    return err(NTE_BAD_KEY, FALSE);
                };
                // Per Microsoft Learn (Private Key BLOBs), when hExpKey != 0 everything after the
                // 8-byte PUBLICKEYSTRUC/BLOBHEADER is encrypted with the wrapping session key.
                let enc_body = match capi_wrap_sym_bytes(exp_k, true, &plain[8..]) {
                    Ok(v) => v,
                    Err(e) => return err(e, FALSE),
                };
                let mut out = Vec::with_capacity(8 + enc_body.len());
                out.extend_from_slice(&plain[..8]);
                out.extend_from_slice(&enc_body);
                out
            }
        }
        (PLAINTEXTKEYBLOB, CapiKeyMaterial::Symmetric { key, .. }) => {
            if h_exp_key != 0 {
                return err(NTE_BAD_KEY, FALSE);
            }
            if !k.exportable {
                return err(NTE_BAD_KEY_STATE, FALSE);
            }
            if (k.permissions & CRYPT_EXPORT) == 0 {
                return err(NTE_PERM, FALSE);
            }
            let mut out = Vec::with_capacity(12 + key.len());
            out.push(PLAINTEXTKEYBLOB as u8);
            out.push(CUR_BLOB_VERSION);
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&k.alg_id.to_le_bytes());
            out.extend_from_slice(&(key.len() as u32).to_le_bytes());
            out.extend_from_slice(key);
            out
        }
        (SIMPLEBLOB, CapiKeyMaterial::Symmetric { key: sym_bytes, .. }) => {
            if !k.exportable {
                return err(NTE_BAD_KEY_STATE, FALSE);
            }
            if (k.permissions & CRYPT_EXPORT) == 0 {
                return err(NTE_PERM, FALSE);
            }
            let Some(exp_k) = keys.get(&h_exp_key) else {
                return err(NTE_BAD_KEY, FALSE);
            };
            if (exp_k.permissions & (CRYPT_ENCRYPT | CRYPT_EXPORT_KEY)) != (CRYPT_ENCRYPT | CRYPT_EXPORT_KEY) {
                return err(NTE_PERM, FALSE);
            }
            let CapiKeyMaterial::Rsa { key: ref rsa, .. } = exp_k.material else {
                return err(NTE_BAD_KEY, FALSE);
            };
            let ct_be = if (dw_flags & CRYPT_OAEP) != 0 {
                rsa.encrypt_oaep(BcDigest::Sha1, &[], sym_bytes)
            } else {
                rsa.encrypt_pkcs1(sym_bytes)
            };
            let Ok(mut ct) = ct_be else {
                return err(NTE_BAD_DATA, FALSE);
            };
            // CAPI SIMPLEBLOB stores RSA ciphertext in little-endian byte order.
            ct.reverse();
            let mut out = Vec::with_capacity(12 + ct.len());
            out.push(SIMPLEBLOB as u8);
            out.push(CUR_BLOB_VERSION);
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&k.alg_id.to_le_bytes());
            out.extend_from_slice(&CALG_RSA_KEYX.to_le_bytes());
            out.extend_from_slice(&ct);
            out
        }
        _ => return err(NTE_BAD_TYPE, FALSE),
    };

    let need = blob.len() as u32;
    if pb_data.is_null() {
        std::ptr::write_unaligned(pdw_data_len, need);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pdw_data_len);
    std::ptr::write_unaligned(pdw_data_len, need);
    if cap < need {
        return err(ERROR_MORE_DATA, FALSE);
    }
    std::ptr::copy_nonoverlapping(blob.as_ptr(), pb_data, blob.len());
    TRUE
}

pub unsafe extern "win64" fn CryptImportKey(
    h_prov: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    h_pub_key: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    if pb_data.is_null() || ph_key.is_null() || dw_data_len == 0 {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let prov_name = {
        let provs = capi_providers().lock().unwrap();
        let Some(p) = provs.get(&h_prov) else {
            return err(ERROR_INVALID_PARAMETER, FALSE);
        };
        p.prov_name.clone()
    };
    if dw_data_len < 8 {
        return err(NTE_BAD_DATA, FALSE);
    }
    let blob = std::slice::from_raw_parts(pb_data, dw_data_len as usize);
    let b_type = blob[0] as u32;
    let b_ver = blob[1];
    if b_ver != CUR_BLOB_VERSION {
        return err(NTE_BAD_VER, FALSE);
    }
    let ai_key_alg = u32::from_le_bytes(blob[4..8].try_into().unwrap());
    let exportable = (dw_flags & CRYPT_EXPORTABLE) != 0;

    let capi_key = match b_type {
        PUBLICKEYBLOB | PRIVATEKEYBLOB => {
            let decrypted_storage: Vec<u8>;
            let parse_slice = if b_type == PRIVATEKEYBLOB && h_pub_key != 0 {
                let dec_body = {
                    let keys = capi_keys().lock().unwrap();
                    let Some(pk) = keys.get(&h_pub_key) else {
                        return err(NTE_BAD_KEY, FALSE);
                    };
                    match capi_wrap_sym_bytes(pk, false, &blob[8..]) {
                        Ok(v) => v,
                        Err(e) => return err(e, FALSE),
                    }
                };
                let mut combined = Vec::with_capacity(8 + dec_body.len());
                combined.extend_from_slice(&blob[..8]);
                combined.extend_from_slice(&dec_body);
                decrypted_storage = combined;
                decrypted_storage.as_slice()
            } else {
                blob
            };
            let Some((rsa, blob_alg, is_priv)) = RsaKey::from_capi_blob(parse_slice) else {
                return err(NTE_BAD_DATA, FALSE);
            };
            let resolved_alg = match blob_alg {
                0 | CALG_RSA_KEYX | AT_KEYEXCHANGE => CALG_RSA_KEYX,
                CALG_RSA_SIGN | AT_SIGNATURE => CALG_RSA_SIGN,
                _ => return err(NTE_BAD_ALGID, FALSE),
            };
            let key_spec = if resolved_alg == CALG_RSA_SIGN { AT_SIGNATURE } else { AT_KEYEXCHANGE };
            if is_priv {
                if let Err(e) = store_container_user_key(h_prov, key_spec, rsa.clone(), exportable) {
                    return err(e, FALSE);
                }
            }
            let key_exportable = exportable || !is_priv;
            CapiKey {
                alg_id: resolved_alg,
                exportable: key_exportable,
                permissions: capi_default_permissions(key_exportable),
                material: CapiKeyMaterial::Rsa { key: rsa },
            }
        }
        PLAINTEXTKEYBLOB => {
            if blob.len() < 12 {
                return err(NTE_BAD_DATA, FALSE);
            }
            let cb_key = u32::from_le_bytes(blob[8..12].try_into().unwrap()) as usize;
            if blob.len() < 12 + cb_key {
                return err(NTE_BAD_DATA, FALSE);
            }
            let Some((sym_alg, _)) = capi_alg_to_sym(ai_key_alg) else {
                return err(NTE_BAD_ALGID, FALSE);
            };
            if !capi_valid_sym_key_len(ai_key_alg, sym_alg, cb_key) {
                return err(NTE_BAD_DATA, FALSE);
            }
            let raw = blob[12..12 + cb_key].to_vec();
            let salt = match capi_salt_from_flags(sym_alg, raw.len(), dw_flags & CRYPT_NO_SALT, None) {
                Ok(s) => s,
                Err(e) => return err(e, FALSE),
            };
            capi_sym_key(&prov_name, ai_key_alg, sym_alg, raw, salt, exportable)
        }
        SIMPLEBLOB => {
            if blob.len() < 12 {
                return err(NTE_BAD_DATA, FALSE);
            }
            let Some((sym_alg, _)) = capi_alg_to_sym(ai_key_alg) else {
                return err(NTE_BAD_ALGID, FALSE);
            };
            let rsa = if h_pub_key == 0 {
                match load_container_user_key(h_prov, AT_KEYEXCHANGE) {
                    Ok(Some(stored)) => stored.key,
                    Ok(None) => return err(NTE_NO_KEY, FALSE),
                    Err(e) => return err(e, FALSE),
                }
            } else {
                let keys = capi_keys().lock().unwrap();
                let Some(pk) = keys.get(&h_pub_key) else {
                    return err(NTE_BAD_KEY, FALSE);
                };
                if (pk.permissions & (CRYPT_DECRYPT | CRYPT_IMPORT_KEY)) != (CRYPT_DECRYPT | CRYPT_IMPORT_KEY) {
                    return err(NTE_PERM, FALSE);
                }
                match &pk.material {
                    CapiKeyMaterial::Rsa { key, .. } => key.clone(),
                    _ => return err(NTE_BAD_KEY, FALSE),
                }
            };
            let mut ct_be = blob[12..].to_vec();
            if ct_be.len() != rsa.k() {
                return err(NTE_BAD_DATA, FALSE);
            }
            // CAPI SIMPLEBLOB ciphertext is little-endian; reverse to big-endian for RSA decryption.
            ct_be.reverse();
            let raw = if (dw_flags & CRYPT_OAEP) != 0 {
                rsa.decrypt_oaep(BcDigest::Sha1, &[], &ct_be)
            } else {
                rsa.decrypt_pkcs1(&ct_be)
            };
            let Ok(raw_key) = raw else {
                return err(NTE_BAD_DATA, FALSE);
            };
            if !capi_valid_sym_key_len(ai_key_alg, sym_alg, raw_key.len()) {
                return err(NTE_BAD_DATA, FALSE);
            }
            let salt = match capi_salt_from_flags(sym_alg, raw_key.len(), dw_flags & CRYPT_NO_SALT, None) {
                Ok(s) => s,
                Err(e) => return err(e, FALSE),
            };
            capi_sym_key(&prov_name, ai_key_alg, sym_alg, raw_key, salt, exportable)
        }
        _ => return err(NTE_BAD_TYPE, FALSE),
    };

    let h = NEXT_CAPI_HANDLE.fetch_add(1, Ordering::Relaxed) as usize;
    capi_keys().lock().unwrap().insert(h, capi_key);
    std::ptr::write_unaligned(ph_key, h);
    TRUE
}

pub unsafe extern "win64" fn CryptEncrypt(
    h_key: usize,
    h_hash: usize,
    final_block: BOOL,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_buf_len: u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let in_len = std::ptr::read_unaligned(pdw_data_len) as usize;
    let is_final = final_block != 0;

    let mut keys = capi_keys().lock().unwrap();
    let Some(k) = keys.get_mut(&h_key) else {
        return err(NTE_BAD_KEY, FALSE);
    };
    if (k.permissions & CRYPT_ENCRYPT) == 0 {
        return err(NTE_PERM, FALSE);
    }

    match &mut k.material {
        CapiKeyMaterial::Rsa { key: rsa, .. } => {
            let need = rsa.k();
            if pb_data.is_null() {
                std::ptr::write_unaligned(pdw_data_len, need as u32);
                return TRUE;
            }
            if (dw_buf_len as usize) < need {
                std::ptr::write_unaligned(pdw_data_len, need as u32);
                return err(ERROR_MORE_DATA, FALSE);
            }
            let pt = std::slice::from_raw_parts(pb_data, in_len).to_vec();
            if h_hash != 0 {
                drop(keys);
                if CryptHashData(h_hash, pt.as_ptr(), pt.len() as u32, 0) == FALSE {
                    return FALSE;
                }
                keys = capi_keys().lock().unwrap();
            }
            let Some(k) = keys.get(&h_key) else {
                return err(NTE_BAD_KEY, FALSE);
            };
            let CapiKeyMaterial::Rsa { key: rsa, .. } = &k.material else {
                return err(NTE_BAD_KEY, FALSE);
            };
            let ct = if (dw_flags & CRYPT_OAEP) != 0 {
                rsa.encrypt_oaep(BcDigest::Sha1, &[], &pt)
            } else {
                rsa.encrypt_pkcs1(&pt)
            };
            let Ok(mut ct) = ct else {
                return err(NTE_BAD_LEN, FALSE);
            };
            // Legacy CAPI RSA ciphertext is little-endian.
            ct.reverse();
            std::ptr::copy_nonoverlapping(ct.as_ptr(), pb_data, ct.len());
            std::ptr::write_unaligned(pdw_data_len, ct.len() as u32);
            TRUE
        }
        CapiKeyMaterial::Symmetric {
            alg,
            key,
            salt,
            mode,
            padding,
            effective_key_len,
            iv,
            running_iv,
            msg_block_len,
            rc4,
        } => {
            let bs = alg.block_size();
            let use_pkcs7 = *alg != SymAlg::Rc4 && is_final && *padding == PKCS5_PADDING;
            let need = if *alg == SymAlg::Rc4 {
                in_len
            } else if use_pkcs7 {
                ((in_len / bs) + 1) * bs
            } else if *mode == BcCipherMode::Cfb {
                in_len
            } else {
                if in_len % bs != 0 {
                    return err(NTE_BAD_DATA, FALSE);
                }
                in_len
            };
            if pb_data.is_null() {
                std::ptr::write_unaligned(pdw_data_len, need as u32);
                return TRUE;
            }
            if (dw_buf_len as usize) < need {
                std::ptr::write_unaligned(pdw_data_len, need as u32);
                return err(ERROR_MORE_DATA, FALSE);
            }
            let pt = if in_len == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(pb_data, in_len).to_vec()
            };

            let eff_key = capi_effective_sym_key(*alg, key, salt);
            let out = if *alg == SymAlg::Rc4 {
                let st = rc4.get_or_insert_with(|| Rc4State::new(&eff_key));
                let r = st.apply(&pt);
                if is_final {
                    *rc4 = Some(Rc4State::new(&eff_key));
                }
                r
            } else {
                let mut iv_work = running_iv.clone();
                let (cfb_padded, call_pkcs7);
                let input_slice: &[u8] = if *mode == BcCipherMode::Cfb && use_pkcs7 {
                    cfb_padded = capi_pkcs5_pad(&pt, bs);
                    call_pkcs7 = false;
                    &cfb_padded
                } else {
                    call_pkcs7 = use_pkcs7;
                    &pt
                };
                let res = crate::misc::bcrypt::sym_crypt_block_mode(
                    *alg,
                    *mode,
                    true,
                    call_pkcs7,
                    &eff_key,
                    *effective_key_len,
                    &mut iv_work,
                    *msg_block_len as usize,
                    input_slice,
                );
                let Ok(v) = res else {
                    return err(NTE_BAD_DATA, FALSE);
                };
                if is_final {
                    *running_iv = iv.clone();
                } else {
                    *running_iv = iv_work;
                }
                v
            };

            drop(keys);
            if h_hash != 0 && !pt.is_empty() && CryptHashData(h_hash, pt.as_ptr(), pt.len() as u32, 0) == FALSE {
                return FALSE;
            }
            if !out.is_empty() {
                std::ptr::copy_nonoverlapping(out.as_ptr(), pb_data, out.len());
            }
            std::ptr::write_unaligned(pdw_data_len, out.len() as u32);
            TRUE
        }
    }
}

pub unsafe extern "win64" fn CryptDecrypt(
    h_key: usize,
    h_hash: usize,
    final_block: BOOL,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
) -> BOOL {
    if pb_data.is_null() || pdw_data_len.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let in_len = std::ptr::read_unaligned(pdw_data_len) as usize;
    let is_final = final_block != 0;

    let mut keys = capi_keys().lock().unwrap();
    let Some(k) = keys.get_mut(&h_key) else {
        return err(NTE_BAD_KEY, FALSE);
    };
    if (k.permissions & CRYPT_DECRYPT) == 0 {
        return err(NTE_PERM, FALSE);
    }

    let out = match &mut k.material {
        CapiKeyMaterial::Rsa { key: rsa, .. } => {
            if !rsa.has_private() {
                return err(NTE_BAD_KEY, FALSE);
            }
            if in_len != rsa.k() {
                return err(NTE_BAD_DATA, FALSE);
            }
            let mut ct_be = std::slice::from_raw_parts(pb_data, in_len).to_vec();
            ct_be.reverse();
            let res = if (dw_flags & CRYPT_OAEP) != 0 {
                rsa.decrypt_oaep(BcDigest::Sha1, &[], &ct_be)
            } else {
                rsa.decrypt_pkcs1(&ct_be)
            };
            match res {
                Ok(v) => v,
                Err(_) => return err(NTE_BAD_DATA, FALSE),
            }
        }
        CapiKeyMaterial::Symmetric {
            alg,
            key,
            salt,
            mode,
            padding,
            effective_key_len,
            iv,
            running_iv,
            msg_block_len,
            rc4,
        } => {
            let ct = if in_len == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(pb_data, in_len).to_vec()
            };
            let eff_key = capi_effective_sym_key(*alg, key, salt);
            if *alg == SymAlg::Rc4 {
                let st = rc4.get_or_insert_with(|| Rc4State::new(&eff_key));
                let r = st.apply(&ct);
                if is_final {
                    *rc4 = Some(Rc4State::new(&eff_key));
                }
                r
            } else {
                let bs = alg.block_size();
                let use_pkcs7 = is_final && *padding == PKCS5_PADDING;
                if (*mode != BcCipherMode::Cfb || use_pkcs7) && ct.len() % bs != 0 {
                    return err(NTE_BAD_DATA, FALSE);
                }
                let mut iv_work = running_iv.clone();
                let call_pkcs7 = use_pkcs7 && *mode != BcCipherMode::Cfb;
                let res = crate::misc::bcrypt::sym_crypt_block_mode(
                    *alg,
                    *mode,
                    false,
                    call_pkcs7,
                    &eff_key,
                    *effective_key_len,
                    &mut iv_work,
                    *msg_block_len as usize,
                    &ct,
                );
                let Ok(v) = res else {
                    return err(NTE_BAD_DATA, FALSE);
                };
                let v = if *mode == BcCipherMode::Cfb && use_pkcs7 {
                    match capi_pkcs5_unpad(v, bs) {
                        Ok(u) => u,
                        Err(e) => return err(e, FALSE),
                    }
                } else {
                    v
                };
                if is_final {
                    *running_iv = iv.clone();
                } else {
                    *running_iv = iv_work;
                }
                v
            }
        }
    };

    drop(keys);
    if !out.is_empty() {
        std::ptr::copy_nonoverlapping(out.as_ptr(), pb_data, out.len());
    }
    std::ptr::write_unaligned(pdw_data_len, out.len() as u32);
    if h_hash != 0 && !out.is_empty() && CryptHashData(h_hash, out.as_ptr(), out.len() as u32, 0) == FALSE {
        return FALSE;
    }
    TRUE
}

unsafe fn crypt_sign_hash_impl(
    h_hash: usize,
    dw_key_spec: u32,
    dw_flags: u32,
    pb_signature: *mut u8,
    pdw_sig_len: *mut u32,
) -> BOOL {
    if pdw_sig_len.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if (dw_flags & !CRYPT_NOHASHOID) != 0 {
        return err(NTE_BAD_FLAGS, FALSE);
    }
    if !matches!(dw_key_spec, AT_KEYEXCHANGE | AT_SIGNATURE) {
        return err(NTE_BAD_TYPE, FALSE);
    }
    let (h_prov, digest, hash_val) = {
        let hashes = capi_hashes().lock().unwrap();
        let Some(h) = hashes.get(&h_hash) else {
            return err(NTE_BAD_HASH, FALSE);
        };
        (h.h_prov, h.digest, capi_hash_value(h))
    };
    let stored = match load_container_user_key(h_prov, dw_key_spec) {
        Ok(Some(k)) => k,
        Ok(None) => return err(NTE_NO_KEY, FALSE),
        Err(e) => return err(e, FALSE),
    };
    let rsa = stored.key;
    let sig_len = rsa.k() as u32;
    if pb_signature.is_null() {
        std::ptr::write_unaligned(pdw_sig_len, sig_len);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pdw_sig_len);
    std::ptr::write_unaligned(pdw_sig_len, sig_len);
    if cap < sig_len {
        return err(ERROR_MORE_DATA, FALSE);
    }
    let d_opt = if (dw_flags & CRYPT_NOHASHOID) != 0 { None } else { Some(digest) };
    let Ok(mut sig) = rsa.sign_pkcs1(d_opt, &hash_val) else {
        return err(NTE_BAD_HASH, FALSE);
    };
    // Legacy CAPI RSA signatures are little-endian.
    sig.reverse();
    std::ptr::copy_nonoverlapping(sig.as_ptr(), pb_signature, sig.len());
    TRUE
}

pub unsafe extern "win64" fn CryptSignHashW(
    h_hash: usize,
    dw_key_spec: u32,
    _sz_description: LPCWSTR,
    dw_flags: u32,
    pb_signature: *mut u8,
    pdw_sig_len: *mut u32,
) -> BOOL {
    crypt_sign_hash_impl(h_hash, dw_key_spec, dw_flags, pb_signature, pdw_sig_len)
}

pub unsafe extern "win64" fn CryptSignHashA(
    h_hash: usize,
    dw_key_spec: u32,
    _sz_description: LPCSTR,
    dw_flags: u32,
    pb_signature: *mut u8,
    pdw_sig_len: *mut u32,
) -> BOOL {
    crypt_sign_hash_impl(h_hash, dw_key_spec, dw_flags, pb_signature, pdw_sig_len)
}

unsafe fn crypt_verify_signature_impl(
    h_hash: usize,
    pb_signature: *const u8,
    dw_sig_len: u32,
    h_pub_key: usize,
    dw_flags: u32,
) -> BOOL {
    if pb_signature.is_null() || dw_sig_len == 0 {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if (dw_flags & !CRYPT_NOHASHOID) != 0 {
        return err(NTE_BAD_FLAGS, FALSE);
    }
    let (digest, hash_val) = {
        let hashes = capi_hashes().lock().unwrap();
        let Some(h) = hashes.get(&h_hash) else {
            return err(NTE_BAD_HASH, FALSE);
        };
        (h.digest, capi_hash_value(h))
    };
    let rsa = {
        let keys = capi_keys().lock().unwrap();
        let Some(k) = keys.get(&h_pub_key) else {
            return err(NTE_BAD_KEY, FALSE);
        };
        match &k.material {
            CapiKeyMaterial::Rsa { key, .. } => key.clone(),
            _ => return err(NTE_BAD_KEY, FALSE),
        }
    };
    if dw_sig_len as usize != rsa.k() {
        return err(NTE_BAD_SIGNATURE, FALSE);
    }
    let mut sig_be = std::slice::from_raw_parts(pb_signature, dw_sig_len as usize).to_vec();
    sig_be.reverse();
    let d_opt = if (dw_flags & CRYPT_NOHASHOID) != 0 { None } else { Some(digest) };
    if rsa.verify_pkcs1(d_opt, &hash_val, &sig_be) {
        TRUE
    } else {
        err(NTE_BAD_SIGNATURE, FALSE)
    }
}

pub unsafe extern "win64" fn CryptVerifySignatureW(
    h_hash: usize,
    pb_signature: *const u8,
    dw_sig_len: u32,
    h_pub_key: usize,
    _sz_description: LPCWSTR,
    dw_flags: u32,
) -> BOOL {
    crypt_verify_signature_impl(h_hash, pb_signature, dw_sig_len, h_pub_key, dw_flags)
}

pub unsafe extern "win64" fn CryptVerifySignatureA(
    h_hash: usize,
    pb_signature: *const u8,
    dw_sig_len: u32,
    h_pub_key: usize,
    _sz_description: LPCSTR,
    dw_flags: u32,
) -> BOOL {
    crypt_verify_signature_impl(h_hash, pb_signature, dw_sig_len, h_pub_key, dw_flags)
}

// Exact local-buffer forwards in Wine 12.0-rc2 dlls/advapi32/advapi32.spec.
// SystemFunction017 and 019 are imports of 013, not new cryptographic algorithms.
// @exports A_SHAFinal A_SHAInit A_SHAUpdate MD4Final MD4Init MD4Update
// @exports MD5Final MD5Init MD5Update
pub use crate::ntdll::{
    A_SHAFinal, A_SHAInit, A_SHAUpdate, MD4Final, MD4Init, MD4Update, MD5Final, MD5Init, MD5Update,
};

// @exports CreateProcessAsUserA CreateProcessAsUserW
pub use crate::kernel32::process::{CreateProcessAsUserA, CreateProcessAsUserW};

// @exports SystemFunction001 SystemFunction002 SystemFunction004 SystemFunction005
pub use crate::misc::cryptbase::{
    SystemFunction001, SystemFunction002, SystemFunction004, SystemFunction005,
};

// @exports SystemFunction010 SystemFunction011 SystemFunction012 SystemFunction013 SystemFunction014
// @exports SystemFunction015 SystemFunction016 SystemFunction017 SystemFunction018 SystemFunction019
// @exports SystemFunction020 SystemFunction021 SystemFunction022 SystemFunction023 SystemFunction024
// @exports SystemFunction025 SystemFunction026 SystemFunction027 SystemFunction030 SystemFunction031
// @exports SystemFunction032 SystemFunction033 SystemFunction035
pub use crate::misc::cryptsp::{
    SystemFunction010, SystemFunction011, SystemFunction012, SystemFunction013,
    SystemFunction013 as SystemFunction017, SystemFunction013 as SystemFunction019,
    SystemFunction014, SystemFunction015, SystemFunction016, SystemFunction018, SystemFunction020,
    SystemFunction021, SystemFunction022, SystemFunction023, SystemFunction024, SystemFunction025,
    SystemFunction026, SystemFunction027, SystemFunction030, SystemFunction031, SystemFunction032,
    SystemFunction033, SystemFunction035,
};

/// `RtlGenRandom` alias exported by advapi32.dll as `SystemFunction036`.
pub unsafe extern "win64" fn SystemFunction036(buf: *mut c_void, len: u32) -> u8 {
    if !buf.is_null() && crate::det_entropy::fill(buf as *mut u8, len as usize) {
        return 1;
    }
    crate::ntdll::RtlGenRandom(buf, len)
}

pub unsafe extern "win64" fn CryptGenRandom(_h_prov: usize, len: u32, buf: *mut u8) -> BOOL {
    if !buf.is_null() && crate::det_entropy::fill(buf, len as usize) {
        return TRUE;
    }
    crate::ntdll::RtlGenRandom(buf as *mut c_void, len) as BOOL
}

// Wine 12.0-rc2 dlls/cryptsp/cryptsp.spec imports these APIs from advapi32.
// Use a single implementation of the process-local CSP catalog in both DLLs.
// @exports CryptEnumProvidersA CryptEnumProvidersW CryptEnumProviderTypesA CryptEnumProviderTypesW
// @exports CryptGetDefaultProviderA CryptGetDefaultProviderW CryptSetProviderA CryptSetProviderW
// @exports CryptSetProviderExA CryptSetProviderExW
pub use crate::misc::cryptsp::{
    CryptEnumProviderTypesA, CryptEnumProviderTypesW, CryptEnumProvidersA, CryptEnumProvidersW,
    CryptGetDefaultProviderA, CryptGetDefaultProviderW, CryptSetProviderA, CryptSetProviderExA,
    CryptSetProviderExW, CryptSetProviderW,
};

/// Windows x64 `CREDENTIALW` (80 bytes).
#[repr(C)]
struct CredentialW {
    flags: u32,
    cred_type: u32,
    target_name: *mut u16,
    comment: *mut u16,
    last_written: FILETIME,
    credential_blob_size: u32,
    _pad: u32,
    credential_blob: *mut u8,
    persist: u32,
    attribute_count: u32,
    attributes: *mut c_void,
    target_alias: *mut u16,
    user_name: *mut u16,
}
const _: () = assert!(std::mem::size_of::<CredentialW>() == 80);

/// Windows x64 `CREDENTIAL_ATTRIBUTEW` (24 bytes).
#[repr(C)]
struct CredentialAttributeW {
    keyword: *mut u16,
    flags: u32,
    value_size: u32,
    value: *mut u8,
}
const _: () = assert!(std::mem::size_of::<CredentialAttributeW>() == 24);

#[derive(Clone)]
struct StoredCredAttr {
    keyword: String,
    flags: u32,
    value: Vec<u8>,
}

#[derive(Clone)]
struct StoredCredential {
    flags: u32,
    cred_type: u32,
    target_name: String,
    comment: Option<String>,
    last_written: FILETIME,
    blob: Vec<u8>,
    persist: u32,
    attributes: Vec<StoredCredAttr>,
    target_alias: Option<String>,
    user_name: Option<String>,
}

const CRED_PERSIST_SESSION: u32 = 1;
const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;
const CRED_PERSIST_ENTERPRISE: u32 = 3;
const CRED_MAX_ATTRIBUTES: u32 = 64;
const CRED_VAULT_MAGIC_V1: &[u8; 8] = b"PFCRED01";
const CRED_VAULT_MAGIC: &[u8; 8] = b"PFCRED02";
const CRED_VAULT_ENTROPY_LOCAL: &[u8] = b"advapi32-cred-local-v1";
const CRED_VAULT_ENTROPY_ENTERPRISE: &[u8] = b"advapi32-cred-enterprise-v1";
const ERROR_WRITE_FAULT_CRED: u32 = 29;

fn cred_store_lock() -> &'static std::sync::Mutex<()> {
    static L: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| std::sync::Mutex::new(()))
}

/// Cross-process + in-process lock guard for the credential vault.
/// Holds the in-process mutex and an exclusive POSIX `flock(LOCK_EX)` on `.vault.lock`
/// so concurrent processes serialise load-modify-rename writes cleanly.
struct CredStoreGuard {
    _mem: std::sync::MutexGuard<'static, ()>,
    flock_file: Option<std::fs::File>,
}

impl Drop for CredStoreGuard {
    fn drop(&mut self) {
        if let Some(ref f) = self.flock_file {
            use std::os::unix::io::AsRawFd;
            unsafe {
                libc::flock(f.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}

fn acquire_cred_store_lock() -> std::io::Result<CredStoreGuard> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;

    let mem = cred_store_lock().lock().unwrap();
    let lock_path = crate::path::default_translator_root()
        .join("AppData")
        .join("Local")
        .join("Microsoft")
        .join("Credentials")
        .join(".vault.lock");
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .open(&lock_path)?;
    let _ = std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600));
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc == 0 {
            break;
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    Ok(CredStoreGuard {
        _mem: mem,
        flock_file: Some(file),
    })
}

fn acquire_cred_store_lock_best_effort() -> CredStoreGuard {
    match acquire_cred_store_lock() {
        Ok(g) => g,
        Err(_) => CredStoreGuard {
            _mem: cred_store_lock().lock().unwrap(),
            flock_file: None,
        },
    }
}

/// Session-scoped (`CRED_PERSIST_SESSION`) credentials stay in memory only.
fn session_cred_store() -> &'static std::sync::Mutex<std::collections::HashMap<(String, u32), StoredCredential>> {
    static M: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<(String, u32), StoredCredential>>,
    > = std::sync::OnceLock::new();
    M.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CredVaultKind {
    LocalMachine,
    Enterprise,
}

impl CredVaultKind {
    fn path(self) -> std::path::PathBuf {
        let root = crate::path::default_translator_root();
        match self {
            CredVaultKind::LocalMachine => root
                .join("AppData")
                .join("Local")
                .join("Microsoft")
                .join("Credentials")
                .join("vault_local.bin"),
            CredVaultKind::Enterprise => root
                .join("AppData")
                .join("Roaming")
                .join("Microsoft")
                .join("Credentials")
                .join("vault_enterprise.bin"),
        }
    }

    fn dpapi_local_machine(self) -> bool {
        matches!(self, CredVaultKind::LocalMachine)
    }

    fn entropy(self) -> &'static [u8] {
        match self {
            CredVaultKind::LocalMachine => CRED_VAULT_ENTROPY_LOCAL,
            CredVaultKind::Enterprise => CRED_VAULT_ENTROPY_ENTERPRISE,
        }
    }

    fn descr(self) -> &'static str {
        match self {
            CredVaultKind::LocalMachine => "CredVaultLocal",
            CredVaultKind::Enterprise => "CredVaultEnterprise",
        }
    }
}

fn encode_cred_vault(map: &std::collections::HashMap<(String, u32), StoredCredential>) -> Vec<u8> {
    fn push_bytes(out: &mut Vec<u8>, b: &[u8]) {
        out.extend_from_slice(&(b.len() as u32).to_le_bytes());
        out.extend_from_slice(b);
    }
    fn push_opt_str(out: &mut Vec<u8>, s: &Option<String>) {
        match s {
            Some(v) => {
                out.push(1);
                push_bytes(out, v.as_bytes());
            }
            None => out.push(0),
        }
    }

    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(CRED_VAULT_MAGIC);
    out.extend_from_slice(&(map.len() as u32).to_le_bytes());
    for entry in map.values() {
        out.extend_from_slice(&entry.flags.to_le_bytes());
        out.extend_from_slice(&entry.cred_type.to_le_bytes());
        out.extend_from_slice(&entry.persist.to_le_bytes());
        let ft = ((entry.last_written.dwHighDateTime as u64) << 32)
            | (entry.last_written.dwLowDateTime as u64);
        out.extend_from_slice(&ft.to_le_bytes());
        push_bytes(&mut out, entry.target_name.as_bytes());
        push_opt_str(&mut out, &entry.comment);
        push_opt_str(&mut out, &entry.target_alias);
        push_opt_str(&mut out, &entry.user_name);
        push_bytes(&mut out, &entry.blob);
        out.extend_from_slice(&(entry.attributes.len() as u32).to_le_bytes());
        for attr in &entry.attributes {
            push_bytes(&mut out, attr.keyword.as_bytes());
            out.extend_from_slice(&attr.flags.to_le_bytes());
            push_bytes(&mut out, &attr.value);
        }
    }
    out
}

fn decode_cred_vault(data: &[u8]) -> Option<std::collections::HashMap<(String, u32), StoredCredential>> {
    if data.len() < 12 {
        return None;
    }
    let has_attrs = if &data[..8] == CRED_VAULT_MAGIC {
        true
    } else if &data[..8] == CRED_VAULT_MAGIC_V1 {
        false
    } else {
        return None;
    };
    let mut pos = 8usize;
    let read_u32 = |pos: &mut usize| -> Option<u32> {
        let end = pos.checked_add(4)?;
        let v = u32::from_le_bytes(data.get(*pos..end)?.try_into().ok()?);
        *pos = end;
        Some(v)
    };
    let read_u64 = |pos: &mut usize| -> Option<u64> {
        let end = pos.checked_add(8)?;
        let v = u64::from_le_bytes(data.get(*pos..end)?.try_into().ok()?);
        *pos = end;
        Some(v)
    };
    let read_bytes = |pos: &mut usize| -> Option<Vec<u8>> {
        let len = read_u32(pos)? as usize;
        let end = pos.checked_add(len)?;
        let v = data.get(*pos..end)?.to_vec();
        *pos = end;
        Some(v)
    };
    let read_opt_str = |pos: &mut usize| -> Option<Option<String>> {
        let tag = *data.get(*pos)?;
        *pos += 1;
        match tag {
            0 => Some(None),
            1 => {
                let b = read_bytes(pos)?;
                Some(Some(String::from_utf8(b).ok()?))
            }
            _ => None,
        }
    };

    let count = read_u32(&mut pos)? as usize;
    let mut map = std::collections::HashMap::with_capacity(count.min(1024));
    for _ in 0..count {
        let flags = read_u32(&mut pos)?;
        let cred_type = read_u32(&mut pos)?;
        let persist = read_u32(&mut pos)?;
        let ft = read_u64(&mut pos)?;
        let target_name = String::from_utf8(read_bytes(&mut pos)?).ok()?;
        let comment = read_opt_str(&mut pos)?;
        let target_alias = read_opt_str(&mut pos)?;
        let user_name = read_opt_str(&mut pos)?;
        let blob = read_bytes(&mut pos)?;
        let attributes = if has_attrs {
            let acount = read_u32(&mut pos)? as usize;
            let mut attrs = Vec::with_capacity(acount.min(CRED_MAX_ATTRIBUTES as usize));
            for _ in 0..acount {
                let keyword = String::from_utf8(read_bytes(&mut pos)?).ok()?;
                let aflags = read_u32(&mut pos)?;
                let value = read_bytes(&mut pos)?;
                attrs.push(StoredCredAttr {
                    keyword,
                    flags: aflags,
                    value,
                });
            }
            attrs
        } else {
            Vec::new()
        };
        let key = (target_name.to_ascii_lowercase(), cred_type);
        map.insert(
            key,
            StoredCredential {
                flags,
                cred_type,
                target_name,
                comment,
                last_written: FILETIME::from_u64(ft),
                blob,
                persist,
                attributes,
                target_alias,
                user_name,
            },
        );
    }
    Some(map)
}

unsafe fn load_persisted_vault(
    kind: CredVaultKind,
) -> std::io::Result<std::collections::HashMap<(String, u32), StoredCredential>> {
    let path = kind.path();
    let enc = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(std::collections::HashMap::new());
        }
        Err(e) => return Err(e),
    };
    let (_, plain) = crate::misc::crypt32::dpapi_unprotect_bytes(kind.entropy(), &enc)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "failed to decrypt persisted credential vault",
            )
        })?;
    decode_cred_vault(&plain).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "corrupt persisted credential vault",
        )
    })
}

unsafe fn save_persisted_vault(
    kind: CredVaultKind,
    map: &std::collections::HashMap<(String, u32), StoredCredential>,
) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let path = kind.path();
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "vault path has no parent")
    })?;
    std::fs::create_dir_all(parent)?;
    let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));

    let raw = encode_cred_vault(map);
    let enc = crate::misc::crypt32::dpapi_protect_bytes(
        kind.dpapi_local_machine(),
        kind.descr(),
        kind.entropy(),
        &raw,
    )
    .ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            "DPAPI encryption of credential vault failed",
        )
    })?;

    let mut rnd = [0u8; 8];
    libc::arc4random_buf(rnd.as_mut_ptr() as *mut c_void, rnd.len());
    let suffix = u64::from_le_bytes(rnd);
    let tmp_path = parent.join(format!(
        ".{}.tmp.{}.{suffix:016x}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("vault.bin"),
        std::process::id()
    ));
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?;
        f.write_all(&enc)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp_path, &path)?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    Ok(())
}

const CRED_PRESERVE_CREDENTIAL_BLOB: u32 = 0x1;

/// Lookup existing credential blob across session and persisted vaults while caller holds `CredStoreGuard`.
unsafe fn find_existing_cred_blob(key: &(String, u32)) -> Option<Vec<u8>> {
    if let Some(e) = session_cred_store().lock().unwrap().get(key) {
        return Some(e.blob.clone());
    }
    for kind in [CredVaultKind::LocalMachine, CredVaultKind::Enterprise] {
        if let Ok(map) = load_persisted_vault(kind) {
            if let Some(e) = map.get(key) {
                return Some(e.blob.clone());
            }
        }
    }
    None
}

pub unsafe extern "win64" fn CredWriteW(cred_ptr: *const c_void, flags: u32) -> BOOL {
    if let Err(code) = safer::data_access() {
        return err(code, FALSE);
    }
    if cred_ptr.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if (flags & !CRED_PRESERVE_CREDENTIAL_BLOB) != 0 {
        return err(crate::types::err::ERROR_INVALID_FLAGS, FALSE);
    }
    let preserve_blob = (flags & CRED_PRESERVE_CREDENTIAL_BLOB) != 0;
    let c = std::ptr::read_unaligned(cred_ptr as *const CredentialW);
    if !matches!(
        c.persist,
        CRED_PERSIST_SESSION | CRED_PERSIST_LOCAL_MACHINE | CRED_PERSIST_ENTERPRISE
    ) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if preserve_blob && c.credential_blob_size != 0 {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(target) = crate::strings::from_wide_opt(c.target_name) else {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    };
    let blob = if c.credential_blob_size > 0 && !c.credential_blob.is_null() {
        std::slice::from_raw_parts(c.credential_blob, c.credential_blob_size as usize).to_vec()
    } else if c.credential_blob_size > 0 {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    } else {
        Vec::new()
    };
    let mut attributes = Vec::with_capacity(c.attribute_count.min(CRED_MAX_ATTRIBUTES) as usize);
    if c.attribute_count > 0 {
        if c.attributes.is_null() || c.attribute_count > CRED_MAX_ATTRIBUTES {
            return err(ERROR_INVALID_PARAMETER, FALSE);
        }
        let attrs_ptr = c.attributes as *const CredentialAttributeW;
        for i in 0..c.attribute_count as usize {
            let a = std::ptr::read_unaligned(attrs_ptr.add(i));
            let Some(keyword) = crate::strings::from_wide_opt(a.keyword) else {
                return err(ERROR_INVALID_PARAMETER, FALSE);
            };
            let value = if a.value_size > 0 {
                if a.value.is_null() {
                    return err(ERROR_INVALID_PARAMETER, FALSE);
                }
                std::slice::from_raw_parts(a.value, a.value_size as usize).to_vec()
            } else {
                Vec::new()
            };
            attributes.push(StoredCredAttr {
                keyword,
                flags: a.flags,
                value,
            });
        }
    }
    let key = (target.to_ascii_lowercase(), c.cred_type);
    let mut entry = StoredCredential {
        flags: c.flags,
        cred_type: c.cred_type,
        target_name: target,
        comment: crate::strings::from_wide_opt(c.comment),
        last_written: FILETIME::from_u64(crate::types::now_filetime()),
        blob,
        persist: c.persist,
        attributes,
        target_alias: crate::strings::from_wide_opt(c.target_alias),
        user_name: crate::strings::from_wide_opt(c.user_name),
    };

    match c.persist {
        CRED_PERSIST_SESSION => {
            let _guard = acquire_cred_store_lock_best_effort();
            if preserve_blob {
                let Some(existing_blob) = find_existing_cred_blob(&key) else {
                    return err(ERROR_NOT_FOUND, FALSE);
                };
                entry.blob = existing_blob;
            }
            session_cred_store().lock().unwrap().insert(key.clone(), entry);
            // Replace any stale persisted entry for the same (target, type).
            for kind in [CredVaultKind::LocalMachine, CredVaultKind::Enterprise] {
                if let Ok(mut map) = load_persisted_vault(kind) {
                    if map.remove(&key).is_some() {
                        let _ = save_persisted_vault(kind, &map);
                    }
                }
            }
            TRUE
        }
        CRED_PERSIST_LOCAL_MACHINE | CRED_PERSIST_ENTERPRISE => {
            // A session-only domain password must not migrate into a file
            // through a preserve-blob metadata update.
            if c.cred_type == 2 && preserve_blob {
                return err(crate::types::err::ERROR_NOT_SUPPORTED, FALSE);
            }
            let _guard = match acquire_cred_store_lock() {
                Ok(g) => g,
                Err(_) => return err(ERROR_WRITE_FAULT_CRED, FALSE),
            };
            let (target_kind, other_kind) = if c.persist == CRED_PERSIST_LOCAL_MACHINE {
                (CredVaultKind::LocalMachine, CredVaultKind::Enterprise)
            } else {
                (CredVaultKind::Enterprise, CredVaultKind::LocalMachine)
            };
            let mut map = match load_persisted_vault(target_kind) {
                Ok(m) => m,
                Err(_) => return err(ERROR_WRITE_FAULT_CRED, FALSE),
            };
            if preserve_blob {
                let existing_blob = map
                    .get(&key)
                    .map(|e| e.blob.clone())
                    .or_else(|| {
                        session_cred_store()
                            .lock()
                            .unwrap()
                            .get(&key)
                            .map(|e| e.blob.clone())
                    })
                    .or_else(|| {
                        load_persisted_vault(other_kind)
                            .ok()
                            .and_then(|m| m.get(&key).map(|e| e.blob.clone()))
                    });
                let Some(existing_blob) = existing_blob else {
                    return err(ERROR_NOT_FOUND, FALSE);
                };
                entry.blob = existing_blob;
            }
            map.insert(key.clone(), entry);
            if save_persisted_vault(target_kind, &map).is_err() {
                return err(ERROR_WRITE_FAULT_CRED, FALSE);
            }
            session_cred_store().lock().unwrap().remove(&key);
            if let Ok(mut other) = load_persisted_vault(other_kind) {
                if other.remove(&key).is_some() {
                    let _ = save_persisted_vault(other_kind, &other);
                }
            }
            TRUE
        }
        _ => err(ERROR_INVALID_PARAMETER, FALSE),
    }
}

pub unsafe extern "win64" fn CredReadW(target: LPCWSTR, ty: u32, _flags: u32, out: *mut *mut c_void) -> BOOL {
    if let Err(code) = safer::data_access() {
        return err(code, FALSE);
    }
    if out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let Some(name) = crate::strings::from_wide_opt(target) else {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    };
    let key = (name.to_ascii_lowercase(), ty);
    let entry = {
        let _guard = acquire_cred_store_lock_best_effort();
        if let Some(e) = session_cred_store().lock().unwrap().get(&key).cloned() {
            Some(e)
        } else {
            let mut found = None;
            for kind in [CredVaultKind::LocalMachine, CredVaultKind::Enterprise] {
                if let Ok(map) = load_persisted_vault(kind) {
                    if let Some(e) = map.get(&key).cloned() {
                        found = Some(e);
                        break;
                    }
                }
            }
            found
        }
    };
    let Some(mut e) = entry else {
        return err(ERROR_NOT_FOUND, FALSE);
    };

    // CRED_TYPE_DOMAIN_PASSWORD and DOMAIN_CERTIFICATE blobs are reserved
    // for authentication packages, not returned by application reads.
    if matches!(ty, 2 | 3) {
        e.blob.clear();
    }

    // Pack `CredentialW` + `CredentialAttributeW[]` + strings + blobs into one heap allocation for `CredFree`.
    let target_w = crate::strings::to_wide_z(&e.target_name);
    let comment_w = e.comment.as_deref().map(crate::strings::to_wide_z);
    let alias_w = e.target_alias.as_deref().map(crate::strings::to_wide_z);
    let user_w = e.user_name.as_deref().map(crate::strings::to_wide_z);
    let attr_keywords_w: Vec<Vec<u16>> = e
        .attributes
        .iter()
        .map(|a| crate::strings::to_wide_z(&a.keyword))
        .collect();

    let mut total = std::mem::size_of::<CredentialW>();
    let attrs_off = total;
    total += e.attributes.len() * std::mem::size_of::<CredentialAttributeW>();
    let target_off = total;
    total += target_w.len() * 2;
    let comment_off = comment_w.as_ref().map(|w| { let o = total; total += w.len() * 2; o });
    let alias_off = alias_w.as_ref().map(|w| { let o = total; total += w.len() * 2; o });
    let user_off = user_w.as_ref().map(|w| { let o = total; total += w.len() * 2; o });
    let mut attr_kw_offs = Vec::with_capacity(e.attributes.len());
    for kw in &attr_keywords_w {
        attr_kw_offs.push(total);
        total += kw.len() * 2;
    }
    let blob_off = total;
    total += e.blob.len();
    let mut attr_val_offs = Vec::with_capacity(e.attributes.len());
    for a in &e.attributes {
        attr_val_offs.push(total);
        total += a.value.len();
    }

    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        return err(crate::types::err::ERROR_NOT_ENOUGH_MEMORY, FALSE);
    }
    let write_w = |off: usize, units: &[u16]| -> *mut u16 {
        let p = base.add(off) as *mut u16;
        for (i, &u) in units.iter().enumerate() {
            std::ptr::write_unaligned(p.add(i), u);
        }
        p
    };
    let target_ptr = write_w(target_off, &target_w);
    let comment_ptr = comment_off
        .map(|o| write_w(o, comment_w.as_ref().unwrap()))
        .unwrap_or(std::ptr::null_mut());
    let alias_ptr = alias_off
        .map(|o| write_w(o, alias_w.as_ref().unwrap()))
        .unwrap_or(std::ptr::null_mut());
    let user_ptr = user_off
        .map(|o| write_w(o, user_w.as_ref().unwrap()))
        .unwrap_or(std::ptr::null_mut());
    let blob_ptr = if e.blob.is_empty() {
        std::ptr::null_mut()
    } else {
        let p = base.add(blob_off);
        std::ptr::copy_nonoverlapping(e.blob.as_ptr(), p, e.blob.len());
        p
    };
    let attrs_ptr = if e.attributes.is_empty() {
        std::ptr::null_mut()
    } else {
        let arr = base.add(attrs_off) as *mut CredentialAttributeW;
        for (i, attr) in e.attributes.iter().enumerate() {
            let kw_ptr = write_w(attr_kw_offs[i], &attr_keywords_w[i]);
            let val_ptr = if attr.value.is_empty() {
                std::ptr::null_mut()
            } else {
                let p = base.add(attr_val_offs[i]);
                std::ptr::copy_nonoverlapping(attr.value.as_ptr(), p, attr.value.len());
                p
            };
            std::ptr::write_unaligned(
                arr.add(i),
                CredentialAttributeW {
                    keyword: kw_ptr,
                    flags: attr.flags,
                    value_size: attr.value.len() as u32,
                    value: val_ptr,
                },
            );
        }
        arr as *mut c_void
    };
    std::ptr::write_unaligned(
        base as *mut CredentialW,
        CredentialW {
            flags: e.flags,
            cred_type: e.cred_type,
            target_name: target_ptr,
            comment: comment_ptr,
            last_written: e.last_written,
            credential_blob_size: e.blob.len() as u32,
            _pad: 0,
            credential_blob: blob_ptr,
            persist: e.persist,
            attribute_count: e.attributes.len() as u32,
            attributes: attrs_ptr,
            target_alias: alias_ptr,
            user_name: user_ptr,
        },
    );
    crate::heap::ResultOwner::CredFree.register(base as usize);
    std::ptr::write_unaligned(out, base as *mut c_void);
    TRUE
}

pub unsafe extern "win64" fn CredDeleteW(target: LPCWSTR, ty: u32, _flags: u32) -> BOOL {
    if let Err(code) = safer::data_access() {
        return err(code, FALSE);
    }
    let Some(name) = crate::strings::from_wide_opt(target) else {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    };
    let key = (name.to_ascii_lowercase(), ty);
    let _guard = acquire_cred_store_lock_best_effort();
    if session_cred_store().lock().unwrap().remove(&key).is_some() {
        return TRUE;
    }
    for kind in [CredVaultKind::LocalMachine, CredVaultKind::Enterprise] {
        if let Ok(mut map) = load_persisted_vault(kind) {
            if map.remove(&key).is_some() {
                if save_persisted_vault(kind, &map).is_err() {
                    return err(ERROR_WRITE_FAULT_CRED, FALSE);
                }
                return TRUE;
            }
        }
    }
    err(ERROR_NOT_FOUND, FALSE)
}

pub unsafe extern "win64" fn CredFree(p: *mut c_void) {
    crate::kernel32::memory::free_local_result(p, crate::heap::ResultOwner::CredFree);
}

/// Isolated data record for guest power notification tests. No service is
/// installed or started. The guard removes only the record it inserted.
#[cfg(test)]
pub(crate) fn test_power_service(proc_addr: usize, context: usize) -> (HANDLE, HANDLE, impl Drop) {
    struct Fixture {
        key: String,
        entry: Arc<ServiceEntry>,
        service: HANDLE,
        status: HANDLE,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let mut table = services().lock().unwrap();
            if table.get(&self.key).is_some_and(|current| Arc::ptr_eq(current, &self.entry)) {
                table.remove(&self.key);
            }
            drop(table);
            handles::close(self.status);
            handles::close(self.service);
        }
    }

    static NEXT: AtomicU64 = AtomicU64::new(1);
    let mut table = services().lock().unwrap();
    let key = loop {
        let key = format!("power-notify-test-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        if !table.contains_key(&key) {
            break key;
        }
    };
    let entry = Arc::new(ServiceEntry::new(key.clone(), key.clone(), String::new(), SERVICE_WIN32_OWN_PROCESS, 3, 1));
    *entry.handler.lock().unwrap() = Some(ServiceHandler::Ex(proc_addr, context));
    {
        let mut status = entry.status.lock().unwrap();
        status.dwCurrentState = 4;
        status.dwControlsAccepted = 0x40;
    }
    table.insert(key.clone(), entry.clone());
    drop(table);
    let service = handles::insert(Arc::new(ServiceHandleObj { access: 4, entry: entry.clone() }));
    let status = handles::insert(Arc::new(ServiceStatusHandleObj { entry: entry.clone() }));
    (service, status, Fixture { key, entry, service, status })
}

// Give native provider tests a private token, without changing process rights
// or adding an access-check override to any production mutation path.
#[cfg(test)]
pub(crate) fn test_admin_token() -> impl Drop {
    struct Restore(Option<Arc<TokenObj>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_current_thread_impersonation_token(self.0.take());
        }
    }
    let restore = Restore(current_thread_impersonation_token());
    let token = new_token_obj(TOKEN_IMPERSONATION, SECURITY_IMPERSONATION, 8);
    token.state.lock().unwrap().groups.push((build_sid(5, &[32, 544]), SE_GROUP_ENABLED));
    set_current_thread_impersonation_token(Some(token));
    restore
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_tsv_prefers_port_then_legacy() {
        let dir = std::env::temp_dir().join(format!("pf-reg-tsv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let primary = dir.join("primary.tsv");
        let legacy = dir.join("legacy.tsv");
        for (file, value) in [(&primary, 1), (&legacy, 2)] {
            std::fs::write(file, format!("hkcu/test\tSource\tREG_DWORD\t{value}\n")).unwrap();
        }
        let read = || Registry::new().keys[r"hkcu\test"]["source"].data.clone();
        let keys = ["PORT_REGISTRY_TSV", "AW2_REGISTRY_TSV"];
        let previous = keys.map(std::env::var_os);
        // Registry tests run serially. Restore the environment before asserting.
        let (both, fallback) = unsafe {
            std::env::set_var(keys[0], &primary);
            std::env::set_var(keys[1], &legacy);
            let both = read();
            std::env::remove_var(keys[0]);
            let fallback = read();
            for (key, value) in keys.into_iter().zip(previous) {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
            (both, fallback)
        };
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(both, 1u32.to_le_bytes());
        assert_eq!(fallback, 2u32.to_le_bytes());
    }

    #[test]
    fn developer_mode_policy_partial_information_limits() {
        let on = RegValue { name: String::new(), ty: 4, data: 1u32.to_le_bytes().to_vec() };
        let mut policy = on.clone();
        let enabled = |p: &RegValue| developer_mode_enabled([Some(p), Some(&on)]);
        assert!(!developer_mode_enabled([None, None]));
        assert!(developer_mode_enabled([Some(&on), None]));
        policy.data = vec![0; 3];
        assert!(enabled(&policy));
        policy.data.resize(12, 0);
        assert!(!enabled(&policy));
        policy.ty = 3;
        assert!(enabled(&policy));
        policy.data.push(0);
        assert!(!enabled(&policy));
        policy.ty = 4;
        policy.data = u32::MAX.to_le_bytes().to_vec();
        assert!(enabled(&policy));
    }

    #[test]
    fn default_provider_reports_real_algorithm_ids_only() {
        for id in [CALG_SHA_256, CALG_MD5, CALG_AES_128, CALG_3DES, CALG_RC4, CALG_RSA_SIGN, CALG_RSA_KEYX] {
            assert!(default_provider_supports(id));
        }
        for id in [0, AT_KEYEXCHANGE, AT_SIGNATURE, u32::MAX] {
            assert!(!default_provider_supports(id));
        }
    }

    #[test]
    fn msi_command_line_passes_descriptor_errors_without_publishing_data() {
        let resolve: unsafe extern "win64" fn(LPCWSTR, LPWSTR, *mut u32) -> u32 =
            CommandLineFromMsiDescriptor;
        assert_eq!(
            crate::lookup("advapi32.dll", "CommandLineFromMsiDescriptor"),
            Some(resolve as *const ())
        );
        let invalid = crate::strings::to_wide_z("not-an-msi-descriptor");
        let mut raw = [0xabu8; 18];
        unsafe {
            let len = raw.as_mut_ptr().add(1).cast::<u32>();
            let out = raw.as_mut_ptr().add(5).cast::<u16>();
            len.write_unaligned(6);
            let initial = raw;
            for input in [std::ptr::null(), invalid.as_ptr()] {
                assert_eq!(resolve(input, out, len), ERROR_INVALID_PARAMETER);
                assert_eq!(raw, initial);
            }
        }
    }

    #[test]
    fn registry_seeds_and_missing_vendor_key() {
        unsafe {
            let hkcr = 0xFFFF_FFFF_8000_0000usize as HANDLE;
            let hklm = 0xFFFF_FFFF_8000_0002usize as HANDLE;
            let sub = crate::strings::to_wide_z("SOFTWARE\\NonExistentVendor");
            let mut out = std::ptr::null_mut();
            assert_eq!(RegOpenKeyExW(hklm, sub.as_ptr(), 0, 0, &mut out), ERROR_FILE_NOT_FOUND);
            assert!(out.is_null());
            let mut n = 99u32;
            assert_eq!(
                RegQueryInfoKeyW(hkcr, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut n, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()),
                0
            );
            assert!(n >= 2);
            let guid = "{000C1090-0000-0000-C000-000000000046}";
            let progid = "WindowsInstaller.Installer";
            for (path, expected) in [
                (format!(r"{progid}\CLSID"), guid),
                (format!(r"CLSID\{guid}\ProgID"), progid),
            ] {
                let key = registry_native_open(hkcr, &path, 1, false).unwrap();
                let (name, kind, data) = registry_value_info(key, Some(""), 0).unwrap();
                let encoded: Vec<_> = expected.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
                assert_eq!((name.as_str(), kind, data), ("", REG_SZ, encoded));
                assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            }

            // Verify pre-populated .NET Framework 4.8 key (Release = 528040)
            let ndp_sub = crate::strings::to_wide_z("SOFTWARE\\Microsoft\\NET Framework Setup\\NDP\\v4\\Full");
            let mut hndp = std::ptr::null_mut();
            assert_eq!(RegOpenKeyExW(hklm, ndp_sub.as_ptr(), 0, 0x20019, &mut hndp), ERROR_SUCCESS);
            let rel_name = crate::strings::to_wide_z("Release");
            let mut rel_ty = 0u32;
            let mut rel_val = 0u32;
            let mut rel_len = 4u32;
            assert_eq!(
                RegQueryValueExW(hndp, rel_name.as_ptr(), std::ptr::null_mut(), &mut rel_ty, &mut rel_val as *mut u32 as *mut u8, &mut rel_len),
                ERROR_SUCCESS
            );
            assert_eq!(rel_ty, REG_DWORD);
            assert_eq!(rel_val, 528040);
            assert_eq!(RegCloseKey(hndp), ERROR_SUCCESS);

            // Verify pre-populated US-English keyboard layout key (`00000409`)
            let kbd_sub = crate::strings::to_wide_z("SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\00000409");
            let mut hkbd = std::ptr::null_mut();
            assert_eq!(RegOpenKeyExW(hklm, kbd_sub.as_ptr(), 0, 0x20019, &mut hkbd), ERROR_SUCCESS);
            let lf_name = crate::strings::to_wide_z("Layout File");
            let mut lf_ty = 0u32;
            let mut lf_buf = [0u16; 32];
            let mut lf_len = (lf_buf.len() * 2) as u32;
            assert_eq!(
                RegQueryValueExW(hkbd, lf_name.as_ptr(), std::ptr::null_mut(), &mut lf_ty, lf_buf.as_mut_ptr() as *mut u8, &mut lf_len),
                ERROR_SUCCESS
            );
            assert_eq!(lf_ty, REG_SZ);
            let lf_str = String::from_utf16_lossy(&lf_buf[..(lf_len as usize / 2).saturating_sub(1)]);
            assert_eq!(lf_str, "KBDUS.DLL");
            assert_eq!(RegCloseKey(hkbd), ERROR_SUCCESS);

            let hkcu = 0xFFFF_FFFF_8000_0001usize as HANDLE;
            let epic_sub = crate::strings::to_wide_z("Software\\Epic Games\\Unreal Engine\\Identifiers");
            let mut hkey = std::ptr::null_mut();
            let mut disp = 0u32;
            assert_eq!(RegCreateKeyExW(hkcu, epic_sub.as_ptr(), 0, std::ptr::null_mut(), 0, 0x20006, std::ptr::null_mut(), &mut hkey, &mut disp), ERROR_SUCCESS);
            assert_eq!(disp, REG_CREATED_NEW_KEY);
            let val_name = crate::strings::to_wide_z("AccountId");
            let val_data = crate::strings::to_wide_z("1234567890abcdef");
            let val_bytes = (val_data.len() * 2) as u32;
            assert_eq!(RegSetValueExW(hkey, val_name.as_ptr(), 0, REG_SZ, val_data.as_ptr() as *const u8, val_bytes), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);

            let mut hopen = std::ptr::null_mut();
            assert_eq!(RegOpenKeyExW(hkcu, epic_sub.as_ptr(), 0, 0x20019, &mut hopen), ERROR_SUCCESS);
            let mut ty = 0u32;
            let mut read_buf = vec![0u16; val_data.len()];
            let mut read_len = val_bytes;
            assert_eq!(RegQueryValueExW(hopen, val_name.as_ptr(), std::ptr::null_mut(), &mut ty, read_buf.as_mut_ptr() as *mut u8, &mut read_len), ERROR_SUCCESS);
            assert_eq!(ty, REG_SZ);
            assert_eq!(read_buf, val_data);
            assert_eq!(RegCloseKey(hopen), ERROR_SUCCESS);
            let top_sub = crate::strings::to_wide_z("Software");
            assert_eq!(RegDeleteTreeW(hkcu, top_sub.as_ptr()), ERROR_SUCCESS);

            // Verify pre-populated Windows NT\CurrentVersion, BIOS, and CentralProcessor\0 keys
            for sub_path in [
                "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
                "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\",
                "HARDWARE\\DESCRIPTION\\System\\BIOS",
                "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
                "SOFTWARE\\Microsoft\\Cryptography",
            ] {
                let w = crate::strings::to_wide_z(sub_path);
                let mut h = std::ptr::null_mut();
                assert_eq!(RegOpenKeyExW(hklm, w.as_ptr(), 0, 0x20019, &mut h), ERROR_SUCCESS, "missing {sub_path}");
                assert_eq!(RegCloseKey(h), ERROR_SUCCESS);
            }
        }
    }

    #[test]
    fn privileges() {
        unsafe {
            let mut luid = 0u64;
            assert_eq!(LookupPrivilegeValueA(std::ptr::null(), b"SeLockMemoryPrivilege\0".as_ptr(), &mut luid), TRUE);
            assert_eq!(luid, 4);
            let mut tok = std::ptr::null_mut();
            assert_eq!(OpenProcessToken(handles::CURRENT_PROCESS, 0x28, &mut tok), TRUE);
            let tp: [u32; 4] = [1, 4, 0, 2]; // count, luid lo, luid hi, SE_PRIVILEGE_ENABLED
            assert_eq!(AdjustTokenPrivileges(tok, FALSE, tp.as_ptr(), 16, std::ptr::null_mut(), std::ptr::null_mut()), TRUE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_ALL_ASSIGNED);
            assert!(handles::close(tok));
        }
    }

    #[test]
    fn user_name() {
        unsafe {
            let mut size = 0u32;
            assert_eq!(GetUserNameW(std::ptr::null_mut(), &mut size), FALSE);
            let mut buf = vec![0u16; size as usize];
            assert_eq!(GetUserNameW(buf.as_mut_ptr(), &mut size), TRUE);
            assert_eq!(crate::strings::from_wide(buf.as_ptr()), host_user());
        }
    }

    #[test]
    fn display_adapter_registry_keys_seeded() {
        unsafe {
            let hklm = 0xFFFF_FFFF_8000_0002usize as HANDLE;
            let class_path = crate::strings::to_wide_z(
                "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}",
            );
            let mut hclass = std::ptr::null_mut();
            assert_eq!(RegOpenKeyExW(hklm, class_path.as_ptr(), 0, 0x20019, &mut hclass), ERROR_SUCCESS);
            let mut sub_buf = [0u16; 32];
            let mut sub_len = sub_buf.len() as u32;
            assert_eq!(
                RegEnumKeyExW(
                    hclass,
                    0,
                    sub_buf.as_mut_ptr(),
                    &mut sub_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(crate::strings::from_wide(sub_buf.as_ptr()), "0000");

            let sub_0000 = crate::strings::to_wide_z("0000");
            let mut hdev = std::ptr::null_mut();
            assert_eq!(RegOpenKeyExW(hclass, sub_0000.as_ptr(), 0, 0x20019, &mut hdev), ERROR_SUCCESS);

            let read_sz = |name: &str| -> String {
                let wname = crate::strings::to_wide_z(name);
                let mut ty = 0u32;
                let mut len = 0u32;
                assert_eq!(
                    RegQueryValueExW(hdev, wname.as_ptr(), std::ptr::null_mut(), &mut ty, std::ptr::null_mut(), &mut len),
                    ERROR_SUCCESS,
                    "missing REG_SZ value {name}"
                );
                assert_eq!(ty, REG_SZ, "{name} expected REG_SZ");
                let mut buf = vec![0u8; len as usize];
                let mut len2 = len;
                assert_eq!(
                    RegQueryValueExW(hdev, wname.as_ptr(), std::ptr::null_mut(), &mut ty, buf.as_mut_ptr(), &mut len2),
                    ERROR_SUCCESS
                );
                let u16s: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let end = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
                String::from_utf16_lossy(&u16s[..end])
            };

            assert_eq!(read_sz("DriverVersion"), crate::dxgi::adapter::UMD_DRIVER_VERSION_STR);
            assert_eq!(read_sz("DriverDate"), crate::dxgi::adapter::UMD_DRIVER_DATE_STR);
            assert_eq!(read_sz("ProviderName"), "Apple Inc.");
            let expected_desc = crate::d3d12::mtl::device()
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "Apple Silicon GPU".to_string());
            assert_eq!(read_sz("DriverDesc"), expected_desc);
            assert_eq!(read_sz("HardwareInformation.AdapterString"), expected_desc);
            assert_eq!(read_sz("HardwareInformation.ChipType"), expected_desc);

            let expected_dev_id = crate::d3d12::mtl::device()
                .map(|d| d.pci_device_id())
                .unwrap_or(0xc140);
            assert_eq!(
                read_sz("MatchingDeviceId"),
                format!("pci\\ven_{:04x}&dev_{:04x}", crate::dxgi::adapter::VENDOR_APPLE, expected_dev_id)
            );

            // Verify HardwareInformation.qwMemorySize (REG_QWORD).
            let qw_name = crate::strings::to_wide_z("HardwareInformation.qwMemorySize");
            let mut qw_ty = 0u32;
            let mut qw_val = 0u64;
            let mut qw_len = 8u32;
            assert_eq!(
                RegQueryValueExW(
                    hdev,
                    qw_name.as_ptr(),
                    std::ptr::null_mut(),
                    &mut qw_ty,
                    &mut qw_val as *mut u64 as *mut u8,
                    &mut qw_len,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(qw_ty, REG_QWORD);
            assert_eq!(qw_len, 8);
            assert!(qw_val > 0);

            assert_eq!(RegCloseKey(hdev), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hclass), ERROR_SUCCESS);
        }
    }

    unsafe fn read_unaligned_utf16_z(ptr: *const u16, max_units: usize) -> Vec<u16> {
        let mut out = Vec::new();
        for i in 0..max_units {
            let u = std::ptr::read_unaligned(ptr.add(i));
            if u == 0 {
                return out;
            }
            out.push(u);
        }
        panic!("missing NUL terminator within {max_units} UTF-16 code units");
    }

    fn odd_sentinel_buf(payload_bytes: usize) -> (Vec<u8>, usize) {
        let backing = vec![0xA5u8; payload_bytes + 8];
        let odd_off = if (backing.as_ptr() as usize) & 1 == 0 { 1 } else { 2 };
        assert_eq!((backing.as_ptr() as usize + odd_off) & 1, 1);
        (backing, odd_off)
    }

    #[test]
    fn user_profile_directory_uses_vfs() {
        unsafe {
            let mut tok = std::ptr::null_mut();
            assert_eq!(OpenProcessToken(handles::CURRENT_PROCESS, 0x8, &mut tok), TRUE);
            let mut sz = 0u32;
            assert_eq!(GetUserProfileDirectoryW(tok, std::ptr::null_mut(), &mut sz), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert!(sz > 4);
            let expected_units = sz as usize;
            let mut buf = vec![0u16; expected_units];
            assert_eq!(GetUserProfileDirectoryW(tok, buf.as_mut_ptr(), &mut sz), TRUE);
            assert_eq!(sz as usize, expected_units);
            let dir = crate::strings::from_wide(buf.as_ptr());
            assert!(dir.to_ascii_lowercase().starts_with("c:\\users\\"));

            // Odd-address buffer: undersize probe preserves sentinels; exact size writes UTF-16 + NUL safely.
            let byte_len = expected_units * 2;
            let (mut odd_backing, odd_off) = odd_sentinel_buf(byte_len);
            let odd_ptr = odd_backing.as_mut_ptr().add(odd_off) as *mut u16;
            assert_eq!((odd_ptr as usize) & 1, 1);

            let mut small = (expected_units - 1) as u32;
            assert_eq!(GetUserProfileDirectoryW(tok, odd_ptr, &mut small), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(small as usize, expected_units);
            assert!(odd_backing.iter().all(|&b| b == 0xA5));

            let mut exact = expected_units as u32;
            assert_eq!(GetUserProfileDirectoryW(tok, odd_ptr, &mut exact), TRUE);
            assert_eq!(exact as usize, expected_units);
            let got_units = read_unaligned_utf16_z(odd_ptr, expected_units);
            let expected_utf16: Vec<u16> = dir.encode_utf16().collect();
            assert_eq!(got_units, expected_utf16);
            assert_eq!(std::ptr::read_unaligned(odd_ptr.add(expected_utf16.len())), 0u16);
            assert!(odd_backing[..odd_off].iter().all(|&b| b == 0xA5));
            assert!(odd_backing[odd_off + byte_len..].iter().all(|&b| b == 0xA5));

            // Pseudo-tokens can query the current profile. Non-token handles and
            // real tokens lacking TOKEN_QUERY must fail without publishing a size.
            let mut bytes = 0;
            let pseudo = (-4isize) as HANDLE;
            assert_eq!(GetUserProfileDirectoryA(pseudo, std::ptr::null_mut(), &mut bytes), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(bytes as usize, dir.len() + 1);
            let mut restricted = std::ptr::null_mut();
            assert_eq!(OpenProcessToken(handles::CURRENT_PROCESS, 0x10, &mut restricted), TRUE);
            for token in [restricted, handles::CURRENT_PROCESS] {
                let error = if token == restricted { ERROR_ACCESS_DENIED } else { ERROR_INVALID_HANDLE };
                let mut untouched = 0xfeed;
                assert_eq!(GetUserProfileDirectoryA(token, std::ptr::null_mut(), &mut untouched), FALSE);
                assert_eq!(crate::teb::last_error(), error);
                assert_eq!(GetUserProfileDirectoryW(token, std::ptr::null_mut(), &mut untouched), FALSE);
                assert_eq!(crate::teb::last_error(), error);
                assert_eq!(untouched, 0xfeed);
            }
            assert!(handles::close(restricted));

            // Invalid token fails cleanly.
            assert_eq!(GetUserProfileDirectoryW(std::ptr::null_mut(), buf.as_mut_ptr(), &mut sz), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            assert!(handles::close(tok));
        }
    }

    #[test]
    fn registry_notify_change_async_subtree_and_close() {
        use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, WaitForSingleObject};
        unsafe {
            let hkcu = 0xFFFF_FFFF_8000_0001usize as HANDLE;
            let root_sub = crate::strings::to_wide_z("Software\\PortFactoryNotifyTest");
            let mut hroot = std::ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(hkcu, root_sub.as_ptr(), 0, std::ptr::null_mut(), 0, 0x2001F, std::ptr::null_mut(), &mut hroot, std::ptr::null_mut()),
                ERROR_SUCCESS
            );
            let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null());

            // Watch subtree for value changes (LAST_SET).
            assert_eq!(RegNotifyChangeKeyValue(hroot, TRUE, REG_NOTIFY_CHANGE_LAST_SET, ev, TRUE), ERROR_SUCCESS);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

            // Creating a subkey fires NAME, not LAST_SET -> event stays unsignaled.
            let child_sub = crate::strings::to_wide_z("Child");
            let mut hchild = std::ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(hroot, child_sub.as_ptr(), 0, std::ptr::null_mut(), 0, 0x2001F, std::ptr::null_mut(), &mut hchild, std::ptr::null_mut()),
                ERROR_SUCCESS
            );
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

            // Setting a value on the child triggers subtree LAST_SET watcher!
            let val_name = crate::strings::to_wide_z("Tick");
            let v = 7u32;
            assert_eq!(RegSetValueExW(hchild, val_name.as_ptr(), 0, REG_DWORD, &v as *const u32 as *const u8, 4), ERROR_SUCCESS);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);

            // Synchronous mode unblocks when key is closed from another thread.
            assert_eq!(ResetEvent(ev), TRUE);
            let hroot_val = hroot as usize;
            let sync_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let sync_done2 = Arc::clone(&sync_done);
            let th = std::thread::spawn(move || {
                let rc = RegNotifyChangeKeyValue(hroot_val as HANDLE, FALSE, REG_NOTIFY_CHANGE_NAME, std::ptr::null_mut(), FALSE);
                assert_eq!(rc, ERROR_SUCCESS);
                sync_done2.store(true, Ordering::Release);
            });
            std::thread::sleep(std::time::Duration::from_millis(25));
            assert!(!sync_done.load(Ordering::Acquire));
            assert_eq!(RegCloseKey(hroot), ERROR_SUCCESS);
            th.join().unwrap();
            assert!(sync_done.load(Ordering::Acquire));

            assert_eq!(RegCloseKey(hchild), ERROR_SUCCESS);
            let _ = RegDeleteTreeW(hkcu, root_sub.as_ptr());
            assert_eq!(CloseHandle(ev), TRUE);
        }
    }

    #[test]
    fn registry_create_key_intermediate_notify_direct_subtree_and_reopen() {
        use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, WaitForSingleObject};
        unsafe {
            let hkcu = 0xFFFF_FFFF_8000_0001usize as HANDLE;
            let parent_sub = crate::strings::to_wide_z("Software\\PortFactoryMultiLevelParent");
            let _ = RegDeleteTreeW(hkcu, parent_sub.as_ptr());
            let mut hparent = std::ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    hkcu,
                    parent_sub.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0x2001F,
                    std::ptr::null_mut(),
                    &mut hparent,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let root_name = crate::strings::to_wide_z("Root");
            let mut hroot = std::ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    hparent,
                    root_name.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0x2001F,
                    std::ptr::null_mut(),
                    &mut hroot,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );

            // Auto-reset events so a single signal is consumed once (proving one-shot deduplication).
            let ev_root_direct = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            let ev_root_subtree = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            let ev_parent_direct = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            assert!(!ev_root_direct.is_null() && !ev_root_subtree.is_null() && !ev_parent_direct.is_null());

            // 1. Creating two missing levels together (`Mid\Leaf`) under `Root`:
            //    - `Root` direct watcher MUST fire (direct child `Mid` was created), once.
            //    - `Root` subtree watcher MUST fire, once (deduplicated across Mid + Leaf).
            //    - `Parent` direct watcher MUST NOT fire (no direct child of `Parent` was created).
            assert_eq!(
                RegNotifyChangeKeyValue(hroot, FALSE, REG_NOTIFY_CHANGE_NAME, ev_root_direct, TRUE),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegNotifyChangeKeyValue(hroot, TRUE, REG_NOTIFY_CHANGE_NAME, ev_root_subtree, TRUE),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegNotifyChangeKeyValue(hparent, FALSE, REG_NOTIFY_CHANGE_NAME, ev_parent_direct, TRUE),
                ERROR_SUCCESS
            );

            let two_levels = crate::strings::to_wide_z("Mid\\Leaf");
            let mut hleaf = std::ptr::null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    hroot,
                    two_levels.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0x2001F,
                    std::ptr::null_mut(),
                    &mut hleaf,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, REG_CREATED_NEW_KEY);
            assert_eq!(WaitForSingleObject(ev_root_direct, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_root_direct, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ev_root_subtree, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_root_subtree, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ev_parent_direct, 0), WAIT_TIMEOUT);

            // 2. Reopening existing `Mid\Leaf` (both W and A) is a no-op: fires NO watchers.
            assert_eq!(
                RegNotifyChangeKeyValue(hroot, FALSE, REG_NOTIFY_CHANGE_NAME, ev_root_direct, TRUE),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegNotifyChangeKeyValue(hroot, TRUE, REG_NOTIFY_CHANGE_NAME, ev_root_subtree, TRUE),
                ERROR_SUCCESS
            );
            let mut hreopen_w = std::ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    hroot,
                    two_levels.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0x2001F,
                    std::ptr::null_mut(),
                    &mut hreopen_w,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, REG_OPENED_EXISTING_KEY);
            let mut hreopen_a = std::ptr::null_mut();
            assert_eq!(
                RegCreateKeyExA(
                    hroot,
                    b"Mid\\Leaf\0".as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0x2001F,
                    std::ptr::null_mut(),
                    &mut hreopen_a,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, REG_OPENED_EXISTING_KEY);
            assert_eq!(WaitForSingleObject(ev_root_direct, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ev_root_subtree, 0), WAIT_TIMEOUT);

            // 3. Creating a grandchild (`Mid\Leaf2`) when `Mid` already exists:
            //    - `Root` direct watcher MUST NOT fire!
            //    - `Root` subtree watcher MUST fire!
            //    - `Mid` direct watcher MUST fire!
            let mid_w = crate::strings::to_wide_z("Mid");
            let mut hmid = std::ptr::null_mut();
            assert_eq!(RegOpenKeyExW(hroot, mid_w.as_ptr(), 0, 0x2001F, &mut hmid), ERROR_SUCCESS);
            let ev_mid_direct = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            assert!(!ev_mid_direct.is_null());
            assert_eq!(
                RegNotifyChangeKeyValue(hmid, FALSE, REG_NOTIFY_CHANGE_NAME, ev_mid_direct, TRUE),
                ERROR_SUCCESS
            );
            let leaf2_w = crate::strings::to_wide_z("Mid\\Leaf2");
            let mut hleaf2 = std::ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    hroot,
                    leaf2_w.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0x2001F,
                    std::ptr::null_mut(),
                    &mut hleaf2,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, REG_CREATED_NEW_KEY);
            assert_eq!(WaitForSingleObject(ev_root_direct, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ev_root_subtree, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_mid_direct, 0), WAIT_OBJECT_0);

            // 4. RegCreateKeyExA creating two missing levels together (`MidA\LeafA`) shares
            //    the exact same intermediate notification path and wakes `ev_root_direct` once!
            let mut hleaf_a = std::ptr::null_mut();
            assert_eq!(
                RegCreateKeyExA(
                    hroot,
                    b"MidA\\LeafA\0".as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0x2001F,
                    std::ptr::null_mut(),
                    &mut hleaf_a,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, REG_CREATED_NEW_KEY);
            assert_eq!(WaitForSingleObject(ev_root_direct, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev_root_direct, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ev_parent_direct, 0), WAIT_TIMEOUT);

            // Cleanup.
            let _ = ResetEvent(ev_parent_direct);
            assert_eq!(RegCloseKey(hleaf_a), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hleaf2), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hmid), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hreopen_a), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hreopen_w), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hleaf), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hroot), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hparent), ERROR_SUCCESS);
            let _ = RegDeleteTreeW(hkcu, parent_sub.as_ptr());
            assert_eq!(CloseHandle(ev_mid_direct), TRUE);
            assert_eq!(CloseHandle(ev_parent_direct), TRUE);
            assert_eq!(CloseHandle(ev_root_subtree), TRUE);
            assert_eq!(CloseHandle(ev_root_direct), TRUE);
        }
    }

    #[test]
    fn user_mode_service_dispatch_control_and_status() {
        use std::sync::atomic::{AtomicBool, AtomicU32};

        static STOP_EV: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        static LAST_CTRL: AtomicU32 = AtomicU32::new(0);
        static HANDLER_RAN: AtomicBool = AtomicBool::new(false);
        static STATUS_HANDLE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

        unsafe extern "win64" fn test_ctrl_ex(ctrl: u32, _ev_ty: u32, _ev_data: *mut c_void, ctx: *mut c_void) -> u32 {
            assert_eq!(ctx as usize, 0xCAFE);
            LAST_CTRL.store(ctrl, Ordering::Release);
            HANDLER_RAN.store(true, Ordering::Release);
            if ctrl == SERVICE_CONTROL_STOP {
                let sh = STATUS_HANDLE.load(Ordering::Acquire) as HANDLE;
                let st = SERVICE_STATUS {
                    dwServiceType: SERVICE_WIN32_OWN_PROCESS,
                    dwCurrentState: SERVICE_STOPPED,
                    dwControlsAccepted: 0,
                    ..Default::default()
                };
                SetServiceStatus(sh, &st);
                if let Some(&ev) = STOP_EV.get() {
                    crate::kernel32::threads::SetEvent(ev as HANDLE);
                }
            }
            ERROR_SUCCESS
        }

        unsafe extern "win64" fn test_service_main(argc: u32, argv: *mut LPWSTR) {
            assert_eq!(argc, 1);
            let svc_name = std::ptr::read_unaligned(argv);
            let sh = RegisterServiceCtrlHandlerExW(svc_name, test_ctrl_ex as *const c_void, 0xCAFE as *mut c_void);
            assert!(!sh.is_null());
            STATUS_HANDLE.store(sh as usize, Ordering::Release);
            let running = SERVICE_STATUS {
                dwServiceType: SERVICE_WIN32_OWN_PROCESS,
                dwCurrentState: 4, // SERVICE_RUNNING
                dwControlsAccepted: SERVICE_ACCEPT_STOP,
                ..Default::default()
            };
            assert_eq!(SetServiceStatus(sh, &running), TRUE);
            if let Some(&ev) = STOP_EV.get() {
                crate::kernel32::threads::WaitForSingleObject(ev as HANDLE, 5000);
            }
        }

        unsafe {
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let _ = STOP_EV.set(ev as usize);
            LAST_CTRL.store(0, Ordering::Release);
            HANDLER_RAN.store(false, Ordering::Release);

            let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), 0xF003F);
            assert!(!scm.is_null());
            // Remote machine rejected honestly.
            let remote = crate::strings::to_wide_z("\\\\REMOTE-HOST");
            assert!(OpenSCManagerW(remote.as_ptr(), std::ptr::null(), 0xF003F).is_null());

            let svc_name = crate::strings::to_wide_z("PortFactoryTestSvc");
            let bin_path = crate::strings::to_wide_z("C:\\Test\\svc.exe");
            let hsvc = CreateServiceW(
                scm,
                svc_name.as_ptr(),
                svc_name.as_ptr(),
                0xF01FF,
                SERVICE_WIN32_OWN_PROCESS,
                3,
                1,
                bin_path.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
            );
            assert!(!hsvc.is_null());

            // ChangeServiceConfig2W + QueryServiceConfig2W description roundtrip (aligned).
            let desc = crate::strings::to_wide_z("Test Service Description");
            let desc_ptr = desc.as_ptr();
            assert_eq!(ChangeServiceConfig2W(hsvc, SERVICE_CONFIG_DESCRIPTION, &desc_ptr as *const _ as *const c_void), TRUE);
            let mut need = 0u32;
            assert_eq!(QueryServiceConfig2W(hsvc, SERVICE_CONFIG_DESCRIPTION, std::ptr::null_mut(), 0, &mut need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut dbuf = vec![0u8; need as usize];
            assert_eq!(QueryServiceConfig2W(hsvc, SERVICE_CONFIG_DESCRIPTION, dbuf.as_mut_ptr(), need, &mut need), TRUE);
            let out_ptr = std::ptr::read_unaligned(dbuf.as_ptr() as *const LPCWSTR);
            assert_eq!(crate::strings::from_wide(out_ptr), "Test Service Description");

            // Odd-address + Unicode (including surrogate pair) tests for QueryServiceConfig2W & QueryServiceConfigW.
            let u_svc_name = crate::strings::to_wide_z("PortFactoryUnicodeSvc");
            let u_bin_str = "C:\\Test\\svc_\u{03A9}_\u{1F680}.exe";
            let u_disp_str = "Display \u{03A9} \u{1F680}";
            let u_desc_str = "Desc \u{03A9} \u{1F680}";
            let u_bin_w = crate::strings::to_wide_z(u_bin_str);
            let u_disp_w = crate::strings::to_wide_z(u_disp_str);
            let u_desc_w = crate::strings::to_wide_z(u_desc_str);
            let husvc = CreateServiceW(
                scm,
                u_svc_name.as_ptr(),
                u_disp_w.as_ptr(),
                0xF01FF,
                SERVICE_WIN32_OWN_PROCESS,
                2, // SERVICE_AUTO_START
                1, // SERVICE_ERROR_NORMAL
                u_bin_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
            );
            assert!(!husvc.is_null());
            let u_desc_ptr = u_desc_w.as_ptr();
            assert_eq!(ChangeServiceConfig2W(husvc, SERVICE_CONFIG_DESCRIPTION, &u_desc_ptr as *const _ as *const c_void), TRUE);

            // QueryServiceConfig2W: size probe, undersize, exact odd-address buffer with sentinels, and aligned control.
            let desc_units = u_desc_str.encode_utf16().count() + 1;
            let expected_desc_need = (8 + desc_units * 2) as u32;
            let mut desc_need = 0u32;
            assert_eq!(QueryServiceConfig2W(husvc, SERVICE_CONFIG_DESCRIPTION, std::ptr::null_mut(), 0, &mut desc_need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(desc_need, expected_desc_need);

            let (mut odd_d2_backing, odd_d2_off) = odd_sentinel_buf(desc_need as usize);
            let odd_d2_ptr = odd_d2_backing.as_mut_ptr().add(odd_d2_off);
            assert_eq!((odd_d2_ptr as usize) & 1, 1);
            let mut got_need = 0u32;
            assert_eq!(QueryServiceConfig2W(husvc, SERVICE_CONFIG_DESCRIPTION, odd_d2_ptr, desc_need - 1, &mut got_need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(got_need, expected_desc_need);
            assert!(odd_d2_backing.iter().all(|&b| b == 0xA5));

            assert_eq!(QueryServiceConfig2W(husvc, SERVICE_CONFIG_DESCRIPTION, odd_d2_ptr, desc_need, &mut got_need), TRUE);
            assert_eq!(got_need, expected_desc_need);
            let odd_desc_out = std::ptr::read_unaligned(odd_d2_ptr as *const *const u16);
            assert_eq!(odd_desc_out as usize, odd_d2_ptr as usize + 8);
            let got_desc_units = read_unaligned_utf16_z(odd_desc_out, desc_units);
            assert_eq!(got_desc_units, u_desc_str.encode_utf16().collect::<Vec<u16>>());
            assert_eq!(std::ptr::read_unaligned(odd_desc_out.add(desc_units - 1)), 0u16);
            assert_eq!(String::from_utf16(&got_desc_units).unwrap(), u_desc_str);
            assert!(odd_d2_backing[..odd_d2_off].iter().all(|&b| b == 0xA5));
            assert!(odd_d2_backing[odd_d2_off + desc_need as usize..].iter().all(|&b| b == 0xA5));

            // QueryServiceConfigW: size probe, undersize, exact odd-address buffer with sentinels, and aligned control.
            let bin_units = u_bin_str.encode_utf16().count() + 1;
            let disp_units = u_disp_str.encode_utf16().count() + 1;
            let expected_cfg_need = (64 + (bin_units + disp_units) * 2) as u32;
            let mut cfg_need = 0u32;
            assert_eq!(QueryServiceConfigW(husvc, std::ptr::null_mut(), 0, &mut cfg_need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(cfg_need, expected_cfg_need);

            let (mut odd_cfg_backing, odd_cfg_off) = odd_sentinel_buf(cfg_need as usize);
            let odd_cfg_ptr = odd_cfg_backing.as_mut_ptr().add(odd_cfg_off);
            assert_eq!((odd_cfg_ptr as usize) & 1, 1);
            let mut cfg_got_need = 0u32;
            assert_eq!(QueryServiceConfigW(husvc, odd_cfg_ptr, cfg_need - 1, &mut cfg_got_need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(cfg_got_need, expected_cfg_need);
            assert!(odd_cfg_backing.iter().all(|&b| b == 0xA5));

            assert_eq!(QueryServiceConfigW(husvc, odd_cfg_ptr, cfg_need, &mut cfg_got_need), TRUE);
            assert_eq!(cfg_got_need, expected_cfg_need);
            assert_eq!(std::ptr::read_unaligned(odd_cfg_ptr as *const u32), SERVICE_WIN32_OWN_PROCESS);
            assert_eq!(std::ptr::read_unaligned(odd_cfg_ptr.add(4) as *const u32), 2);
            assert_eq!(std::ptr::read_unaligned(odd_cfg_ptr.add(8) as *const u32), 1);
            let odd_bin_out = std::ptr::read_unaligned(odd_cfg_ptr.add(16) as *const *const u16);
            let odd_disp_out = std::ptr::read_unaligned(odd_cfg_ptr.add(56) as *const *const u16);
            assert_eq!(odd_bin_out as usize, odd_cfg_ptr as usize + 64);
            assert_eq!(odd_disp_out as usize, odd_cfg_ptr as usize + 64 + bin_units * 2);
            let got_bin_units = read_unaligned_utf16_z(odd_bin_out, bin_units);
            let got_disp_units = read_unaligned_utf16_z(odd_disp_out, disp_units);
            assert_eq!(got_bin_units, u_bin_str.encode_utf16().collect::<Vec<u16>>());
            assert_eq!(got_disp_units, u_disp_str.encode_utf16().collect::<Vec<u16>>());
            assert_eq!(std::ptr::read_unaligned(odd_bin_out.add(bin_units - 1)), 0u16);
            assert_eq!(std::ptr::read_unaligned(odd_disp_out.add(disp_units - 1)), 0u16);
            assert_eq!(String::from_utf16(&got_bin_units).unwrap(), u_bin_str);
            assert_eq!(String::from_utf16(&got_disp_units).unwrap(), u_disp_str);
            assert!(odd_cfg_backing[..odd_cfg_off].iter().all(|&b| b == 0xA5));
            assert!(odd_cfg_backing[odd_cfg_off + cfg_need as usize..].iter().all(|&b| b == 0xA5));

            // Aligned QueryServiceConfigW control.
            let mut aligned_cfg = vec![0u64; (cfg_need as usize).div_ceil(8)];
            let aligned_ptr = aligned_cfg.as_mut_ptr() as *mut u8;
            assert_eq!(QueryServiceConfigW(husvc, aligned_ptr, cfg_need, &mut cfg_got_need), TRUE);
            let al_bin_out = std::ptr::read_unaligned(aligned_ptr.add(16) as *const *const u16);
            let al_disp_out = std::ptr::read_unaligned(aligned_ptr.add(56) as *const *const u16);
            assert_eq!(String::from_utf16(&read_unaligned_utf16_z(al_bin_out, bin_units)).unwrap(), u_bin_str);
            assert_eq!(String::from_utf16(&read_unaligned_utf16_z(al_disp_out, disp_units)).unwrap(), u_disp_str);

            assert_eq!(DeleteService(husvc), TRUE);
            assert_eq!(CloseServiceHandle(husvc), TRUE);

            // Start dispatcher on background thread, verify running status, send STOP via ControlService.
            let dispatcher = std::thread::spawn(move || {
                let mut name_w = crate::strings::to_wide_z("PortFactoryTestSvc");
                let table = [
                    SERVICE_TABLE_ENTRYW {
                        lpServiceName: name_w.as_mut_ptr(),
                        lpServiceProc: test_service_main as *const () as usize,
                    },
                    SERVICE_TABLE_ENTRYW {
                        lpServiceName: std::ptr::null_mut(),
                        lpServiceProc: 0,
                    },
                ];
                assert_eq!(StartServiceCtrlDispatcherW(table.as_ptr()), TRUE);
            });

            // Wait until service reports SERVICE_RUNNING (4).
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            let mut st = SERVICE_STATUS::default();
            while std::time::Instant::now() < deadline {
                assert_eq!(QueryServiceStatus(hsvc, &mut st), TRUE);
                if st.dwCurrentState == 4 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(st.dwCurrentState, 4);

            // Unsupported PAUSE control is rejected because only ACCEPT_STOP is set.
            assert_eq!(ControlService(hsvc, SERVICE_CONTROL_PAUSE, &mut st), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_SERVICE_CONTROL);

            // Send STOP control -> handler runs -> status becomes SERVICE_STOPPED -> dispatcher returns!
            assert_eq!(ControlService(hsvc, SERVICE_CONTROL_STOP, &mut st), TRUE);
            assert!(HANDLER_RAN.load(Ordering::Acquire));
            assert_eq!(LAST_CTRL.load(Ordering::Acquire), SERVICE_CONTROL_STOP);
            assert_eq!(st.dwCurrentState, SERVICE_STOPPED);
            dispatcher.join().unwrap();

            assert_eq!(DeleteService(hsvc), TRUE);
            assert_eq!(CloseServiceHandle(hsvc), TRUE);
            assert_eq!(CloseServiceHandle(scm), TRUE);
            let _ = crate::kernel32::threads::CloseHandle(ev);
        }
    }

    #[test]
    fn capi_hashing_and_credential_store_roundtrip() {
        unsafe {
            // 1. CAPI SHA-256 of "abc"
            let mut hprov: usize = 0;
            assert_eq!(CryptAcquireContextW(&mut hprov, std::ptr::null(), std::ptr::null(), 24, 0), TRUE);
            assert_ne!(hprov, 0);

            let mut hhash: usize = 0;
            assert_eq!(CryptCreateHash(hprov, CALG_SHA_256, 0, 0, &mut hhash), TRUE);
            assert_eq!(CryptHashData(hhash, b"abc".as_ptr(), 3, 0), TRUE);

            let mut digest = [0u8; 32];
            let mut dlen = 32u32;
            assert_eq!(CryptGetHashParam(hhash, HP_HASHVAL, digest.as_mut_ptr(), &mut dlen, 0), TRUE);
            assert_eq!(dlen, 32);
            // NIST SHA-256("abc") = ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
            assert_eq!(
                digest,
                [
                    0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
                    0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
                    0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
                    0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
                ]
            );
            assert_eq!(CryptDestroyHash(hhash), TRUE);
            assert_eq!(CryptReleaseContext(hprov, 0), TRUE);

            // 2. CredWriteW / CredReadW / CredFree / CredDeleteW across persistence modes
            use std::os::unix::fs::PermissionsExt;
            let tmp_root = std::env::temp_dir().join(format!("pf_cred_test_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&tmp_root);
            std::fs::create_dir_all(&tmp_root).unwrap();
            let prev_home = std::env::var_os("TRANSLATOR_HOME");
            let prev_drive = std::env::var_os("AW2_DRIVE_C");
            std::env::set_var("TRANSLATOR_HOME", &tmp_root);
            std::env::remove_var("AW2_DRIVE_C");

            let make_cred = |target: &[u16], user: &[u16], secret: &[u8], persist: u32| CredentialW {
                flags: 0,
                cred_type: 1, // CRED_TYPE_GENERIC
                target_name: target.as_ptr() as *mut u16,
                comment: std::ptr::null_mut(),
                last_written: FILETIME::default(),
                credential_blob_size: secret.len() as u32,
                _pad: 0,
                credential_blob: secret.as_ptr() as *mut u8,
                persist,
                attribute_count: 0,
                attributes: std::ptr::null_mut(),
                target_alias: std::ptr::null_mut(),
                user_name: user.as_ptr() as *mut u16,
            };

            let target_sess = crate::strings::to_wide_z("PortFactory/SessionOnly");
            let target_local = crate::strings::to_wide_z("PortFactory/LocalMachine");
            let target_ent = crate::strings::to_wide_z("PortFactory/Enterprise");
            let user = crate::strings::to_wide_z("alice");

            // Invalid persist is rejected honestly.
            let bad = make_cred(&target_sess, &user, b"x", 0);
            assert_eq!(CredWriteW(&bad as *const _ as *const c_void, 0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            let c_sess = make_cred(&target_sess, &user, b"sess-blob", CRED_PERSIST_SESSION);
            let c_local = make_cred(&target_local, &user, b"local-blob", CRED_PERSIST_LOCAL_MACHINE);
            let c_ent = make_cred(&target_ent, &user, b"ent-blob", CRED_PERSIST_ENTERPRISE);
            assert_eq!(CredWriteW(&c_sess as *const _ as *const c_void, 0), TRUE);
            assert_eq!(CredWriteW(&c_local as *const _ as *const c_void, 0), TRUE);
            assert_eq!(CredWriteW(&c_ent as *const _ as *const c_void, 0), TRUE);

            // Vault files exist with 0600 permissions and do not store plaintext secret bytes.
            for (kind, needle) in [
                (CredVaultKind::LocalMachine, &b"local-blob"[..]),
                (CredVaultKind::Enterprise, &b"ent-blob"[..]),
            ] {
                let p = kind.path();
                let meta = std::fs::metadata(&p).expect("persisted vault must exist");
                assert_eq!(meta.permissions().mode() & 0o777, 0o600);
                let raw = std::fs::read(&p).unwrap();
                assert!(!raw.windows(needle.len()).any(|w| w == needle), "vault must be encrypted");
            }

            // Simulate a new process by clearing the in-memory session store.
            session_cred_store().lock().unwrap().clear();

            // Session credential is gone; persisted LOCAL_MACHINE and ENTERPRISE survive.
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(CredReadW(target_sess.as_ptr(), 1, 0, &mut out), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);

            // CRED_PRESERVE_CREDENTIAL_BLOB: rejects unknown flags, rejects non-zero blob,
            // returns ERROR_NOT_FOUND for absent credentials, and preserves existing secret on metadata update.
            assert_eq!(CredWriteW(&c_local as *const _ as *const c_void, 0x2), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_FLAGS);
            assert_eq!(
                CredWriteW(&c_local as *const _ as *const c_void, CRED_PRESERVE_CREDENTIAL_BLOB),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            let target_missing = crate::strings::to_wide_z("PortFactory/Missing");
            let c_missing = make_cred(&target_missing, &user, &[], CRED_PERSIST_LOCAL_MACHINE);
            assert_eq!(
                CredWriteW(&c_missing as *const _ as *const c_void, CRED_PRESERVE_CREDENTIAL_BLOB),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);

            let user_updated = crate::strings::to_wide_z("alice-updated");
            let c_local_meta = make_cred(&target_local, &user_updated, &[], CRED_PERSIST_LOCAL_MACHINE);
            assert_eq!(
                CredWriteW(&c_local_meta as *const _ as *const c_void, CRED_PRESERVE_CREDENTIAL_BLOB),
                TRUE
            );
            assert_eq!(CredReadW(target_local.as_ptr(), 1, 0, &mut out), TRUE);
            let got_meta = std::ptr::read_unaligned(out as *const CredentialW);
            assert_eq!(got_meta.credential_blob_size as usize, b"local-blob".len());
            assert_eq!(
                std::slice::from_raw_parts(got_meta.credential_blob, got_meta.credential_blob_size as usize),
                b"local-blob"
            );
            assert_eq!(crate::strings::from_wide(got_meta.user_name), "alice-updated");
            CredFree(out);

            // Restore username "alice" and attach a credential attribute to verify roundtrip persistence.
            let attr_kw = crate::strings::to_wide_z("PortFactory:Scope");
            let attr_val = b"game-launch-token";
            let mut attr_in = CredentialAttributeW {
                keyword: attr_kw.as_ptr() as *mut u16,
                flags: 0,
                value_size: attr_val.len() as u32,
                value: attr_val.as_ptr() as *mut u8,
            };
            let mut c_local_restore = make_cred(&target_local, &user, &[], CRED_PERSIST_LOCAL_MACHINE);
            c_local_restore.attribute_count = 1;
            c_local_restore.attributes = &mut attr_in as *mut _ as *mut c_void;
            assert_eq!(
                CredWriteW(&c_local_restore as *const _ as *const c_void, CRED_PRESERVE_CREDENTIAL_BLOB),
                TRUE
            );
            assert_eq!(CredReadW(target_local.as_ptr(), 1, 0, &mut out), TRUE);
            let got_attr_cred = std::ptr::read_unaligned(out as *const CredentialW);
            assert_eq!(got_attr_cred.attribute_count, 1);
            assert!(!got_attr_cred.attributes.is_null());
            let got_attr = std::ptr::read_unaligned(got_attr_cred.attributes as *const CredentialAttributeW);
            assert_eq!(crate::strings::from_wide(got_attr.keyword), "PortFactory:Scope");
            assert_eq!(got_attr.value_size as usize, attr_val.len());
            assert_eq!(std::slice::from_raw_parts(got_attr.value, got_attr.value_size as usize), attr_val);
            CredFree(out);

            for (t, expected) in [(&target_local, &b"local-blob"[..]), (&target_ent, &b"ent-blob"[..])] {
                assert_eq!(CredReadW(t.as_ptr(), 1, 0, &mut out), TRUE);
                assert!(!out.is_null());
                let got = std::ptr::read_unaligned(out as *const CredentialW);
                assert_eq!(got.credential_blob_size as usize, expected.len());
                assert_eq!(std::slice::from_raw_parts(got.credential_blob, expected.len()), expected);
                assert_eq!(crate::strings::from_wide(got.user_name), "alice");
                CredFree(out);

                assert_eq!(CredDeleteW(t.as_ptr(), 1, 0), TRUE);
                assert_eq!(CredReadW(t.as_ptr(), 1, 0, &mut out), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);
            }

            match prev_home {
                Some(v) => std::env::set_var("TRANSLATOR_HOME", v),
                None => std::env::remove_var("TRANSLATOR_HOME"),
            }
            match prev_drive {
                Some(v) => std::env::set_var("AW2_DRIVE_C", v),
                None => std::env::remove_var("AW2_DRIVE_C"),
            }
            let _ = std::fs::remove_dir_all(&tmp_root);
        }
    }

    #[test]
    fn token_information_all_classes_windows_semantics() {
        unsafe {
            let mut tok: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenProcessToken((-1isize) as HANDLE, 0x0008 | 0x0010 | 0x0002, &mut tok), TRUE);
            assert!(!tok.is_null());

            // TOKEN_QUERY-only handle cannot be duplicated or query TokenSource (ERROR_ACCESS_DENIED)
            let mut ro_tok: HANDLE = std::ptr::null_mut();
            let mut denied_dup: HANDLE = std::ptr::null_mut();
            let mut src_buf = [0u8; 16];
            let mut src_need = 0u32;
            assert_eq!(OpenProcessToken((-1isize) as HANDLE, 0x0008, &mut ro_tok), TRUE);
            assert_eq!(DuplicateToken(ro_tok, SECURITY_IMPERSONATION, &mut denied_dup), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(GetTokenInformation(ro_tok, 7, src_buf.as_mut_ptr(), 16, &mut src_need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_ACCESS_DENIED);
            let _ = crate::kernel32::threads::CloseHandle(ro_tok);

            // TOKEN_QUERY_SOURCE-only handle can query TokenSource (7) but not TOKEN_QUERY classes
            let mut src_tok: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenProcessToken((-1isize) as HANDLE, 0x0010, &mut src_tok), TRUE);
            assert_eq!(GetTokenInformation(src_tok, 7, src_buf.as_mut_ptr(), 16, &mut src_need), TRUE);
            assert_eq!(src_need, 16);
            let mut denied_val = 0u32;
            assert_eq!(GetTokenInformation(src_tok, 8, &mut denied_val as *mut u32 as *mut u8, 4, &mut src_need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_ACCESS_DENIED);
            let _ = crate::kernel32::threads::CloseHandle(src_tok);

            let mut need = 0u32;
            // TokenType (8) -> TokenPrimary (1)
            let mut val = 0u32;
            assert_eq!(GetTokenInformation(tok, 8, &mut val as *mut u32 as *mut u8, 4, &mut need), TRUE);
            assert_eq!((val, need), (TOKEN_PRIMARY, 4));

            // TokenImpersonationLevel (9) on primary token -> ERROR_INVALID_PARAMETER
            assert_eq!(GetTokenInformation(tok, 9, &mut val as *mut u32 as *mut u8, 4, &mut need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // DuplicateToken creates an impersonation token whose level can be queried
            let mut imp_tok: HANDLE = std::ptr::null_mut();
            assert_eq!(DuplicateToken(tok, SECURITY_IMPERSONATION, &mut imp_tok), TRUE);
            assert_eq!(GetTokenInformation(imp_tok, 8, &mut val as *mut u32 as *mut u8, 4, &mut need), TRUE);
            assert_eq!(val, TOKEN_IMPERSONATION);
            assert_eq!(GetTokenInformation(imp_tok, 9, &mut val as *mut u32 as *mut u8, 4, &mut need), TRUE);
            assert_eq!(val, SECURITY_IMPERSONATION);

            // TokenGroups (2): size query + read groups and validate embedded SID pointers
            assert_eq!(GetTokenInformation(tok, 2, std::ptr::null_mut(), 0, &mut need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert!(need >= 8);
            let mut gbuf = vec![0u8; need as usize];
            assert_eq!(GetTokenInformation(tok, 2, gbuf.as_mut_ptr(), need, &mut need), TRUE);
            let gcount = u32::from_le_bytes(gbuf[0..4].try_into().unwrap());
            assert!(gcount >= 4);
            let first_sid = std::ptr::read_unaligned(gbuf.as_ptr().add(8) as *const *const u8);
            assert!((first_sid as usize) >= (gbuf.as_ptr() as usize) && (first_sid as usize) < (gbuf.as_ptr() as usize + gbuf.len()));
            assert_eq!(*first_sid, 1); // SID_REVISION

            // TokenPrivileges (3)
            assert_eq!(GetTokenInformation(tok, 3, std::ptr::null_mut(), 0, &mut need), FALSE);
            let mut pbuf = vec![0u8; need as usize];
            assert_eq!(GetTokenInformation(tok, 3, pbuf.as_mut_ptr(), need, &mut need), TRUE);
            assert_eq!(u32::from_le_bytes(pbuf[0..4].try_into().unwrap()), 1);

            // TokenOwner (4), TokenPrimaryGroup (5), TokenDefaultDacl (6), TokenSource (7)
            for cls in [4u32, 5, 6, 7, 10, 11, 12, 13, 15, 17, 18, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48] {
                let mut sz = 0u32;
                assert_eq!(GetTokenInformation(tok, cls, std::ptr::null_mut(), 0, &mut sz), FALSE, "class {cls} size query");
                assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER, "class {cls} err");
                assert!(sz > 0, "class {cls} non-zero size");
                let mut b = vec![0u8; sz as usize];
                assert_eq!(GetTokenInformation(tok, cls, b.as_mut_ptr(), sz, &mut sz), TRUE, "class {cls} read");
            }

            // TokenStatistics (10) -> 56 bytes, TokenType=1, stable process TokenId/ModifiedId across opens & pseudo-handles
            let mut stats = [0u8; 56];
            assert_eq!(GetTokenInformation(tok, 10, stats.as_mut_ptr(), 56, &mut need), TRUE);
            assert_eq!(need, 56);
            let proc_tid = u64::from_le_bytes(stats[0..8].try_into().unwrap());
            let proc_aid = u64::from_le_bytes(stats[8..16].try_into().unwrap());
            let proc_mid = u64::from_le_bytes(stats[48..56].try_into().unwrap());
            assert_ne!(proc_tid, 0);
            assert_eq!(u32::from_le_bytes(stats[24..28].try_into().unwrap()), TOKEN_PRIMARY);

            let mut tok2: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenProcessToken((-1isize) as HANDLE, 0x0008, &mut tok2), TRUE);
            let mut stats2 = [0u8; 56];
            assert_eq!(GetTokenInformation(tok2, 10, stats2.as_mut_ptr(), 56, &mut need), TRUE);
            assert_eq!(u64::from_le_bytes(stats2[0..8].try_into().unwrap()), proc_tid);
            assert_eq!(u64::from_le_bytes(stats2[8..16].try_into().unwrap()), proc_aid);
            assert_eq!(u64::from_le_bytes(stats2[48..56].try_into().unwrap()), proc_mid);
            let _ = crate::kernel32::threads::CloseHandle(tok2);

            let mut pseudo_stats = [0u8; 56];
            assert_eq!(GetTokenInformation((-4isize) as HANDLE, 10, pseudo_stats.as_mut_ptr(), 56, &mut need), TRUE);
            assert_eq!(u64::from_le_bytes(pseudo_stats[0..8].try_into().unwrap()), proc_tid);
            assert_eq!(u64::from_le_bytes(pseudo_stats[48..56].try_into().unwrap()), proc_mid);

            let mut dup_stats = [0u8; 56];
            assert_eq!(GetTokenInformation(imp_tok, 10, dup_stats.as_mut_ptr(), 56, &mut need), TRUE);
            assert_ne!(u64::from_le_bytes(dup_stats[0..8].try_into().unwrap()), proc_tid);
            assert_eq!(u64::from_le_bytes(dup_stats[8..16].try_into().unwrap()), proc_aid);

            // TokenAccessInformation (22) -> SidHash populated with user + groups + bit-sliced hash entries
            let mut ai_need = 0u32;
            assert_eq!(GetTokenInformation(tok, 22, std::ptr::null_mut(), 0, &mut ai_need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            let mut ai_buf = vec![0u8; ai_need as usize];
            assert_eq!(GetTokenInformation(tok, 22, ai_buf.as_mut_ptr(), ai_need, &mut ai_need), TRUE);
            let base = ai_buf.as_ptr() as usize;
            let end = base + ai_buf.len();
            let sid_hash_ptr = std::ptr::read_unaligned(ai_buf.as_ptr() as *const usize);
            assert!(sid_hash_ptr >= base && sid_hash_ptr + 272 <= end);
            let sh = sid_hash_ptr as *const u8;
            let mut expected_sids = vec![(token_user_sid(), 0u32)];
            expected_sids.extend(token_default_groups());
            let sid_count = std::ptr::read_unaligned(sh as *const u32) as usize;
            assert_eq!(sid_count, expected_sids.len());
            let sid_attr_ptr = std::ptr::read_unaligned(sh.add(8) as *const usize);
            assert!(sid_attr_ptr >= base && sid_attr_ptr + sid_count * 16 <= end);
            for (i, (exp_sid, exp_attrs)) in expected_sids.iter().enumerate() {
                let ent = (sid_attr_ptr as *const u8).add(i * 16);
                let sp = std::ptr::read_unaligned(ent as *const usize);
                let attrs = std::ptr::read_unaligned(ent.add(8) as *const u32);
                assert!(sp >= base && sp + exp_sid.len() <= end);
                assert_eq!(std::slice::from_raw_parts(sp as *const u8, exp_sid.len()), exp_sid.as_slice());
                assert_eq!(attrs, *exp_attrs);
                let b = sid_hash_byte(exp_sid);
                let lo = std::ptr::read_unaligned(sh.add(16 + ((b & 0x0F) as usize) * 8) as *const u64);
                let hi = std::ptr::read_unaligned(sh.add(16 + (16 + ((b >> 4) as usize)) * 8) as *const u64);
                assert_ne!((lo & hi) & (1u64 << i), 0, "SID {i} missing from SidHash");
            }
            let privs_ptr = std::ptr::read_unaligned(ai_buf.as_ptr().add(16) as *const usize);
            assert!(privs_ptr >= base && privs_ptr + 16 <= end);
            assert_eq!(std::ptr::read_unaligned(privs_ptr as *const u32), 1);

            // Documented failure classes: 14 (reserved), 16 (SeSecurityPrivilege), 19 (no linked UAC token), 99 (invalid)
            assert_eq!(GetTokenInformation(tok, 14, std::ptr::null_mut(), 0, &mut need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(GetTokenInformation(tok, 16, std::ptr::null_mut(), 0, &mut need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(GetTokenInformation(tok, 19, std::ptr::null_mut(), 0, &mut need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_SUCH_LOGON_SESSION);
            assert_eq!(GetTokenInformation(tok, 99, std::ptr::null_mut(), 0, &mut need), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // Windows 8+ pseudo-handles: -4 (GetCurrentProcessToken) & -6 (GetCurrentThreadEffectiveToken)
            // grant TOKEN_QUERY | TOKEN_QUERY_SOURCE, while -5 (GetCurrentThreadToken) returns ERROR_NO_TOKEN
            // when the thread is not impersonating.
            assert_eq!(GetTokenInformation((-4isize) as HANDLE, 12, &mut val as *mut u32 as *mut u8, 4, &mut need), TRUE);
            assert_eq!(val, 1);
            let mut pseudo_src = [0u8; 16];
            assert_eq!(GetTokenInformation((-4isize) as HANDLE, 7, pseudo_src.as_mut_ptr(), 16, &mut need), TRUE);
            assert_eq!(need, 16);
            assert_eq!(GetTokenInformation((-6isize) as HANDLE, 12, &mut val as *mut u32 as *mut u8, 4, &mut need), TRUE);
            assert_eq!(val, 1);
            assert_eq!(GetTokenInformation((-5isize) as HANDLE, 8, &mut val as *mut u32 as *mut u8, 4, &mut need), FALSE);
            assert_eq!(crate::teb::last_error(), 1008); // ERROR_NO_TOKEN

            let _ = crate::kernel32::threads::CloseHandle(imp_tok);
            let _ = crate::kernel32::threads::CloseHandle(tok);
        }
    }

    #[test]
    fn capi_keys_blobs_encrypt_decrypt_sign_verify_and_windows_vectors() {
        unsafe {
            let tmp_root = std::env::temp_dir().join(format!("pf_capi_test_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&tmp_root);
            std::fs::create_dir_all(&tmp_root).unwrap();
            let prev_home = std::env::var_os("TRANSLATOR_HOME");
            let prev_drive = std::env::var_os("AW2_DRIVE_C");
            std::env::set_var("TRANSLATOR_HOME", &tmp_root);
            std::env::remove_var("AW2_DRIVE_C");
            capi_containers().lock().unwrap().clear();

            let hex = |s: &str| -> Vec<u8> {
                (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
            };
            let cname = crate::strings::to_wide_z("PortFactoryCapiUnitTestContainer");
            let mut hprov: usize = 0;
            // Clean any prior container, then create fresh
            let _ = CryptAcquireContextW(&mut hprov, cname.as_ptr(), std::ptr::null(), 24, CRYPT_DELETEKEYSET);
            assert_eq!(CryptAcquireContextW(&mut hprov, cname.as_ptr(), std::ptr::null(), 24, CRYPT_NEWKEYSET), TRUE);

            // Before keygen, CryptGetUserKey returns NTE_NO_KEY
            let mut h_missing: usize = 0;
            assert_eq!(CryptGetUserKey(hprov, AT_SIGNATURE, &mut h_missing), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_NO_KEY);

            // 1. Generate 2048-bit RSA signature & exchange keys
            let mut h_sign: usize = 0;
            assert_eq!(CryptGenKey(hprov, AT_SIGNATURE, (2048 << 16) | CRYPT_EXPORTABLE, &mut h_sign), TRUE);
            let mut h_keyx: usize = 0;
            assert_eq!(CryptGenKey(hprov, AT_KEYEXCHANGE, (2048 << 16) | CRYPT_EXPORTABLE, &mut h_keyx), TRUE);

            // Close and reopen same named container -> CryptGetUserKey retrieves persisted keys!
            assert_eq!(CryptDestroyKey(h_sign), TRUE);
            assert_eq!(CryptDestroyKey(h_keyx), TRUE);
            assert_eq!(CryptReleaseContext(hprov, 0), TRUE);

            assert_eq!(CryptAcquireContextW(&mut hprov, cname.as_ptr(), std::ptr::null(), 24, 0), TRUE);
            assert_eq!(CryptGetUserKey(hprov, AT_SIGNATURE, &mut h_sign), TRUE);
            assert_eq!(CryptGetUserKey(hprov, AT_KEYEXCHANGE, &mut h_keyx), TRUE);

            // 2. Sign & verify SHA-256 hash (both standard DigestInfo and CRYPT_NOHASHOID)
            let mut h_hash: usize = 0;
            assert_eq!(CryptCreateHash(hprov, CALG_SHA_256, 0, 0, &mut h_hash), TRUE);
            assert_eq!(CryptHashData(h_hash, b"capi sign verify payload".as_ptr(), 24, 0), TRUE);

            let mut sig_len = 0u32;
            assert_eq!(CryptSignHashW(h_hash, AT_SIGNATURE, std::ptr::null(), 0, std::ptr::null_mut(), &mut sig_len), TRUE);
            assert_eq!(sig_len, 256);
            let mut sig = vec![0u8; 256];
            assert_eq!(CryptSignHashW(h_hash, AT_SIGNATURE, std::ptr::null(), 0, sig.as_mut_ptr(), &mut sig_len), TRUE);

            // Export PUBLICKEYBLOB, re-import, and verify
            let mut pub_len = 0u32;
            assert_eq!(CryptExportKey(h_sign, 0, PUBLICKEYBLOB, 0, std::ptr::null_mut(), &mut pub_len), TRUE);
            let mut pub_blob = vec![0u8; pub_len as usize];
            assert_eq!(CryptExportKey(h_sign, 0, PUBLICKEYBLOB, 0, pub_blob.as_mut_ptr(), &mut pub_len), TRUE);
            assert_eq!(pub_blob[0], PUBLICKEYBLOB as u8);
            assert_eq!(pub_blob[1], CUR_BLOB_VERSION);
            assert_eq!(&pub_blob[8..12], b"RSA1");

            let mut h_pub: usize = 0;
            assert_eq!(CryptImportKey(hprov, pub_blob.as_ptr(), pub_len, 0, 0, &mut h_pub), TRUE);
            assert_eq!(CryptVerifySignatureW(h_hash, sig.as_ptr(), sig_len, h_pub, std::ptr::null(), 0), TRUE);
            // Unsupported CRYPT_X931_FORMAT (0x4) must be rejected honestly in both sign & verify
            let mut x931_len = 256u32;
            assert_eq!(CryptSignHashW(h_hash, AT_SIGNATURE, std::ptr::null(), 0x4, std::ptr::null_mut(), &mut x931_len), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);
            assert_eq!(CryptSignHashW(h_hash, AT_SIGNATURE, std::ptr::null(), 0x4, sig.as_mut_ptr(), &mut x931_len), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);
            assert_eq!(CryptVerifySignatureW(h_hash, sig.as_ptr(), sig_len, h_pub, std::ptr::null(), 0x4), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);
            sig[0] ^= 0x80;
            assert_eq!(CryptVerifySignatureW(h_hash, sig.as_ptr(), sig_len, h_pub, std::ptr::null(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_SIGNATURE);

            // Export PRIVATEKEYBLOB & re-import into a fresh verify-context provider
            let mut priv_len = 0u32;
            assert_eq!(CryptExportKey(h_keyx, 0, PRIVATEKEYBLOB, 0, std::ptr::null_mut(), &mut priv_len), TRUE);
            let mut priv_blob = vec![0u8; priv_len as usize];
            assert_eq!(CryptExportKey(h_keyx, 0, PRIVATEKEYBLOB, 0, priv_blob.as_mut_ptr(), &mut priv_len), TRUE);
            assert_eq!(priv_blob[0], PRIVATEKEYBLOB as u8);
            assert_eq!(&priv_blob[8..12], b"RSA2");

            let mut hprov2: usize = 0;
            assert_eq!(CryptAcquireContextW(&mut hprov2, std::ptr::null(), std::ptr::null(), 24, CRYPT_VERIFYCONTEXT), TRUE);
            let mut h_keyx_imp: usize = 0;
            assert_eq!(CryptImportKey(hprov2, priv_blob.as_ptr(), priv_len, 0, CRYPT_EXPORTABLE, &mut h_keyx_imp), TRUE);

            // 3. RSA CryptEncrypt / CryptDecrypt (PKCS#1 v1.5 and CRYPT_OAEP)
            for flags in [0u32, CRYPT_OAEP] {
                let mut buf = vec![0u8; 256];
                let msg = b"RSA CAPI message";
                buf[..msg.len()].copy_from_slice(msg);
                let mut dlen = msg.len() as u32;
                assert_eq!(CryptEncrypt(h_keyx, 0, TRUE, flags, buf.as_mut_ptr(), &mut dlen, 256), TRUE);
                assert_eq!(dlen, 256);
                assert_eq!(CryptDecrypt(h_keyx_imp, 0, TRUE, flags, buf.as_mut_ptr(), &mut dlen), TRUE);
                assert_eq!(&buf[..dlen as usize], msg);
            }

            // 4. AES-128-CBC NIST SP 800-38A known-answer vector via PLAINTEXTKEYBLOB + SIMPLEBLOB wrap/unwrap
            let key128 = hex("2b7e151628aed2a6abf7158809cf4f3c");
            let mut pt_blob = Vec::new();
            pt_blob.push(PLAINTEXTKEYBLOB as u8);
            pt_blob.push(CUR_BLOB_VERSION);
            pt_blob.extend_from_slice(&0u16.to_le_bytes());
            pt_blob.extend_from_slice(&CALG_AES_128.to_le_bytes());
            pt_blob.extend_from_slice(&16u32.to_le_bytes());
            pt_blob.extend_from_slice(&key128);

            let mut h_aes: usize = 0;
            assert_eq!(CryptImportKey(hprov, pt_blob.as_ptr(), pt_blob.len() as u32, 0, CRYPT_EXPORTABLE, &mut h_aes), TRUE);

            // Export as SIMPLEBLOB (RSA-OAEP wrapped) and import back using imported RSA private key
            let mut sblob_len = 0u32;
            assert_eq!(CryptExportKey(h_aes, h_keyx, SIMPLEBLOB, CRYPT_OAEP, std::ptr::null_mut(), &mut sblob_len), TRUE);
            let mut sblob = vec![0u8; sblob_len as usize];
            assert_eq!(CryptExportKey(h_aes, h_keyx, SIMPLEBLOB, CRYPT_OAEP, sblob.as_mut_ptr(), &mut sblob_len), TRUE);
            assert_eq!(sblob[0], SIMPLEBLOB as u8);
            assert_eq!(u32::from_le_bytes(sblob[4..8].try_into().unwrap()), CALG_AES_128);
            assert_eq!(u32::from_le_bytes(sblob[8..12].try_into().unwrap()), CALG_RSA_KEYX);

            let mut h_aes_unwrapped: usize = 0;
            assert_eq!(CryptImportKey(hprov2, sblob.as_ptr(), sblob_len, h_keyx_imp, CRYPT_OAEP, &mut h_aes_unwrapped), TRUE);

            // Zero-handle SIMPLEBLOB import resolves AT_KEYEXCHANGE from hprov's container
            let mut h_aes_zero_pub: usize = 0;
            assert_eq!(CryptImportKey(hprov, sblob.as_ptr(), sblob_len, 0, CRYPT_OAEP, &mut h_aes_zero_pub), TRUE);
            let mut zbuf = vec![0u8; 32];
            zbuf[..16].copy_from_slice(&hex("6bc1bee22e409f96e93d7e117393172a"));
            let mut zlen = 16u32;
            let iv_check = hex("000102030405060708090a0b0c0d0e0f");
            assert_eq!(CryptSetKeyParam(h_aes_zero_pub, KP_IV, iv_check.as_ptr(), 0), TRUE);
            assert_eq!(CryptEncrypt(h_aes_zero_pub, 0, FALSE, 0, zbuf.as_mut_ptr(), &mut zlen, 32), TRUE);
            assert_eq!(&zbuf[..16], hex("7649abac8119b246cee98e9b12e9197d").as_slice());
            assert_eq!(CryptDestroyKey(h_aes_zero_pub), TRUE);
            // Zero-handle SIMPLEBLOB import on a provider with no AT_KEYEXCHANGE fails with NTE_NO_KEY
            let mut h_empty_prov: usize = 0;
            assert_eq!(CryptAcquireContextW(&mut h_empty_prov, std::ptr::null(), std::ptr::null(), 24, CRYPT_VERIFYCONTEXT), TRUE);
            assert_eq!(CryptImportKey(h_empty_prov, sblob.as_ptr(), sblob_len, 0, CRYPT_OAEP, &mut h_aes_zero_pub), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_NO_KEY);
            assert_eq!(CryptReleaseContext(h_empty_prov, 0), TRUE);

            // Default CAPI KP_MODE_BITS must be 8 bits (1 byte for CFB8), and ZERO_PADDING (3) is rejected
            let mut mode_bits = 0u32;
            let mut mb_len = 4u32;
            assert_eq!(CryptGetKeyParam(h_aes_unwrapped, KP_MODE_BITS, &mut mode_bits as *mut u32 as *mut u8, &mut mb_len, 0), TRUE);
            assert_eq!(mode_bits, 8);
            let zero_pad = 3u32;
            assert_eq!(CryptSetKeyParam(h_aes_unwrapped, KP_PADDING, &zero_pad as *const u32 as *const u8, 0), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);
            let pkcs5_pad = PKCS5_PADDING;
            assert_eq!(CryptSetKeyParam(h_aes_unwrapped, KP_PADDING, &pkcs5_pad as *const u32 as *const u8, 0), TRUE);

            // SIMPLEBLOB whose unwrapped session key has invalid length (0 bytes for RC2) must be rejected with NTE_BAD_DATA
            let mut empty_ct = vec![0u8; 256];
            let mut empty_len = 0u32;
            assert_eq!(CryptEncrypt(h_keyx, 0, TRUE, 0, empty_ct.as_mut_ptr(), &mut empty_len, 256), TRUE);
            let mut bad_sblob = Vec::with_capacity(12 + 256);
            bad_sblob.push(SIMPLEBLOB as u8);
            bad_sblob.push(CUR_BLOB_VERSION);
            bad_sblob.extend_from_slice(&0u16.to_le_bytes());
            bad_sblob.extend_from_slice(&CALG_RC2.to_le_bytes());
            bad_sblob.extend_from_slice(&CALG_RSA_KEYX.to_le_bytes());
            bad_sblob.extend_from_slice(&empty_ct);
            let mut h_bad_rc2 = 0usize;
            assert_eq!(CryptImportKey(hprov2, bad_sblob.as_ptr(), bad_sblob.len() as u32, h_keyx_imp, 0, &mut h_bad_rc2), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);

            let iv = hex("000102030405060708090a0b0c0d0e0f");
            assert_eq!(CryptSetKeyParam(h_aes_unwrapped, KP_IV, iv.as_ptr(), 0), TRUE);
            let pt = hex("6bc1bee22e409f96e93d7e117393172a");
            let mut buf = vec![0u8; 32];
            buf[..16].copy_from_slice(&pt);
            let mut dlen = 16u32;
            // Final=FALSE -> no padding, exact NIST SP 800-38A CBC block 1 ciphertext
            assert_eq!(CryptEncrypt(h_aes_unwrapped, 0, FALSE, 0, buf.as_mut_ptr(), &mut dlen, 32), TRUE);
            assert_eq!(dlen, 16);
            assert_eq!(&buf[..16], hex("7649abac8119b246cee98e9b12e9197d").as_slice());

            // Reset IV and test Final=TRUE with PKCS#5 padding + size query + ERROR_MORE_DATA
            assert_eq!(CryptSetKeyParam(h_aes_unwrapped, KP_IV, iv.as_ptr(), 0), TRUE);
            let msg_pad = b"Hello CAPI AES-128-CBC!";
            let mut qlen = msg_pad.len() as u32;
            assert_eq!(CryptEncrypt(h_aes_unwrapped, 0, TRUE, 0, std::ptr::null_mut(), &mut qlen, 0), TRUE);
            assert_eq!(qlen, 32);
            let mut small = vec![0u8; 24];
            let mut slen_in = msg_pad.len() as u32;
            assert_eq!(CryptEncrypt(h_aes_unwrapped, 0, TRUE, 0, small.as_mut_ptr(), &mut slen_in, 24), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_MORE_DATA);
            assert_eq!(slen_in, 32);

            let mut full = vec![0u8; 32];
            full[..msg_pad.len()].copy_from_slice(msg_pad);
            let mut flen = msg_pad.len() as u32;
            assert_eq!(CryptEncrypt(h_aes_unwrapped, 0, TRUE, 0, full.as_mut_ptr(), &mut flen, 32), TRUE);
            assert_eq!(flen, 32);
            assert_eq!(CryptDecrypt(h_aes_unwrapped, 0, TRUE, 0, full.as_mut_ptr(), &mut flen), TRUE);
            assert_eq!(&full[..flen as usize], msg_pad);

            // 4a. CRYPT_MODE_CFB final-block PKCS#5 padding (including extra block for 16-byte input)
            let mut h_cfb = 0usize;
            assert_eq!(CryptDuplicateKey(h_aes_unwrapped, std::ptr::null(), 0, &mut h_cfb), TRUE);
            let cfb_mode = CRYPT_MODE_CFB;
            assert_eq!(CryptSetKeyParam(h_cfb, KP_MODE, &cfb_mode as *const u32 as *const u8, 0), TRUE);
            assert_eq!(CryptSetKeyParam(h_cfb, KP_IV, iv.as_ptr(), 0), TRUE);
            let mut cfb_qlen = 16u32;
            assert_eq!(CryptEncrypt(h_cfb, 0, TRUE, 0, std::ptr::null_mut(), &mut cfb_qlen, 0), TRUE);
            assert_eq!(cfb_qlen, 32, "16-byte final AES-CFB plaintext must pad to 32 bytes in CAPI");
            let mut cfb_buf = vec![0u8; 32];
            cfb_buf[..16].copy_from_slice(&pt);
            let mut cfb_len = 16u32;
            assert_eq!(CryptEncrypt(h_cfb, 0, TRUE, 0, cfb_buf.as_mut_ptr(), &mut cfb_len, 32), TRUE);
            assert_eq!(cfb_len, 32);
            assert_eq!(CryptDecrypt(h_cfb, 0, TRUE, 0, cfb_buf.as_mut_ptr(), &mut cfb_len), TRUE);
            assert_eq!(cfb_len, 16);
            assert_eq!(&cfb_buf[..16], pt.as_slice());
            // Invalid padding on CFB final decrypt must fail with NTE_BAD_DATA
            let mut bad_cfb = vec![0xFFu8; 16];
            let mut bad_cfb_len = 16u32;
            assert_eq!(CryptDecrypt(h_cfb, 0, TRUE, 0, bad_cfb.as_mut_ptr(), &mut bad_cfb_len), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);
            assert_eq!(CryptDestroyKey(h_cfb), TRUE);

            // 4b. Encrypted PRIVATEKEYBLOB export/import with session wrapping key (hExpKey != 0)
            let mut enc_priv_len = 0u32;
            assert_eq!(CryptExportKey(h_keyx, h_aes, PRIVATEKEYBLOB, 0, std::ptr::null_mut(), &mut enc_priv_len), TRUE);
            assert!(enc_priv_len > priv_len, "CBC-encrypted PRIVATEKEYBLOB should include PKCS#5 padding");
            let mut enc_priv_blob = vec![0u8; enc_priv_len as usize];
            assert_eq!(CryptExportKey(h_keyx, h_aes, PRIVATEKEYBLOB, 0, enc_priv_blob.as_mut_ptr(), &mut enc_priv_len), TRUE);
            assert_eq!(&enc_priv_blob[..8], &priv_blob[..8]);
            assert_ne!(&enc_priv_blob[8..12], b"RSA2", "encrypted PRIVATEKEYBLOB body must not expose plaintext RSA2");
            // Importing encrypted PRIVATEKEYBLOB without wrapping key or with wrong key must fail
            let mut h_bad_priv = 0usize;
            assert_eq!(CryptImportKey(hprov2, enc_priv_blob.as_ptr(), enc_priv_len, 0, 0, &mut h_bad_priv), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);
            let mut h_wrong_wrap = 0usize;
            assert_eq!(CryptGenKey(hprov2, CALG_AES_128, 0, &mut h_wrong_wrap), TRUE);
            assert_eq!(CryptImportKey(hprov2, enc_priv_blob.as_ptr(), enc_priv_len, h_wrong_wrap, 0, &mut h_bad_priv), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);
            assert_eq!(CryptDestroyKey(h_wrong_wrap), TRUE);
            // Importing with matching wrapping key succeeds and decrypts ciphertext from original RSA key
            let mut h_keyx_wrapped_imp = 0usize;
            assert_eq!(CryptImportKey(hprov2, enc_priv_blob.as_ptr(), enc_priv_len, h_aes, 0, &mut h_keyx_wrapped_imp), TRUE);
            let mut wrap_ct = vec![0u8; 256];
            wrap_ct[..13].copy_from_slice(b"wrapped priv!");
            let mut wrap_len = 13u32;
            assert_eq!(CryptEncrypt(h_keyx, 0, TRUE, 0, wrap_ct.as_mut_ptr(), &mut wrap_len, 256), TRUE);
            assert_eq!(CryptDecrypt(h_keyx_wrapped_imp, 0, TRUE, 0, wrap_ct.as_mut_ptr(), &mut wrap_len), TRUE);
            assert_eq!(&wrap_ct[..wrap_len as usize], b"wrapped priv!");
            assert_eq!(CryptDestroyKey(h_keyx_wrapped_imp), TRUE);
            // Reject RSA key as hExpKey for PRIVATEKEYBLOB and nonzero hExpKey for PLAINTEXTKEYBLOB
            let mut dummy_len = 0u32;
            assert_eq!(CryptExportKey(h_keyx, h_sign, PRIVATEKEYBLOB, 0, std::ptr::null_mut(), &mut dummy_len), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_KEY);
            assert_eq!(CryptExportKey(h_aes, h_keyx, PLAINTEXTKEYBLOB, 0, std::ptr::null_mut(), &mut dummy_len), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_KEY);

            // 4c. KP_PERMISSIONS enforcement across export, decrypt, encrypt, read, write, and monotonic restriction
            let mut h_perm = 0usize;
            assert_eq!(CryptDuplicateKey(h_aes, std::ptr::null(), 0, &mut h_perm), TRUE);
            let mut perms = 0u32;
            let mut perms_len = 4u32;
            assert_eq!(CryptGetKeyParam(h_perm, KP_PERMISSIONS, &mut perms as *mut u32 as *mut u8, &mut perms_len, 0), TRUE);
            assert_ne!(perms & CRYPT_EXPORT, 0);
            // Remove CRYPT_EXPORT -> PLAINTEXTKEYBLOB & SIMPLEBLOB export fail with NTE_PERM; cannot re-add
            let no_export = perms & !CRYPT_EXPORT;
            assert_eq!(CryptSetKeyParam(h_perm, KP_PERMISSIONS, &no_export as *const u32 as *const u8, 0), TRUE);
            assert_eq!(CryptExportKey(h_perm, 0, PLAINTEXTKEYBLOB, 0, std::ptr::null_mut(), &mut dummy_len), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_PERM);
            assert_eq!(CryptExportKey(h_perm, h_keyx, SIMPLEBLOB, 0, std::ptr::null_mut(), &mut dummy_len), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_PERM);
            assert_eq!(CryptSetKeyParam(h_perm, KP_PERMISSIONS, &perms as *const u32 as *const u8, 0), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);
            // Remove CRYPT_DECRYPT -> CryptEncrypt works, CryptDecrypt fails with NTE_PERM
            let no_decrypt = no_export & !CRYPT_DECRYPT;
            assert_eq!(CryptSetKeyParam(h_perm, KP_PERMISSIONS, &no_decrypt as *const u32 as *const u8, 0), TRUE);
            let mut pbuf = vec![0u8; 32];
            pbuf[..4].copy_from_slice(b"perm");
            let mut plen = 4u32;
            assert_eq!(CryptEncrypt(h_perm, 0, TRUE, 0, pbuf.as_mut_ptr(), &mut plen, 32), TRUE);
            assert_eq!(CryptDecrypt(h_perm, 0, TRUE, 0, pbuf.as_mut_ptr(), &mut plen), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_PERM);
            // Remove CRYPT_ENCRYPT -> CryptEncrypt and wrapping PRIVATEKEYBLOB fail with NTE_PERM
            let no_encrypt = no_decrypt & !CRYPT_ENCRYPT;
            assert_eq!(CryptSetKeyParam(h_perm, KP_PERMISSIONS, &no_encrypt as *const u32 as *const u8, 0), TRUE);
            let mut plen2 = 4u32;
            assert_eq!(CryptEncrypt(h_perm, 0, TRUE, 0, pbuf.as_mut_ptr(), &mut plen2, 32), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_PERM);
            assert_eq!(CryptExportKey(h_keyx, h_perm, PRIVATEKEYBLOB, 0, std::ptr::null_mut(), &mut dummy_len), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_PERM);
            // Remove CRYPT_READ and CRYPT_WRITE -> GetKeyParam & SetKeyParam fail with NTE_PERM
            let no_rw = no_encrypt & !(CRYPT_READ | CRYPT_WRITE);
            assert_eq!(CryptSetKeyParam(h_perm, KP_PERMISSIONS, &no_rw as *const u32 as *const u8, 0), TRUE);
            assert_eq!(CryptGetKeyParam(h_perm, KP_ALGID, &mut perms as *mut u32 as *mut u8, &mut perms_len, 0), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_PERM);
            assert_eq!(CryptSetKeyParam(h_perm, KP_PERMISSIONS, &no_rw as *const u32 as *const u8, 0), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_PERM);
            assert_eq!(CryptDestroyKey(h_perm), TRUE);

            // 5. CryptDeriveKey (SHA-256 -> direct truncation; 40-bit RC4 salt semantics)
            let mut h_pw = 0usize;
            assert_eq!(CryptCreateHash(hprov2, CALG_SHA_256, 0, 0, &mut h_pw), TRUE);
            assert_eq!(CryptHashData(h_pw, b"abc".as_ptr(), 3, 0), TRUE);
            let mut h_dk = 0usize;
            assert_eq!(CryptDeriveKey(hprov2, CALG_AES_128, h_pw, CRYPT_EXPORTABLE, &mut h_dk), TRUE);
            let mut dk_blob = vec![0u8; 64];
            let mut dk_len = 64u32;
            assert_eq!(CryptExportKey(h_dk, 0, PLAINTEXTKEYBLOB, 0, dk_blob.as_mut_ptr(), &mut dk_len), TRUE);
            assert_eq!(&dk_blob[12..28], &BcDigest::Sha256.hash(b"abc")[..16]);
            assert_eq!(CryptDestroyKey(h_dk), TRUE);
            assert_eq!(CryptDestroyHash(h_pw), TRUE);

            // 5b. 40-bit RC4 CryptDeriveKey salt semantics:
            // - Default: 11 zero bytes appended to 5-byte key
            // - CRYPT_NO_SALT (0x10): 0 salt bytes (raw 5-byte RC4 key)
            // - CRYPT_CREATE_SALT (0x04): 11 salt bytes taken from unused hash bytes hash[5..16]
            let mut h_md5 = 0usize;
            assert_eq!(CryptCreateHash(hprov2, CALG_MD5, 0, 0, &mut h_md5), TRUE);
            assert_eq!(CryptHashData(h_md5, b"password".as_ptr(), 8, 0), TRUE);
            let md5_pw = BcDigest::Md5.hash(b"password");
            let rc4_sample = b"capi 40-bit salt test";

            let mut h_rc4_def = 0usize;
            let mut h_rc4_nosalt = 0usize;
            let mut h_rc4_csalt = 0usize;
            let mut h_rc4_bad = 0usize;
            assert_eq!(CryptDeriveKey(hprov2, CALG_RC4, h_md5, 40 << 16, &mut h_rc4_def), TRUE);
            assert_eq!(CryptDeriveKey(hprov2, CALG_RC4, h_md5, (40 << 16) | 0x10, &mut h_rc4_nosalt), TRUE);
            assert_eq!(
                CryptDeriveKey(hprov2, CALG_RC4, h_md5, (40 << 16) | 0x04 | CRYPT_EXPORTABLE, &mut h_rc4_csalt),
                TRUE,
            );
            assert_eq!(CryptDeriveKey(hprov2, CALG_RC4, h_md5, (40 << 16) | 0x14, &mut h_rc4_bad), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);

            let mut salt_buf = [0xAAu8; 16];
            let mut salt_len = 16u32;
            assert_eq!(CryptGetKeyParam(h_rc4_def, KP_SALT, salt_buf.as_mut_ptr(), &mut salt_len, 0), TRUE);
            assert_eq!(salt_len, 11);
            assert_eq!(&salt_buf[..11], &[0u8; 11]);

            salt_len = 16;
            assert_eq!(CryptGetKeyParam(h_rc4_nosalt, KP_SALT, salt_buf.as_mut_ptr(), &mut salt_len, 0), TRUE);
            assert_eq!(salt_len, 0);

            salt_len = 16;
            assert_eq!(CryptGetKeyParam(h_rc4_csalt, KP_SALT, salt_buf.as_mut_ptr(), &mut salt_len, 0), TRUE);
            assert_eq!(salt_len, 11);
            assert_eq!(&salt_buf[..11], &md5_pw[5..16]);

            let mut ct_def = rc4_sample.to_vec();
            let mut ct_nosalt = rc4_sample.to_vec();
            let mut ct_csalt = rc4_sample.to_vec();
            let mut rlen = rc4_sample.len() as u32;
            assert_eq!(CryptEncrypt(h_rc4_def, 0, TRUE, 0, ct_def.as_mut_ptr(), &mut rlen, rlen), TRUE);
            assert_eq!(CryptEncrypt(h_rc4_nosalt, 0, TRUE, 0, ct_nosalt.as_mut_ptr(), &mut rlen, rlen), TRUE);
            assert_eq!(CryptEncrypt(h_rc4_csalt, 0, TRUE, 0, ct_csalt.as_mut_ptr(), &mut rlen, rlen), TRUE);

            let mut k_def = md5_pw[..5].to_vec();
            k_def.extend_from_slice(&[0u8; 11]);
            assert_eq!(ct_def, Rc4State::new(&k_def).apply(rc4_sample));
            assert_eq!(ct_nosalt, Rc4State::new(&md5_pw[..5]).apply(rc4_sample));
            assert_eq!(ct_csalt, Rc4State::new(&md5_pw[..16]).apply(rc4_sample));
            assert_ne!(ct_def, ct_nosalt);
            assert_ne!(ct_def, ct_csalt);
            assert_ne!(ct_nosalt, ct_csalt);

            // Export 5-byte key blob, re-import, apply KP_SALT -> decrypts salted ciphertext cleanly
            let mut rc4_blob = vec![0u8; 32];
            let mut rc4_blen = 32u32;
            assert_eq!(CryptExportKey(h_rc4_csalt, 0, PLAINTEXTKEYBLOB, 0, rc4_blob.as_mut_ptr(), &mut rc4_blen), TRUE);
            assert_eq!(rc4_blen, 17);
            let mut h_rc4_imp = 0usize;
            assert_eq!(CryptImportKey(hprov2, rc4_blob.as_ptr(), rc4_blen, 0, 0, &mut h_rc4_imp), TRUE);
            assert_eq!(CryptSetKeyParam(h_rc4_imp, KP_SALT, salt_buf.as_ptr(), 0), TRUE);
            let mut dec_csalt = ct_csalt.clone();
            let mut dlen_rc4 = dec_csalt.len() as u32;
            assert_eq!(CryptDecrypt(h_rc4_imp, 0, TRUE, 0, dec_csalt.as_mut_ptr(), &mut dlen_rc4), TRUE);
            assert_eq!(&dec_csalt[..dlen_rc4 as usize], rc4_sample);

            assert_eq!(CryptDestroyKey(h_rc4_imp), TRUE);
            assert_eq!(CryptDestroyKey(h_rc4_csalt), TRUE);
            assert_eq!(CryptDestroyKey(h_rc4_nosalt), TRUE);
            assert_eq!(CryptDestroyKey(h_rc4_def), TRUE);
            assert_eq!(CryptDestroyHash(h_md5), TRUE);

            // RC2 key generation rejects >1024-bit keys (NTE_BAD_FLAGS) and roundtrips 1024-bit export/import
            let mut h_rc2_bad = 0usize;
            assert_eq!(CryptGenKey(hprov2, CALG_RC2, (2048 << 16) | CRYPT_EXPORTABLE, &mut h_rc2_bad), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);
            let mut h_rc2_max = 0usize;
            assert_eq!(CryptGenKey(hprov2, CALG_RC2, (1024 << 16) | CRYPT_EXPORTABLE, &mut h_rc2_max), TRUE);
            let mut rc2_blob = vec![0u8; 160];
            let mut rc2_blen = 160u32;
            assert_eq!(CryptExportKey(h_rc2_max, 0, PLAINTEXTKEYBLOB, 0, rc2_blob.as_mut_ptr(), &mut rc2_blen), TRUE);
            assert_eq!(rc2_blen, 12 + 128);
            let mut h_rc2_imp = 0usize;
            assert_eq!(CryptImportKey(hprov2, rc2_blob.as_ptr(), rc2_blen, 0, 0, &mut h_rc2_imp), TRUE);
            assert_eq!(CryptDestroyKey(h_rc2_imp), TRUE);
            assert_eq!(CryptDestroyKey(h_rc2_max), TRUE);

            // 6. Real Windows PUBLICKEYBLOB + little-endian CAPI signature interoperability vector
            // (1024-bit OpenSSL key & SHA-256 PKCS#1 v1.5 signature over "aw2 license test",
            //  converted to little-endian Windows CAPI format)
            let mut n_le = hex("CAA2D2172A1AE3E2C6EFB357E25B0C80B4CC77044032EA5AA7C8369F0C7F9786751D7FE853A0FA801EBB4CF3FBC861138952CFD50D1DFC8E5BF91E98DB4D72B369B8A0C0D4E1FC67B89F223152C9DF04049633CE988BE3050BCF92A606B0E65A2DD12E951EC0D4D4A3B1F1732255CFD81FD08164780F02A9288F6998F913A7D1");
            n_le.reverse();
            let mut win_pub_blob = Vec::with_capacity(20 + 128);
            win_pub_blob.push(PUBLICKEYBLOB as u8);
            win_pub_blob.push(CUR_BLOB_VERSION);
            win_pub_blob.extend_from_slice(&0u16.to_le_bytes());
            win_pub_blob.extend_from_slice(&CALG_RSA_SIGN.to_le_bytes());
            win_pub_blob.extend_from_slice(b"RSA1");
            win_pub_blob.extend_from_slice(&1024u32.to_le_bytes());
            win_pub_blob.extend_from_slice(&65537u32.to_le_bytes());
            win_pub_blob.extend_from_slice(&n_le);

            let mut sig_le = hex("c454e628bf702ee02de25cee7d12c50a459b587bbd50e52246fdb5ad8d4c153437fa8283cbf396dd567c1e6d5c741010f08c87d4fbd895b335e1abf882675a6a8089f1d1508583491f858399a1834536a53094208f5d6cb2e0f8a36d51a56b41e6d20a75e84e4e62cfb5020a3b41532997b7abc208275677c31e5fc3aadac2b9");
            sig_le.reverse();

            let mut h_win_pub = 0usize;
            assert_eq!(CryptImportKey(hprov2, win_pub_blob.as_ptr(), win_pub_blob.len() as u32, 0, 0, &mut h_win_pub), TRUE);
            let mut h_win_hash = 0usize;
            assert_eq!(CryptCreateHash(hprov2, CALG_SHA_256, 0, 0, &mut h_win_hash), TRUE);
            assert_eq!(CryptHashData(h_win_hash, b"aw2 license test".as_ptr(), 16, 0), TRUE);
            assert_eq!(CryptVerifySignatureW(h_win_hash, sig_le.as_ptr(), sig_le.len() as u32, h_win_pub, std::ptr::null(), 0), TRUE);

            assert_eq!(CryptDestroyHash(h_win_hash), TRUE);
            assert_eq!(CryptDestroyKey(h_win_pub), TRUE);
            assert_eq!(CryptDestroyKey(h_aes_unwrapped), TRUE);
            assert_eq!(CryptDestroyKey(h_aes), TRUE);
            assert_eq!(CryptDestroyKey(h_keyx_imp), TRUE);
            assert_eq!(CryptDestroyKey(h_pub), TRUE);
            assert_eq!(CryptDestroyHash(h_hash), TRUE);
            assert_eq!(CryptDestroyKey(h_sign), TRUE);
            assert_eq!(CryptDestroyKey(h_keyx), TRUE);
            assert_eq!(CryptReleaseContext(hprov2, 0), TRUE);
            assert_eq!(CryptReleaseContext(hprov, 0), TRUE);
            assert_eq!(CryptAcquireContextW(&mut hprov, cname.as_ptr(), std::ptr::null(), 24, CRYPT_DELETEKEYSET), TRUE);

            // 7. Persisted container survives simulated restart + preserves non-exportable policy
            let persist_name = crate::strings::to_wide_z("PortFactoryPersistedNoExport");
            let mut hp = 0usize;
            assert_eq!(CryptAcquireContextW(&mut hp, persist_name.as_ptr(), std::ptr::null(), 24, CRYPT_NEWKEYSET), TRUE);
            let mut hk_noexp = 0usize;
            // Generate WITHOUT CRYPT_EXPORTABLE
            assert_eq!(CryptGenKey(hp, AT_KEYEXCHANGE, 2048 << 16, &mut hk_noexp), TRUE);
            let mut ct = vec![0u8; 256];
            let secret_msg = b"survives restart";
            ct[..secret_msg.len()].copy_from_slice(secret_msg);
            let mut ct_len = secret_msg.len() as u32;
            assert_eq!(CryptEncrypt(hk_noexp, 0, TRUE, 0, ct.as_mut_ptr(), &mut ct_len, 256), TRUE);
            assert_eq!(CryptDestroyKey(hk_noexp), TRUE);
            assert_eq!(CryptReleaseContext(hp, 0), TRUE);

            // Verify provider-encrypted container store and secret live in host-private .capi-keystore
            // (0700 dir, 0600 files), outside guest mounts, and are NOT decryptable via guest CryptUnprotectData.
            {
                use std::os::unix::fs::PermissionsExt;
                let store_p = capi_store_path(false);
                let secret_p = capi_secret_path(false);
                let ks_dir = crate::path::capi_keystore_dir();
                assert_eq!(std::fs::metadata(&ks_dir).unwrap().permissions().mode() & 0o777, 0o700);
                assert_eq!(std::fs::metadata(&store_p).expect("persisted CAPI store must exist").permissions().mode() & 0o777, 0o600);
                assert_eq!(std::fs::metadata(&secret_p).expect("CAPI provider secret must exist").permissions().mode() & 0o777, 0o600);
                assert!(!store_p.to_string_lossy().contains("AppData"));
                assert!(!store_p.to_string_lossy().contains("ProgramData"));

                // Even if a drive letter mounts the translator root, guest VFS path resolution must refuse host-private keystore paths
                assert!(crate::path::is_host_private_keystore_path(&store_p));
                assert!(crate::path::is_host_private_keystore_path(&secret_p));
                crate::path::add_mount("K:\\", &tmp_root);
                let store_name = store_p.file_name().unwrap().to_string_lossy();
                let secret_name = secret_p.file_name().unwrap().to_string_lossy();
                assert!(crate::path::to_host(&format!("K:\\.capi-keystore\\{store_name}")).is_none(), "guest VFS must not resolve CAPI store");
                assert!(crate::path::to_host(&format!("K:\\.capi-keystore\\{secret_name}")).is_none(), "guest VFS must not resolve CAPI secret");
                assert!(crate::path::to_host("K:\\AppData").is_some(), "sibling guest mounts still resolve");

                // Even if given the raw ciphertext bytes, guest-callable CryptUnprotectData must reject them
                let enc_bytes = std::fs::read(&store_p).unwrap();
                assert!(crate::misc::crypt32::dpapi_unprotect_bytes(b"", &enc_bytes).is_none());
                assert!(crate::misc::crypt32::dpapi_unprotect_bytes(b"advapi32-capi-containers-v1", &enc_bytes).is_none());
            }

            // Machine keyset delete with the same container name MUST NOT touch the user container
            assert_eq!(
                CryptAcquireContextW(
                    &mut hp,
                    persist_name.as_ptr(),
                    std::ptr::null(),
                    24,
                    CRYPT_MACHINE_KEYSET | CRYPT_DELETEKEYSET,
                ),
                FALSE,
            );
            assert_eq!(crate::teb::last_error(), NTE_BAD_KEYSET);

            // Machine container with the same name & provider type is isolated from the user container
            let mut hp_mach = 0usize;
            assert_eq!(
                CryptAcquireContextW(
                    &mut hp_mach,
                    persist_name.as_ptr(),
                    std::ptr::null(),
                    24,
                    CRYPT_MACHINE_KEYSET | CRYPT_NEWKEYSET,
                ),
                TRUE,
            );
            let mut ks_type = 0u32;
            let mut ks_len = 4u32;
            assert_eq!(
                CryptGetProvParam(hp_mach, PP_KEYSET_TYPE, &mut ks_type as *mut u32 as *mut u8, &mut ks_len, 0),
                TRUE,
            );
            assert_eq!(ks_type, CRYPT_MACHINE_KEYSET);
            let mut hk_mach = 0usize;
            assert_eq!(CryptGenKey(hp_mach, AT_KEYEXCHANGE, 2048 << 16, &mut hk_mach), TRUE);
            let mut mach_ct = vec![0u8; 256];
            let mach_msg = b"machine scope key";
            mach_ct[..mach_msg.len()].copy_from_slice(mach_msg);
            let mut mach_ct_len = mach_msg.len() as u32;
            assert_eq!(CryptEncrypt(hk_mach, 0, TRUE, 0, mach_ct.as_mut_ptr(), &mut mach_ct_len, 256), TRUE);
            assert_eq!(CryptDestroyKey(hk_mach), TRUE);
            assert_eq!(CryptReleaseContext(hp_mach, 0), TRUE);
            {
                use std::os::unix::fs::PermissionsExt;
                let mach_store_p = capi_store_path(true);
                let meta = std::fs::metadata(&mach_store_p).expect("persisted machine CAPI store must exist");
                assert_eq!(meta.permissions().mode() & 0o777, 0o600);
            }

            // Simulate process restart by clearing in-memory container cache
            capi_containers().lock().unwrap().clear();

            // Reload machine container -> decrypts machine ciphertext, then delete machine container
            assert_eq!(
                CryptAcquireContextW(&mut hp_mach, persist_name.as_ptr(), std::ptr::null(), 24, CRYPT_MACHINE_KEYSET),
                TRUE,
            );
            let mut hk_mach_reloaded = 0usize;
            assert_eq!(CryptGetUserKey(hp_mach, AT_KEYEXCHANGE, &mut hk_mach_reloaded), TRUE);
            assert_eq!(CryptDecrypt(hk_mach_reloaded, 0, TRUE, 0, mach_ct.as_mut_ptr(), &mut mach_ct_len), TRUE);
            assert_eq!(&mach_ct[..mach_ct_len as usize], mach_msg);
            assert_eq!(CryptDestroyKey(hk_mach_reloaded), TRUE);
            assert_eq!(CryptReleaseContext(hp_mach, 0), TRUE);
            assert_eq!(
                CryptAcquireContextW(
                    &mut hp_mach,
                    persist_name.as_ptr(),
                    std::ptr::null(),
                    24,
                    CRYPT_MACHINE_KEYSET | CRYPT_DELETEKEYSET,
                ),
                TRUE,
            );

            // User container MUST survive machine container creation and deletion intact
            assert_eq!(CryptAcquireContextW(&mut hp, persist_name.as_ptr(), std::ptr::null(), 24, 0), TRUE);
            ks_len = 4;
            assert_eq!(CryptGetProvParam(hp, PP_KEYSET_TYPE, &mut ks_type as *mut u32 as *mut u8, &mut ks_len, 0), TRUE);
            assert_eq!(ks_type, 0);
            let mut hk_reloaded = 0usize;
            assert_eq!(CryptGetUserKey(hp, AT_KEYEXCHANGE, &mut hk_reloaded), TRUE);

            // Exportability policy MUST be preserved: PRIVATEKEYBLOB rejected, PUBLICKEYBLOB allowed
            let mut pl = 0u32;
            assert_eq!(CryptExportKey(hk_reloaded, 0, PRIVATEKEYBLOB, 0, std::ptr::null_mut(), &mut pl), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_KEY_STATE);
            assert_eq!(CryptExportKey(hk_reloaded, 0, PUBLICKEYBLOB, 0, std::ptr::null_mut(), &mut pl), TRUE);

            // Decrypt ciphertext encrypted before the simulated restart
            assert_eq!(CryptDecrypt(hk_reloaded, 0, TRUE, 0, ct.as_mut_ptr(), &mut ct_len), TRUE);
            assert_eq!(&ct[..ct_len as usize], secret_msg);

            // Incremental CryptHashData + CryptDuplicateHash diverges cleanly without full-input buffering
            let mut hh1 = 0usize;
            let mut hh2 = 0usize;
            assert_eq!(CryptCreateHash(hp, CALG_SHA_256, 0, 0, &mut hh1), TRUE);
            assert_eq!(CryptHashData(hh1, b"ab".as_ptr(), 2, 0), TRUE);
            assert_eq!(CryptDuplicateHash(hh1, std::ptr::null(), 0, &mut hh2), TRUE);
            assert_eq!(CryptHashData(hh1, b"c".as_ptr(), 1, 0), TRUE);
            assert_eq!(CryptHashData(hh2, b"d".as_ptr(), 1, 0), TRUE);
            let mut d1 = [0u8; 32];
            let mut d2 = [0u8; 32];
            let mut dl = 32u32;
            assert_eq!(CryptGetHashParam(hh1, HP_HASHVAL, d1.as_mut_ptr(), &mut dl, 0), TRUE);
            assert_eq!(CryptGetHashParam(hh2, HP_HASHVAL, d2.as_mut_ptr(), &mut dl, 0), TRUE);
            assert_eq!(d1.as_slice(), BcDigest::Sha256.hash(b"abc").as_slice());
            assert_eq!(d2.as_slice(), BcDigest::Sha256.hash(b"abd").as_slice());
            assert_eq!(CryptDestroyHash(hh1), TRUE);
            assert_eq!(CryptDestroyHash(hh2), TRUE);

            assert_eq!(CryptDestroyKey(hk_reloaded), TRUE);
            assert_eq!(CryptReleaseContext(hp, 0), TRUE);
            assert_eq!(CryptAcquireContextW(&mut hp, persist_name.as_ptr(), std::ptr::null(), 24, CRYPT_DELETEKEYSET), TRUE);

            // 8. Distinct CSP names of the same provider type MUST NOT alias or delete each other's containers
            let csp_base = crate::strings::to_wide_z("Microsoft Base Cryptographic Provider v1.0");
            let csp_enh = crate::strings::to_wide_z("Microsoft Enhanced Cryptographic Provider v1.0");
            let shared_cname = crate::strings::to_wide_z("PortFactorySharedContainer");
            let mut hp_base = 0usize;
            let mut hp_enh = 0usize;
            assert_eq!(CryptAcquireContextW(&mut hp_base, shared_cname.as_ptr(), csp_base.as_ptr(), 1, CRYPT_NEWKEYSET), TRUE);
            let mut hk_base = 0usize;
            assert_eq!(CryptGenKey(hp_base, AT_KEYEXCHANGE, 2048 << 16, &mut hk_base), TRUE);
            let mut base_ct = vec![0u8; 256];
            let base_msg = b"base csp key";
            base_ct[..base_msg.len()].copy_from_slice(base_msg);
            let mut base_ct_len = base_msg.len() as u32;
            assert_eq!(CryptEncrypt(hk_base, 0, TRUE, 0, base_ct.as_mut_ptr(), &mut base_ct_len, 256), TRUE);
            assert_eq!(CryptDestroyKey(hk_base), TRUE);
            assert_eq!(CryptReleaseContext(hp_base, 0), TRUE);

            // Deleting the same container name under Enhanced CSP MUST fail and leave Base CSP untouched
            assert_eq!(CryptAcquireContextW(&mut hp_enh, shared_cname.as_ptr(), csp_enh.as_ptr(), 1, CRYPT_DELETEKEYSET), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_KEYSET);
            // Creating the same container name under Enhanced CSP succeeds independently
            assert_eq!(CryptAcquireContextW(&mut hp_enh, shared_cname.as_ptr(), csp_enh.as_ptr(), 1, CRYPT_NEWKEYSET), TRUE);
            let mut hk_enh = 0usize;
            assert_eq!(CryptGenKey(hp_enh, AT_KEYEXCHANGE, 2048 << 16, &mut hk_enh), TRUE);
            assert_eq!(CryptDestroyKey(hk_enh), TRUE);
            assert_eq!(CryptReleaseContext(hp_enh, 0), TRUE);
            // Delete Enhanced CSP container and simulate restart -> Base CSP container and key still intact
            assert_eq!(CryptAcquireContextW(&mut hp_enh, shared_cname.as_ptr(), csp_enh.as_ptr(), 1, CRYPT_DELETEKEYSET), TRUE);
            capi_containers().lock().unwrap().clear();
            assert_eq!(CryptAcquireContextW(&mut hp_base, shared_cname.as_ptr(), csp_base.as_ptr(), 1, 0), TRUE);
            let mut hk_base_reloaded = 0usize;
            assert_eq!(CryptGetUserKey(hp_base, AT_KEYEXCHANGE, &mut hk_base_reloaded), TRUE);
            assert_eq!(CryptDecrypt(hk_base_reloaded, 0, TRUE, 0, base_ct.as_mut_ptr(), &mut base_ct_len), TRUE);
            assert_eq!(&base_ct[..base_ct_len as usize], base_msg);
            assert_eq!(CryptDestroyKey(hk_base_reloaded), TRUE);

            // Base CSP defaults RC2/RC4 to 40 bits (with 11-byte zero salt), whereas Enhanced defaults to 128 bits
            let mut h_base_rc2 = 0usize;
            assert_eq!(CryptGenKey(hp_base, CALG_RC2, 0, &mut h_base_rc2), TRUE);
            let mut kbits = 0u32;
            let mut kblen = 4u32;
            assert_eq!(CryptGetKeyParam(h_base_rc2, KP_KEYLEN, &mut kbits as *mut u32 as *mut u8, &mut kblen, 0), TRUE);
            assert_eq!(kbits, 40);
            assert_eq!(CryptDestroyKey(h_base_rc2), TRUE);

            let mut h_base_md5 = 0usize;
            assert_eq!(CryptCreateHash(hp_base, CALG_MD5, 0, 0, &mut h_base_md5), TRUE);
            assert_eq!(CryptHashData(h_base_md5, b"password".as_ptr(), 8, 0), TRUE);
            let mut h_base_rc4 = 0usize;
            assert_eq!(CryptDeriveKey(hp_base, CALG_RC4, h_base_md5, 0, &mut h_base_rc4), TRUE);
            kblen = 4;
            assert_eq!(CryptGetKeyParam(h_base_rc4, KP_KEYLEN, &mut kbits as *mut u32 as *mut u8, &mut kblen, 0), TRUE);
            assert_eq!(kbits, 40);
            let mut base_salt = [0xAAu8; 16];
            let mut base_slen = 16u32;
            assert_eq!(CryptGetKeyParam(h_base_rc4, KP_SALT, base_salt.as_mut_ptr(), &mut base_slen, 0), TRUE);
            assert_eq!(base_slen, 11);
            assert_eq!(&base_salt[..11], &[0u8; 11]);
            assert_eq!(CryptDestroyKey(h_base_rc4), TRUE);
            assert_eq!(CryptDestroyHash(h_base_md5), TRUE);

            let mut hp_enh_v = 0usize;
            assert_eq!(CryptAcquireContextW(&mut hp_enh_v, std::ptr::null(), csp_enh.as_ptr(), 1, CRYPT_VERIFYCONTEXT), TRUE);
            let mut h_enh_rc4_gen = 0usize;
            assert_eq!(CryptGenKey(hp_enh_v, CALG_RC4, 0, &mut h_enh_rc4_gen), TRUE);
            kblen = 4;
            assert_eq!(CryptGetKeyParam(h_enh_rc4_gen, KP_KEYLEN, &mut kbits as *mut u32 as *mut u8, &mut kblen, 0), TRUE);
            assert_eq!(kbits, 128);
            assert_eq!(CryptDestroyKey(h_enh_rc4_gen), TRUE);

            // Enhanced CSP defaults RC2 effective key length to 40 bits (backward compatibility) even for 128-bit keys
            let mut h_enh_rc2_gen = 0usize;
            assert_eq!(CryptGenKey(hp_enh_v, CALG_RC2, 0, &mut h_enh_rc2_gen), TRUE);
            kblen = 4;
            assert_eq!(CryptGetKeyParam(h_enh_rc2_gen, KP_KEYLEN, &mut kbits as *mut u32 as *mut u8, &mut kblen, 0), TRUE);
            assert_eq!(kbits, 128);
            let mut eff_bits = 0u32;
            let mut eblen = 4u32;
            assert_eq!(
                CryptGetKeyParam(h_enh_rc2_gen, KP_EFFECTIVE_KEYLEN, &mut eff_bits as *mut u32 as *mut u8, &mut eblen, 0),
                TRUE,
            );
            assert_eq!(eff_bits, 40);
            assert_eq!(CryptDestroyKey(h_enh_rc2_gen), TRUE);

            // Importing a 128-bit RC2 key into Enhanced CSP also defaults KP_EFFECTIVE_KEYLEN to 40,
            // while Strong CSP defaults KP_EFFECTIVE_KEYLEN to 128, producing distinct ciphertext until raised.
            let mut rc2_pt_blob = Vec::with_capacity(28);
            rc2_pt_blob.extend_from_slice(&[PLAINTEXTKEYBLOB as u8, CUR_BLOB_VERSION, 0, 0]);
            rc2_pt_blob.extend_from_slice(&CALG_RC2.to_le_bytes());
            rc2_pt_blob.extend_from_slice(&16u32.to_le_bytes());
            rc2_pt_blob.extend_from_slice(&[0x11u8; 16]);
            let mut h_enh_rc2_imp = 0usize;
            assert_eq!(
                CryptImportKey(hp_enh_v, rc2_pt_blob.as_ptr(), rc2_pt_blob.len() as u32, 0, 0, &mut h_enh_rc2_imp),
                TRUE,
            );
            eblen = 4;
            assert_eq!(
                CryptGetKeyParam(h_enh_rc2_imp, KP_EFFECTIVE_KEYLEN, &mut eff_bits as *mut u32 as *mut u8, &mut eblen, 0),
                TRUE,
            );
            assert_eq!(eff_bits, 40);
            let mut enh_ct = [0u8; 16];
            enh_ct[..8].copy_from_slice(b"12345678");
            let mut enh_ct_len = 8u32;
            assert_eq!(CryptEncrypt(h_enh_rc2_imp, 0, TRUE, 0, enh_ct.as_mut_ptr(), &mut enh_ct_len, 16), TRUE);

            let mut hp_strong_v = 0usize;
            assert_eq!(CryptAcquireContextW(&mut hp_strong_v, std::ptr::null(), std::ptr::null(), 1, CRYPT_VERIFYCONTEXT), TRUE);
            let mut h_strong_rc2_imp = 0usize;
            assert_eq!(
                CryptImportKey(hp_strong_v, rc2_pt_blob.as_ptr(), rc2_pt_blob.len() as u32, 0, 0, &mut h_strong_rc2_imp),
                TRUE,
            );
            eblen = 4;
            assert_eq!(
                CryptGetKeyParam(h_strong_rc2_imp, KP_EFFECTIVE_KEYLEN, &mut eff_bits as *mut u32 as *mut u8, &mut eblen, 0),
                TRUE,
            );
            assert_eq!(eff_bits, 128);
            let mut strong_ct = [0u8; 16];
            strong_ct[..8].copy_from_slice(b"12345678");
            let mut strong_ct_len = 8u32;
            assert_eq!(CryptEncrypt(h_strong_rc2_imp, 0, TRUE, 0, strong_ct.as_mut_ptr(), &mut strong_ct_len, 16), TRUE);
            assert_ne!(&enh_ct[..enh_ct_len as usize], &strong_ct[..strong_ct_len as usize]);

            let eff_128 = 128u32;
            assert_eq!(CryptSetKeyParam(h_enh_rc2_imp, KP_EFFECTIVE_KEYLEN, &eff_128 as *const u32 as *const u8, 0), TRUE);
            let mut enh_ct_128 = [0u8; 16];
            enh_ct_128[..8].copy_from_slice(b"12345678");
            let mut enh_ct_128_len = 8u32;
            assert_eq!(CryptEncrypt(h_enh_rc2_imp, 0, TRUE, 0, enh_ct_128.as_mut_ptr(), &mut enh_ct_128_len, 16), TRUE);
            assert_eq!(&enh_ct_128[..enh_ct_128_len as usize], &strong_ct[..strong_ct_len as usize]);

            assert_eq!(CryptDestroyKey(h_strong_rc2_imp), TRUE);
            assert_eq!(CryptReleaseContext(hp_strong_v, 0), TRUE);
            assert_eq!(CryptDestroyKey(h_enh_rc2_imp), TRUE);
            assert_eq!(CryptReleaseContext(hp_enh_v, 0), TRUE);

            assert_eq!(CryptReleaseContext(hp_base, 0), TRUE);
            assert_eq!(CryptAcquireContextW(&mut hp_base, shared_cname.as_ptr(), csp_base.as_ptr(), 1, CRYPT_DELETEKEYSET), TRUE);

            match prev_home {
                Some(v) => std::env::set_var("TRANSLATOR_HOME", v),
                None => std::env::remove_var("TRANSLATOR_HOME"),
            }
            match prev_drive {
                Some(v) => std::env::set_var("AW2_DRIVE_C", v),
                None => std::env::remove_var("AW2_DRIVE_C"),
            }
            let _ = std::fs::remove_dir_all(&tmp_root);
        }
    }

    #[test]
    fn build_explicit_access_and_security_descriptor_w() {
        unsafe {
            let mut trustee = crate::strings::to_wide_z("EVERYONE");
            let mut ea = [0xAAu8; 48];
            BuildExplicitAccessWithNameW(ea.as_mut_ptr(), trustee.as_mut_ptr(), 0x1000_0000, 2, 0);
            assert_eq!(std::ptr::read_unaligned(ea.as_ptr() as *const u32), 0x1000_0000);
            assert_eq!(std::ptr::read_unaligned(ea.as_ptr().add(4) as *const u32), 2);
            assert_eq!(std::ptr::read_unaligned(ea.as_ptr().add(8) as *const u32), 0);
            assert_eq!(std::ptr::read_unaligned(ea.as_ptr().add(16) as *const usize), 0);
            assert_eq!(std::ptr::read_unaligned(ea.as_ptr().add(24) as *const u32), 0);
            assert_eq!(std::ptr::read_unaligned(ea.as_ptr().add(28) as *const u32), 1); // TRUSTEE_IS_NAME
            assert_eq!(std::ptr::read_unaligned(ea.as_ptr().add(32) as *const u32), 0); // TRUSTEE_IS_UNKNOWN
            assert_eq!(
                std::ptr::read_unaligned(ea.as_ptr().add(40) as *const LPWSTR),
                trustee.as_mut_ptr()
            );

            // Null output / inconsistent array counts fail with ERROR_INVALID_PARAMETER.
            let mut sd_size = 0u32;
            let mut sd_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                BuildSecurityDescriptorW(
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut sd_size,
                    &mut sd_ptr,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                BuildSecurityDescriptorW(
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    ea.as_ptr(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut sd_ptr,
                ),
                ERROR_INVALID_PARAMETER
            );

            // Valid call produces a real self-relative SD containing the requested DACL and ACE.
            assert_eq!(
                BuildSecurityDescriptorW(
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    ea.as_ptr(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut sd_size,
                    &mut sd_ptr,
                ),
                0
            );
            // 20-byte self-relative header + 8-byte ACL header + 20-byte ACCESS_ALLOWED_ACE (8 + 12-byte S-1-1-0).
            assert_eq!(sd_size, 48);
            assert!(!sd_ptr.is_null());
            let sd = sd_ptr as *const u8;
            assert_eq!(*sd, 1); // SECURITY_DESCRIPTOR_REVISION
            assert_eq!(std::ptr::read_unaligned(sd.add(2) as *const u16), SE_SELF_RELATIVE | SE_DACL_PRESENT);
            assert_eq!(std::ptr::read_unaligned(sd.add(4) as *const u32), 0); // no owner
            assert_eq!(std::ptr::read_unaligned(sd.add(8) as *const u32), 0); // no group
            assert_eq!(std::ptr::read_unaligned(sd.add(12) as *const u32), 0); // no SACL
            let dacl_off = std::ptr::read_unaligned(sd.add(16) as *const u32);
            assert_eq!(dacl_off, 20);
            let dacl = sd.add(dacl_off as usize);
            assert_eq!(*dacl, 2); // ACL_REVISION
            assert_eq!(std::ptr::read_unaligned(dacl.add(2) as *const u16), 28); // AclSize
            assert_eq!(std::ptr::read_unaligned(dacl.add(4) as *const u16), 1); // AceCount
            let ace = dacl.add(8);
            assert_eq!(*ace, ACCESS_ALLOWED_ACE_TYPE);
            assert_eq!(*ace.add(1), 0);
            assert_eq!(std::ptr::read_unaligned(ace.add(2) as *const u16), 20);
            assert_eq!(std::ptr::read_unaligned(ace.add(4) as *const u32), 0x1000_0000);
            let expected_world = build_sid(1, &[0]);
            assert_eq!(std::slice::from_raw_parts(ace.add(8), expected_world.len()), expected_world.as_slice());

            // Merge owner, group, deny DACL entry, and audit SACL entry onto p_old_sd (sd_ptr).
            let mut owner_name = crate::strings::to_wide_z("SYSTEM");
            let mut owner_trustee = [0u8; 32];
            std::ptr::write_unaligned(owner_trustee.as_mut_ptr().add(12) as *mut u32, TRUSTEE_IS_NAME);
            std::ptr::write_unaligned(owner_trustee.as_mut_ptr().add(24) as *mut LPWSTR, owner_name.as_mut_ptr());

            let group_sid = build_sid(5, &[32, 544]); // BUILTIN\Administrators
            let mut group_trustee = [0u8; 32];
            std::ptr::write_unaligned(group_trustee.as_mut_ptr().add(12) as *mut u32, TRUSTEE_IS_SID);
            std::ptr::write_unaligned(group_trustee.as_mut_ptr().add(24) as *mut *const u8, group_sid.as_ptr());

            let mut deny_name = crate::strings::to_wide_z("GUESTS");
            let mut deny_ea = [0u8; 48];
            BuildExplicitAccessWithNameW(deny_ea.as_mut_ptr(), deny_name.as_mut_ptr(), 0x0002_0000, DENY_ACCESS, 0x03);

            let mut audit_name = crate::strings::to_wide_z("AUTHENTICATED USERS");
            let mut audit_ea = [0u8; 48];
            BuildExplicitAccessWithNameW(audit_ea.as_mut_ptr(), audit_name.as_mut_ptr(), 0x0001_0000, SET_AUDIT_FAILURE, 0);

            let mut merged_size = 0u32;
            let mut merged_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                BuildSecurityDescriptorW(
                    owner_trustee.as_ptr(),
                    group_trustee.as_ptr(),
                    1,
                    deny_ea.as_ptr(),
                    1,
                    audit_ea.as_ptr(),
                    sd,
                    &mut merged_size,
                    &mut merged_ptr,
                ),
                0
            );
            assert!(!merged_ptr.is_null());
            let msd = merged_ptr as *const u8;
            let mctrl = std::ptr::read_unaligned(msd.add(2) as *const u16);
            assert_eq!(mctrl, SE_SELF_RELATIVE | SE_DACL_PRESENT | SE_SACL_PRESENT);
            let m_owner_off = std::ptr::read_unaligned(msd.add(4) as *const u32);
            let m_group_off = std::ptr::read_unaligned(msd.add(8) as *const u32);
            let m_sacl_off = std::ptr::read_unaligned(msd.add(12) as *const u32);
            let m_dacl_off = std::ptr::read_unaligned(msd.add(16) as *const u32);
            assert!(m_owner_off >= 20 && m_group_off > m_owner_off && m_sacl_off > m_group_off && m_dacl_off > m_sacl_off);
            assert_eq!(read_sid_bytes(msd.add(m_owner_off as usize)).unwrap(), build_sid(5, &[18]));
            assert_eq!(read_sid_bytes(msd.add(m_group_off as usize)).unwrap(), group_sid);

            let (merged_dacl_rev, merged_dacl) = parse_acl_bytes(msd.add(m_dacl_off as usize)).unwrap();
            assert_eq!(merged_dacl_rev, ACL_REVISION);
            assert_eq!(merged_dacl.len(), 2);
            assert_eq!(merged_dacl[0].ace_type, ACCESS_DENIED_ACE_TYPE);
            assert_eq!(merged_dacl[0].ace_flags, 0x03);
            assert_eq!(merged_dacl[0].mask, 0x0002_0000);
            assert_eq!(merged_dacl[0].sid, build_sid(5, &[32, 546]));
            assert_eq!(merged_dacl[1].ace_type, ACCESS_ALLOWED_ACE_TYPE);
            assert_eq!(merged_dacl[1].mask, 0x1000_0000);
            assert_eq!(merged_dacl[1].sid, expected_world);

            let (merged_sacl_rev, merged_sacl) = parse_acl_bytes(msd.add(m_sacl_off as usize)).unwrap();
            assert_eq!(merged_sacl_rev, ACL_REVISION);
            assert_eq!(merged_sacl.len(), 1);
            assert_eq!(merged_sacl[0].ace_type, SYSTEM_AUDIT_ACE_TYPE);
            assert_eq!(merged_sacl[0].ace_flags, FAILED_ACCESS_ACE_FLAG);
            assert_eq!(merged_sacl[0].mask, 0x0001_0000);
            assert_eq!(merged_sacl[0].sid, build_sid(5, &[11]));

            // Revision-4 (ACL_REVISION_DS) ACL with an object-specific ACE must preserve revision 4
            // and raw ACE bytes both on pure copy and when merging additional entries.
            let mut obj_ace_body = Vec::new();
            obj_ace_body.extend_from_slice(&0x0000_0100u32.to_le_bytes()); // Mask
            obj_ace_body.extend_from_slice(&0x0000_0001u32.to_le_bytes()); // Flags (ACE_OBJECT_TYPE_PRESENT)
            obj_ace_body.extend_from_slice(&[0x11u8; 16]); // ObjectType GUID
            obj_ace_body.extend_from_slice(&expected_world); // Sid
            let obj_ace_len = (4 + obj_ace_body.len()) as u16;
            let ds_acl_len = 8 + obj_ace_len;
            let mut ds_sd = vec![0u8; 20 + ds_acl_len as usize];
            ds_sd[0] = 1; // SECURITY_DESCRIPTOR_REVISION
            ds_sd[2..4].copy_from_slice(&(SE_SELF_RELATIVE | SE_DACL_PRESENT).to_le_bytes());
            ds_sd[16..20].copy_from_slice(&20u32.to_le_bytes()); // Dacl offset
            ds_sd[20] = ACL_REVISION_DS;
            ds_sd[22..24].copy_from_slice(&ds_acl_len.to_le_bytes());
            ds_sd[24..26].copy_from_slice(&1u16.to_le_bytes()); // AceCount
            ds_sd[28] = 5; // ACCESS_ALLOWED_OBJECT_ACE_TYPE
            ds_sd[29] = 0x02; // CONTAINER_INHERIT_ACE
            ds_sd[30..32].copy_from_slice(&obj_ace_len.to_le_bytes());
            ds_sd[32..32 + obj_ace_body.len()].copy_from_slice(&obj_ace_body);

            let mut ds_copy_size = 0u32;
            let mut ds_copy_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                BuildSecurityDescriptorW(
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    ds_sd.as_ptr(),
                    &mut ds_copy_size,
                    &mut ds_copy_ptr,
                ),
                0
            );
            let ds_copy = ds_copy_ptr as *const u8;
            let ds_dacl_off = std::ptr::read_unaligned(ds_copy.add(16) as *const u32) as usize;
            let (ds_rev, ds_aces) = parse_acl_bytes(ds_copy.add(ds_dacl_off)).unwrap();
            assert_eq!(ds_rev, ACL_REVISION_DS);
            assert_eq!(ds_aces.len(), 1);
            assert_eq!(ds_aces[0].ace_type, 5);
            assert_eq!(ds_aces[0].ace_flags, 0x02);
            assert_eq!(ds_aces[0].raw_body.as_deref(), Some(obj_ace_body.as_slice()));

            // Adding a standard GRANT_ACCESS entry to the revision-4 DACL must keep ACL_REVISION_DS.
            let mut ds_merged_size = 0u32;
            let mut ds_merged_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                BuildSecurityDescriptorW(
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    deny_ea.as_ptr(),
                    0,
                    std::ptr::null(),
                    ds_sd.as_ptr(),
                    &mut ds_merged_size,
                    &mut ds_merged_ptr,
                ),
                0
            );
            let ds_merged = ds_merged_ptr as *const u8;
            let ds_m_off = std::ptr::read_unaligned(ds_merged.add(16) as *const u32) as usize;
            let (ds_m_rev, ds_m_aces) = parse_acl_bytes(ds_merged.add(ds_m_off)).unwrap();
            assert_eq!(ds_m_rev, ACL_REVISION_DS);
            assert_eq!(ds_m_aces.len(), 2);
            assert_eq!(ds_m_aces[0].ace_type, ACCESS_DENIED_ACE_TYPE);
            assert_eq!(ds_m_aces[1].ace_type, 5);
            assert_eq!(ds_m_aces[1].raw_body.as_deref(), Some(obj_ace_body.as_slice()));
            assert!(crate::kernel32::memory::LocalFree(ds_copy_ptr).is_null());
            assert!(crate::kernel32::memory::LocalFree(ds_merged_ptr).is_null());

            // Canonical DACL order: GRANT_ACCESS and SET_ACCESS must insert new explicit allow ACEs
            // after explicit denies but BEFORE existing explicit allows and inherited deny/allow ACEs.
            let admins_sid = build_sid(5, &[32, 544]);
            let inh_dacl = serialize_acl(
                ACL_REVISION,
                &[
                    ParsedAce {
                        ace_type: ACCESS_ALLOWED_ACE_TYPE,
                        ace_flags: 0,
                        mask: 0x000F_0000,
                        sid: admins_sid.clone(),
                        raw_body: None,
                    },
                    ParsedAce {
                        ace_type: ACCESS_DENIED_ACE_TYPE,
                        ace_flags: INHERITED_ACE,
                        mask: 0x1000_0000,
                        sid: expected_world.clone(),
                        raw_body: None,
                    },
                ],
            )
            .unwrap();
            let mut inh_sd = vec![0u8; 20 + inh_dacl.len()];
            inh_sd[0] = 1;
            inh_sd[2..4].copy_from_slice(&(SE_SELF_RELATIVE | SE_DACL_PRESENT).to_le_bytes());
            inh_sd[16..20].copy_from_slice(&20u32.to_le_bytes());
            inh_sd[20..].copy_from_slice(&inh_dacl);

            for (mode, label) in [(GRANT_ACCESS, "GRANT_ACCESS"), (SET_ACCESS, "SET_ACCESS")] {
                let mut grant_ea = [0u8; 48];
                let mut w_name = crate::strings::to_wide_z("EVERYONE");
                BuildExplicitAccessWithNameW(grant_ea.as_mut_ptr(), w_name.as_mut_ptr(), 0x1000_0000, mode, 0);
                let mut out_sz = 0u32;
                let mut out_ptr: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    BuildSecurityDescriptorW(
                        std::ptr::null(),
                        std::ptr::null(),
                        1,
                        grant_ea.as_ptr(),
                        0,
                        std::ptr::null(),
                        inh_sd.as_ptr(),
                        &mut out_sz,
                        &mut out_ptr,
                    ),
                    0,
                    "{label} should succeed"
                );
                let out_sd = out_ptr as *const u8;
                let off = std::ptr::read_unaligned(out_sd.add(16) as *const u32) as usize;
                let (_, aces) = parse_acl_bytes(out_sd.add(off)).unwrap();
                assert_eq!(aces.len(), 3, "{label} must keep explicit + inherited entries");
                // New explicit allow for Everyone must precede both existing explicit allow and inherited deny.
                assert_eq!(aces[0].ace_type, ACCESS_ALLOWED_ACE_TYPE);
                assert_eq!(aces[0].ace_flags & INHERITED_ACE, 0);
                assert_eq!(aces[0].sid, expected_world);
                assert_eq!(aces[1].ace_type, ACCESS_ALLOWED_ACE_TYPE);
                assert_eq!(aces[1].sid, admins_sid);
                assert_eq!(aces[2].ace_type, ACCESS_DENIED_ACE_TYPE);
                assert_eq!(aces[2].ace_flags, INHERITED_ACE);
                assert_eq!(aces[2].sid, expected_world);
                assert!(crate::kernel32::memory::LocalFree(out_ptr).is_null());
            }

            // Empty request (no owner/group/access/audit/old_sd) must NOT falsely set SE_DACL_PRESENT.
            let mut empty_size = 0u32;
            let mut empty_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                BuildSecurityDescriptorW(
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut empty_size,
                    &mut empty_ptr,
                ),
                0
            );
            assert_eq!(empty_size, 20);
            assert_eq!(std::ptr::read_unaligned((empty_ptr as *const u8).add(2) as *const u16), SE_SELF_RELATIVE);

            // Unknown trustee account name fails honestly with ERROR_NONE_MAPPED.
            let mut bad_name = crate::strings::to_wide_z("NONEXISTENT_ACCOUNT_XYZ");
            let mut bad_ea = [0u8; 48];
            BuildExplicitAccessWithNameW(bad_ea.as_mut_ptr(), bad_name.as_mut_ptr(), 1, GRANT_ACCESS, 0);
            let mut bad_size = 0u32;
            let mut bad_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                BuildSecurityDescriptorW(
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    bad_ea.as_ptr(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut bad_size,
                    &mut bad_ptr,
                ),
                ERROR_NONE_MAPPED
            );

            assert!(crate::kernel32::memory::LocalFree(sd_ptr).is_null());
            assert!(crate::kernel32::memory::LocalFree(merged_ptr).is_null());
            assert!(crate::kernel32::memory::LocalFree(empty_ptr).is_null());
        }
    }

    #[test]
    fn acl_reader_bounds_aces_before_reading_sid_and_keeps_revision() {
        unsafe {
            let mut buf = [0u8; 25];
            let acl = &mut buf[1..];
            acl[0] = 3;
            acl[2] = 24;
            acl[4] = 1;
            acl[10] = 16;
            acl[16] = 1;
            let (rev, entries) = parse_acl_bytes(acl.as_ptr()).unwrap();
            assert_eq!(rev, 3);
            assert_eq!(serialize_acl(rev, &entries).unwrap(), acl);
            acl[17] = 15; // No space for any SID subauthorities.
            assert_eq!(parse_acl_bytes(acl.as_ptr()), Err(ERROR_INVALID_SECURITY_DESCR));
            acl[17] = 0;
            acl[4] = 5; // Even five ACE_HEADERs cannot fit.
            assert_eq!(parse_acl_bytes(acl.as_ptr()), Err(ERROR_INVALID_SECURITY_DESCR));
        }
    }

    #[test]
    fn etw_event_enabled_and_write_ex() {
        unsafe {
            assert!(crate::lookup("api-ms-win-eventing-provider-l1-1-0.dll", "EventEnabled").is_some());
            assert!(crate::lookup("api-ms-win-eventing-provider-l1-1-0.dll", "EventWriteEx").is_some());
            let mut reg: u64 = 0;
            let guid = [0u8; 16];
            assert_eq!(EventRegister(guid.as_ptr(), std::ptr::null(), std::ptr::null_mut(), &mut reg), ERROR_SUCCESS);
            assert_ne!(reg, 0);
            let desc = [0u8; 16];
            assert_eq!(EventEnabled(reg, desc.as_ptr() as *const c_void), 0);
            assert_eq!(EventEnabled(0, std::ptr::null()), 0);
            assert_eq!(
                EventWriteEx(reg, desc.as_ptr() as *const c_void, 0, 0, std::ptr::null(), std::ptr::null(), 0, std::ptr::null()),
                ERROR_SUCCESS
            );
            assert_eq!(
                EventWriteEx(0, desc.as_ptr() as *const c_void, 0, 0, std::ptr::null(), std::ptr::null(), 0, std::ptr::null()),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                EventWriteEx(reg, std::ptr::null(), 0, 0, std::ptr::null(), std::ptr::null(), 0, std::ptr::null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                EventWriteEx(reg, desc.as_ptr() as *const c_void, 0, 0, std::ptr::null(), std::ptr::null(), 1, std::ptr::null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(EventUnregister(reg), ERROR_SUCCESS);
        }
    }

    #[test]
    fn impersonate_named_pipe_client_validates_pipe_state() {
        unsafe {
            assert!(crate::lookup("advapi32.dll", "ImpersonateNamedPipeClient").is_some());
            assert_eq!(ImpersonateNamedPipeClient(std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);

            // Real anonymous pipe pair installs an impersonation token visible via OpenThreadToken
            // and cleared cleanly by RevertToSelf.
            let mut tok: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenThreadToken(handles::CURRENT_THREAD, 0x0008, TRUE, &mut tok), FALSE);
            assert_eq!(crate::teb::last_error(), 1008); // ERROR_NO_TOKEN
            assert!(tok.is_null());

            let mut r: HANDLE = std::ptr::null_mut();
            let mut w: HANDLE = std::ptr::null_mut();
            assert_eq!(
                crate::kernel32::file::CreatePipe(&mut r, &mut w, std::ptr::null_mut(), 0),
                TRUE
            );
            assert_eq!(ImpersonateNamedPipeClient(r), TRUE);
            assert_eq!(OpenThreadToken(handles::CURRENT_THREAD, 0x0008, TRUE, &mut tok), TRUE);
            assert!(!tok.is_null());
            let mut tok_type = 0u32;
            let mut imp_lvl = 0u32;
            let mut ret_len = 0u32;
            assert_eq!(
                GetTokenInformation(tok, 8, &mut tok_type as *mut u32 as *mut u8, 4, &mut ret_len),
                TRUE
            );
            assert_eq!(tok_type, TOKEN_IMPERSONATION);
            assert_eq!(
                GetTokenInformation(tok, 9, &mut imp_lvl as *mut u32 as *mut u8, 4, &mut ret_len),
                TRUE
            );
            assert_eq!(imp_lvl, SECURITY_IMPERSONATION);
            // Windows 8+ pseudo-handles -5 (GetCurrentThreadToken) and -6 (GetCurrentThreadEffectiveToken)
            // must also reflect the active impersonation token while impersonating.
            let mut pseudo_type = 0u32;
            assert_eq!(
                GetTokenInformation((-5isize) as HANDLE, 8, &mut pseudo_type as *mut u32 as *mut u8, 4, &mut ret_len),
                TRUE
            );
            assert_eq!(pseudo_type, TOKEN_IMPERSONATION);
            pseudo_type = 0;
            assert_eq!(
                GetTokenInformation((-6isize) as HANDLE, 8, &mut pseudo_type as *mut u32 as *mut u8, 4, &mut ret_len),
                TRUE
            );
            assert_eq!(pseudo_type, TOKEN_IMPERSONATION);
            assert_eq!(crate::kernel32::threads::CloseHandle(tok), TRUE);

            assert_eq!(RevertToSelf(), TRUE);
            assert_eq!(OpenThreadToken(handles::CURRENT_THREAD, 0x0008, TRUE, &mut tok), FALSE);
            assert_eq!(crate::teb::last_error(), 1008);
            assert_eq!(
                GetTokenInformation((-5isize) as HANDLE, 8, &mut pseudo_type as *mut u32 as *mut u8, 4, &mut ret_len),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), 1008);
            pseudo_type = 0;
            assert_eq!(
                GetTokenInformation((-6isize) as HANDLE, 8, &mut pseudo_type as *mut u32 as *mut u8, 4, &mut ret_len),
                TRUE
            );
            assert_eq!(pseudo_type, TOKEN_PRIMARY);

            // ImpersonateLoggedOnUser enforces TOKEN_QUERY | TOKEN_DUPLICATE on primary tokens
            // and installs a live thread impersonation token.
            let mut proc_q: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenProcessToken(handles::CURRENT_PROCESS, 0x0008, &mut proc_q), TRUE);
            assert_eq!(ImpersonateLoggedOnUser(proc_q), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(crate::kernel32::threads::CloseHandle(proc_q), TRUE);

            let mut proc_qd: HANDLE = std::ptr::null_mut();
            assert_eq!(OpenProcessToken(handles::CURRENT_PROCESS, 0x0008 | 0x0002, &mut proc_qd), TRUE);
            assert_eq!(ImpersonateLoggedOnUser(proc_qd), TRUE);
            assert_eq!(OpenThreadToken(handles::CURRENT_THREAD, 0x0008, TRUE, &mut tok), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(tok), TRUE);
            assert_eq!(RevertToSelf(), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(proc_qd), TRUE);

            // Unconnected named pipe server has no client fd yet -> ERROR_CANNOT_IMPERSONATE (1368).
            let pname = crate::strings::to_wide_z(&format!(
                "\\\\.\\pipe\\pf_imp_unconnected_{}",
                std::process::id()
            ));
            let srv = crate::kernel32::file::CreateNamedPipeW(
                pname.as_ptr(),
                3,
                0,
                1,
                4096,
                4096,
                0,
                std::ptr::null_mut(),
            );
            assert_ne!(srv, INVALID_HANDLE_VALUE);
            assert_eq!(ImpersonateNamedPipeClient(srv), FALSE);
            assert_eq!(crate::teb::last_error(), 1368); // ERROR_CANNOT_IMPERSONATE
            assert_eq!(crate::kernel32::threads::CloseHandle(srv), TRUE);

            // Exiting worker thread cleans up its impersonation token from the global table.
            let r_raw = r as usize;
            let worker_tid = std::thread::spawn(move || {
                assert_eq!(ImpersonateNamedPipeClient(r_raw as HANDLE), TRUE);
                crate::kernel32::threads::GetCurrentThreadId()
            })
            .join()
            .unwrap();
            assert!(!thread_impersonation_tokens().lock().unwrap().contains_key(&worker_tid));

            assert_eq!(crate::kernel32::threads::CloseHandle(r), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(w), TRUE);

            // Non-pipe kernel handle (Event) fails honestly with ERROR_INVALID_HANDLE.
            let ev = crate::kernel32::threads::CreateEventW(
                std::ptr::null_mut(),
                TRUE,
                FALSE,
                std::ptr::null(),
            );
            assert_eq!(ImpersonateNamedPipeClient(ev), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(crate::kernel32::threads::CloseHandle(ev), TRUE);
        }
    }

    #[test]
    fn reg_get_value_delete_key_and_ansi_conformance() {
        let hkcu = 0x8000_0001usize as HANDLE;
        let sub_path = format!("Software\\PortFactoryRegTest_{}", std::process::id());
        let sub_w = crate::strings::to_wide_z(&sub_path);
        let child_w = crate::strings::to_wide_z("Child");
        unsafe {
            // RegOpenKeyExW / RegCreateKeyExW reject NULL output handle.
            assert_eq!(RegOpenKeyExW(hkcu, sub_w.as_ptr(), 0, 0x20019, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                RegCreateKeyExW(
                    hkcu,
                    sub_w.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0x2001F,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );

            let mut hroot: HANDLE = std::ptr::null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(hkcu, sub_w.as_ptr(), 0, std::ptr::null_mut(), 0, 0x2001F, std::ptr::null_mut(), &mut hroot, &mut disp),
                ERROR_SUCCESS
            );
            assert_eq!(disp, REG_CREATED_NEW_KEY);

            // Seed DWORD, 4-byte BINARY, 8-byte BINARY, zero-byte SZ, non-NUL SZ, EXPAND_SZ, MULTI_SZ.
            let dw_val: u32 = 0x1234_5678;
            let qw_val: u64 = 0x1122_3344_5566_7788;
            assert_eq!(RegSetValueExA(hroot, c"DwordVal".as_ptr() as *const u8, 0, REG_DWORD, &dw_val as *const u32 as *const u8, 4), ERROR_SUCCESS);
            assert_eq!(RegSetValueExA(hroot, c"Bin4".as_ptr() as *const u8, 0, REG_BINARY, &dw_val as *const u32 as *const u8, 4), ERROR_SUCCESS);
            assert_eq!(RegSetValueExA(hroot, c"Bin8".as_ptr() as *const u8, 0, REG_BINARY, &qw_val as *const u64 as *const u8, 8), ERROR_SUCCESS);
            assert_eq!(RegSetValueExW(hroot, crate::strings::to_wide_z("ZeroSz").as_ptr(), 0, REG_SZ, std::ptr::null(), 0), ERROR_SUCCESS);
            // Unterminated ANSI string must respect `len` (must not read past "abc").
            assert_eq!(RegSetValueExA(hroot, c"NoNulSz".as_ptr() as *const u8, 0, REG_SZ, b"abcdef".as_ptr(), 3), ERROR_SUCCESS);
            // REG_MULTI_SZ via ANSI.
            assert_eq!(RegSetValueExA(hroot, c"MultiSz".as_ptr() as *const u8, 0, REG_MULTI_SZ, b"one\0two\0\0".as_ptr(), 9), ERROR_SUCCESS);
            // REG_EXPAND_SZ with env var.
            crate::process::set_env("PF_REG_TEST_VAR", Some("ExpandedRoot"));
            assert_eq!(RegSetValueExA(hroot, c"ExpSz".as_ptr() as *const u8, 0, REG_EXPAND_SZ, b"%PF_REG_TEST_VAR%\\sub\0".as_ptr(), 22), ERROR_SUCCESS);

            // RegGetValue parameter validation: data != NULL with len == NULL, conflicting WOW64 flags, EXPAND_SZ without NOEXPAND.
            let mut dw_out = 0u32;
            let mut ty = 0u32;
            let mut len: u32;
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"DwordVal".as_ptr() as *const u8, RRF_RT_REG_DWORD, &mut ty, &mut dw_out as *mut u32 as *mut c_void, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"DwordVal".as_ptr() as *const u8, RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY | RRF_SUBKEY_WOW6432KEY, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"ExpSz".as_ptr() as *const u8, RRF_RT_REG_EXPAND_SZ, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()), ERROR_INVALID_PARAMETER);

            // RRF_RT_REG_BINARY rejects REG_DWORD with ERROR_UNSUPPORTED_TYPE while preserving *ty and *len.
            dw_out = 0xDEAD_BEEF;
            ty = 0;
            len = 4;
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"DwordVal".as_ptr() as *const u8, RRF_RT_REG_BINARY | RRF_ZEROONFAILURE, &mut ty, &mut dw_out as *mut u32 as *mut c_void, &mut len), ERROR_UNSUPPORTED_TYPE);
            assert_eq!(ty, REG_DWORD);
            assert_eq!(len, 4);
            assert_eq!(dw_out, 0, "RRF_ZEROONFAILURE must zero caller buffer");

            // RRF_RT_DWORD accepts 4-byte REG_BINARY and rejects 8-byte REG_BINARY with ERROR_DATATYPE_MISMATCH.
            len = 4;
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"Bin4".as_ptr() as *const u8, RRF_RT_DWORD, &mut ty, &mut dw_out as *mut u32 as *mut c_void, &mut len), ERROR_SUCCESS);
            assert_eq!(ty, REG_BINARY);
            assert_eq!(dw_out, 0x1234_5678);

            let mut qw_out = 0u64;
            len = 8;
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"Bin8".as_ptr() as *const u8, RRF_RT_DWORD, &mut ty, &mut qw_out as *mut u64 as *mut c_void, &mut len), ERROR_DATATYPE_MISMATCH);
            assert_eq!(ty, REG_BINARY);
            assert_eq!(len, 8);
            len = 8;
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"Bin8".as_ptr() as *const u8, RRF_RT_QWORD, &mut ty, &mut qw_out as *mut u64 as *mut c_void, &mut len), ERROR_SUCCESS);
            assert_eq!(qw_out, qw_val);

            // Zero-byte REG_SZ and unterminated REG_SZ are always returned NUL-terminated.
            let mut sbuf = [0xAAu8; 64];
            len = sbuf.len() as u32;
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"ZeroSz".as_ptr() as *const u8, RRF_RT_REG_SZ, &mut ty, sbuf.as_mut_ptr() as *mut c_void, &mut len), ERROR_SUCCESS);
            assert_eq!(len, 1);
            assert_eq!(sbuf[0], 0);

            len = sbuf.len() as u32;
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"NoNulSz".as_ptr() as *const u8, RRF_RT_REG_SZ, &mut ty, sbuf.as_mut_ptr() as *mut c_void, &mut len), ERROR_SUCCESS);
            assert_eq!(len, 4);
            assert_eq!(&sbuf[..4], b"abc\0");

            // REG_EXPAND_SZ expands to REG_SZ unless RRF_NOEXPAND is set.
            len = sbuf.len() as u32;
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"ExpSz".as_ptr() as *const u8, RRF_RT_REG_SZ, &mut ty, sbuf.as_mut_ptr() as *mut c_void, &mut len), ERROR_SUCCESS);
            assert_eq!(ty, REG_SZ);
            assert_eq!(&sbuf[..len as usize], b"ExpandedRoot\\sub\0");

            len = sbuf.len() as u32;
            assert_eq!(RegGetValueA(hroot, std::ptr::null(), c"ExpSz".as_ptr() as *const u8, RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND, &mut ty, sbuf.as_mut_ptr() as *mut c_void, &mut len), ERROR_SUCCESS);
            assert_eq!(ty, REG_EXPAND_SZ);
            assert_eq!(&sbuf[..len as usize], b"%PF_REG_TEST_VAR%\\sub\0");

            // RegEnumValueA converts string values to ANSI rather than returning UTF-16LE bytes.
            let mut found_multi = false;
            let mut idx = 0u32;
            loop {
                let mut vname = [0u8; 64];
                let mut vcch = vname.len() as u32;
                let mut vty = 0u32;
                let mut vdata = [0u8; 64];
                let mut vcb = vdata.len() as u32;
                let rc = RegEnumValueA(hroot, idx, vname.as_mut_ptr(), &mut vcch, std::ptr::null_mut(), &mut vty, vdata.as_mut_ptr(), &mut vcb);
                if rc == ERROR_NO_MORE_ITEMS {
                    break;
                }
                assert_eq!(rc, ERROR_SUCCESS);
                let n = std::str::from_utf8(&vname[..vcch as usize]).unwrap();
                if n == "MultiSz" {
                    assert_eq!(vty, REG_MULTI_SZ);
                    assert_eq!(&vdata[..vcb as usize], b"one\0two\0\0");
                    found_multi = true;
                }
                idx += 1;
            }
            assert!(found_multi);

            // RegDeleteKey rejects NULL subkey, rejects deleting a key with subkeys (ERROR_ACCESS_DENIED),
            // and allows empty subkey "" to delete the opened leaf key itself.
            let mut hchild: HANDLE = std::ptr::null_mut();
            assert_eq!(RegCreateKeyExW(hroot, child_w.as_ptr(), 0, std::ptr::null_mut(), 0, 0x2001F, std::ptr::null_mut(), &mut hchild, std::ptr::null_mut()), ERROR_SUCCESS);
            assert_eq!(RegDeleteKeyW(hroot, std::ptr::null()), ERROR_INVALID_PARAMETER);
            assert_eq!(RegDeleteKeyW(hkcu, sub_w.as_ptr()), ERROR_ACCESS_DENIED);
            let empty_w = [0u16];
            assert_eq!(RegDeleteKeyW(hchild, empty_w.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hchild), ERROR_SUCCESS);
            assert_eq!(RegDeleteKeyW(hroot, empty_w.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hroot), ERROR_SUCCESS);
            crate::process::set_env("PF_REG_TEST_VAR", None);
        }
    }
}
