// Ported from Wine 11.23 dlls/windows.storage/ (LGPL-2.1-or-later)
//! windows.storage.dll: WinRT `Windows.Storage` (`KnownFolders`, `StorageFolder`,
//! `StorageFile`), `Windows.Storage.Streams` (`Buffer`, `InMemoryRandomAccessStream`,
//! `RandomAccessStreamReference`), plus Wine 11.23 `windows.storage.spec` shell
//! storage exports backed by `crate::misc::shell32` and the VFS (`crate::path`).

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, guid,
    qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid,
    IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::shell32;
use crate::strings;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) mod globals;
pub use globals::*;
// @exports Global_WindowsStorage_tlsThreadFlags Global_WindowsStorage_tlsIconCache Global_WindowsStorage_dwThreadBindCtx
// @exports Global_WindowsStorage_tlsChangeClientProxy Global_WindowsStorage_iUseLinkPrefix Global_WindowsStorage_iLastSystemColorDepth
// @exports Global_WindowsStorage_dwThreadInitializing Global_WindowsStorage_MaxIcons Global_WindowsStorage_nImageManagerVersion
// @exports Global_WindowsStorage_Untyped_pFileClassCacheTable Global_WindowsStorage_lProcessClassCount Global_WindowsStorage_Untyped_FileClassSRWLock
// @exports Global_WindowsStorage_Untyped_pFileHanderMap Global_WindowsStorage_ulNextID Global_WindowsStorage_esServerMode
// @exports Global_WindowsStorage_iLastSysIcon Global_WindowsStorage_hwndSCN Global_WindowsStorage_fNeedsInitBroadcast
// @exports Global_WindowsStorage_fEndInitialized Global_WindowsStorage_Untyped_rgshil Global_WindowsStorage_fIconCacheHasBeenSuccessfullyCreated
// @exports Global_WindowsStorage_fIconCacheIsValid Global_WindowsStorage_afNotRedirected Global_WindowsStorage_ccIcon
// @exports Global_WindowsStorage_lrFlags Global_WindowsStorage_csSCN Global_WindowsStorage_csIconCache
mod shell_ordinals;
mod storage_exports;
mod storage_conditions;
mod storage_properties;
mod storage_arrays;
mod storage_files;
mod storage_cached;
pub(super) mod profile498;
pub use profile498::CPrivateProfileCache_Save;
// @exports CPrivateProfileCache_Save
pub use storage_cached::*;
// @exports CCachedShellItem_CreateInstance CCollectionFactory_CreateInstance CDesktopFolder_CreateInstanceWithBindContext
// @exports CFSFolder_CreateFolder STORAGE_CEnumFiles_CreateInstance
mod storage_choice;
pub use storage_choice::*;
// @exports GetUserChoiceForUrl SHCoCreateInstanceWorker SHCreateAssocHandler
mod storage_links;
pub use storage_links::*;
// @exports CreateLocalizationDesktopIni DeserializeTextToLink SerializeLinkToText
mod storage_recent;
mod dest411;
pub use dest411::STORAGE_ClearDestinationsForAllApps;
// @exports STORAGE_ClearDestinationsForAllApps
mod scache110;
mod scn389;
mod mru115;
mod files124;
mod prop171;
mod persist171;
mod status182;
mod undo200;
mod keys448;
// @exports STORAGE_FillResultWithNullForKeys
pub use keys448::STORAGE_FillResultWithNullForKeys;
pub(in crate::misc) use undo200::GuestStringResourceStore;
pub use undo200::GetFileUndoText;
// @exports GetFileUndoText
mod confirm213;
mod confirm273;
// @exports STORAGE_SHConfirmOperation
pub use confirm273::STORAGE_SHConfirmOperation;
pub(super) use confirm213::present_modal_dialog;
mod icon213;
mod assoc213;
mod assoc469;
pub(in crate::misc) use assoc469::{is_library_file, LIBRARY_FOLDER};
pub use assoc469::{
    CheckSmartScreenWithAltFile, PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage,
    QueryStorageAccess_FullTrustCaller_ForToken, DataAccessCaches_InvalidateForLibrary,
};
// @exports CheckSmartScreenWithAltFile PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage
// @exports QueryStorageAccess_FullTrustCaller_ForToken DataAccessCaches_InvalidateForLibrary
mod links213;
mod date226;
mod element226;
mod filter226;
mod views226;
mod list244;
mod parser256;
mod transfer256;
mod cache269;
pub use cache269::GetCachedFileUpdateInformation;
// @exports GetCachedFileUpdateInformation
pub use confirm213::SHSysErrorMessageBox;
// @exports SHSysErrorMessageBox
pub use status182::{CFileOperationRecorder_CreateInstance, STORAGE_CStatusProvider_CreateInstance};
// @exports CFileOperationRecorder_CreateInstance STORAGE_CStatusProvider_CreateInstance
// @exports CTaskAddDoc_Create STORAGE_MakeDestinationItem
pub use persist171::{CTaskAddDoc_Create, STORAGE_MakeDestinationItem};
// @exports CreateStorageProviderPropertyStore CustomStatePropertyDescription_CreateWithItemPropertyStore CustomStatePropertyDescription_CreateWithStateIdentifier
pub use prop171::{
    CreateStorageProviderPropertyStore, CustomStatePropertyDescription_CreateWithItemPropertyStore,
    CustomStatePropertyDescription_CreateWithStateIdentifier,
};
mod lib137;
pub use lib137::{CopyDefaultLibrariesFromGroupPolicy, DetermineFolderDestinationParentAppID};
// @exports CopyDefaultLibrariesFromGroupPolicy DetermineFolderDestinationParentAppID
mod verbs137;
pub use verbs137::{GetCommandProviderForFolderType, GetRegDataDrivenCommand, GetRegDataDrivenCommandWithAssociation};
// @exports GetCommandProviderForFolderType GetRegDataDrivenCommand GetRegDataDrivenCommandWithAssociation
pub use files124::{CRegFolder_CreateAndInit, CRegFolder_CreateInstance, CViewSettings_CreateInstance, GetInfoForFileInUse};
// @exports CRegFolder_CreateAndInit CRegFolder_CreateInstance CViewSettings_CreateInstance GetInfoForFileInUse
pub use mru115::CMruLongList_CreateInstance;
// @exports CMruLongList_CreateInstance
pub use scache110::*;
// @exports SHPrepareKnownFoldersCommon SHPrepareKnownFoldersUser GatherProviderSettings ApplyProviderSettings _CleanRecentDocs _PredictReasonableImpact
mod notify71;
pub use notify71::{RegisterChangeNotifications, SendNotificationsForLibraryItem, UnregisterChangeNotifications};
// @exports RegisterChangeNotifications SendNotificationsForLibraryItem UnregisterChangeNotifications
pub use storage_recent::*;
// @exports STORAGE_AddItemToRecentDocs STORAGE_AddNewFolderToFrequentPlaces STORAGE_SHAddToRecentDocsEx
mod storage_policy;
mod lib58;
pub use lib58::{IsLibraryCreatedByPolicy, IsLibraryPolicyEnabled};
// @exports IsLibraryCreatedByPolicy IsLibraryPolicyEnabled
pub use storage_policy::*;
// @exports CFSFolder_IsCommonItem NeverProvidedByJunction RegistryVerbs_GetHandlerMultiSelectModel
// @exports StorageItemHelpers_IsSupportedRemovablePath
mod storage_sort;
pub use storage_sort::*;
// @exports CreateSortColumnArray STORAGE_CreateSortColumnArrayFromListDesc CFSFolder_AdjustForSlowColumn
pub use storage_files::*;
// @exports RebaseOnDriveLetter RebaseOnVolumeID SHFileOperationWithAdditionalFlags SHGetKnownFolderIDList_Internal
// @exports STORAGE_PathIsEqualOrSubFolderOfKnownFolders STORAGE_SHCreateDirectoryExWWorker STORAGE_SHFileOperation
// @exports STORAGE_SHGetPathFromMsUri STORAGE_SHValidateMSUri
pub use storage_properties::{CreateExtrinsicPropertyStore, CreateVolatilePropertyStore};
pub use storage_arrays::*;
// @exports CreateExtrinsicPropertyStore CreateVolatilePropertyStore
// @exports CShellItemArray_CreateInstance CShellItemArrayWithCommonParent_CreateInstance
// @exports CShellItemArrayAsCollection_CreateInstance CShellItemArrayAsVirtualizedObjectArray_CreateInstance
// @exports CreateItemArrayFromObjectArray CreateItemArrayFromItemStore CFreeThreadedItemContainer_CreateInstance
// @exports EnumShellItemsFromEnumFullIdList GetSelectionStateFromItemArray CShellItem_CreateInstance
mod storage_items;
mod items63;
pub use items63::*;
// @exports CreateStorageItemFromShellItem CreateStorageItemFromPath_FullTrustCaller_ForPackage CreateStorageItemFromShellItem_FullTrustCaller_ForPackage
// @exports STORAGE_CreateStorageItemFromPath_FullTrustCaller_ForPackage STORAGE_CreateStorageItemFromShellItem_FullTrustCaller STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage
// @exports STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_ForPackage_WithProcessHandle STORAGE_CreateStorageItemFromShellItem_FullTrustCaller_UseImplicitFlagsAndPackage
// @exports STORAGE_CStorageItem_GetValidatedStorageItem CStorageItem_GetValidatedStorageItemObject STORAGE_CStorageItem_GetValidatedStorageItemObject
mod storage_path;
pub use storage_items::{
    CreateStorageItemFromPath_PartialTrustCaller, STORAGE_CreateStorageItemFromPath_PartialTrustCaller,
    CreateStorageItemFromPath_FullTrustCaller, SHCreateItemWithParentAndChildId,
    SHCreateShellItemArrayWithFolderParent, STORAGE_CreateStorageItemFromPath_FullTrustCaller,
    STORAGE_GetShellItemFromStorageItem, STORAGE_SHGetDesktopFolderWorker,
};
pub use storage_path::{
    GetFindDataForPath, GetFindDataFromFileInformationByHandle, GetThreadFlags, HideExtension,
    IsNameListedUnderKey, SetThreadFlags,
};
// @exports CreateStorageItemFromPath_FullTrustCaller STORAGE_CreateStorageItemFromPath_FullTrustCaller
// @exports CreateStorageItemFromPath_PartialTrustCaller STORAGE_CreateStorageItemFromPath_PartialTrustCaller
// @exports SHCreateItemWithParentAndChildId SHCreateShellItemArrayWithFolderParent
// @exports STORAGE_GetShellItemFromStorageItem STORAGE_SHGetDesktopFolderWorker
// @exports GetFindDataForPath GetFindDataFromFileInformationByHandle GetThreadFlags HideExtension IsNameListedUnderKey SetThreadFlags
pub use storage_exports::{SHKnownFolderFromCSIDL, SHKnownFolderToCSIDL};
// @exports SHKnownFolderFromCSIDL SHKnownFolderToCSIDL

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#2001", ptr: crate::Ptr(persist171::test_hook_cshellitem_get_property as *const ()) },
    crate::Export { name: "#2005", ptr: crate::Ptr(persist171::test_hook_query_feature_state as *const ()) },
    crate::Export { name: "#2008", ptr: crate::Ptr(persist171::test_hook_is_deferred_precreate_allowed as *const ()) },
    crate::Export { name: "#764", ptr: crate::Ptr(element226::assoc_create_element as *const ()) },
    crate::Export { name: "#765", ptr: crate::Ptr(element226::assoc_elem_create_for_key as *const ()) },
    crate::Export { name: "#818", ptr: crate::Ptr(filter226::sh_create_filter as *const ()) },
    crate::Export { name: "#819", ptr: crate::Ptr(filter226::sh_load_filter_from_stream as *const ()) },
    crate::Export { name: "#823", ptr: crate::Ptr(views226::sh_get_folder_type_description as *const ()) },
    crate::Export { name: "#824", ptr: crate::Ptr(scache110::sh_get_folder_type_from_canonical_name as *const ()) },
    crate::Export { name: "#851", ptr: crate::Ptr(views226::sh_get_top_view_description as *const ()) },
    crate::Export { name: "#862", ptr: crate::Ptr(scache110::sh_compare_ids_full as *const ()) },
    crate::Export { name: "#866", ptr: crate::Ptr(scache110::sh_ext_co_create_instance as *const ()) },
    crate::Export { name: "#873", ptr: crate::Ptr(icon213::sh_icon_index_from_pidl as *const ()) },
    crate::Export { name: "#880", ptr: crate::Ptr(parser256::create_auto_list_parser as *const ()) },
    crate::Export { name: "#887", ptr: crate::Ptr(scache110::sh_ext_co_create_instance_check_category as *const ()) },
    crate::Export { name: "#898", ptr: crate::Ptr(links213::sh_create_links_ex as *const ()) },
    crate::Export { name: "#910", ptr: crate::Ptr(date226::create_date_group_description as *const ()) },
    crate::Export { name: "#911", ptr: crate::Ptr(list244::update_auto_list_init_from_top_view_desc as *const ()) },
    crate::Export { name: "#915", ptr: crate::Ptr(assoc213::sh_assoc_enum_handlers_for_url as *const ()) },
    crate::Export { name: "#916", ptr: crate::Ptr(assoc213::sh_assoc_enum_handlers_for_protocol_by_application_internal as *const ()) },
    crate::Export { name: "#914", ptr: crate::Ptr(scache110::create_sort_column_array_from_list_desc as *const ()) },
    crate::Export { name: "#928", ptr: crate::Ptr(transfer256::sh_create_transfer_fallback as *const ()) },
    crate::Export { name: "#1001", ptr: crate::Ptr(scn389::scn_system_initialize as *const ()) },
    crate::Export { name: "#1002", ptr: crate::Ptr(scn389::scn_initialize_desktop as *const ()) },
    crate::Export { name: "#1003", ptr: crate::Ptr(scache110::sh_change_notify_autoplay_drive as *const ()) },
    crate::Export { name: "#243", ptr: crate::Ptr(storage_properties::sh_get_property_store_from_id_list as *const ()) },
    crate::Export { name: "#264", ptr: crate::Ptr(storage_properties::create_info_tip_from_item2 as *const ()) },
    crate::Export { name: "#781", ptr: crate::Ptr(storage_properties::sh_apply_properties_to_item as *const ()) },
    crate::Export { name: "#788", ptr: crate::Ptr(storage_properties::sh_create_related_item_from_id_list as *const ()) },
    crate::Export { name: "#789", ptr: crate::Ptr(storage_properties::sh_create_related_item_with_parent as *const ()) },
    crate::Export { name: "#791", ptr: crate::Ptr(storage_properties::sh_create_related_item as *const ()) },
    crate::Export { name: "#814", ptr: crate::Ptr(storage_conditions::sh_create_leaf_condition_ex as *const ()) },
    crate::Export { name: "#815", ptr: crate::Ptr(storage_conditions::sh_create_and_or_condition_ex as *const ()) },
    crate::Export { name: "#816", ptr: crate::Ptr(storage_conditions::sh_create_and_or_condition as *const ()) },
    crate::Export { name: "#817", ptr: crate::Ptr(storage_conditions::sh_create_leaf_condition as *const ()) },
    crate::Export { name: "#825", ptr: crate::Ptr(storage_conditions::sh_combine_multiple_conditions as *const ()) },
    crate::Export { name: "#830", ptr: crate::Ptr(storage_conditions::sh_create_not_condition_ex as *const ()) },
    crate::Export { name: "#844", ptr: crate::Ptr(storage_conditions::sh_create_not_condition as *const ()) },
    crate::Export { name: "#845", ptr: crate::Ptr(storage_conditions::create_condition_range as *const ()) },
    crate::Export { name: "#847", ptr: crate::Ptr(storage_conditions::sh_combine_multiple_conditions_ex as *const ()) },
    crate::Export { name: "#849", ptr: crate::Ptr(storage_conditions::sh_create_condition_factory as *const ()) },
    crate::Export { name: "#850", ptr: crate::Ptr(storage_path::path_compare_paths as *const ()) },
    crate::Export { name: "#913", ptr: crate::Ptr(storage_path::create_unique_name as *const ()) },
    crate::Export { name: "#923", ptr: crate::Ptr(storage_items::get_shell_item_from_storage_item as *const ()) },
    crate::Export { name: "DragQueryFileW", ptr: crate::Ptr(shell32::DragQueryFileW as *const ()) },
    crate::Export { name: "ILClone", ptr: crate::Ptr(shell32::ILClone as *const ()) },
    crate::Export { name: "ILCloneFirst", ptr: crate::Ptr(shell32::ILCloneFirst as *const ()) },
    crate::Export { name: "ILCombine", ptr: crate::Ptr(shell32::ILCombine as *const ()) },
    crate::Export { name: "ILFindLastID", ptr: crate::Ptr(shell32::ILFindLastID as *const ()) },
    crate::Export { name: "ILFree", ptr: crate::Ptr(shell32::ILFree as *const ()) },
    crate::Export { name: "ILGetNext", ptr: crate::Ptr(shell32::ILGetNext as *const ()) },
    crate::Export { name: "ILGetSize", ptr: crate::Ptr(shell32::ILGetSize as *const ()) },
    crate::Export { name: "ILIsEqual", ptr: crate::Ptr(shell32::ILIsEqual as *const ()) },
    crate::Export { name: "ILRemoveLastID", ptr: crate::Ptr(shell32::ILRemoveLastID as *const ()) },
    crate::Export { name: "IsUserAnAdmin", ptr: crate::Ptr(shell32::IsUserAnAdmin as *const ()) },
    crate::Export { name: "SHChangeNotify", ptr: crate::Ptr(shell32::SHChangeNotify as *const ()) },
    crate::Export { name: "SHCreateDirectory", ptr: crate::Ptr(shell32::SHCreateDirectory as *const ()) },
    crate::Export { name: "SHCreateDirectoryExA", ptr: crate::Ptr(shell32::SHCreateDirectoryExA as *const ()) },
    crate::Export { name: "SHCreateDirectoryExW", ptr: crate::Ptr(shell32::SHCreateDirectoryExW as *const ()) },
    crate::Export { name: "SHCreateItemFromIDList", ptr: crate::Ptr(shell32::SHCreateItemFromIDList as *const ()) },
    crate::Export { name: "SHCreateItemFromParsingName", ptr: crate::Ptr(shell32::SHCreateItemFromParsingName as *const ()) },
    crate::Export { name: "SHCreateItemFromRelativeName", ptr: crate::Ptr(shell32::SHCreateItemFromRelativeName as *const ()) },
    crate::Export { name: "SHCreateItemInKnownFolder", ptr: crate::Ptr(shell32::SHCreateItemInKnownFolder as *const ()) },
    crate::Export { name: "SHGetFileInfoW", ptr: crate::Ptr(shell32::SHGetFileInfoW as *const ()) },
    crate::Export { name: "SHGetFolderLocation", ptr: crate::Ptr(shell32::SHGetFolderLocation as *const ()) },
    crate::Export { name: "SHGetFolderPathA", ptr: crate::Ptr(shell32::SHGetFolderPathA as *const ()) },
    crate::Export { name: "SHGetFolderPathAndSubDirA", ptr: crate::Ptr(shell32::SHGetFolderPathAndSubDirA as *const ()) },
    crate::Export { name: "SHGetFolderPathAndSubDirW", ptr: crate::Ptr(shell32::SHGetFolderPathAndSubDirW as *const ()) },
    crate::Export { name: "SHGetFolderPathW", ptr: crate::Ptr(shell32::SHGetFolderPathW as *const ()) },
    crate::Export { name: "SHGetIDListFromObject", ptr: crate::Ptr(shell32::SHGetIDListFromObject as *const ()) },
    crate::Export { name: "SHGetKnownFolderIDList", ptr: crate::Ptr(shell32::SHGetKnownFolderIDList as *const ()) },
    crate::Export { name: "SHGetKnownFolderPath", ptr: crate::Ptr(shell32::SHGetKnownFolderPath as *const ()) },
    crate::Export { name: "SHGetNameFromIDList", ptr: crate::Ptr(shell32::SHGetNameFromIDList as *const ()) },
    crate::Export { name: "SHGetPathFromIDListEx", ptr: crate::Ptr(shell32::SHGetPathFromIDListEx as *const ()) },
    crate::Export { name: "SHGetPathFromIDListW", ptr: crate::Ptr(shell32::SHGetPathFromIDListW as *const ()) },
    crate::Export { name: "SHGetSpecialFolderPathA", ptr: crate::Ptr(shell32::SHGetSpecialFolderPathA as *const ()) },
    crate::Export { name: "SHGetSpecialFolderPathW", ptr: crate::Ptr(shell32::SHGetSpecialFolderPathW as *const ()) },
    crate::Export { name: "SHParseDisplayName", ptr: crate::Ptr(shell32::SHParseDisplayName as *const ()) },
    crate::Export { name: "ShellExecuteA", ptr: crate::Ptr(shell32::ShellExecuteA as *const ()) },
    crate::Export { name: "ShellExecuteExW", ptr: crate::Ptr(shell32::ShellExecuteExW as *const ()) },
    crate::Export { name: "ShellExecuteW", ptr: crate::Ptr(shell32::ShellExecuteW as *const ()) },
    crate::Export { name: "SHTestTokenMembership", ptr: crate::Ptr(shell32::wine_storage::SHTestTokenMembership as *const ()) },
    crate::Export { name: "ILLoadFromStreamEx", ptr: crate::Ptr(shell32::wine_storage::ILLoadFromStreamEx as *const ()) },
    crate::Export { name: "SHBindToFolderIDListParentEx", ptr: crate::Ptr(shell32::wine_storage::SHBindToFolderIDListParentEx as *const ()) },
    crate::Export { name: "SHSetFolderPathA", ptr: crate::Ptr(shell32::wine_storage::SHSetFolderPathA as *const ()) },
    crate::Export { name: "SHSetFolderPathW", ptr: crate::Ptr(shell32::wine_storage::SHSetFolderPathW as *const ()) },
    crate::Export { name: "SHSetKnownFolderPath", ptr: crate::Ptr(shell32::wine_storage::SHSetKnownFolderPath as *const ()) },
    crate::Export { name: "SHCreateDefaultExtractIcon", ptr: crate::Ptr(shell32::wine_storage::SHCreateDefaultExtractIcon as *const ()) },
    crate::Export { name: "AssocCreateForClasses", ptr: crate::Ptr(shell32::wine_storage::AssocCreateForClasses as *const ()) },
    crate::Export { name: "AssocGetDetailsOfPropKey", ptr: crate::Ptr(shell32::wine_storage::AssocGetDetailsOfPropKey as *const ()) },
    crate::Export { name: "SHChangeNotifyRegisterThread", ptr: crate::Ptr(shell32::wine_storage::SHChangeNotifyRegisterThread as *const ()) },
    crate::Export { name: "SHResolveLibrary", ptr: crate::Ptr(shell32::wine_storage::SHResolveLibrary as *const ()) },
    crate::Export { name: "SHChangeNotifySuspendResume", ptr: crate::Ptr(shell32::SHChangeNotifySuspendResume as *const ()) },
    crate::Export { name: "#77", ptr: crate::Ptr(shell32::SHMapPIDLToSystemImageListIndex as *const ()) },
    crate::Export { name: "#95", ptr: crate::Ptr(shell_ordinals::sh_log_il_from_fsil as *const ()) },
    crate::Export { name: "#172", ptr: crate::Ptr(shell_ordinals::sh_create_links as *const ()) },
    crate::Export { name: "#244", ptr: crate::Ptr(shell_ordinals::sh_init_restricted as *const ()) },
    crate::Export { name: "#660", ptr: crate::Ptr(shell_ordinals::file_icon_init as *const ()) },
    crate::Export { name: "#740", ptr: crate::Ptr(shell_ordinals::sh_create_file_data_object as *const ()) },
    crate::Export { name: "#750", ptr: crate::Ptr(shell_ordinals::sh_get_attributes_from_data_object as *const ()) },
    crate::Export { name: "#761", ptr: crate::Ptr(shell32::deregister_window as *const ()) },
    // Verified Windows 10 shell32 -> windows.storage STORAGE_SH* forwarders (shlobj.h / shobjidl.h / shellapi.h).
    crate::Export { name: "STORAGE_SHAddToRecentDocs", ptr: crate::Ptr(shell32::SHAddToRecentDocs as *const ()) },
    crate::Export { name: "STORAGE_SHCreateDirectory", ptr: crate::Ptr(shell32::SHCreateDirectory as *const ()) },
    crate::Export { name: "STORAGE_SHCreateDirectoryExA", ptr: crate::Ptr(shell32::SHCreateDirectoryExA as *const ()) },
    crate::Export { name: "STORAGE_SHCreateShellItemArray", ptr: crate::Ptr(shell32::SHCreateShellItemArray as *const ()) },
    crate::Export { name: "STORAGE_SHCreateShellItemArrayFromDataObject", ptr: crate::Ptr(shell32::SHCreateShellItemArrayFromDataObject as *const ()) },
    crate::Export { name: "STORAGE_SHCreateShellItemArrayFromIDLists", ptr: crate::Ptr(shell32::SHCreateShellItemArrayFromIDLists as *const ()) },
    crate::Export { name: "STORAGE_SHCreateShellItemArrayFromShellItem", ptr: crate::Ptr(shell32::SHCreateShellItemArrayFromShellItem as *const ()) },
    crate::Export { name: "STORAGE_SHFileOperationA", ptr: crate::Ptr(shell32::SHFileOperationA as *const ()) },
    crate::Export { name: "STORAGE_SHFreeNameMappings", ptr: crate::Ptr(shell32::SHFreeNameMappings as *const ()) },
    crate::Export { name: "STORAGE_SHOpenFolderAndSelectItems", ptr: crate::Ptr(shell32::SHOpenFolderAndSelectItems as *const ()) },
    crate::Export { name: "STORAGE_SHPathPrepareForWriteA", ptr: crate::Ptr(shell32::SHPathPrepareForWriteA as *const ()) },
    crate::Export { name: "STORAGE_SHPathPrepareForWriteW", ptr: crate::Ptr(shell32::SHPathPrepareForWriteW as *const ()) },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (127, "CPrivateProfileCache_Save"),
    (764, "#764"),
    (765, "#765"),
    (818, "#818"),
    (819, "#819"),
    (823, "#823"),
    (824, "#824"),
    (851, "#851"),
    (862, "#862"),
    (866, "#866"),
    (873, "#873"),
    (880, "#880"),
    (887, "#887"),
    (898, "#898"),
    (910, "#910"),
    (911, "#911"),
    (915, "#915"),
    (916, "#916"),
    (914, "#914"),
    (928, "#928"),
    (1001, "#1001"),
    (1002, "#1002"),
    (1003, "#1003"),
    (2, "SHChangeNotifyRegister"),
    (4, "SHChangeNotifyDeregister"),
    (5, "CreateStorageItemFromPath_FullTrustCaller"),
    (6, "CreateStorageItemFromPath_FullTrustCaller_ForPackage"),
    (7, "GatherProviderSettings"),
    (8, "GetUserChoiceForUrl"),
    (9, "PathContainedByManifestedKnownFolder_FullTrustCaller_ForPackage"),
    (10, "RegisterChangeNotifications"),
    (11, "UnregisterChangeNotifications"),
    (27, "ILSaveToStream"),
    (28, "SHILCreateFromPath"),
    (42, "IsLFNDriveW"),
    (68, "SHGetSetSettings"),
    (74, "SHCreateStdEnumFmtEtc"),
    (75, "PathYetAnotherMakeUniqueName"),
    (77, "#77"),
    (90, "SHFindFiles"),
    (95, "#95"),
    (100, "SHRestricted"),
    (112, "CFileOperationRecorder_CreateInstance"),
    (140, "CTaskAddDoc_Create"),
    (147, "SHCLSIDFromString"),
    (172, "#172"),
    (243, "#243"),
    (244, "#244"),
    (245, "SHTestTokenMembership"),
    (264, "#264"),
    (537, "STORAGE_CStatusProvider_CreateInstance"),
    (553, "STORAGE_MakeDestinationItem"),
    (609, "StorageItemHelpers_IsSupportedRemovablePath"),
    (644, "SHChangeNotification_Lock"),
    (645, "SHChangeNotification_Unlock"),
    (660, "#660"),
    (680, "IsUserAnAdmin"),
    (740, "#740"),
    (750, "#750"),
    (761, "#761"),
    (781, "#781"),
    (788, "#788"),
    (789, "#789"),
    (791, "#791"),
    (814, "#814"),
    (815, "#815"),
    (816, "#816"),
    (817, "#817"),
    (825, "#825"),
    (830, "#830"),
    (844, "#844"),
    (845, "#845"),
    (846, "ILLoadFromStreamEx"),
    (847, "#847"),
    (849, "#849"),
    (850, "#850"),
    (913, "#913"),
    (923, "#923"),
    (925, "CreateStorageItemFromShellItem_FullTrustCaller_ForPackage"),
    (938, "GetCachedFileUpdateInformation"),
    (942, "CreateStorageItemFromShellItem"),
    (943, "CreateExtrinsicPropertyStore"),
    (945, "GetInfoForFileInUse"),
    (946, "SHChangeNotifySuspendResume"),
    (947, "CreateStorageProviderPropertyStore"),
    (2001, "#2001"),
    (2005, "#2005"),
    (2008, "#2008"),
];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
pub(crate) const RO_E_CLOSED: HRESULT = 0x8000_0013u32 as i32;
const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HRESULT_ERROR_ALREADY_EXISTS: HRESULT = 0x8007_00B7u32 as i32;

const RC_KNOWN_FOLDERS: &str = "Windows.Storage.KnownFolders";
const RC_STORAGE_FOLDER: &str = "Windows.Storage.StorageFolder";
const RC_STORAGE_FILE: &str = "Windows.Storage.StorageFile";
const RC_BUFFER: &str = "Windows.Storage.Streams.Buffer";
const RC_IN_MEMORY_STREAM: &str = "Windows.Storage.Streams.InMemoryRandomAccessStream";
const RC_STREAM_REF: &str = "Windows.Storage.Streams.RandomAccessStreamReference";

// Exact WinRT IIDs from Wine 11.23 IDLs
pub(crate) const IID_IStorageItem: Guid = guid("4207a996-ca2f-42f7-bde8-8b10457a7f30");
pub(crate) const IID_IStorageFolder: Guid = guid("72d1cb78-b3ef-4f75-a80b-6fd9dae2944b");
pub(crate) const IID_IStorageFile: Guid = guid("fa3f6186-4214-428c-a64c-14c9ac7315ea");
pub(crate) const IID_IKnownFoldersStatics: Guid = guid("5a2a7520-4802-452d-9ad9-4351ada7ec35");
pub(crate) const IID_IBuffer: Guid = guid("905a0fe0-bc53-11df-8c49-001e4fc686da");
pub(crate) const IID_IBufferFactory: Guid = guid("71af914d-c10f-484b-bc50-14bc623b3a27");
pub(crate) const IID_IBufferByteAccess: Guid = guid("905a0fef-bc53-11df-8c49-001e4fc686da");
pub(crate) const IID_IRandomAccessStream: Guid = guid("905a0fe1-bc53-11df-8c49-001e4fc686da");
#[allow(dead_code)]
pub(crate) const IID_IRandomAccessStreamReference: Guid =
    guid("33ee3134-1dd6-4e3a-8067-d1c162e8642b");
pub(crate) const IID_IRandomAccessStreamReferenceStatics: Guid =
    guid("857309dc-3fbf-4e7d-986f-ef3b1a07a964");
pub(crate) const IID_IInputStream: Guid = guid("905a0fe2-bc53-11df-8c49-001e4fc686da");
pub(crate) const IID_IOutputStream: Guid = guid("905a0fe6-bc53-11df-8c49-001e4fc686da");
pub(crate) const IID_IClosable: Guid = guid("30d5a829-7fa4-4026-83bb-d75bae4ea99e");
pub(crate) const IID_IAsyncInfo: Guid = guid("00000036-0000-0000-c000-000000000046");

// Parameterized IAsyncOperation* IIDs (UUIDv5)
pub(crate) const IID_IAsyncOperation_boolean: Guid = guid("cdb5efb3-5788-509d-9be1-71ccb8a3362a");
const IID_IAsyncOperation_StorageFolder: Guid = guid("6be9e7d7-e83a-5cbc-802c-1768960b52c3");
const IID_IAsyncOperation_StorageFile: Guid = guid("5e52f8ce-aced-5a42-95b4-f674dd84885e");
const IID_IAsyncOperation_IStorageItem: Guid = guid("5fc9c137-ebb7-5e6c-9cba-686f2ec2b0bb");
pub(crate) const IID_IAsyncOperationWithProgress_IBuffer_UINT32: Guid =
    guid("d26b2819-897f-5c7d-84d6-56d796561431");
pub(crate) const IID_IAsyncOperationWithProgress_UINT32_UINT32: Guid =
    guid("eccb574a-c684-5572-a679-6b0842cfb57f");
pub(crate) const IID_IAsyncOperationWithProgress_UINT64_UINT64: Guid =
    guid("8f1db6e3-6556-5516-825c-1021ee27cd0c");

// FileAttributes / StorageItemTypes
const FILE_ATTRIBUTE_DIRECTORY_WINRT: u32 = 0x10;
const FILE_ATTRIBUTE_NORMAL_WINRT: u32 = 0x0;
const STORAGE_ITEM_TYPE_FILE: i32 = 1;
const STORAGE_ITEM_TYPE_FOLDER: i32 = 2;

// CreationCollisionOption
const COLLISION_GENERATE_UNIQUE: i32 = 0;
const COLLISION_REPLACE_EXISTING: i32 = 1;
const COLLISION_FAIL_IF_EXISTS: i32 = 2;
const COLLISION_OPEN_IF_EXISTS: i32 = 3;

/// Return the VFS Windows profile base directory (`C:\users\<user>`).
pub(crate) fn user_vfs_base() -> String {
    let user = std::env::var("USER").unwrap_or_else(|_| "player".into());
    format!("C:\\users\\{user}")
}

fn ensure_vfs_dir(win_path: &str) {
    if let Some(host) = crate::path::to_host(win_path) {
        let _ = std::fs::create_dir_all(&host);
    }
}

// ---------------------------------------------------------------------------
// IBuffer + IBufferByteAccess (`Windows.Storage.Streams.Buffer`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct BufferObj {
    vtbl_buf: *const usize,
    vtbl_access: *const usize,
    refs: AtomicU32,
    capacity: u32,
    length: AtomicU32,
    data: Box<[u8]>,
    copy_back: Option<crate::misc::combase::interface::buffer::CopyBack>,
}

static BUFFER_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
// A copied vtable does not establish that a guest pointer owns a Rust Box.
static LIVE_BUFFERS: std::sync::LazyLock<Mutex<std::collections::HashSet<usize>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// Access a live, owned buffer without dispatching guest COM methods. The
/// closure only copies bytes or updates length; it must not reenter COM.
pub(crate) unsafe fn runtime_buffer_access<T>(
    buffer: *mut c_void,
    retain: bool,
    f: impl FnOnce(*mut u8, u32, &AtomicU32) -> Result<T, HRESULT>,
) -> Result<T, HRESULT> {
    let live = LIVE_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains(&(buffer as usize)) {
        if crate::kernel32::memory::inaccessible(buffer as usize, 8, false).is_some() {
            return Err(E_POINTER);
        }
        return Err(E_INVALIDARG);
    }
    let obj = buffer.cast::<BufferObj>();
    if (*obj).vtbl_buf != buffer_vtbl() || (*obj).copy_back.is_some() {
        return Err(E_INVALIDARG);
    }
    let value = f((*obj).data.as_mut_ptr(), (*obj).capacity, &(*obj).length)?;
    if retain {
        buf_add_ref(obj);
    }
    Ok(value)
}
static BUFFER_ACCESS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static BUFFER_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static BUFFER_IFACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe fn buf_from_access(p: *mut c_void) -> *mut BufferObj {
    (p as *mut u8).sub(std::mem::offset_of!(BufferObj, vtbl_access)) as *mut BufferObj
}

unsafe extern "win64" fn buf_qi(
    this: *mut BufferObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || (iid == IID_IAgileObject && (*this).copy_back.as_ref().is_none_or(|target| target.agile()))
        || iid == IID_IBuffer
    {
        buf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IBufferByteAccess {
        buf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_access) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn buf_add_ref(this: *mut BufferObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn buf_release(this: *mut BufferObj) -> u32 {
    let mut live = LIVE_BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        live.remove(&(this as usize));
        drop(live);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn buf_get_iids(
    _this: *mut BufferObj,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if count.is_null() || iids.is_null() {
        return E_POINTER;
    }
    let list = [IID_IBuffer, IID_IBufferByteAccess];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count, list.len() as u32);
    std::ptr::write_unaligned(iids, mem);
    S_OK
}
unsafe extern "win64" fn buf_get_rcn(_this: *mut BufferObj, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_BUFFER) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn buf_get_trust(_this: *mut BufferObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn buf_get_capacity(this: *mut BufferObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*this).capacity);
    S_OK
}
unsafe extern "win64" fn buf_get_length(this: *mut BufferObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*this).length.load(Ordering::Acquire));
    S_OK
}
unsafe extern "win64" fn buf_put_length(this: *mut BufferObj, value: u32) -> HRESULT {
    if value > (*this).capacity {
        return E_INVALIDARG;
    }
    if let Some(target) = (*this).copy_back.as_ref() {
        let result = target.publish((&(*this).data).as_ptr(), value);
        if result < 0 {
            return result;
        }
    }
    (*this).length.store(value, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn bba_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    buf_qi(buf_from_access(p), r, o)
}
unsafe extern "win64" fn bba_add_ref(p: *mut c_void) -> u32 {
    buf_add_ref(buf_from_access(p))
}
unsafe extern "win64" fn bba_release(p: *mut c_void) -> u32 {
    buf_release(buf_from_access(p))
}
unsafe extern "win64" fn bba_buffer(p: *mut c_void, value: *mut *mut u8) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let obj = buf_from_access(p);
    std::ptr::write_unaligned(value, (*obj).data.as_mut_ptr());
    S_OK
}

fn buffer_vtbl() -> *const usize {
    register_vtable_once(&BUFFER_VTBL, || {
        [
            buf_qi as *const () as usize,
            buf_add_ref as *const () as usize,
            buf_release as *const () as usize,
            buf_get_iids as *const () as usize,
            buf_get_rcn as *const () as usize,
            buf_get_trust as *const () as usize,
            buf_get_capacity as *const () as usize,
            buf_get_length as *const () as usize,
            buf_put_length as *const () as usize,
        ]
    })
}
fn buffer_access_vtbl() -> *const usize {
    register_vtable_once(&BUFFER_ACCESS_VTBL, || {
        [
            bba_qi as *const () as usize,
            bba_add_ref as *const () as usize,
            bba_release as *const () as usize,
            bba_buffer as *const () as usize,
        ]
    })
}

/// Create a WinRT `IBuffer` (+ `IBufferByteAccess`) with `capacity` bytes, pre-populated with `initial`.
pub(crate) unsafe fn create_buffer(capacity: u32, initial: &[u8]) -> Result<*mut c_void, HRESULT> {
    create_buffer_copy(capacity, initial, None)
}

pub(super) unsafe fn create_buffer_copy(
    capacity: u32,
    initial: &[u8],
    copy_back: Option<crate::misc::combase::interface::buffer::CopyBack>,
) -> Result<*mut c_void, HRESULT> {
    if capacity > 0x7FFF_FFFF {
        return Err(E_INVALIDARG);
    }
    let cap = (capacity as usize).max(initial.len());
    let mut vec = vec![0u8; cap];
    if !initial.is_empty() {
        vec[..initial.len()].copy_from_slice(initial);
    }
    let obj = Box::into_raw(Box::new(BufferObj {
        vtbl_buf: buffer_vtbl(),
        vtbl_access: buffer_access_vtbl(),
        refs: AtomicU32::new(1),
        capacity: cap as u32,
        length: AtomicU32::new(initial.len() as u32),
        data: vec.into_boxed_slice(),
        copy_back,
    }));
    LIVE_BUFFERS.lock().unwrap_or_else(|e| e.into_inner()).insert(obj as usize);
    Ok(obj as *mut c_void)
}

#[repr(C)]
struct BufferFactoryObj {
    vtbl_act: *const usize,
    vtbl_bf: *const usize,
    refs: AtomicU32,
}

unsafe fn bf_from_bf(p: *mut c_void) -> *mut BufferFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(BufferFactoryObj, vtbl_bf)) as *mut BufferFactoryObj
}

unsafe extern "win64" fn bfa_qi(
    this: *mut BufferFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        bfa_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IBufferFactory {
        bfa_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_bf) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn bfa_add_ref(this: *mut BufferFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn bfa_release(this: *mut BufferFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn bfa_get_iids(
    _this: *mut BufferFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let list = [IID_IActivationFactory, IID_IBufferFactory];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn bfa_get_rcn(_this: *mut BufferFactoryObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_BUFFER) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn bfa_get_trust(_this: *mut BufferFactoryObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn bfa_activate(_this: *mut BufferFactoryObj, o: *mut *mut c_void) -> HRESULT {
    write_null_out(o);
    E_NOTIMPL
}
unsafe extern "win64" fn bfi_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    bfa_qi(bf_from_bf(p), r, o)
}
unsafe extern "win64" fn bfi_add_ref(p: *mut c_void) -> u32 {
    bfa_add_ref(bf_from_bf(p))
}
unsafe extern "win64" fn bfi_release(p: *mut c_void) -> u32 {
    bfa_release(bf_from_bf(p))
}
unsafe extern "win64" fn bfi_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    bfa_get_iids(bf_from_bf(p), c, i)
}
unsafe extern "win64" fn bfi_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    bfa_get_rcn(bf_from_bf(p), o)
}
unsafe extern "win64" fn bfi_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    bfa_get_trust(bf_from_bf(p), o)
}
unsafe extern "win64" fn bfi_create(
    _p: *mut c_void,
    capacity: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match create_buffer(capacity, &[]) {
        Ok(b) => {
            std::ptr::write_unaligned(out, b);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn buffer_factory_vtbl() -> *const usize {
    register_vtable_once(&BUFFER_FACTORY_VTBL, || {
        [
            bfa_qi as *const () as usize,
            bfa_add_ref as *const () as usize,
            bfa_release as *const () as usize,
            bfa_get_iids as *const () as usize,
            bfa_get_rcn as *const () as usize,
            bfa_get_trust as *const () as usize,
            bfa_activate as *const () as usize,
        ]
    })
}
fn buffer_ifactory_vtbl() -> *const usize {
    register_vtable_once(&BUFFER_IFACTORY_VTBL, || {
        [
            bfi_qi as *const () as usize,
            bfi_add_ref as *const () as usize,
            bfi_release as *const () as usize,
            bfi_get_iids as *const () as usize,
            bfi_get_rcn as *const () as usize,
            bfi_get_trust as *const () as usize,
            bfi_create as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Completed IAsyncOperation<T> / IAsyncOperationWithProgress<T, P> helper
// ---------------------------------------------------------------------------

static NEXT_ASYNC_ID: AtomicU32 = AtomicU32::new(1);

#[derive(Clone, Copy)]
pub(crate) enum AsyncResultVal {
    Bool(u8),
    U32(u32),
    U64(u64),
    ComPtr(usize),
}

struct RetainedCom(usize);

impl RetainedCom {
    unsafe fn retain(ptr: *mut c_void) -> Arc<Self> {
        com_call_add_ref(ptr);
        Arc::new(Self(ptr as usize))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for RetainedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

#[repr(C)]
struct CompletedAsyncOp {
    vtbl_op: *const usize,
    vtbl_info: *const usize,
    refs: AtomicU32,
    op_iid: Guid,
    id: u32,
    hr: HRESULT,
    has_progress: bool,
    result: AsyncResultVal,
    completed_handler: Mutex<Option<Arc<RetainedCom>>>,
    progress_handler: Mutex<Option<Arc<RetainedCom>>>,
    closed: AtomicBool,
}

impl Drop for CompletedAsyncOp {
    fn drop(&mut self) {
        if let AsyncResultVal::ComPtr(p) = self.result {
            if p != 0 {
                unsafe { com_call_release(p as *mut c_void) };
            }
        }
        let ch = self.completed_handler.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(ch);
        let ph = self.progress_handler.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(ph);
    }
}

static ASYNC_OP_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static ASYNC_OP_PROG_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
static ASYNC_INFO_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

unsafe fn async_from_info(p: *mut c_void) -> *mut CompletedAsyncOp {
    (p as *mut u8).sub(std::mem::offset_of!(CompletedAsyncOp, vtbl_info)) as *mut CompletedAsyncOp
}

unsafe extern "win64" fn ao_qi(
    this: *mut CompletedAsyncOp,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == (*this).op_iid
    {
        ao_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IAsyncInfo {
        ao_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_info) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn ao_add_ref(this: *mut CompletedAsyncOp) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ao_release(this: *mut CompletedAsyncOp) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn ao_get_iids(
    this: *mut CompletedAsyncOp,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let list = [(*this).op_iid, IID_IAsyncInfo];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn ao_get_rcn(_this: *mut CompletedAsyncOp, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    E_NOTIMPL
}
unsafe extern "win64" fn ao_get_trust(_this: *mut CompletedAsyncOp, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn ao_put_progress(
    this: *mut CompletedAsyncOp,
    handler: *mut c_void,
) -> HRESULT {
    let retained = if handler.is_null() {
        None
    } else {
        Some(RetainedCom::retain(handler))
    };
    let prev = {
        let mut g = (*this).progress_handler.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *g, retained)
    };
    drop(prev);
    S_OK
}
unsafe extern "win64" fn ao_get_progress(
    this: *mut CompletedAsyncOp,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let guard = {
        let g = (*this).progress_handler.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref().map(Arc::clone)
    };
    if let Some(h) = guard {
        let p = h.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(out, p);
        drop(h);
    }
    S_OK
}
unsafe extern "win64" fn ao_put_completed(
    this: *mut CompletedAsyncOp,
    handler: *mut c_void,
) -> HRESULT {
    let retained = if handler.is_null() {
        None
    } else {
        Some(RetainedCom::retain(handler))
    };
    let invoke_guard = retained.as_ref().map(Arc::clone);
    let prev = {
        let mut g = (*this).completed_handler.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *g, retained)
    };
    drop(prev);
    // Already completed: invoke completion delegate outside any lock while keeping ref alive.
    if let Some(h) = invoke_guard {
        let status: u64 = if (*this).hr >= 0 { 1 } else { 3 }; // Completed / Error
        let _ = com_call_slot(h.as_ptr(), 3, this as u64, status, 0);
        drop(h);
    }
    S_OK
}
unsafe extern "win64" fn ao_get_completed(
    this: *mut CompletedAsyncOp,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let guard = {
        let g = (*this).completed_handler.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref().map(Arc::clone)
    };
    if let Some(h) = guard {
        let p = h.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(out, p);
        drop(h);
    }
    S_OK
}
unsafe extern "win64" fn ao_get_results(
    this: *mut CompletedAsyncOp,
    out: *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if (*this).closed.load(Ordering::Acquire) {
        return RO_E_CLOSED;
    }
    if (*this).hr < 0 {
        return (*this).hr;
    }
    match (*this).result {
        AsyncResultVal::Bool(b) => std::ptr::write_unaligned(out as *mut u8, b),
        AsyncResultVal::U32(v) => std::ptr::write_unaligned(out as *mut u32, v),
        AsyncResultVal::U64(v) => std::ptr::write_unaligned(out as *mut u64, v),
        AsyncResultVal::ComPtr(p) => {
            if p != 0 {
                com_call_add_ref(p as *mut c_void);
            }
            std::ptr::write_unaligned(out as *mut *mut c_void, p as *mut c_void);
        }
    }
    S_OK
}

unsafe extern "win64" fn ai_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    ao_qi(async_from_info(p), r, o)
}
unsafe extern "win64" fn ai_add_ref(p: *mut c_void) -> u32 {
    ao_add_ref(async_from_info(p))
}
unsafe extern "win64" fn ai_release(p: *mut c_void) -> u32 {
    ao_release(async_from_info(p))
}
unsafe extern "win64" fn ai_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    ao_get_iids(async_from_info(p), c, i)
}
unsafe extern "win64" fn ai_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    ao_get_rcn(async_from_info(p), o)
}
unsafe extern "win64" fn ai_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    ao_get_trust(async_from_info(p), o)
}
unsafe extern "win64" fn ai_get_id(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*async_from_info(p)).id);
    S_OK
}
unsafe extern "win64" fn ai_get_status(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let hr = (*async_from_info(p)).hr;
    std::ptr::write_unaligned(out, if hr >= 0 { 1 } else { 3 }); // Completed / Error
    S_OK
}
unsafe extern "win64" fn ai_get_error_code(p: *mut c_void, out: *mut HRESULT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let hr = (*async_from_info(p)).hr;
    std::ptr::write_unaligned(out, if hr >= 0 { S_OK } else { hr });
    S_OK
}
unsafe extern "win64" fn ai_cancel(_p: *mut c_void) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn ai_close(p: *mut c_void) -> HRESULT {
    (*async_from_info(p)).closed.store(true, Ordering::Release);
    S_OK
}

fn async_op_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_OP_VTBL, || {
        [
            ao_qi as *const () as usize,
            ao_add_ref as *const () as usize,
            ao_release as *const () as usize,
            ao_get_iids as *const () as usize,
            ao_get_rcn as *const () as usize,
            ao_get_trust as *const () as usize,
            ao_put_completed as *const () as usize,
            ao_get_completed as *const () as usize,
            ao_get_results as *const () as usize,
        ]
    })
}
fn async_op_prog_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_OP_PROG_VTBL, || {
        [
            ao_qi as *const () as usize,
            ao_add_ref as *const () as usize,
            ao_release as *const () as usize,
            ao_get_iids as *const () as usize,
            ao_get_rcn as *const () as usize,
            ao_get_trust as *const () as usize,
            ao_put_progress as *const () as usize,
            ao_get_progress as *const () as usize,
            ao_put_completed as *const () as usize,
            ao_get_completed as *const () as usize,
            ao_get_results as *const () as usize,
        ]
    })
}
fn async_info_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_INFO_VTBL, || {
        [
            ai_qi as *const () as usize,
            ai_add_ref as *const () as usize,
            ai_release as *const () as usize,
            ai_get_iids as *const () as usize,
            ai_get_rcn as *const () as usize,
            ai_get_trust as *const () as usize,
            ai_get_id as *const () as usize,
            ai_get_status as *const () as usize,
            ai_get_error_code as *const () as usize,
            ai_cancel as *const () as usize,
            ai_close as *const () as usize,
        ]
    })
}

pub(crate) fn create_completed_async_op(
    op_iid: Guid,
    has_progress: bool,
    hr: HRESULT,
    result: AsyncResultVal,
) -> *mut c_void {
    let obj = Box::into_raw(Box::new(CompletedAsyncOp {
        vtbl_op: if has_progress { async_op_prog_vtbl() } else { async_op_vtbl() },
        vtbl_info: async_info_vtbl(),
        refs: AtomicU32::new(1),
        op_iid,
        id: NEXT_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
        hr,
        has_progress,
        result,
        completed_handler: Mutex::new(None),
        progress_handler: Mutex::new(None),
        closed: AtomicBool::new(false),
    }));
    obj as *mut c_void
}

// ---------------------------------------------------------------------------
// IStorageFolder + IStorageFile + IStorageItem backed by our VFS
// ---------------------------------------------------------------------------

#[repr(C)]
struct StorageFolderObj {
    vtbl_folder: *const usize,
    vtbl_item: *const usize,
    vtbl_internal: *const usize,
    refs: AtomicU32,
    win_path: String,
    is_file: bool,
    simple: bool,
}

static STORAGE_FOLDER_VTBL: OnceLock<[usize; 16]> = OnceLock::new();
static STORAGE_FILE_VTBL: OnceLock<[usize; 18]> = OnceLock::new();
static STORAGE_ITEM_VTBL: OnceLock<[usize; 16]> = OnceLock::new();

unsafe fn sf_from_item(p: *mut c_void) -> *mut StorageFolderObj {
    (p as *mut u8).sub(std::mem::offset_of!(StorageFolderObj, vtbl_item)) as *mut StorageFolderObj
}

unsafe extern "win64" fn sf_qi(
    this: *mut StorageFolderObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let primary_iid = if (*this).is_file { IID_IStorageFile } else { IID_IStorageFolder };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == primary_iid
    {
        sf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IStorageItem {
        sf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_item) as *mut c_void);
        S_OK
    } else if iid == storage_items::IID_STORAGE_ITEM_INTERNAL_CROSS_PROCESS && !(*this).vtbl_internal.is_null() {
        sf_add_ref(this);
        ppv.write_unaligned(std::ptr::addr_of_mut!((*this).vtbl_internal).cast());
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn sf_add_ref(this: *mut StorageFolderObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn sf_release(this: *mut StorageFolderObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn sf_get_iids(
    this: *mut StorageFolderObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let primary = if (*this).is_file { IID_IStorageFile } else { IID_IStorageFolder };
    let list = [primary, IID_IStorageItem];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn sf_get_rcn(this: *mut StorageFolderObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    let rc = if (*this).is_file { RC_STORAGE_FILE } else { RC_STORAGE_FOLDER };
    match rust_to_hstring(rc) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn sf_get_trust(_this: *mut StorageFolderObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}

fn join_win_child(base: &str, name: &str) -> String {
    let trimmed = base.trim_end_matches(['\\', '/']);
    let child = name.trim_start_matches(['\\', '/']);
    format!("{trimmed}\\{child}")
}

unsafe extern "win64" fn sf_create_file_default(
    this: *mut StorageFolderObj,
    name: usize,
    op_out: *mut *mut c_void,
) -> HRESULT {
    sf_create_file(this, name, COLLISION_FAIL_IF_EXISTS, op_out)
}

unsafe extern "win64" fn sf_create_file(
    this: *mut StorageFolderObj,
    name: usize,
    options: i32,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    let child_name = hstring_to_rust(name);
    if child_name.is_empty() {
        return E_INVALIDARG;
    }
    let child_win = join_win_child(&(*this).win_path, &child_name);
    let Some(host_path) = crate::path::to_host(&child_win) else {
        let op = create_completed_async_op(
            IID_IAsyncOperation_StorageFile,
            false,
            E_FAIL,
            AsyncResultVal::ComPtr(0),
        );
        std::ptr::write_unaligned(op_out, op);
        return S_OK;
    };
    if let Some(parent) = host_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let hr = if host_path.exists() {
        match options {
            COLLISION_FAIL_IF_EXISTS => HRESULT_ERROR_ALREADY_EXISTS,
            COLLISION_OPEN_IF_EXISTS => S_OK,
            COLLISION_REPLACE_EXISTING | COLLISION_GENERATE_UNIQUE => {
                std::fs::File::create(&host_path).map(|_| S_OK).unwrap_or(E_FAIL)
            }
            _ => E_INVALIDARG,
        }
    } else {
        std::fs::File::create(&host_path).map(|_| S_OK).unwrap_or(E_FAIL)
    };
    let item_ptr = if hr >= 0 { create_storage_file(child_win) as usize } else { 0 };
    let op = create_completed_async_op(
        IID_IAsyncOperation_StorageFile,
        false,
        hr,
        AsyncResultVal::ComPtr(item_ptr),
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}

unsafe extern "win64" fn sf_create_folder_default(
    this: *mut StorageFolderObj,
    name: usize,
    op_out: *mut *mut c_void,
) -> HRESULT {
    sf_create_folder(this, name, COLLISION_FAIL_IF_EXISTS, op_out)
}

unsafe extern "win64" fn sf_create_folder(
    this: *mut StorageFolderObj,
    name: usize,
    options: i32,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    let child_name = hstring_to_rust(name);
    if child_name.is_empty() {
        return E_INVALIDARG;
    }
    let child_win = join_win_child(&(*this).win_path, &child_name);
    let Some(host_path) = crate::path::to_host(&child_win) else {
        let op = create_completed_async_op(
            IID_IAsyncOperation_StorageFolder,
            false,
            E_FAIL,
            AsyncResultVal::ComPtr(0),
        );
        std::ptr::write_unaligned(op_out, op);
        return S_OK;
    };
    let hr = if host_path.exists() {
        match options {
            COLLISION_FAIL_IF_EXISTS => HRESULT_ERROR_ALREADY_EXISTS,
            COLLISION_OPEN_IF_EXISTS | COLLISION_REPLACE_EXISTING | COLLISION_GENERATE_UNIQUE => {
                S_OK
            }
            _ => E_INVALIDARG,
        }
    } else {
        std::fs::create_dir_all(&host_path).map(|_| S_OK).unwrap_or(E_FAIL)
    };
    let folder_ptr = if hr >= 0 { create_storage_folder(child_win) as usize } else { 0 };
    let op = create_completed_async_op(
        IID_IAsyncOperation_StorageFolder,
        false,
        hr,
        AsyncResultVal::ComPtr(folder_ptr),
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}

unsafe extern "win64" fn sf_get_file_async(
    this: *mut StorageFolderObj,
    name: usize,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    let child_name = hstring_to_rust(name);
    let child_win = join_win_child(&(*this).win_path, &child_name);
    let exists = crate::path::to_host(&child_win).is_some_and(|p| p.is_file());
    let (hr, ptr) = if exists {
        (S_OK, create_storage_file(child_win) as usize)
    } else {
        (HRESULT_ERROR_FILE_NOT_FOUND, 0)
    };
    let op = create_completed_async_op(
        IID_IAsyncOperation_StorageFile,
        false,
        hr,
        AsyncResultVal::ComPtr(ptr),
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}

unsafe extern "win64" fn sf_get_folder_async(
    this: *mut StorageFolderObj,
    name: usize,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    let child_name = hstring_to_rust(name);
    let child_win = join_win_child(&(*this).win_path, &child_name);
    let exists = crate::path::to_host(&child_win).is_some_and(|p| p.is_dir());
    let (hr, ptr) = if exists {
        (S_OK, create_storage_folder(child_win) as usize)
    } else {
        (HRESULT_ERROR_FILE_NOT_FOUND, 0)
    };
    let op = create_completed_async_op(
        IID_IAsyncOperation_StorageFolder,
        false,
        hr,
        AsyncResultVal::ComPtr(ptr),
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}

unsafe extern "win64" fn sf_get_item_async(
    this: *mut StorageFolderObj,
    name: usize,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    let child_name = hstring_to_rust(name);
    let child_win = join_win_child(&(*this).win_path, &child_name);
    let (hr, ptr) = match crate::path::to_host(&child_win) {
        Some(p) if p.is_dir() => {
            let f = create_storage_folder(child_win) as *mut StorageFolderObj;
            (S_OK, std::ptr::addr_of_mut!((*f).vtbl_item) as usize)
        }
        Some(p) if p.is_file() => {
            let f = create_storage_file(child_win) as *mut StorageFolderObj;
            (S_OK, std::ptr::addr_of_mut!((*f).vtbl_item) as usize)
        }
        _ => (HRESULT_ERROR_FILE_NOT_FOUND, 0),
    };
    let op = create_completed_async_op(
        IID_IAsyncOperation_IStorageItem,
        false,
        hr,
        AsyncResultVal::ComPtr(ptr),
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}

unsafe extern "win64" fn sf_unimpl_out(
    _this: *mut StorageFolderObj,
    op_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(op_out);
    E_NOTIMPL
}

fn windows_file_type(win_path: &str) -> &str {
    let leaf = win_path.rsplit(['\\', '/']).next().unwrap_or("");
    match leaf.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < leaf.len() => leaf.get(dot..).unwrap_or(""),
        _ => "",
    }
}

// IStorageFile methods (12 methods after IInspectable)
unsafe extern "win64" fn sfile_get_file_type(
    this: *mut StorageFolderObj,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let ext = windows_file_type(&(*this).win_path);
    match rust_to_hstring(ext) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn sfile_get_content_type(
    _this: *mut StorageFolderObj,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring("application/octet-stream") {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn sfile_notimpl_1(_this: *mut StorageFolderObj, _a: usize) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn sfile_notimpl_2(
    _this: *mut StorageFolderObj,
    _a: usize,
    _b: usize,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn sfile_notimpl_3(
    _this: *mut StorageFolderObj,
    _a: usize,
    _b: usize,
    _c: usize,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn sfile_notimpl_4(
    _this: *mut StorageFolderObj,
    _a: usize,
    _b: usize,
    _c: usize,
    _d: usize,
) -> HRESULT {
    E_NOTIMPL
}

// IStorageItem
unsafe extern "win64" fn si_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    sf_qi(sf_from_item(p), r, o)
}
unsafe extern "win64" fn si_add_ref(p: *mut c_void) -> u32 {
    sf_add_ref(sf_from_item(p))
}
unsafe extern "win64" fn si_release(p: *mut c_void) -> u32 {
    sf_release(sf_from_item(p))
}
unsafe extern "win64" fn si_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    sf_get_iids(sf_from_item(p), c, i)
}
unsafe extern "win64" fn si_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    sf_get_rcn(sf_from_item(p), o)
}
unsafe extern "win64" fn si_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    sf_get_trust(sf_from_item(p), o)
}
unsafe extern "win64" fn si_notimpl_2(_p: *mut c_void, _a: usize, o: *mut *mut c_void) -> HRESULT {
    write_null_out(o);
    E_NOTIMPL
}
unsafe extern "win64" fn si_notimpl_3(
    _p: *mut c_void,
    _a: usize,
    _b: usize,
    o: *mut *mut c_void,
) -> HRESULT {
    write_null_out(o);
    E_NOTIMPL
}
unsafe extern "win64" fn si_notimpl_1(_p: *mut c_void, o: *mut *mut c_void) -> HRESULT {
    write_null_out(o);
    E_NOTIMPL
}
unsafe extern "win64" fn si_get_name(p: *mut c_void, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let path = &(*sf_from_item(p)).win_path;
    let trimmed = path.trim_end_matches(['\\', '/']);
    let name = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    match rust_to_hstring(name) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn si_get_path(p: *mut c_void, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let path = &(*sf_from_item(p)).win_path;
    match rust_to_hstring(path) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn si_get_attributes(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = sf_from_item(p);
    let attrs = if (*obj).is_file {
        FILE_ATTRIBUTE_NORMAL_WINRT
    } else {
        FILE_ATTRIBUTE_DIRECTORY_WINRT
    };
    std::ptr::write_unaligned(out, attrs);
    S_OK
}
unsafe extern "win64" fn si_get_date_created(p: *mut c_void, out: *mut i64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(path) = crate::path::to_host(&(*sf_from_item(p)).win_path) else {
        return E_FAIL;
    };
    let Ok(created) = std::fs::metadata(path).and_then(|meta| meta.created()) else {
        return E_FAIL;
    };
    let Ok(delta) = created.duration_since(std::time::UNIX_EPOCH) else {
        return E_FAIL;
    };
    out.write_unaligned(unix_to_filetime(delta.as_secs() as i64, delta.subsec_nanos() as i64) as i64);
    S_OK
}
unsafe extern "win64" fn si_is_of_type(p: *mut c_void, ty: i32, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let expected = if (*sf_from_item(p)).is_file {
        STORAGE_ITEM_TYPE_FILE
    } else {
        STORAGE_ITEM_TYPE_FOLDER
    };
    std::ptr::write_unaligned(out, (ty == expected) as u8);
    S_OK
}

fn storage_folder_vtbl() -> *const usize {
    register_vtable_once(&STORAGE_FOLDER_VTBL, || {
        [
            sf_qi as *const () as usize,
            sf_add_ref as *const () as usize,
            sf_release as *const () as usize,
            sf_get_iids as *const () as usize,
            sf_get_rcn as *const () as usize,
            sf_get_trust as *const () as usize,
            sf_create_file_default as *const () as usize,
            sf_create_file as *const () as usize,
            sf_create_folder_default as *const () as usize,
            sf_create_folder as *const () as usize,
            sf_get_file_async as *const () as usize,
            sf_get_folder_async as *const () as usize,
            sf_get_item_async as *const () as usize,
            sf_unimpl_out as *const () as usize,
            sf_unimpl_out as *const () as usize,
            sf_unimpl_out as *const () as usize,
        ]
    })
}

fn storage_file_vtbl() -> *const usize {
    register_vtable_once(&STORAGE_FILE_VTBL, || {
        [
            sf_qi as *const () as usize,
            sf_add_ref as *const () as usize,
            sf_release as *const () as usize,
            sf_get_iids as *const () as usize,
            sf_get_rcn as *const () as usize,
            sf_get_trust as *const () as usize,
            sfile_get_file_type as *const () as usize,
            sfile_get_content_type as *const () as usize,
            sfile_notimpl_2 as *const () as usize,
            sfile_notimpl_1 as *const () as usize,
            sfile_notimpl_2 as *const () as usize,
            sfile_notimpl_3 as *const () as usize,
            sfile_notimpl_4 as *const () as usize,
            sfile_notimpl_2 as *const () as usize,
            sfile_notimpl_2 as *const () as usize,
            sfile_notimpl_3 as *const () as usize,
            sfile_notimpl_4 as *const () as usize,
            sfile_notimpl_2 as *const () as usize,
        ]
    })
}

fn storage_item_vtbl() -> *const usize {
    register_vtable_once(&STORAGE_ITEM_VTBL, || {
        [
            si_qi as *const () as usize,
            si_add_ref as *const () as usize,
            si_release as *const () as usize,
            si_get_iids as *const () as usize,
            si_get_rcn as *const () as usize,
            si_get_trust as *const () as usize,
            si_notimpl_2 as *const () as usize,
            si_notimpl_3 as *const () as usize,
            si_notimpl_1 as *const () as usize,
            si_notimpl_2 as *const () as usize,
            si_notimpl_1 as *const () as usize,
            si_get_name as *const () as usize,
            si_get_path as *const () as usize,
            si_get_attributes as *const () as usize,
            si_get_date_created as *const () as usize,
            si_is_of_type as *const () as usize,
        ]
    })
}

/// Create a WinRT `StorageFolder` (`IStorageFolder` + `IStorageItem`) for `win_path`.
pub(crate) unsafe fn create_storage_folder(win_path: String) -> *mut c_void {
    ensure_vfs_dir(&win_path);
    storage_object(win_path, false, false, std::ptr::null()).cast()
}

/// Create a WinRT `StorageFile` (`IStorageFile` + `IStorageItem`) for `win_path`.
pub(crate) unsafe fn create_storage_file(win_path: String) -> *mut c_void {
    storage_object(win_path, true, false, std::ptr::null()).cast()
}

// Parsing a path must never create a directory. Only known-folder callers
// above ensure the directory exists before constructing the shared object.
fn storage_object(win_path: String, is_file: bool, simple: bool, vtbl_internal: *const usize) -> *mut StorageFolderObj {
    Box::into_raw(Box::new(StorageFolderObj {
        vtbl_folder: if is_file { storage_file_vtbl() } else { storage_folder_vtbl() },
        vtbl_item: storage_item_vtbl(),
        vtbl_internal,
        refs: AtomicU32::new(1),
        win_path,
        is_file,
        simple,
    }))
}

// ---------------------------------------------------------------------------
// KnownFolders (`IKnownFoldersStatics`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct KnownFoldersFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static KF_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static KF_STATICS_VTBL: OnceLock<[usize; 13]> = OnceLock::new();

unsafe fn kf_from_statics(p: *mut c_void) -> *mut KnownFoldersFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(KnownFoldersFactoryObj, vtbl_statics))
        as *mut KnownFoldersFactoryObj
}

unsafe extern "win64" fn kff_qi(
    this: *mut KnownFoldersFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        kff_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IKnownFoldersStatics {
        kff_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn kff_add_ref(this: *mut KnownFoldersFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn kff_release(this: *mut KnownFoldersFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn kff_get_iids(
    _this: *mut KnownFoldersFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let list = [IID_IActivationFactory, IID_IKnownFoldersStatics];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn kff_get_rcn(_this: *mut KnownFoldersFactoryObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_KNOWN_FOLDERS) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn kff_get_trust(_this: *mut KnownFoldersFactoryObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn kff_activate(
    _this: *mut KnownFoldersFactoryObj,
    o: *mut *mut c_void,
) -> HRESULT {
    write_null_out(o);
    E_NOTIMPL
}

unsafe extern "win64" fn kfs_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    kff_qi(kf_from_statics(p), r, o)
}
unsafe extern "win64" fn kfs_add_ref(p: *mut c_void) -> u32 {
    kff_add_ref(kf_from_statics(p))
}
unsafe extern "win64" fn kfs_release(p: *mut c_void) -> u32 {
    kff_release(kf_from_statics(p))
}
unsafe extern "win64" fn kfs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    kff_get_iids(kf_from_statics(p), c, i)
}
unsafe extern "win64" fn kfs_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    kff_get_rcn(kf_from_statics(p), o)
}
unsafe extern "win64" fn kfs_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    kff_get_trust(kf_from_statics(p), o)
}
unsafe fn kf_return_sub(sub: &str, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let path = format!("{}\\{sub}", user_vfs_base());
    std::ptr::write_unaligned(out, create_storage_folder(path));
    S_OK
}
unsafe extern "win64" fn kfs_music(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    kf_return_sub("Music", out)
}
unsafe extern "win64" fn kfs_pictures(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    kf_return_sub("Pictures", out)
}
unsafe extern "win64" fn kfs_videos(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    kf_return_sub("Videos", out)
}
unsafe extern "win64" fn kfs_documents(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    kf_return_sub("Documents", out)
}
unsafe extern "win64" fn kfs_homegroup(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_storage_folder(user_vfs_base()));
    S_OK
}
unsafe extern "win64" fn kfs_removable(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_storage_folder("C:\\".into()));
    S_OK
}
unsafe extern "win64" fn kfs_media_servers(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_storage_folder("C:\\".into()));
    S_OK
}

fn kf_factory_vtbl() -> *const usize {
    register_vtable_once(&KF_FACTORY_VTBL, || {
        [
            kff_qi as *const () as usize,
            kff_add_ref as *const () as usize,
            kff_release as *const () as usize,
            kff_get_iids as *const () as usize,
            kff_get_rcn as *const () as usize,
            kff_get_trust as *const () as usize,
            kff_activate as *const () as usize,
        ]
    })
}
fn kf_statics_vtbl() -> *const usize {
    register_vtable_once(&KF_STATICS_VTBL, || {
        [
            kfs_qi as *const () as usize,
            kfs_add_ref as *const () as usize,
            kfs_release as *const () as usize,
            kfs_get_iids as *const () as usize,
            kfs_get_rcn as *const () as usize,
            kfs_get_trust as *const () as usize,
            kfs_music as *const () as usize,
            kfs_pictures as *const () as usize,
            kfs_videos as *const () as usize,
            kfs_documents as *const () as usize,
            kfs_homegroup as *const () as usize,
            kfs_removable as *const () as usize,
            kfs_media_servers as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// InMemoryRandomAccessStream & RandomAccessStreamReference (streams.c)
// ---------------------------------------------------------------------------

struct MemStreamState {
    buf: Vec<u8>,
    pos: usize,
    closed: bool,
}

#[repr(C)]
struct MemStreamObj {
    vtbl_ras: *const usize,
    vtbl_in: *const usize,
    vtbl_out: *const usize,
    vtbl_close: *const usize,
    refs: AtomicU32,
    state: Mutex<MemStreamState>,
}

static MEM_RAS_VTBL: OnceLock<[usize; 15]> = OnceLock::new();
static MEM_IN_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static MEM_OUT_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static MEM_CLOSE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static MEM_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe fn ms_from_in(p: *mut c_void) -> *mut MemStreamObj {
    (p as *mut u8).sub(std::mem::offset_of!(MemStreamObj, vtbl_in)) as *mut MemStreamObj
}
unsafe fn ms_from_out(p: *mut c_void) -> *mut MemStreamObj {
    (p as *mut u8).sub(std::mem::offset_of!(MemStreamObj, vtbl_out)) as *mut MemStreamObj
}
unsafe fn ms_from_close(p: *mut c_void) -> *mut MemStreamObj {
    (p as *mut u8).sub(std::mem::offset_of!(MemStreamObj, vtbl_close)) as *mut MemStreamObj
}

unsafe extern "win64" fn ms_qi(
    this: *mut MemStreamObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let target = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IRandomAccessStream
    {
        this as *mut c_void
    } else if iid == IID_IInputStream {
        std::ptr::addr_of_mut!((*this).vtbl_in) as *mut c_void
    } else if iid == IID_IOutputStream {
        std::ptr::addr_of_mut!((*this).vtbl_out) as *mut c_void
    } else if iid == IID_IClosable {
        std::ptr::addr_of_mut!((*this).vtbl_close) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    ms_add_ref(this);
    std::ptr::write_unaligned(ppv, target);
    S_OK
}
unsafe extern "win64" fn ms_add_ref(this: *mut MemStreamObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ms_release(this: *mut MemStreamObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn ms_get_iids(
    _this: *mut MemStreamObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let list = [IID_IRandomAccessStream, IID_IInputStream, IID_IOutputStream, IID_IClosable];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn ms_get_rcn(_this: *mut MemStreamObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_IN_MEMORY_STREAM) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn ms_get_trust(_this: *mut MemStreamObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn ms_get_size(this: *mut MemStreamObj, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        std::ptr::write_unaligned(out, 0);
        return RO_E_CLOSED;
    }
    std::ptr::write_unaligned(out, st.buf.len() as u64);
    S_OK
}
unsafe extern "win64" fn ms_put_size(this: *mut MemStreamObj, size: u64) -> HRESULT {
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return RO_E_CLOSED;
    }
    let Ok(new_len) = usize::try_from(size) else {
        return E_OUTOFMEMORY;
    };
    if new_len > st.buf.len() {
        let add = new_len - st.buf.len();
        if st.buf.try_reserve(add).is_err() {
            return E_OUTOFMEMORY;
        }
    }
    st.buf.resize(new_len, 0);
    S_OK
}
unsafe extern "win64" fn ms_get_input_at(
    this: *mut MemStreamObj,
    pos: u64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return RO_E_CLOSED;
    }
    st.pos = pos as usize;
    drop(st);
    ms_add_ref(this);
    std::ptr::write_unaligned(out, std::ptr::addr_of_mut!((*this).vtbl_in) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn ms_get_output_at(
    this: *mut MemStreamObj,
    pos: u64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return RO_E_CLOSED;
    }
    st.pos = pos as usize;
    drop(st);
    ms_add_ref(this);
    std::ptr::write_unaligned(out, std::ptr::addr_of_mut!((*this).vtbl_out) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn ms_get_pos(this: *mut MemStreamObj, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, st.pos as u64);
    if st.closed { RO_E_CLOSED } else { S_OK }
}
unsafe extern "win64" fn ms_seek(this: *mut MemStreamObj, pos: u64) -> HRESULT {
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return RO_E_CLOSED;
    }
    st.pos = pos as usize;
    S_OK
}
unsafe extern "win64" fn ms_clone(this: *mut MemStreamObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let snapshot = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return RO_E_CLOSED;
        }
        st.buf.clone()
    };
    let cloned = create_mem_stream_with(snapshot);
    std::ptr::write_unaligned(out, cloned);
    S_OK
}
unsafe extern "win64" fn ms_can_read(_this: *mut MemStreamObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn ms_can_write(_this: *mut MemStreamObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}

// IInputStream
unsafe extern "win64" fn msi_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    ms_qi(ms_from_in(p), r, o)
}
unsafe extern "win64" fn msi_add_ref(p: *mut c_void) -> u32 {
    ms_add_ref(ms_from_in(p))
}
unsafe extern "win64" fn msi_release(p: *mut c_void) -> u32 {
    ms_release(ms_from_in(p))
}
unsafe extern "win64" fn msi_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    ms_get_iids(ms_from_in(p), c, i)
}
unsafe extern "win64" fn msi_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    ms_get_rcn(ms_from_in(p), o)
}
unsafe extern "win64" fn msi_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    ms_get_trust(ms_from_in(p), o)
}
unsafe extern "win64" fn msi_read_async(
    p: *mut c_void,
    buffer: *mut c_void,
    count: u32,
    _options: u32,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    if buffer.is_null() {
        return E_POINTER;
    }
    let obj = ms_from_in(p);
    // Read capacity & byte access OUTSIDE the stream mutex!
    let mut cap: u32 = 0;
    let hr_cap = com_call_slot(buffer, 6, &mut cap as *mut u32 as u64, 0, 0);
    if hr_cap < 0 {
        return hr_cap;
    }
    if cap < count {
        return E_INVALIDARG;
    }
    let mut bba: *mut c_void = std::ptr::null_mut();
    let hr_qi = com_call_qi(buffer, &IID_IBufferByteAccess, &mut bba);
    if hr_qi < 0 || bba.is_null() {
        return if hr_qi < 0 { hr_qi } else { E_NOINTERFACE };
    }
    let mut dst_ptr: *mut u8 = std::ptr::null_mut();
    let hr_buf = com_call_slot(bba, 3, &mut dst_ptr as *mut *mut u8 as u64, 0, 0);
    com_call_release(bba);
    if hr_buf < 0 {
        return hr_buf;
    }

    let chunk = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return RO_E_CLOSED;
        }
        let avail = st.buf.len().saturating_sub(st.pos);
        let n = (count as usize).min(avail);
        let slice = if n == 0 {
            Vec::new()
        } else {
            st.buf[st.pos..st.pos + n].to_vec()
        };
        st.pos = st.pos.saturating_add(n);
        slice
    };
    if !chunk.is_empty() && !dst_ptr.is_null() {
        std::ptr::copy_nonoverlapping(chunk.as_ptr(), dst_ptr, chunk.len());
    }
    let _ = com_call_slot(buffer, 8, chunk.len() as u64, 0, 0); // IBuffer::put_Length
    com_call_add_ref(buffer);
    let op = create_completed_async_op(
        IID_IAsyncOperationWithProgress_IBuffer_UINT32,
        true,
        S_OK,
        AsyncResultVal::ComPtr(buffer as usize),
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}

// IOutputStream
unsafe extern "win64" fn mso_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    ms_qi(ms_from_out(p), r, o)
}
unsafe extern "win64" fn mso_add_ref(p: *mut c_void) -> u32 {
    ms_add_ref(ms_from_out(p))
}
unsafe extern "win64" fn mso_release(p: *mut c_void) -> u32 {
    ms_release(ms_from_out(p))
}
unsafe extern "win64" fn mso_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    ms_get_iids(ms_from_out(p), c, i)
}
unsafe extern "win64" fn mso_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    ms_get_rcn(ms_from_out(p), o)
}
unsafe extern "win64" fn mso_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    ms_get_trust(ms_from_out(p), o)
}
unsafe extern "win64" fn mso_write_async(
    p: *mut c_void,
    buffer: *mut c_void,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    if buffer.is_null() {
        return E_POINTER;
    }
    let obj = ms_from_out(p);
    let mut len: u32 = 0;
    let hr_len = com_call_slot(buffer, 7, &mut len as *mut u32 as u64, 0, 0);
    if hr_len < 0 {
        return hr_len;
    }
    let mut src_bytes = Vec::new();
    if len > 0 {
        let mut bba: *mut c_void = std::ptr::null_mut();
        let hr_qi = com_call_qi(buffer, &IID_IBufferByteAccess, &mut bba);
        if hr_qi < 0 || bba.is_null() {
            return if hr_qi < 0 { hr_qi } else { E_NOINTERFACE };
        }
        let mut src_ptr: *mut u8 = std::ptr::null_mut();
        let hr_buf = com_call_slot(bba, 3, &mut src_ptr as *mut *mut u8 as u64, 0, 0);
        com_call_release(bba);
        if hr_buf < 0 {
            return hr_buf;
        }
        if !src_ptr.is_null() {
            if src_bytes.try_reserve_exact(len as usize).is_err() {
                return E_OUTOFMEMORY;
            }
            src_bytes.resize(len as usize, 0);
            std::ptr::copy_nonoverlapping(src_ptr, src_bytes.as_mut_ptr(), len as usize);
        }
    }
    {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return RO_E_CLOSED;
        }
        if !src_bytes.is_empty() {
            let Some(end) = st.pos.checked_add(src_bytes.len()) else {
                return E_OUTOFMEMORY;
            };
            if end > st.buf.len() {
                let add = end - st.buf.len();
                if st.buf.try_reserve(add).is_err() {
                    return E_OUTOFMEMORY;
                }
                st.buf.resize(end, 0);
            }
            let pos = st.pos;
            st.buf[pos..end].copy_from_slice(&src_bytes);
            st.pos = end;
        }
    }
    let op = create_completed_async_op(
        IID_IAsyncOperationWithProgress_UINT32_UINT32,
        true,
        S_OK,
        AsyncResultVal::U32(src_bytes.len() as u32),
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}
unsafe extern "win64" fn mso_flush_async(p: *mut c_void, op_out: *mut *mut c_void) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    let closed = (*ms_from_out(p)).state.lock().unwrap_or_else(|e| e.into_inner()).closed;
    if closed {
        return RO_E_CLOSED;
    }
    let op = create_completed_async_op(
        IID_IAsyncOperation_boolean,
        false,
        S_OK,
        AsyncResultVal::Bool(1),
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}

// IClosable
unsafe extern "win64" fn msc_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    ms_qi(ms_from_close(p), r, o)
}
unsafe extern "win64" fn msc_add_ref(p: *mut c_void) -> u32 {
    ms_add_ref(ms_from_close(p))
}
unsafe extern "win64" fn msc_release(p: *mut c_void) -> u32 {
    ms_release(ms_from_close(p))
}
unsafe extern "win64" fn msc_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    ms_get_iids(ms_from_close(p), c, i)
}
unsafe extern "win64" fn msc_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    ms_get_rcn(ms_from_close(p), o)
}
unsafe extern "win64" fn msc_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    ms_get_trust(ms_from_close(p), o)
}
unsafe extern "win64" fn msc_close(p: *mut c_void) -> HRESULT {
    let mut st = (*ms_from_close(p)).state.lock().unwrap_or_else(|e| e.into_inner());
    st.closed = true;
    S_OK
}

fn mem_ras_vtbl() -> *const usize {
    register_vtable_once(&MEM_RAS_VTBL, || {
        [
            ms_qi as *const () as usize,
            ms_add_ref as *const () as usize,
            ms_release as *const () as usize,
            ms_get_iids as *const () as usize,
            ms_get_rcn as *const () as usize,
            ms_get_trust as *const () as usize,
            ms_get_size as *const () as usize,
            ms_put_size as *const () as usize,
            ms_get_input_at as *const () as usize,
            ms_get_output_at as *const () as usize,
            ms_get_pos as *const () as usize,
            ms_seek as *const () as usize,
            ms_clone as *const () as usize,
            ms_can_read as *const () as usize,
            ms_can_write as *const () as usize,
        ]
    })
}
fn mem_in_vtbl() -> *const usize {
    register_vtable_once(&MEM_IN_VTBL, || {
        [
            msi_qi as *const () as usize,
            msi_add_ref as *const () as usize,
            msi_release as *const () as usize,
            msi_get_iids as *const () as usize,
            msi_get_rcn as *const () as usize,
            msi_get_trust as *const () as usize,
            msi_read_async as *const () as usize,
        ]
    })
}
fn mem_out_vtbl() -> *const usize {
    register_vtable_once(&MEM_OUT_VTBL, || {
        [
            mso_qi as *const () as usize,
            mso_add_ref as *const () as usize,
            mso_release as *const () as usize,
            mso_get_iids as *const () as usize,
            mso_get_rcn as *const () as usize,
            mso_get_trust as *const () as usize,
            mso_write_async as *const () as usize,
            mso_flush_async as *const () as usize,
        ]
    })
}
fn mem_close_vtbl() -> *const usize {
    register_vtable_once(&MEM_CLOSE_VTBL, || {
        [
            msc_qi as *const () as usize,
            msc_add_ref as *const () as usize,
            msc_release as *const () as usize,
            msc_get_iids as *const () as usize,
            msc_get_rcn as *const () as usize,
            msc_get_trust as *const () as usize,
            msc_close as *const () as usize,
        ]
    })
}

fn create_mem_stream_with(buf: Vec<u8>) -> *mut c_void {
    let obj = Box::into_raw(Box::new(MemStreamObj {
        vtbl_ras: mem_ras_vtbl(),
        vtbl_in: mem_in_vtbl(),
        vtbl_out: mem_out_vtbl(),
        vtbl_close: mem_close_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(MemStreamState {
            buf,
            pos: 0,
            closed: false,
        }),
    }));
    obj as *mut c_void
}

struct MemFactoryInner;

unsafe extern "win64" fn mf_qi(
    this: *mut ComObj<MemFactoryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IInspectable, IID_IAgileObject, IID_IActivationFactory],
    )
}
unsafe extern "win64" fn mf_get_iids(
    _this: *mut ComObj<MemFactoryInner>,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let mem = CoTaskMemAlloc(std::mem::size_of::<Guid>()) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(mem, IID_IActivationFactory);
    std::ptr::write_unaligned(c, 1);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn mf_get_rcn(
    _this: *mut ComObj<MemFactoryInner>,
    o: *mut usize,
) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_IN_MEMORY_STREAM) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn mf_get_trust(
    _this: *mut ComObj<MemFactoryInner>,
    o: *mut i32,
) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn mf_activate(
    _this: *mut ComObj<MemFactoryInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_mem_stream_with(Vec::new()));
    S_OK
}
fn mem_factory_vtbl() -> *const usize {
    register_vtable_once(&MEM_FACTORY_VTBL, || {
        [
            mf_qi as *const () as usize,
            com_add_ref::<MemFactoryInner> as *const () as usize,
            com_release::<MemFactoryInner> as *const () as usize,
            mf_get_iids as *const () as usize,
            mf_get_rcn as *const () as usize,
            mf_get_trust as *const () as usize,
            mf_activate as *const () as usize,
        ]
    })
}

// RandomAccessStreamReference statics
#[repr(C)]
struct RasRefFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}
static RASREF_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static RASREF_STATICS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

unsafe fn rrf_from_s(p: *mut c_void) -> *mut RasRefFactoryObj {
    (p as *mut u8).sub(std::mem::offset_of!(RasRefFactoryObj, vtbl_statics))
        as *mut RasRefFactoryObj
}
unsafe extern "win64" fn rrf_qi(
    this: *mut RasRefFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        rrf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IRandomAccessStreamReferenceStatics {
        rrf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn rrf_add_ref(this: *mut RasRefFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn rrf_release(this: *mut RasRefFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn rrf_get_iids(
    _this: *mut RasRefFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if c.is_null() || i.is_null() {
        return E_POINTER;
    }
    let list = [IID_IActivationFactory, IID_IRandomAccessStreamReferenceStatics];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(idx), *g);
    }
    std::ptr::write_unaligned(c, list.len() as u32);
    std::ptr::write_unaligned(i, mem);
    S_OK
}
unsafe extern "win64" fn rrf_get_rcn(_this: *mut RasRefFactoryObj, o: *mut usize) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RC_STREAM_REF) {
        Ok(h) => {
            std::ptr::write_unaligned(o, h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn rrf_get_trust(_this: *mut RasRefFactoryObj, o: *mut i32) -> HRESULT {
    if o.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(o, 0);
    S_OK
}
unsafe extern "win64" fn rrf_activate(
    _this: *mut RasRefFactoryObj,
    o: *mut *mut c_void,
) -> HRESULT {
    write_null_out(o);
    E_NOTIMPL
}
unsafe extern "win64" fn rrs_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    rrf_qi(rrf_from_s(p), r, o)
}
unsafe extern "win64" fn rrs_add_ref(p: *mut c_void) -> u32 {
    rrf_add_ref(rrf_from_s(p))
}
unsafe extern "win64" fn rrs_release(p: *mut c_void) -> u32 {
    rrf_release(rrf_from_s(p))
}
unsafe extern "win64" fn rrs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    rrf_get_iids(rrf_from_s(p), c, i)
}
unsafe extern "win64" fn rrs_get_rcn(p: *mut c_void, o: *mut usize) -> HRESULT {
    rrf_get_rcn(rrf_from_s(p), o)
}
unsafe extern "win64" fn rrs_get_trust(p: *mut c_void, o: *mut i32) -> HRESULT {
    rrf_get_trust(rrf_from_s(p), o)
}
unsafe extern "win64" fn rrs_create_notimpl(
    _p: *mut c_void,
    arg: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if arg.is_null() { E_POINTER } else { E_NOTIMPL }
}

fn rasref_factory_vtbl() -> *const usize {
    register_vtable_once(&RASREF_FACTORY_VTBL, || {
        [
            rrf_qi as *const () as usize,
            rrf_add_ref as *const () as usize,
            rrf_release as *const () as usize,
            rrf_get_iids as *const () as usize,
            rrf_get_rcn as *const () as usize,
            rrf_get_trust as *const () as usize,
            rrf_activate as *const () as usize,
        ]
    })
}
fn rasref_statics_vtbl() -> *const usize {
    register_vtable_once(&RASREF_STATICS_VTBL, || {
        [
            rrs_qi as *const () as usize,
            rrs_add_ref as *const () as usize,
            rrs_release as *const () as usize,
            rrs_get_iids as *const () as usize,
            rrs_get_rcn as *const () as usize,
            rrs_get_trust as *const () as usize,
            rrs_create_notimpl as *const () as usize,
            rrs_create_notimpl as *const () as usize,
            rrs_create_notimpl as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// WinRT activation & DLL exports + additional windows.storage.spec Win32 exports
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    match class_name {
        RC_KNOWN_FOLDERS => {
            let obj = Box::into_raw(Box::new(KnownFoldersFactoryObj {
                vtbl_factory: kf_factory_vtbl(),
                vtbl_statics: kf_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = kff_qi(obj, iid, out);
            kff_release(obj);
            Some(hr)
        }
        RC_BUFFER => {
            let obj = Box::into_raw(Box::new(BufferFactoryObj {
                vtbl_act: buffer_factory_vtbl(),
                vtbl_bf: buffer_ifactory_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = bfa_qi(obj, iid, out);
            bfa_release(obj);
            Some(hr)
        }
        RC_IN_MEMORY_STREAM => {
            let obj = ComObj::new(mem_factory_vtbl(), MemFactoryInner);
            let hr = mf_qi(obj, iid, out);
            ComObj::release(obj);
            Some(hr)
        }
        RC_STREAM_REF => {
            let obj = Box::into_raw(Box::new(RasRefFactoryObj {
                vtbl_factory: rasref_factory_vtbl(),
                vtbl_statics: rasref_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = rrf_qi(obj, iid, out);
            rrf_release(obj);
            Some(hr)
        }
        _ => None,
    }
}

pub unsafe extern "win64" fn DllMain(_inst: HINSTANCE, _reason: DWORD, _res: *mut c_void) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    try_get_activation_factory(&name, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if let Some(hr) = mru115::get_class_object(_rclsid, _riid, ppv) {
        return hr;
    }
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// Remaining windows.storage.spec Win32 exports not already in shell32.rs
pub use shell32::{
    SHChangeNotification_Lock, SHChangeNotification_Unlock,
    SHChangeNotifyDeregister, SHChangeNotifyRegister, SHGetSetSettings, SHRestricted,
};
// @exports SHChangeNotification_Lock SHChangeNotification_Unlock
// @exports SHChangeNotifyDeregister SHChangeNotifyRegister SHGetSetSettings SHRestricted

pub unsafe extern "win64" fn IsLFNDriveW(path: LPCWSTR) -> BOOL {
    shell32::IsLFNDriveW(path)
}

pub unsafe extern "win64" fn SHFlushSFCache() {}

pub unsafe extern "win64" fn SHCLSIDFromString(str_w: LPCWSTR, clsid: *mut u8) -> HRESULT {
    crate::misc::ole32::CLSIDFromString(str_w, clsid)
}

pub unsafe extern "win64" fn SHILCreateFromPath(
    path: LPCWSTR,
    ppidl: *mut *mut u8,
    attrs: *mut u32,
) -> HRESULT {
    shell32::SHILCreateFromPath(path, ppidl, attrs)
}

pub unsafe extern "win64" fn SHGetSpecialFolderLocation(
    hwnd: HWND,
    csidl: i32,
    ppidl: *mut *mut u8,
) -> HRESULT {
    shell32::SHGetFolderLocation(hwnd, csidl, std::ptr::null_mut(), 0, ppidl)
}

pub unsafe extern "win64" fn SHGetFolderPathEx(
    rfid: *const u8,
    dw_flags: u32,
    h_token: HANDLE,
    psz_path: LPWSTR,
    cch_path: u32,
) -> HRESULT {
    if psz_path.is_null() || cch_path == 0 {
        return E_INVALIDARG;
    }
    let mut raw: LPWSTR = std::ptr::null_mut();
    let hr = shell32::SHGetKnownFolderPath(rfid, dw_flags, h_token, &mut raw);
    if hr < 0 || raw.is_null() {
        return hr;
    }
    let units = strings::wide_vec_unaligned(raw);
    crate::misc::ole32::CoTaskMemFree(raw as *mut c_void);
    if units.len() + 1 > cch_path as usize {
        return 0x8007_007Au32 as i32; // HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER)
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(psz_path.add(i), u);
    }
    std::ptr::write_unaligned(psz_path.add(units.len()), 0u16);
    S_OK
}

pub unsafe extern "win64" fn SHGetKnownFolderItem(
    rfid: *const u8,
    flags: u32,
    token: HANDLE,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    shell32::SHGetKnownFolderItem(rfid, flags, token, riid, ppv)
}

pub unsafe extern "win64" fn PathIsExe(path: LPCWSTR) -> BOOL {
    shell32::PathIsExe(path)
}

// Wine 12.0-rc2 dlls/shell32/shellpath.c, Copyright 1997 Marcus Meissner,
// 1998-2002 Juergen Schmied, 2004 Juan Lang and Wine contributors.
// SPDX-License-Identifier: LGPL-2.1-or-later
pub unsafe extern "win64" fn PathCleanupSpec(dir: LPCWSTR, spec: LPWSTR) -> i32 {
    const PCS_REPLACEDCHAR: u32 = 1;
    const PCS_FATAL: u32 = 0x8000_0000;
    const PCS_PATHTOOLONG: u32 = 8;
    if spec.is_null() {
        return 0;
    }
    let prefix = strings::wcslen(dir);
    let mut status = 0;
    let mut index = 0;
    loop {
        let c = spec.add(index).read_unaligned();
        if c == 0 {
            break;
        }
        if matches!(super::shlwapi::PathGetCharTypeW(c), 0 | 4 | 8) {
            spec.add(index).write_unaligned(b'-' as u16);
            status |= PCS_REPLACEDCHAR;
        }
        index += 1;
        if prefix + index >= 260 {
            status |= PCS_FATAL | PCS_PATHTOOLONG;
            break;
        }
    }
    spec.add(index).write_unaligned(0);
    status as i32
}

// The first collision receives " (2)" before the last extension. A suffix
// that will not fit fails without truncating or overwriting the caller's name.
pub(crate) fn unique_shell_name(
    original: &[u16],
    extension: usize,
    cap: usize,
    exists: impl Fn(&[u16]) -> bool,
) -> Option<Vec<u16>> {
    let mut candidate = original.to_vec();
    let mut next = 2u32;
    loop {
        if candidate.len() >= cap {
            return None;
        }
        candidate.push(0);
        if !exists(&candidate) {
            return Some(candidate);
        }
        candidate.truncate(extension);
        candidate.extend(format!(" ({next})").encode_utf16());
        candidate.extend_from_slice(&original[extension..]);
        next = next.checked_add(1)?;
    }
}

pub unsafe extern "win64" fn PathMakeUniqueName(
    dst: LPWSTR,
    cap: u32,
    short: LPCWSTR,
    long: LPCWSTR,
    dir: LPCWSTR,
) -> BOOL {
    let name = if long.is_null() { short } else { long };
    if dst.is_null() || cap == 0 || name.is_null() || name.read_unaligned() == 0 {
        return FALSE;
    }
    let mut base = [0u16; 260];
    if shell32::PathCombineW(base.as_mut_ptr(), dir, name).is_null() {
        return FALSE;
    }
    let full = strings::wide_vec_unaligned(base.as_ptr());
    let ext = shell32::PathFindExtensionW(base.as_ptr());
    let offset = (ext as usize - base.as_ptr() as usize) / 2;
    let Some(output) = unique_shell_name(&full, offset, (cap as usize).min(260), |candidate| {
        shell32::PathFileExistsW(candidate.as_ptr()) != FALSE
    }) else {
        return FALSE;
    };
    std::ptr::copy_nonoverlapping(output.as_ptr().cast::<u8>(), dst.cast(), output.len() * 2);
    TRUE
}

pub unsafe extern "win64" fn PathYetAnotherMakeUniqueName(
    psz_unique_name: LPWSTR,
    psz_path: LPCWSTR,
    psz_short: LPCWSTR,
    psz_long: LPCWSTR,
) -> BOOL {
    PathMakeUniqueName(psz_unique_name, 260, psz_short, psz_long, psz_path)
}

pub unsafe extern "win64" fn ILAppendID(
    pidl: *mut u8,
    pmkid: *const u8,
    f_append: BOOL,
) -> *mut u8 {
    shell32::ILAppendID(pidl, pmkid, f_append)
}

pub unsafe extern "win64" fn ILFindChild(pidl_parent: *const u8, pidl_child: *const u8) -> *mut u8 {
    shell32::ILFindChild(pidl_parent, pidl_child)
}

pub unsafe extern "win64" fn ILIsParent(
    pidl1: *const u8,
    pidl2: *const u8,
    f_immediate: BOOL,
) -> BOOL {
    shell32::ILIsParent(pidl1, pidl2, f_immediate)
}

pub unsafe extern "win64" fn ILSaveToStream(pstm: *mut c_void, pidl: *const u8) -> HRESULT {
    shell32::ILSaveToStream(pstm, pidl)
}
pub unsafe extern "win64" fn SHCreateStdEnumFmtEtc(
    cfmt: u32,
    afmt: *const c_void,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    shell32::SHCreateStdEnumFmtEtc(cfmt, afmt, ppenum)
}
pub unsafe extern "win64" fn SHFindFiles(pidl_root: *const u8, pidl_saved: *const u8) -> BOOL {
    shell32::SHFindFiles(pidl_root, pidl_saved)
}
pub use shell32::{SHAssocEnumHandlers, SHAssocEnumHandlersForProtocolByApplication};
// @exports SHAssocEnumHandlers SHAssocEnumHandlersForProtocolByApplication
pub unsafe extern "win64" fn SHBindToFolderIDListParent(
    psf_root: *mut c_void,
    pidl: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
    ppidl_last: *mut *const u8,
) -> HRESULT {
    shell32::SHBindToFolderIDListParent(psf_root, pidl, riid, ppv, ppidl_last)
}
pub unsafe extern "win64" fn SHBindToObject(
    psf: *mut c_void,
    pidl: *const u8,
    pbc: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    shell32::SHBindToObject(psf, pidl, pbc, riid, ppv)
}
pub unsafe extern "win64" fn SHBindToParent(
    pidl: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
    ppidl_last: *mut *const u8,
) -> HRESULT {
    shell32::SHBindToParent(pidl, riid, ppv, ppidl_last)
}
pub use shell32::SHCreateAssociationRegistration;
// @exports SHCreateAssociationRegistration
pub unsafe extern "win64" fn SHCreateDataObject(
    pidl_folder: *const u8,
    cidl: u32,
    apidl: *const *const u8,
    pdt_inner: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    shell32::SHCreateDataObject(pidl_folder, cidl, apidl, pdt_inner, riid, ppv)
}
pub unsafe extern "win64" fn SHCreateItemWithParent(
    pidl_parent: *const u8,
    psf_parent: *mut c_void,
    pidl: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    shell32::SHCreateItemWithParent(pidl_parent, psf_parent, pidl, riid, ppv)
}
pub unsafe extern "win64" fn SHCreateShellItemArray(
    pidl_parent: *const u8,
    psf: *mut c_void,
    cidl: u32,
    ppidl: *const *const u8,
    ppsi_arr: *mut *mut c_void,
) -> HRESULT {
    shell32::SHCreateShellItemArray(pidl_parent, psf, cidl, ppidl, ppsi_arr)
}
pub unsafe extern "win64" fn SHCreateShellItemArrayFromDataObject(
    pdo: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    shell32::SHCreateShellItemArrayFromDataObject(pdo, riid, ppv)
}
pub unsafe extern "win64" fn SHCreateShellItemArrayFromIDLists(
    cidl: u32,
    rgpidl: *const *const u8,
    ppsi_arr: *mut *mut c_void,
) -> HRESULT {
    shell32::SHCreateShellItemArrayFromIDLists(cidl, rgpidl, ppsi_arr)
}
pub unsafe extern "win64" fn SHCreateShellItemArrayFromShellItem(
    psi: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    shell32::SHCreateShellItemArrayFromShellItem(psi, riid, ppv)
}
pub unsafe extern "win64" fn SHGetDesktopFolder(ppshf: *mut *mut c_void) -> HRESULT {
    shell32::SHGetDesktopFolder(ppshf)
}
pub unsafe extern "win64" fn SHGetInstanceExplorer(ppunk: *mut *mut c_void) -> HRESULT {
    super::shcore::GetProcessReference(ppunk)
}
pub unsafe extern "win64" fn SHGetItemFromObject(
    punk: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    shell32::SHGetItemFromObject(punk, riid, ppv)
}
pub unsafe extern "win64" fn SHGetStockIconInfo(
    _siid: u32,
    _uflags: u32,
    _psii: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn SHHandleUpdateImage(_pidl_extra: *const u8) -> i32 {
    -1
}
pub use shell32::SHOpenFolderAndSelectItems;
// @exports SHOpenFolderAndSelectItems
pub use shell32::SHSetLocalizedName;
// @exports SHSetLocalizedName

// Windows SDK ShObjIdl_core.h declares IShellItem*, REFPROPERTYKEY,
// PROPVARIANT*. The temporary store is owned by that item.
pub unsafe extern "win64" fn SHGetTemporaryPropertyForItem(
    item: *mut c_void,
    key: *const u8,
    value: *mut c_void,
) -> HRESULT {
    shell32::get_temporary_property_for_item(item, key, value.cast())
}
pub unsafe extern "win64" fn SHSetTemporaryPropertyForItem(
    item: *mut c_void,
    key: *const u8,
    value: *const c_void,
) -> HRESULT {
    shell32::SHSetTemporaryPropertyForItem(item, key, value.cast())
}
pub use shell32::{SHUpdateImageA, SHUpdateImageW};
// @exports SHUpdateImageA SHUpdateImageW

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::WindowsDeleteString;

    #[test]
    fn shell_names_keep_extension_and_distinguish_capacity_from_collisions() {
        let name = strings::to_wide(r"C:\app\config.ini");
        let ext = name.len() - 4;
        let unique = unique_shell_name(&name, ext, 260, |s| {
            matches!(String::from_utf16_lossy(&s[..s.len()-1]).as_str(), r"C:\app\config.ini" | r"C:\app\config (2).ini")
        }).unwrap();
        assert_eq!(unique, strings::to_wide_z(r"C:\app\config (3).ini"));
        assert!(unique_shell_name(&name, ext, name.len()+1, |_| true).is_none());
        unsafe {
            let mut spec = strings::to_wide_z("q?x:\u{0001}é");
            assert_eq!(PathCleanupSpec(std::ptr::null(), spec.as_mut_ptr()), 1);
            assert_eq!(strings::from_wide(spec.as_ptr()), "q-x--é");
            let dir = strings::to_wide_z(&"a".repeat(258));
            let mut spec = strings::to_wide_z("abc");
            assert_eq!(PathCleanupSpec(dir.as_ptr(), spec.as_mut_ptr()) as u32, 0x8000_0008);
            assert_eq!(strings::from_wide(spec.as_ptr()), "ab");
            assert_eq!(PathIsExe(strings::to_wide_z(r"C:\test.SCF").as_ptr()), TRUE);
            assert_eq!(PathIsExe(strings::to_wide_z(r"C:\test.scr.txt").as_ptr()), FALSE);
        }
    }

    #[test]
    fn known_folders_storage_folder_and_in_memory_stream() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // KnownFolders.DocumentsLibrary -> IStorageFolder -> IStorageItem::get_Path
            let kf_cls = rust_to_hstring(RC_KNOWN_FOLDERS).unwrap();
            let mut kf_f: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(kf_cls, &mut kf_f), S_OK);
            let _ = WindowsDeleteString(kf_cls);

            let mut kf_s: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(kf_f, &IID_IKnownFoldersStatics, &mut kf_s), S_OK);

            let mut docs_folder: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(kf_s, 9, &mut docs_folder as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!docs_folder.is_null());

            let mut item: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(docs_folder, &IID_IStorageItem, &mut item), S_OK);

            let mut path_h: usize = 0;
            let mut name_h: usize = 0;
            assert_eq!(com_call_slot(item, 12, &mut path_h as *mut usize as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(item, 11, &mut name_h as *mut usize as u64, 0, 0), S_OK);
            assert!(hstring_to_rust(path_h).ends_with("\\Documents"));
            assert_eq!(hstring_to_rust(name_h), "Documents");
            let _ = WindowsDeleteString(path_h);
            let _ = WindowsDeleteString(name_h);

            // InMemoryRandomAccessStream write -> seek(0) -> read round-trip using Buffer
            let ms_cls = rust_to_hstring(RC_IN_MEMORY_STREAM).unwrap();
            let mut ms_f: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(ms_cls, &mut ms_f), S_OK);
            let _ = WindowsDeleteString(ms_cls);

            let mut ras: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(ms_f, 6, &mut ras as *mut *mut c_void as u64, 0, 0), S_OK);

            let mut out_s: *mut c_void = std::ptr::null_mut();
            let mut in_s: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ras, &IID_IOutputStream, &mut out_s), S_OK);
            assert_eq!(com_call_qi(ras, &IID_IInputStream, &mut in_s), S_OK);

            let payload = b"Hello WinRT Stream!";
            let wbuf = create_buffer(32, payload).unwrap();
            let mut wop: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(out_s, 6, wbuf as u64, &mut wop as *mut *mut c_void as u64, 0),
                S_OK
            );
            let mut written: u32 = 0;
            assert_eq!(com_call_slot(wop, 10, &mut written as *mut u32 as u64, 0, 0), S_OK);
            assert_eq!(written, payload.len() as u32);

            // Seek back to 0 and read
            assert_eq!(com_call_slot(ras, 11, 0, 0, 0), S_OK);
            let rbuf = create_buffer(32, &[]).unwrap();
            let mut rop: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_call_slot_raw(
                    in_s,
                    6,
                    &[rbuf as u64, payload.len() as u64, 0, &mut rop as *mut *mut c_void as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut res_buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(rop, 10, &mut res_buf as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            let mut bba: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(res_buf, &IID_IBufferByteAccess, &mut bba), S_OK);
            let mut raw_ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(com_call_slot(bba, 3, &mut raw_ptr as *mut *mut u8 as u64, 0, 0), S_OK);
            let got = std::slice::from_raw_parts(raw_ptr, payload.len());
            assert_eq!(got, payload);

            com_call_release(bba);
            com_call_release(res_buf);
            com_call_release(rop);
            com_call_release(rbuf);
            com_call_release(wop);
            com_call_release(wbuf);
            com_call_release(in_s);
            com_call_release(out_s);
            com_call_release(ras);
            com_call_release(ms_f);
            com_call_release(item);
            com_call_release(docs_folder);
            com_call_release(kf_s);
            com_call_release(kf_f);
        }
    }

    #[test]
    fn mem_stream_seek_past_eof_and_overflow_bounds() {
        unsafe {
            let ras = create_mem_stream_with(b"abcd".to_vec());
            let mut in_s: *mut c_void = std::ptr::null_mut();
            let mut out_s: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ras, &IID_IInputStream, &mut in_s), S_OK);
            assert_eq!(com_call_qi(ras, &IID_IOutputStream, &mut out_s), S_OK);

            // 1. Seek past EOF (100 > 4) and read: must succeed with 0 bytes, never panic.
            assert_eq!(com_call_slot(ras, 11, 100, 0, 0), S_OK);
            let rbuf = create_buffer(16, &[]).unwrap();
            let mut rop: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_call_slot_raw(
                    in_s,
                    6,
                    &[rbuf as u64, 16, 0, &mut rop as *mut *mut c_void as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut rlen = 99u32;
            assert_eq!(com_call_slot(rbuf, 7, &mut rlen as *mut u32 as u64, 0, 0), S_OK);
            assert_eq!(rlen, 0);
            com_call_release(rop);

            // 2. Seek to u64::MAX and read: must succeed with 0 bytes, never panic.
            assert_eq!(com_call_slot(ras, 11, u64::MAX, 0, 0), S_OK);
            let mut rop2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_call_slot_raw(
                    in_s,
                    6,
                    &[rbuf as u64, 8, 0, &mut rop2 as *mut *mut c_void as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut rlen2 = 99u32;
            assert_eq!(com_call_slot(rbuf, 7, &mut rlen2 as *mut u32 as u64, 0, 0), S_OK);
            assert_eq!(rlen2, 0);
            com_call_release(rop2);

            // 3. At pos = u64::MAX, empty WriteAsync succeeds with 0 bytes and does NOT resize.
            let empty_buf = create_buffer(16, &[]).unwrap();
            let mut wop_empty: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(out_s, 6, empty_buf as u64, &mut wop_empty as *mut _ as u64, 0),
                S_OK
            );
            let mut written_empty = 99u32;
            assert_eq!(
                com_call_slot(wop_empty, 10, &mut written_empty as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(written_empty, 0);
            let mut cur_sz = 0u64;
            assert_eq!(com_call_slot(ras, 6, &mut cur_sz as *mut u64 as u64, 0, 0), S_OK);
            assert_eq!(cur_sz, 4);
            com_call_release(wop_empty);
            com_call_release(empty_buf);

            // 4. At pos = u64::MAX (overflow) and pos = u64::MAX - 8 (OOM), non-empty WriteAsync returns E_OUTOFMEMORY.
            let non_empty = create_buffer(16, b"xyz").unwrap();
            let mut wop_ovf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(out_s, 6, non_empty as u64, &mut wop_ovf as *mut _ as u64, 0),
                E_OUTOFMEMORY
            );
            assert!(wop_ovf.is_null());

            assert_eq!(com_call_slot(ras, 11, 1u64 << 60, 0, 0), S_OK);
            let mut wop_oom: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(out_s, 6, non_empty as u64, &mut wop_oom as *mut _ as u64, 0),
                E_OUTOFMEMORY
            );
            assert!(wop_oom.is_null());
            com_call_release(non_empty);

            // 5. put_Size with an impossibly large value returns E_OUTOFMEMORY without aborting.
            assert_eq!(com_call_slot(ras, 7, u64::MAX, 0, 0), E_OUTOFMEMORY);
            assert_eq!(com_call_slot(ras, 7, 1u64 << 60, 0, 0), E_OUTOFMEMORY);

            com_call_release(rbuf);
            com_call_release(out_s);
            com_call_release(in_s);
            com_call_release(ras);
        }
    }

    #[test]
    fn storage_file_get_file_type_handles_windows_backslash_paths() {
        unsafe {
            let cases = [
                (r"C:\dir.v1\README", ""),
                (r"C:\dir.v1\save.dat", ".dat"),
                (r"C:\dir.v1\archive.tar.gz", ".gz"),
                ("C:/dir.v1/README", ""),
                (r"C:\dir\.hidden", ""),
                (r"C:\dir\trailing.", ""),
            ];
            for (win_path, expected) in cases {
                let sf = create_storage_file(win_path.to_string());
                let mut h: usize = 0;
                assert_eq!(com_call_slot(sf, 6, &mut h as *mut usize as u64, 0, 0), S_OK);
                assert_eq!(hstring_to_rust(h), expected, "for path {win_path}");
                let _ = WindowsDeleteString(h);
                com_call_release(sf);
            }
        }
    }

    #[test]
    fn exports_present_in_windows_storage_table() {
        for sym in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
            "SHGetKnownFolderPath",
            "SHGetFolderPathW",
            "SHGetFolderPathEx",
            "SHCreateItemFromParsingName",
            "ILClone",
            "IsLFNDriveW",
            "PathIsExe",
        ] {
            assert!(
                crate::lookup("windows_storage.dll", sym).is_some(),
                "missing windows_storage.dll!{sym}"
            );
        }
        assert!(crate::lookup_ordinal("windows_storage.dll", 42).is_some());
        assert!(crate::lookup_ordinal("windows_storage.dll", 680).is_some());
    }
}
