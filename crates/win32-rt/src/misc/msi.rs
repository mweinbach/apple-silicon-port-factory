// Ported from Wine 11.23 dlls/msi/ and include/msi.h, include/msiquery.h (LGPL-2.1-or-later)
// SQL, product, record and summary refinements adapted from Wine 12.0-rc2
// dlls/msi/{sql.y,record.c,msiquery.c,msi.c,registry.c,suminfo.c,handle.c}.
// Copyright 2002-2005 Mike McCormack for CodeWeavers. LGPL-2.1-or-later.
//! `msi.dll`: Windows Installer core API — MSI handle manager, records,
//! structured in-memory & persisted databases, SQL view query engine
//! (`CREATE TABLE`, `INSERT`, `SELECT`, `UPDATE`, `DELETE`, `DROP TABLE` with
//! `?` parameter binding and `WHERE`/`ORDER BY`), summary info, session
//! properties, product/component/feature queries, MD5 file hashing
//! (`MsiGetFileHashA/W`), PE version extraction (`MsiGetFileVersionA/W`),
//! OLE compound-file package verification (`MsiVerifyPackageA/W`), UI/logging
//! state, and late-bound Windows Installer Automation.

mod automation;
mod compound;
mod condition;
mod descriptor;
mod dialog;
mod execution;
mod feature;
mod format;
mod input;
mod cache238;
// @exports MsiInvalidateFeatureCache
pub use cache238::MsiInvalidateFeatureCache;
pub(crate) use cache238::{note_msi_registry_override, note_msi_registry_write};
mod install137;
pub use install137::{MsiDeleteUserDataA, MsiDeleteUserDataW, MsiSetOfflineContextW};
// @exports MsiDeleteUserDataA MsiDeleteUserDataW MsiSetOfflineContextW
mod interchange;
mod logging;
mod preview;
mod registration;
mod retail;
// @exports MsiConfigureFeatureFromDescriptorA MsiConfigureFeatureFromDescriptorW
// @exports MsiReinstallFeatureFromDescriptorA MsiReinstallFeatureFromDescriptorW
// @exports MsiGetProductCodeFromPackageCodeA MsiGetProductCodeFromPackageCodeW
// @exports MsiQueryFeatureStateFromDescriptorA MsiQueryFeatureStateFromDescriptorW QueryInstanceCount
pub use retail::*;
mod session;
mod storage;
mod ui;
mod resources;
mod signature;
mod legacy;
mod view;

pub use condition::{
    MsiSequenceA, MsiSequenceW,
};
// @exports MsiSequenceA MsiSequenceW
pub use descriptor::{
    MsiDecomposeDescriptorA, MsiDecomposeDescriptorW, MsiGetShortcutTargetA, MsiGetShortcutTargetW,
};
// @exports MsiDecomposeDescriptorA MsiDecomposeDescriptorW MsiGetShortcutTargetA
// @exports MsiGetShortcutTargetW
pub use dialog::{
    MsiMessageBoxA, MsiMessageBoxExA, MsiMessageBoxExW, MsiMessageBoxW,
};
// @exports MsiMessageBoxA MsiMessageBoxExA MsiMessageBoxExW MsiMessageBoxW
pub use feature::{
    MsiDoActionA, MsiDoActionW, MsiEnumComponentCostsA, MsiEnumComponentCostsW,
    MsiGetComponentStateA, MsiGetComponentStateW, MsiGetFeatureCostA, MsiGetFeatureCostW,
    MsiGetFeatureStateA, MsiGetFeatureStateW, MsiGetFeatureValidStatesA, MsiGetFeatureValidStatesW,
    MsiGetProductInfoFromScriptA, MsiGetProductInfoFromScriptW, MsiSetComponentStateA,
    MsiSetComponentStateW, MsiSetFeatureStateA, MsiSetFeatureStateW, MsiSetInstallLevel,
    MsiVerifyDiskSpace,
};
// @exports MsiDoActionA MsiDoActionW MsiEnumComponentCostsA MsiEnumComponentCostsW
// @exports MsiGetComponentStateA MsiGetComponentStateW MsiGetFeatureCostA MsiGetFeatureCostW
// @exports MsiGetFeatureStateA MsiGetFeatureStateW MsiGetFeatureValidStatesA
// @exports MsiGetFeatureValidStatesW MsiGetProductInfoFromScriptA MsiGetProductInfoFromScriptW
// @exports MsiSetComponentStateA MsiSetComponentStateW MsiSetFeatureStateA MsiSetFeatureStateW
// @exports MsiSetInstallLevel MsiVerifyDiskSpace
pub use interchange::{
    MsiCreateTransformSummaryInfoA, MsiCreateTransformSummaryInfoW, MsiDatabaseApplyTransformA,
    MsiDatabaseApplyTransformW, MsiDatabaseExportA, MsiDatabaseExportW,
    MsiDatabaseGenerateTransformA, MsiDatabaseGenerateTransformW, MsiDatabaseImportA,
    MsiDatabaseImportW, MsiDatabaseMergeA, MsiDatabaseMergeW, MsiDetermineApplicablePatchesA,
    MsiDetermineApplicablePatchesW, MsiDeterminePatchSequenceA, MsiDeterminePatchSequenceW,
    MsiExtractPatchXMLDataA, MsiExtractPatchXMLDataW,
};
// @exports MsiCreateTransformSummaryInfoA MsiCreateTransformSummaryInfoW MsiDatabaseApplyTransformA
// @exports MsiDatabaseApplyTransformW MsiDatabaseExportA MsiDatabaseExportW
// @exports MsiDatabaseGenerateTransformA MsiDatabaseGenerateTransformW MsiDatabaseImportA
// @exports MsiDatabaseImportW MsiDatabaseMergeA MsiDatabaseMergeW MsiDetermineApplicablePatchesA
// @exports MsiDetermineApplicablePatchesW MsiDeterminePatchSequenceA MsiDeterminePatchSequenceW
// @exports MsiExtractPatchXMLDataA MsiExtractPatchXMLDataW
pub use preview::{
    MsiEnableUIPreview, MsiPreviewBillboardA, MsiPreviewBillboardW, MsiPreviewDialogA,
    MsiPreviewDialogW,
};
// @exports MsiEnableUIPreview MsiPreviewBillboardA MsiPreviewBillboardW MsiPreviewDialogA
// @exports MsiPreviewDialogW
pub use registration::{
    MsiCreateAndVerifyInstallerDirectory, MsiEnumComponentQualifiersA, MsiEnumComponentQualifiersW,
    MsiGetFeatureUsageA, MsiGetFeatureUsageW, MsiGetProductCodeA, MsiGetProductCodeW,
    MsiGetUserInfoA, MsiGetUserInfoW, MsiIsProductElevatedA, MsiIsProductElevatedW,
    MsiQueryComponentStateA, MsiQueryComponentStateW, MsiSourceListAddMediaDiskA,
    MsiSourceListAddMediaDiskW, MsiSourceListAddSourceA, MsiSourceListAddSourceExA,
    MsiSourceListAddSourceExW, MsiSourceListAddSourceW, MsiSourceListClearAllA,
    MsiSourceListClearAllExA, MsiSourceListClearAllExW, MsiSourceListClearAllW,
    MsiSourceListClearMediaDiskA, MsiSourceListClearMediaDiskW, MsiSourceListClearSourceA,
    MsiSourceListClearSourceW, MsiSourceListEnumMediaDisksA, MsiSourceListEnumMediaDisksW,
    MsiSourceListEnumSourcesA, MsiSourceListEnumSourcesW, MsiSourceListForceResolutionA,
    MsiSourceListForceResolutionExA, MsiSourceListForceResolutionExW, MsiSourceListForceResolutionW,
    MsiSourceListGetInfoA, MsiSourceListGetInfoW, MsiSourceListSetInfoA, MsiSourceListSetInfoW,
    MsiUseFeatureA, MsiUseFeatureExA, MsiUseFeatureExW, MsiUseFeatureW,
};
// @exports MsiCreateAndVerifyInstallerDirectory MsiEnumComponentQualifiersA
// @exports MsiEnumComponentQualifiersW MsiGetFeatureUsageA MsiGetFeatureUsageW MsiGetProductCodeA
// @exports MsiGetProductCodeW MsiGetUserInfoA MsiGetUserInfoW MsiIsProductElevatedA
// @exports MsiIsProductElevatedW MsiQueryComponentStateA MsiQueryComponentStateW
// @exports MsiSourceListAddMediaDiskA MsiSourceListAddMediaDiskW MsiSourceListAddSourceA
// @exports MsiSourceListAddSourceExA MsiSourceListAddSourceExW MsiSourceListAddSourceW
// @exports MsiSourceListClearAllA MsiSourceListClearAllExA MsiSourceListClearAllExW
// @exports MsiSourceListClearAllW MsiSourceListClearMediaDiskA MsiSourceListClearMediaDiskW
// @exports MsiSourceListClearSourceA MsiSourceListClearSourceW MsiSourceListEnumMediaDisksA
// @exports MsiSourceListEnumMediaDisksW MsiSourceListEnumSourcesA MsiSourceListEnumSourcesW
// @exports MsiSourceListForceResolutionA MsiSourceListForceResolutionExA
// @exports MsiSourceListForceResolutionExW MsiSourceListForceResolutionW MsiSourceListGetInfoA
// @exports MsiSourceListGetInfoW MsiSourceListSetInfoA MsiSourceListSetInfoW MsiUseFeatureA
// @exports MsiUseFeatureExA MsiUseFeatureExW MsiUseFeatureW
pub use registration::component::{
    MsiEnumClientsA, MsiEnumClientsExA, MsiEnumClientsExW, MsiEnumClientsW, MsiEnumComponentsA,
    MsiEnumComponentsExA, MsiEnumComponentsExW, MsiEnumComponentsW,
};
// @exports MsiEnumClientsA MsiEnumClientsExA MsiEnumClientsExW MsiEnumClientsW MsiEnumComponentsA
// @exports MsiEnumComponentsExA MsiEnumComponentsExW MsiEnumComponentsW
pub use registration::filelist::{
    MsiGetPatchFileListA, MsiGetPatchFileListW,
};
// @exports MsiGetPatchFileListA MsiGetPatchFileListW
pub use registration::patch::{
    MsiEnumPatchesA, MsiEnumPatchesExA, MsiEnumPatchesExW, MsiEnumPatchesW, MsiGetPatchInfoA,
    MsiGetPatchInfoExA, MsiGetPatchInfoExW, MsiGetPatchInfoW,
};
// @exports MsiEnumPatchesA MsiEnumPatchesExA MsiEnumPatchesExW MsiEnumPatchesW MsiGetPatchInfoA
// @exports MsiGetPatchInfoExA MsiGetPatchInfoExW MsiGetPatchInfoW
pub use registration::provide::{
    MsiProvideAssemblyA, MsiProvideAssemblyW, MsiProvideComponentA,
    MsiProvideComponentFromDescriptorA, MsiProvideComponentFromDescriptorW, MsiProvideComponentW,
    MsiProvideQualifiedComponentA, MsiProvideQualifiedComponentExA, MsiProvideQualifiedComponentExW,
    MsiProvideQualifiedComponentW,
};
// @exports MsiProvideAssemblyA MsiProvideAssemblyW MsiProvideComponentA
// @exports MsiProvideComponentFromDescriptorA MsiProvideComponentFromDescriptorW
// @exports MsiProvideComponentW MsiProvideQualifiedComponentA MsiProvideQualifiedComponentExA
// @exports MsiProvideQualifiedComponentExW MsiProvideQualifiedComponentW
pub use session::{
    MsiGetFeatureInfoA, MsiGetFeatureInfoW, MsiGetSourcePathA, MsiGetSourcePathW, MsiGetTargetPathA,
    MsiGetTargetPathW, MsiSetFeatureAttributesA, MsiSetFeatureAttributesW, MsiSetTargetPathA,
    MsiSetTargetPathW,
};
// @exports MsiGetFeatureInfoA MsiGetFeatureInfoW MsiGetSourcePathA MsiGetSourcePathW
// @exports MsiGetTargetPathA MsiGetTargetPathW MsiSetFeatureAttributesA MsiSetFeatureAttributesW
// @exports MsiSetTargetPathA MsiSetTargetPathW

pub use registration::transaction::{
    MsiBeginTransactionA, MsiBeginTransactionW, MsiEndTransaction, MsiJoinTransaction,
};
// @exports MsiBeginTransactionA MsiBeginTransactionW MsiEndTransaction MsiJoinTransaction

pub use resources::{
    MsiLoadStringA, MsiLoadStringW,
};
// @exports MsiLoadStringA MsiLoadStringW

pub use ui::{
    MsiProcessMessage,
};
// @exports MsiProcessMessage

pub use signature::{
    MsiGetFileSignatureInformationA, MsiGetFileSignatureInformationW,
};
// @exports MsiGetFileSignatureInformationA MsiGetFileSignatureInformationW

pub use registration::advertise::{
    MsiAdvertiseProductA, MsiAdvertiseProductW, MsiProcessAdvertiseScriptA,
    MsiProcessAdvertiseScriptW, MsiAdvertiseScriptA, MsiAdvertiseScriptW, MsiAdvertiseProductExA,
    MsiAdvertiseProductExW,
};
// @exports MsiAdvertiseProductA MsiAdvertiseProductW MsiProcessAdvertiseScriptA
// @exports MsiProcessAdvertiseScriptW MsiAdvertiseScriptA MsiAdvertiseScriptW
// @exports MsiAdvertiseProductExA MsiAdvertiseProductExW

pub use registration::maintenance::{
    MsiCollectUserInfoA, MsiCollectUserInfoW, MsiConfigureFeatureA, MsiConfigureFeatureW,
    MsiInstallMissingComponentA, MsiInstallMissingComponentW, MsiInstallMissingFileA,
    MsiInstallMissingFileW, MsiReinstallFeatureA, MsiReinstallFeatureW,
};
// @exports MsiCollectUserInfoA MsiCollectUserInfoW MsiConfigureFeatureA MsiConfigureFeatureW
// @exports MsiInstallMissingComponentA MsiInstallMissingComponentW MsiInstallMissingFileA
// @exports MsiInstallMissingFileW MsiReinstallFeatureA MsiReinstallFeatureW

pub use registration::servicing::{
    MsiApplyPatchA, MsiApplyPatchW, MsiRemovePatchesA, MsiRemovePatchesW,
    MsiApplyMultiplePatchesA, MsiApplyMultiplePatchesW,
};
// @exports MsiApplyPatchA MsiApplyPatchW MsiRemovePatchesA MsiRemovePatchesW
// @exports MsiApplyMultiplePatchesA MsiApplyMultiplePatchesW

pub use legacy::{
    Migrate10CachedPackagesA, Migrate10CachedPackagesW, __wine_msi_call_dll_function,
};
// @exports Migrate10CachedPackagesA Migrate10CachedPackagesW __wine_msi_call_dll_function

pub use registration::sid_change::{
    MsiNotifySidChangeA, MsiNotifySidChangeW,
};
// @exports MsiNotifySidChangeA MsiNotifySidChangeW

use std::collections::{BTreeMap, HashMap};
use format::format_msi_record_text;
use view::MsiView;
use automation::{query_interface as installer_qi, Object as MsiInstallerObj};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IDispatch,
};
use crate::strings::{
    read_ansi_z, read_wide_z, to_wide_z, write_ansi_z, write_wide_z,
};
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (12, "MsiConfigureFeatureFromDescriptorA"),
    (13, "MsiConfigureFeatureFromDescriptorW"),
    (127, "MsiReinstallFeatureFromDescriptorA"),
    (128, "MsiReinstallFeatureFromDescriptorW"),
    (183, "MsiGetProductCodeFromPackageCodeA"),
    (184, "MsiGetProductCodeFromPackageCodeW"),
    (187, "MsiQueryFeatureStateFromDescriptorA"),
    (188, "MsiQueryFeatureStateFromDescriptorW"),
    (295, "QueryInstanceCount"),
    (5, "MsiAdvertiseProductA"),
    (6, "MsiAdvertiseProductW"),
    (7, "MsiCloseAllHandles"),
    (8, "MsiCloseHandle"),
    (9, "MsiCollectUserInfoA"),
    (10, "MsiCollectUserInfoW"),
    (11, "MsiConfigureFeatureA"),
    (14, "MsiConfigureFeatureW"),
    (15, "MsiConfigureProductA"),
    (16, "MsiConfigureProductW"),
    (17, "MsiCreateRecord"),
    (18, "MsiDatabaseApplyTransformA"),
    (19, "MsiDatabaseApplyTransformW"),
    (20, "MsiDatabaseCommit"),
    (21, "MsiDatabaseExportA"),
    (22, "MsiDatabaseExportW"),
    (23, "MsiDatabaseGenerateTransformA"),
    (24, "MsiDatabaseGenerateTransformW"),
    (25, "MsiDatabaseGetPrimaryKeysA"),
    (26, "MsiDatabaseGetPrimaryKeysW"),
    (27, "MsiDatabaseImportA"),
    (28, "MsiDatabaseImportW"),
    (29, "MsiDatabaseMergeA"),
    (30, "MsiDatabaseMergeW"),
    (31, "MsiDatabaseOpenViewA"),
    (32, "MsiDatabaseOpenViewW"),
    (33, "MsiDoActionA"),
    (34, "MsiDoActionW"),
    (35, "MsiEnableUIPreview"),
    (36, "MsiEnumClientsA"),
    (37, "MsiEnumClientsW"),
    (38, "MsiEnumComponentQualifiersA"),
    (39, "MsiEnumComponentQualifiersW"),
    (40, "MsiEnumComponentsA"),
    (41, "MsiEnumComponentsW"),
    (42, "MsiEnumFeaturesA"),
    (43, "MsiEnumFeaturesW"),
    (44, "MsiEnumProductsA"),
    (45, "MsiEnumProductsW"),
    (46, "MsiEvaluateConditionA"),
    (47, "MsiEvaluateConditionW"),
    (48, "MsiGetLastErrorRecord"),
    (49, "MsiGetActiveDatabase"),
    (50, "MsiGetComponentStateA"),
    (51, "MsiGetComponentStateW"),
    (52, "MsiGetDatabaseState"),
    (53, "MsiGetFeatureCostA"),
    (54, "MsiGetFeatureCostW"),
    (55, "MsiGetFeatureInfoA"),
    (56, "MsiGetFeatureInfoW"),
    (57, "MsiGetFeatureStateA"),
    (58, "MsiGetFeatureStateW"),
    (59, "MsiGetFeatureUsageA"),
    (60, "MsiGetFeatureUsageW"),
    (61, "MsiGetFeatureValidStatesA"),
    (62, "MsiGetFeatureValidStatesW"),
    (63, "MsiGetLanguage"),
    (64, "MsiGetMode"),
    (65, "MsiGetProductCodeA"),
    (66, "MsiGetProductCodeW"),
    (67, "MsiGetProductInfoA"),
    (68, "MsiGetProductInfoFromScriptA"),
    (69, "MsiGetProductInfoFromScriptW"),
    (70, "MsiGetProductInfoW"),
    (71, "MsiGetProductPropertyA"),
    (72, "MsiGetProductPropertyW"),
    (73, "MsiGetPropertyA"),
    (74, "MsiGetPropertyW"),
    (75, "MsiGetSourcePathA"),
    (76, "MsiGetSourcePathW"),
    (77, "MsiGetSummaryInformationA"),
    (78, "MsiGetSummaryInformationW"),
    (79, "MsiGetTargetPathA"),
    (80, "MsiGetTargetPathW"),
    (81, "MsiGetUserInfoA"),
    (82, "MsiGetUserInfoW"),
    (83, "MsiInstallMissingComponentA"),
    (84, "MsiInstallMissingComponentW"),
    (85, "MsiInstallMissingFileA"),
    (86, "MsiInstallMissingFileW"),
    (87, "MsiInstallProductA"),
    (88, "MsiInstallProductW"),
    (89, "MsiLocateComponentA"),
    (90, "MsiLocateComponentW"),
    (91, "MsiOpenDatabaseA"),
    (92, "MsiOpenDatabaseW"),
    (93, "MsiOpenPackageA"),
    (94, "MsiOpenPackageW"),
    (95, "MsiOpenProductA"),
    (96, "MsiOpenProductW"),
    // Wine 12 dlls/msi/msi.spec assigns 110–125 to the query and record APIs.
    // The next ordinals belong to the separate reinstall-feature family.
    (97, "MsiPreviewBillboardA"),
    (98, "MsiPreviewBillboardW"),
    (99, "MsiPreviewDialogA"),
    (100, "MsiPreviewDialogW"),
    (101, "MsiProcessAdvertiseScriptA"),
    (102, "MsiProcessAdvertiseScriptW"),
    (103, "MsiProcessMessage"),
    (104, "MsiProvideComponentA"),
    (105, "MsiProvideComponentFromDescriptorA"),
    (106, "MsiProvideComponentFromDescriptorW"),
    (107, "MsiProvideComponentW"),
    (108, "MsiProvideQualifiedComponentA"),
    (109, "MsiProvideQualifiedComponentW"),
    (110, "MsiQueryFeatureStateA"),
    (111, "MsiQueryFeatureStateW"),
    (112, "MsiQueryProductStateA"),
    (113, "MsiQueryProductStateW"),
    (114, "MsiRecordDataSize"),
    (115, "MsiRecordGetFieldCount"),
    (116, "MsiRecordGetInteger"),
    (117, "MsiRecordGetStringA"),
    (118, "MsiRecordGetStringW"),
    (119, "MsiRecordIsNull"),
    (120, "MsiRecordReadStream"),
    (121, "MsiRecordSetInteger"),
    (122, "MsiRecordSetStreamA"),
    (123, "MsiRecordSetStreamW"),
    (124, "MsiRecordSetStringA"),
    (125, "MsiRecordSetStringW"),
    (126, "MsiReinstallFeatureA"),
    (129, "MsiReinstallFeatureW"),
    (130, "MsiReinstallProductA"),
    (131, "MsiReinstallProductW"),
    (132, "MsiSequenceA"),
    (133, "MsiSequenceW"),
    (134, "MsiSetComponentStateA"),
    (135, "MsiSetComponentStateW"),
    (136, "MsiSetExternalUIA"),
    (137, "MsiSetExternalUIW"),
    (138, "MsiSetFeatureStateA"),
    (139, "MsiSetFeatureStateW"),
    (140, "MsiSetInstallLevel"),
    (141, "MsiSetInternalUI"),
    (142, "MsiVerifyDiskSpace"),
    (143, "MsiSetMode"),
    (144, "MsiSetPropertyA"),
    (145, "MsiSetPropertyW"),
    (146, "MsiSetTargetPathA"),
    (147, "MsiSetTargetPathW"),
    (148, "MsiSummaryInfoGetPropertyA"),
    (149, "MsiSummaryInfoGetPropertyCount"),
    (150, "MsiSummaryInfoGetPropertyW"),
    (151, "MsiSummaryInfoPersist"),
    (152, "MsiSummaryInfoSetPropertyA"),
    (153, "MsiSummaryInfoSetPropertyW"),
    (154, "MsiUseFeatureA"),
    (155, "MsiUseFeatureW"),
    (156, "MsiVerifyPackageA"),
    (157, "MsiVerifyPackageW"),
    (158, "MsiViewClose"),
    (159, "MsiViewExecute"),
    (160, "MsiViewFetch"),
    (161, "MsiViewGetErrorA"),
    (162, "MsiViewGetErrorW"),
    (163, "MsiViewModify"),
    (164, "MsiDatabaseIsTablePersistentA"),
    (165, "MsiDatabaseIsTablePersistentW"),
    (166, "MsiViewGetColumnInfo"),
    (167, "MsiRecordClearData"),
    (168, "MsiEnableLogA"),
    (169, "MsiEnableLogW"),
    (170, "MsiFormatRecordA"),
    (171, "MsiFormatRecordW"),
    (172, "MsiGetComponentPathA"),
    (173, "MsiGetComponentPathW"),
    (174, "MsiApplyPatchA"),
    (175, "MsiApplyPatchW"),
    (176, "MsiAdvertiseScriptA"),
    (177, "MsiAdvertiseScriptW"),
    (178, "MsiGetPatchInfoA"),
    (179, "MsiGetPatchInfoW"),
    (180, "MsiEnumPatchesA"),
    (181, "MsiEnumPatchesW"),
    (182, "DllGetVersion"),
    (185, "MsiCreateTransformSummaryInfoA"),
    (186, "MsiCreateTransformSummaryInfoW"),
    (189, "MsiConfigureProductExA"),
    (190, "MsiConfigureProductExW"),
    (191, "MsiInvalidateFeatureCache"),
    (192, "MsiUseFeatureExA"),
    (193, "MsiUseFeatureExW"),
    (194, "MsiGetFileVersionA"),
    (195, "MsiGetFileVersionW"),
    (196, "MsiLoadStringA"),
    (197, "MsiLoadStringW"),
    (198, "MsiMessageBoxA"),
    (199, "MsiMessageBoxW"),
    (200, "MsiDecomposeDescriptorA"),
    (201, "MsiDecomposeDescriptorW"),
    (202, "MsiProvideQualifiedComponentExA"),
    (203, "MsiProvideQualifiedComponentExW"),
    (204, "MsiEnumRelatedProductsA"),
    (205, "MsiEnumRelatedProductsW"),
    (206, "MsiSetFeatureAttributesA"),
    (207, "MsiSetFeatureAttributesW"),
    (208, "MsiSourceListClearAllA"),
    (209, "MsiSourceListClearAllW"),
    (210, "MsiSourceListAddSourceA"),
    (211, "MsiSourceListAddSourceW"),
    (212, "MsiSourceListForceResolutionA"),
    (213, "MsiSourceListForceResolutionW"),
    (214, "MsiIsProductElevatedA"),
    (215, "MsiIsProductElevatedW"),
    (216, "MsiGetShortcutTargetA"),
    (217, "MsiGetShortcutTargetW"),
    (218, "MsiGetFileHashA"),
    (219, "MsiGetFileHashW"),
    (220, "MsiEnumComponentCostsA"),
    (221, "MsiEnumComponentCostsW"),
    (222, "MsiCreateAndVerifyInstallerDirectory"),
    (223, "MsiGetFileSignatureInformationA"),
    (224, "MsiGetFileSignatureInformationW"),
    (225, "MsiProvideAssemblyA"),
    (226, "MsiProvideAssemblyW"),
    (227, "MsiAdvertiseProductExA"),
    (228, "MsiAdvertiseProductExW"),
    (229, "MsiNotifySidChangeA"),
    (230, "MsiNotifySidChangeW"),
    (231, "MsiOpenPackageExA"),
    (232, "MsiOpenPackageExW"),
    (233, "MsiDeleteUserDataA"),
    (234, "MsiDeleteUserDataW"),
    (235, "Migrate10CachedPackagesA"),
    (236, "Migrate10CachedPackagesW"),
    (237, "MsiRemovePatchesA"),
    (238, "MsiRemovePatchesW"),
    (239, "MsiApplyMultiplePatchesA"),
    (240, "MsiApplyMultiplePatchesW"),
    (241, "MsiExtractPatchXMLDataA"),
    (242, "MsiExtractPatchXMLDataW"),
    (243, "MsiGetPatchInfoExA"),
    (244, "MsiGetPatchInfoExW"),
    (245, "MsiEnumProductsExA"),
    (246, "MsiEnumProductsExW"),
    (247, "MsiGetProductInfoExA"),
    (248, "MsiGetProductInfoExW"),
    (249, "MsiQueryComponentStateA"),
    (250, "MsiQueryComponentStateW"),
    (251, "MsiQueryFeatureStateExA"),
    (252, "MsiQueryFeatureStateExW"),
    (253, "MsiDeterminePatchSequenceA"),
    (254, "MsiDeterminePatchSequenceW"),
    (255, "MsiSourceListAddSourceExA"),
    (256, "MsiSourceListAddSourceExW"),
    (257, "MsiSourceListClearSourceA"),
    (258, "MsiSourceListClearSourceW"),
    (259, "MsiSourceListClearAllExA"),
    (260, "MsiSourceListClearAllExW"),
    (261, "MsiSourceListForceResolutionExA"),
    (262, "MsiSourceListForceResolutionExW"),
    (263, "MsiSourceListEnumSourcesA"),
    (264, "MsiSourceListEnumSourcesW"),
    (265, "MsiSourceListGetInfoA"),
    (266, "MsiSourceListGetInfoW"),
    (267, "MsiSourceListSetInfoA"),
    (268, "MsiSourceListSetInfoW"),
    (269, "MsiEnumPatchesExA"),
    (270, "MsiEnumPatchesExW"),
    (271, "MsiSourceListEnumMediaDisksA"),
    (272, "MsiSourceListEnumMediaDisksW"),
    (273, "MsiSourceListAddMediaDiskA"),
    (274, "MsiSourceListAddMediaDiskW"),
    (275, "MsiSourceListClearMediaDiskA"),
    (276, "MsiSourceListClearMediaDiskW"),
    (277, "MsiDetermineApplicablePatchesA"),
    (278, "MsiDetermineApplicablePatchesW"),
    (279, "MsiMessageBoxExA"),
    (280, "MsiMessageBoxExW"),
    (281, "MsiSetExternalUIRecord"),
    (282, "MsiGetPatchFileListA"),
    (283, "MsiGetPatchFileListW"),
    (284, "MsiBeginTransactionA"),
    (285, "MsiBeginTransactionW"),
    (286, "MsiEndTransaction"),
    (287, "MsiJoinTransaction"),
    (288, "MsiSetOfflineContextW"),
    (289, "MsiEnumComponentsExA"),
    (290, "MsiEnumComponentsExW"),
    (291, "MsiEnumClientsExA"),
    (292, "MsiEnumClientsExW"),
    (293, "MsiGetComponentPathExA"),
    (294, "MsiGetComponentPathExW"),
];

// ---------------------------------------------------------------------------
// MSI types, constants, and error codes
// ---------------------------------------------------------------------------

pub type MSIHANDLE = u32;
pub type INSTALLSTATE = i32;
pub type INSTALLUILEVEL = u32;

pub const MSI_NULL_INTEGER: i32 = i32::MIN; // 0x8000_0000

pub const INSTALLSTATE_NOTUSED: INSTALLSTATE = -7;
pub const INSTALLSTATE_BADCONFIG: INSTALLSTATE = -6;
pub const INSTALLSTATE_INCOMPLETE: INSTALLSTATE = -5;
pub const INSTALLSTATE_SOURCEABSENT: INSTALLSTATE = -4;
pub const INSTALLSTATE_MOREDATA: INSTALLSTATE = -3;
pub const INSTALLSTATE_INVALIDARG: INSTALLSTATE = -2;
pub const INSTALLSTATE_UNKNOWN: INSTALLSTATE = -1;
pub const INSTALLSTATE_BROKEN: INSTALLSTATE = 0;
pub const INSTALLSTATE_ADVERTISED: INSTALLSTATE = 1;
pub const INSTALLSTATE_ABSENT: INSTALLSTATE = 2;
pub const INSTALLSTATE_LOCAL: INSTALLSTATE = 3;
pub const INSTALLSTATE_SOURCE: INSTALLSTATE = 4;
pub const INSTALLSTATE_DEFAULT: INSTALLSTATE = 5;

pub const INSTALLUILEVEL_NOCHANGE: INSTALLUILEVEL = 0;
pub const INSTALLUILEVEL_DEFAULT: INSTALLUILEVEL = 1;
pub const INSTALLUILEVEL_NONE: INSTALLUILEVEL = 2;
pub const INSTALLUILEVEL_BASIC: INSTALLUILEVEL = 3;
pub const INSTALLUILEVEL_REDUCED: INSTALLUILEVEL = 4;
pub const INSTALLUILEVEL_FULL: INSTALLUILEVEL = 5;

pub const MSIDBOPEN_READONLY: usize = 0;
pub const MSIDBOPEN_TRANSACT: usize = 1;
pub const MSIDBOPEN_DIRECT: usize = 2;
pub const MSIDBOPEN_CREATE: usize = 3;
pub const MSIDBOPEN_CREATEDIRECT: usize = 4;

pub const MSIDBSTATE_ERROR: i32 = -1;
pub const MSIDBSTATE_READ: i32 = 0;
pub const MSIDBSTATE_WRITE: i32 = 1;

pub const MSICONDITION_FALSE: i32 = 0;
pub const MSICONDITION_TRUE: i32 = 1;
pub const MSICONDITION_NONE: i32 = 2;
pub const MSICONDITION_ERROR: i32 = 3;

pub const MSICOLINFO_NAMES: u32 = 0;
pub const MSICOLINFO_TYPES: u32 = 1;

pub const MSIMODIFY_SEEK: i32 = -1;
pub const MSIMODIFY_REFRESH: i32 = 0;
pub const MSIMODIFY_INSERT: i32 = 1;
pub const MSIMODIFY_UPDATE: i32 = 2;
pub const MSIMODIFY_ASSIGN: i32 = 3;
pub const MSIMODIFY_REPLACE: i32 = 4;
pub const MSIMODIFY_MERGE: i32 = 5;
pub const MSIMODIFY_DELETE: i32 = 6;
pub const MSIMODIFY_INSERT_TEMPORARY: i32 = 7;
pub const MSIMODIFY_VALIDATE: i32 = 8;
pub const MSIMODIFY_VALIDATE_NEW: i32 = 9;
pub const MSIMODIFY_VALIDATE_FIELD: i32 = 10;
pub const MSIMODIFY_VALIDATE_DELETE: i32 = 11;

pub const ERROR_OPEN_FAILED: u32 = 110;
pub const ERROR_BAD_QUERY_SYNTAX: u32 = 1615;
pub const ERROR_INVALID_FIELD: u32 = 1616;
pub const ERROR_INSTALL_PACKAGE_OPEN_FAILED: u32 = 1619;
pub const ERROR_INSTALL_PACKAGE_INVALID: u32 = 1620;
pub const ERROR_FUNCTION_FAILED: u32 = 1627;
pub const ERROR_INVALID_TABLE: u32 = 1628;
pub const ERROR_DATATYPE_MISMATCH: u32 = 1629;
pub const ERROR_UNSUPPORTED_TYPE: u32 = 1630;
pub const ERROR_UNKNOWN_PRODUCT: u32 = 1605;
pub const ERROR_UNKNOWN_FEATURE: u32 = 1606;
pub const ERROR_UNKNOWN_COMPONENT: u32 = 1607;
pub const ERROR_UNKNOWN_PROPERTY: u32 = 1608;
pub const ERROR_INVALID_HANDLE_STATE: u32 = 1609;
pub const ERROR_FILE_INVALID: u32 = 1006;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

pub const CLSID_MsiInstaller: Guid = guid("000c1090-0000-0000-c000-000000000046");
pub const IID_IMsiServer: Guid = guid("000c101c-0000-0000-c000-000000000046");

const OLE_CF_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const PORT_MSI_MAGIC: &[u8; 8] = b"PFMSIDB1";

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MSIFILEHASHINFO {
    pub dwFileHashInfoSize: u32,
    pub dwData: [u32; 4],
}
const _: () = assert!(std::mem::size_of::<MSIFILEHASHINFO>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DLLVERSIONINFO {
    pub cbSize: u32,
    pub dwMajorVersion: u32,
    pub dwMinorVersion: u32,
    pub dwBuildNumber: u32,
    pub dwPlatformID: u32,
}

fn is_valid_guid_braced(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 38 || b[0] != b'{' || b[37] != b'}' {
        return false;
    }
    for (idx, &ch) in b[1..37].iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Windows Installer file hashing
// ---------------------------------------------------------------------------

/// Hash the original file length from offset zero in bounded windows. Empty
/// files have an all-zero MSI hash rather than the usual MD5 empty digest.
fn installer_file_hash(file: std::fs::File) -> std::io::Result<[u32; 4]> {
    use crate::misc::bcrypt::{Digest, IncrementalDigest};
    use std::io::{Error, ErrorKind};
    use std::os::unix::fs::FileExt;
    let info = file.metadata()?;
    if !info.is_file() {
        return Err(Error::new(ErrorKind::InvalidInput, "expected a regular file"));
    }
    let size = info.len();
    if size == 0 {
        return Ok([0; 4]);
    }
    let mut digest = IncrementalDigest::new(Digest::Md5);
    let mut data = vec![0; (64 * 1024).min(size) as usize];
    let mut offset = 0;
    while offset < size {
        let count = (size - offset).min(data.len() as u64) as usize;
        file.read_exact_at(&mut data[..count], offset)?;
        digest.update(&data[..count]);
        offset += count as u64;
    }
    if file.metadata()?.len() != size {
        return Err(Error::new(ErrorKind::InvalidData, "file size changed"));
    }
    let bytes = digest.finalize_clone();
    Ok(std::array::from_fn(|i| {
        let j = i * 4;
        u32::from_le_bytes([bytes[j], bytes[j + 1], bytes[j + 2], bytes[j + 3]])
    }))
}

// ---------------------------------------------------------------------------
// Core MSI data model: Records, Tables, Databases, Views, Sessions, Summary
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum FieldVal {
    Null,
    Int(i32),
    Str(String),
    Stream { data: Vec<u8>, pos: usize },
}

#[derive(Clone, Debug)]
struct MsiRecord {
    fields: Vec<FieldVal>, // index 0 is field 0 (format/key), 1..=n are params
}

impl MsiRecord {
    fn new(param_count: u32) -> Self {
        let count = (param_count as usize).min(65535);
        Self {
            fields: vec![FieldVal::Null; count + 1],
        }
    }

    fn field_count(&self) -> u32 {
        self.fields.len().saturating_sub(1) as u32
    }

    fn get(&self, idx: u32) -> Option<&FieldVal> {
        self.fields.get(idx as usize)
    }

    fn get_mut(&mut self, idx: u32) -> Option<&mut FieldVal> {
        self.fields.get_mut(idx as usize)
    }

    fn as_string(&self, idx: u32) -> String {
        match self.get(idx) {
            Some(FieldVal::Str(s)) => s.clone(),
            Some(FieldVal::Int(n)) => n.to_string(),
            _ => String::new(),
        }
    }

    fn as_int(&self, idx: u32) -> i32 {
        match self.get(idx) {
            Some(FieldVal::Int(n)) => *n,
            Some(FieldVal::Str(s)) => decimal_integer(s).unwrap_or(MSI_NULL_INTEGER),
            _ => MSI_NULL_INTEGER,
        }
    }
}

// Installer records and condition operands accept a leading minus and
// decimal digits only. Overflow keeps the low 32 bits, as in record.c.
fn decimal_integer(s: &str) -> Option<i32> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = digits.bytes().fold(0i32, |n, b| {
        n.wrapping_mul(10).wrapping_add(i32::from(b - b'0'))
    });
    Some(if s.starts_with('-') {
        n.wrapping_neg()
    } else {
        n
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MsiColumn {
    name: String,
    col_type: String, // e.g., "s72", "i4", "v0"
    is_key: bool,
}

#[derive(Clone, Debug)]
struct MsiTable {
    name: String,
    columns: Vec<MsiColumn>,
    rows: Vec<Vec<FieldVal>>,
    persistent: bool,
}

impl MsiTable {
    fn col_index(&self, name: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name))
    }
}

#[derive(Clone, Debug)]
struct MsiDatabase {
    sql: view::State,
    path: Option<PathBuf>,
    read_only: bool,
    // A missing image marks a legacy PFMSIDB1 document.
    image: Option<compound::write::Image>,
    output_copy: bool,
    codepage: u32,
    tables: BTreeMap<String, MsiTable>,
    summary: BTreeMap<u32, SummaryProp>,
}

#[derive(Clone, Debug)]
enum SummaryProp {
    Int(i32),
    Str(String),
    FileTime(FILETIME),
}

impl MsiDatabase {
    fn new(path: Option<PathBuf>, read_only: bool) -> Self {
        // A new database has only the implicit catalogs. The Property
        // table is optional and may be created by SQL, IDT or a transform.
        Self {
            path,
            read_only,
            sql: Default::default(),
            image: Some(Default::default()),
            output_copy: false,
            codepage: 0,
            tables: BTreeMap::new(),
            summary: BTreeMap::new(),
        }
    }

    fn find_table_key(&self, name: &str) -> Option<String> {
        self.tables
            .keys()
            .find(|k| k.eq_ignore_ascii_case(name))
            .cloned()
    }

    fn get_property(&self, key: &str) -> Option<String> {
        let tbl = self.tables.get("Property")?;
        for row in &tbl.rows {
            if let Some(FieldVal::Str(k)) = row.first() {
                if k == key {
                    return match row.get(1) {
                        Some(FieldVal::Str(v)) => Some(v.clone()),
                        Some(FieldVal::Int(n)) => Some(n.to_string()),
                        _ => Some(String::new()),
                    };
                }
            }
        }
        None
    }

    fn set_property(&mut self, key: &str, value: Option<&str>) -> u32 {
        let value = value.filter(|text| !text.is_empty());
        if !self.tables.contains_key("Property") {
            if value.is_none() {
                return ERROR_SUCCESS;
            }
            if self.find_table_key("Property").is_some() || key.is_empty() || key.encode_utf16().count() > 72 {
                return ERROR_FUNCTION_FAILED;
            }
            self.sql.reset("Property");
        }
        let tbl = self.tables.entry("Property".to_string()).or_insert_with(|| MsiTable {
            name: "Property".to_string(),
            columns: vec![
                MsiColumn {
                    name: "Property".to_string(),
                    col_type: "s72".to_string(),
                    is_key: true,
                },
                MsiColumn {
                    name: "Value".to_string(),
                    col_type: "l0".to_string(),
                    is_key: false,
                },
            ],
            rows: Vec::new(),
            persistent: true,
        });
        view::set_property(tbl, &mut self.sql, key, value).err().unwrap_or(ERROR_SUCCESS)
    }

    fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(PORT_MSI_MAGIC);
        let persistent_tables: Vec<&MsiTable> =
            self.tables.values().filter(|t| t.persistent).collect();
        out.extend_from_slice(&(persistent_tables.len() as u32).to_le_bytes());
        for t in persistent_tables {
            let t = self.sql.persistent(t);
            write_str_bin(&mut out, &t.name);
            out.extend_from_slice(&(t.columns.len() as u32).to_le_bytes());
            for c in &t.columns {
                write_str_bin(&mut out, &c.name);
                write_str_bin(&mut out, &c.col_type);
                out.push(u8::from(c.is_key));
            }
            out.extend_from_slice(&(t.rows.len() as u32).to_le_bytes());
            for row in &t.rows {
                out.extend_from_slice(&(row.len() as u32).to_le_bytes());
                for f in row {
                    match f {
                        FieldVal::Null => out.push(0),
                        FieldVal::Int(n) => {
                            out.push(1);
                            out.extend_from_slice(&n.to_le_bytes());
                        }
                        FieldVal::Str(s) => {
                            out.push(2);
                            write_str_bin(&mut out, s);
                        }
                        FieldVal::Stream { data, .. } => {
                            out.push(3);
                            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                            out.extend_from_slice(data);
                        }
                    }
                }
            }
        }
        // The optional trailer keeps existing PFMSIDB1 files readable and
        // preserves the database code page independently of PID_CODEPAGE.
        if self.codepage != 0 || !self.summary.is_empty() {
            out.extend_from_slice(b"MSIMETA1");
            out.extend_from_slice(&self.codepage.to_le_bytes());
            out.extend_from_slice(&(self.summary.len() as u32).to_le_bytes());
            for (property, value) in &self.summary {
                out.extend_from_slice(&property.to_le_bytes());
                match value {
                    SummaryProp::Int(n) => {
                        out.push(1);
                        out.extend_from_slice(&n.to_le_bytes());
                    }
                    SummaryProp::Str(s) => {
                        out.push(2);
                        write_str_bin(&mut out, s);
                    }
                    SummaryProp::FileTime(ft) => {
                        out.push(3);
                        out.extend_from_slice(&ft.to_u64().to_le_bytes());
                    }
                }
            }
        }
        out
    }

    fn deserialize(bytes: &[u8], path: Option<PathBuf>, read_only: bool) -> Option<Self> {
        if bytes.len() < 12 || &bytes[..8] != PORT_MSI_MAGIC {
            return None;
        }
        let mut cur = 8usize;
        let t_count = read_u32_bin(bytes, &mut cur)? as usize;
        let mut db = Self {
            path,
            read_only,
            sql: Default::default(),
            image: None,
            output_copy: false,
            codepage: 0,
            tables: BTreeMap::new(),
            summary: BTreeMap::new(),
        };
        for _ in 0..t_count {
            let name = read_str_bin(bytes, &mut cur)?;
            let c_count = read_u32_bin(bytes, &mut cur)? as usize;
            // Never allocate directly from an unchecked file-supplied count.
            if c_count > 65535 || c_count > (bytes.len() - cur) / 9 {
                return None;
            }
            let mut columns = Vec::with_capacity(c_count);
            for _ in 0..c_count {
                let cname = read_str_bin(bytes, &mut cur)?;
                let ctype = read_str_bin(bytes, &mut cur)?;
                let is_key = *bytes.get(cur)? != 0;
                cur += 1;
                columns.push(MsiColumn {
                    name: cname,
                    col_type: ctype,
                    is_key,
                });
            }
            let r_count = read_u32_bin(bytes, &mut cur)? as usize;
            if r_count > (bytes.len() - cur) / (4 + c_count) {
                return None;
            }
            let mut rows = Vec::new();
            for _ in 0..r_count {
                let f_count = read_u32_bin(bytes, &mut cur)? as usize;
                if f_count != c_count || f_count > bytes.len() - cur {
                    return None;
                }
                let mut row = Vec::with_capacity(f_count);
                for _ in 0..f_count {
                    let tag = *bytes.get(cur)?;
                    cur += 1;
                    match tag {
                        0 => row.push(FieldVal::Null),
                        1 => {
                            let n = read_u32_bin(bytes, &mut cur)? as i32;
                            row.push(FieldVal::Int(n));
                        }
                        2 => {
                            let s = read_str_bin(bytes, &mut cur)?;
                            row.push(FieldVal::Str(s));
                        }
                        3 => {
                            let len = read_u32_bin(bytes, &mut cur)? as usize;
                            let end = cur.checked_add(len)?;
                            let slice = bytes.get(cur..end)?;
                            cur = end;
                            row.push(FieldVal::Stream {
                                data: slice.to_vec(),
                                pos: 0,
                            });
                        }
                        _ => return None,
                    }
                }
                rows.push(row);
            }
            db.tables.insert(
                name.clone(),
                MsiTable {
                    name,
                    columns,
                    rows,
                    persistent: true,
                },
            );
        }
        if cur != bytes.len() {
            if bytes.get(cur..cur + 8)? != b"MSIMETA1" {
                return None;
            }
            cur += 8;
            db.codepage = read_u32_bin(bytes, &mut cur)?;
            for _ in 0..read_u32_bin(bytes, &mut cur)? {
                let property = read_u32_bin(bytes, &mut cur)?;
                let kind = *bytes.get(cur)?;
                cur += 1;
                let value = match kind {
                    1 => SummaryProp::Int(read_u32_bin(bytes, &mut cur)? as i32),
                    2 => SummaryProp::Str(read_str_bin(bytes, &mut cur)?),
                    3 => {
                        let low = u64::from(read_u32_bin(bytes, &mut cur)?);
                        let high = u64::from(read_u32_bin(bytes, &mut cur)?);
                        SummaryProp::FileTime(FILETIME::from_u64(low | (high << 32)))
                    }
                    _ => return None,
                };
                if db.summary.insert(property, value).is_some() {
                    return None;
                }
            }
        }
        (cur == bytes.len()).then_some(db)
    }
}

fn write_str_bin(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b);
}

fn read_u32_bin(data: &[u8], cur: &mut usize) -> Option<u32> {
    let end = cur.checked_add(4)?;
    let s = data.get(*cur..end)?;
    *cur = end;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_str_bin(data: &[u8], cur: &mut usize) -> Option<String> {
    let len = read_u32_bin(data, cur)? as usize;
    let end = cur.checked_add(len)?;
    let s = data.get(*cur..end)?;
    *cur = end;
    Some(String::from_utf8_lossy(s).into_owned())
}

struct MsiInstall {
    messages: ui::Messages,
    log: Option<Arc<logging::Log>>,
    ui_level: INSTALLUILEVEL,
    db: Arc<Mutex<MsiDatabase>>,
    properties: HashMap<String, String>,
    modes: HashMap<i32, bool>,
    feature_attrs: HashMap<String, u32>,
    feature_plan: Box<feature::Plan>,
}

struct MsiSummaryInfo {
    db: Arc<Mutex<MsiDatabase>>,
    props: BTreeMap<u32, SummaryProp>,
    writable: bool,
    remaining: u32,
    save_on_persist: bool,
}

enum MsiObject {
    Record(MsiRecord),
    Database(Arc<Mutex<MsiDatabase>>),
    View(MsiView),
    Install(MsiInstall),
    SummaryInfo(MsiSummaryInfo),
    Preview(preview::Session),
    Transaction(Option<Box<registration::transaction::Transaction>>),
}

struct MsiGlobalState {
    next_handle: MSIHANDLE,
    handles: HashMap<MSIHANDLE, MsiObject>,
    owners: HashMap<MSIHANDLE, std::thread::ThreadId>,
    origins: HashMap<MSIHANDLE, view::Origin>,
    // All handles returned together by MsiGetPatchFileList share their
    // caller-visible array until the last of them closes.
    file_record_arrays: HashMap<MSIHANDLE, Arc<[AtomicU32]>>,
    registration: registration::transaction::Registration,
    running_installation: bool,
    ui_level: INSTALLUILEVEL,
    ui_owner: usize,
    ui_text: ui::Handler,
    ui_record: ui::Handler,
    log: Option<Arc<logging::Log>>,
}

impl MsiGlobalState {
    fn new() -> Self {
        Self {
            next_handle: 1,
            handles: HashMap::new(),
            owners: HashMap::new(),
            origins: HashMap::new(),
            file_record_arrays: HashMap::new(),
            registration: Default::default(),
            running_installation: false,
            ui_level: INSTALLUILEVEL_DEFAULT,
            ui_owner: 0,
            ui_text: Default::default(),
            ui_record: Default::default(),
            log: None,
        }
    }

    fn alloc(&mut self, obj: MsiObject) -> MSIHANDLE {
        let mut h = self.next_handle;
        while self.handles.contains_key(&h) {
            h = h.wrapping_add(1).max(1);
        }
        self.next_handle = h.wrapping_add(1).max(1);
        self.owners.insert(h, std::thread::current().id());
        self.handles.insert(h, obj);
        h
    }
}

fn msi_state() -> &'static Mutex<MsiGlobalState> {
    static STATE: OnceLock<Mutex<MsiGlobalState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(MsiGlobalState::new()))
}

// ---------------------------------------------------------------------------
// Output buffer helpers (MSI convention: *pcchBuf = required chars excl NUL)
// ---------------------------------------------------------------------------

unsafe fn write_msi_string_w(s: &str, buf: LPWSTR, pcch: *mut u32) -> u32 {
    let units: Vec<u16> = s.encode_utf16().collect();
    let needed = units.len() as u32;
    if pcch.is_null() {
        return if buf.is_null() {
            ERROR_SUCCESS
        } else {
            ERROR_INVALID_PARAMETER
        };
    }
    if buf.is_null() {
        std::ptr::write_unaligned(pcch, needed);
        return ERROR_SUCCESS;
    }
    let cap = std::ptr::read_unaligned(pcch);
    if cap <= needed {
        if cap > 0 {
            for (i, &u) in units[..(cap as usize - 1)].iter().enumerate() {
                std::ptr::write_unaligned(buf.add(i), u);
            }
            std::ptr::write_unaligned(buf.add(cap as usize - 1), 0u16);
        }
        std::ptr::write_unaligned(pcch, needed);
        return ERROR_MORE_DATA;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(buf.add(i), u);
    }
    std::ptr::write_unaligned(buf.add(units.len()), 0u16);
    std::ptr::write_unaligned(pcch, needed);
    ERROR_SUCCESS
}

unsafe fn write_msi_string_a(s: &str, buf: LPSTR, pcch: *mut u32) -> u32 {
    let bytes = s.as_bytes();
    let needed = bytes.len() as u32;
    if pcch.is_null() {
        return if buf.is_null() {
            ERROR_SUCCESS
        } else {
            ERROR_INVALID_PARAMETER
        };
    }
    if buf.is_null() {
        std::ptr::write_unaligned(pcch, needed);
        return ERROR_SUCCESS;
    }
    let cap = std::ptr::read_unaligned(pcch);
    if cap <= needed {
        if cap > 0 {
            let n = (cap as usize) - 1;
            if n > 0 {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, n);
            }
            std::ptr::write_unaligned(buf.add(n), 0u8);
        }
        std::ptr::write_unaligned(pcch, needed);
        return ERROR_MORE_DATA;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    std::ptr::write_unaligned(buf.add(bytes.len()), 0u8);
    std::ptr::write_unaligned(pcch, needed);
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Handle management
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiCloseHandle(h: MSIHANDLE) -> u32 {
    if h == 0 {
        return ERROR_SUCCESS;
    }
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    // USER32 requires the creator thread to destroy a modeless preview.
    if matches!(st.handles.get(&h), Some(MsiObject::Preview(_)))
        && st.owners.get(&h) != Some(&std::thread::current().id())
    {
        return ERROR_INVALID_HANDLE;
    }
    if let Some(mut object) = st.handles.remove(&h) {
        registration::transaction::abandon(&mut object, &mut st.registration);
        if matches!(object, MsiObject::View(_)) {
            st.origins.retain(|_, origin| origin.view != h);
        }
        st.origins.remove(&h);
        st.owners.remove(&h);
        st.file_record_arrays.remove(&h);
        drop(st);
        drop(object); // DestroyWindow can reenter MSI.
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn MsiCloseAllHandles() -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let caller = std::thread::current().id();
    let mut closing = Vec::new();
    let MsiGlobalState { handles, owners, origins, file_record_arrays, registration, .. } = &mut *st;
    owners.retain(|handle, owner| {
        if *owner == caller {
            if let Some(mut object) = handles.remove(handle) {
                registration::transaction::abandon(&mut object, registration);
                closing.push(object);
            }
            file_record_arrays.remove(handle);
            false
        } else {
            true
        }
    });
    origins.retain(|record, origin| handles.contains_key(record) && handles.contains_key(&origin.view));
    drop(st);
    // Release preview windows only after every old handle is detached.
    closing.len() as u32
}

// MsiGetLastErrorRecord transfers the process-wide record, but its new
// handle belongs to the calling thread. Do not take the MSI handle-table
// lock while the error slot is locked. Errors can be published under it.
static ERROR_RECORD: Mutex<Option<MsiRecord>> = Mutex::new(None);

fn set_error_record(record: Option<MsiRecord>) {
    *ERROR_RECORD.lock().unwrap_or_else(|e| e.into_inner()) = record;
}

pub unsafe extern "win64" fn MsiGetLastErrorRecord() -> MSIHANDLE {
    let record = ERROR_RECORD.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(record) = record else {
        return 0;
    };
    msi_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .alloc(MsiObject::Record(record))
}

// ---------------------------------------------------------------------------
// Record APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiCreateRecord(c_params: u32) -> MSIHANDLE {
    if c_params > 65535 {
        return 0;
    }
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    st.alloc(MsiObject::Record(MsiRecord::new(c_params)))
}

pub unsafe extern "win64" fn MsiRecordGetFieldCount(h_record: MSIHANDLE) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => rec.field_count(),
        _ => u32::MAX,
    }
}

pub unsafe extern "win64" fn MsiRecordIsNull(h_record: MSIHANDLE, i_field: u32) -> BOOL {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get(i_field) {
            Some(FieldVal::Null) | None => TRUE,
            _ => FALSE,
        },
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn MsiRecordGetInteger(h_record: MSIHANDLE, i_field: u32) -> i32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => rec.as_int(i_field),
        _ => MSI_NULL_INTEGER,
    }
}

pub unsafe extern "win64" fn MsiRecordSetInteger(
    h_record: MSIHANDLE,
    i_field: u32,
    i_value: i32,
) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    if i_field == 0 {
        st.origins.remove(&h_record);
    }
    match st.handles.get_mut(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get_mut(i_field) {
            Some(slot) => {
                *slot = if i_value == MSI_NULL_INTEGER {
                    FieldVal::Null
                } else {
                    FieldVal::Int(i_value)
                };
                ERROR_SUCCESS
            }
            None => ERROR_INVALID_PARAMETER,
        },
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiRecordGetStringW(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_value_buf: LPWSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let s = match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => rec.as_string(i_field),
        _ => return ERROR_INVALID_HANDLE,
    };
    drop(st);
    write_msi_string_w(&s, sz_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiRecordGetStringA(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_value_buf: LPSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let s = match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => rec.as_string(i_field),
        _ => return ERROR_INVALID_HANDLE,
    };
    drop(st);
    write_msi_string_a(&s, sz_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiRecordSetStringW(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_value: LPCWSTR,
) -> u32 {
    let val = if sz_value.is_null() {
        FieldVal::Null
    } else {
        let s = read_wide_z(sz_value, 1024 * 1024);
        if s.is_empty() {
            FieldVal::Null
        } else {
            FieldVal::Str(s)
        }
    };
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    if i_field == 0 {
        st.origins.remove(&h_record);
    }
    match st.handles.get_mut(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get_mut(i_field) {
            Some(slot) => {
                *slot = val;
                ERROR_SUCCESS
            }
            None => ERROR_INVALID_FIELD,
        },
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiRecordSetStringA(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_value: LPCSTR,
) -> u32 {
    let val = if sz_value.is_null() {
        FieldVal::Null
    } else {
        let s = read_ansi_z(sz_value, 1024 * 1024);
        if s.is_empty() {
            FieldVal::Null
        } else {
            FieldVal::Str(s)
        }
    };
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    if i_field == 0 {
        st.origins.remove(&h_record);
    }
    match st.handles.get_mut(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get_mut(i_field) {
            Some(slot) => {
                *slot = val;
                ERROR_SUCCESS
            }
            None => ERROR_INVALID_FIELD,
        },
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiRecordDataSize(h_record: MSIHANDLE, i_field: u32) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_record) {
        Some(MsiObject::Record(rec)) => match rec.get(i_field) {
            Some(FieldVal::Null) | None => 0,
            Some(FieldVal::Int(_)) => 4,
            Some(FieldVal::Str(s)) => s.encode_utf16().count() as u32,
            Some(FieldVal::Stream { data, .. }) => data.len() as u32,
        },
        _ => 0,
    }
}

pub unsafe extern "win64" fn MsiRecordSetStreamW(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_file_path: LPCWSTR,
) -> u32 {
    set_error_record(None);
    {
        let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(MsiObject::Record(rec)) = st.handles.get_mut(&h_record) else {
            return ERROR_INVALID_HANDLE;
        };
        if i_field == 0 || i_field > rec.field_count() {
            return ERROR_INVALID_PARAMETER;
        }
        if sz_file_path.is_null() {
            let Some(FieldVal::Stream { pos, .. }) = rec.get_mut(i_field) else {
                return ERROR_INVALID_FIELD;
            };
            *pos = 0;
            return ERROR_SUCCESS;
        }
    }
    // Snapshot the file through the guest mapping without holding the handle
    // table lock. A failed replacement leaves the previous stream and offset.
    let name = read_wide_z(sz_file_path, 32768);
    let Some(source) = storage::Location::open(&name, false) else {
        return ERROR_PATH_NOT_FOUND;
    };
    let data = match source.bytes() {
        Ok(bytes) => bytes,
        Err(ERROR_OPEN_FAILED) if !source.host.exists() => return ERROR_FILE_NOT_FOUND,
        Err(ERROR_OPEN_FAILED) => return ERROR_ACCESS_DENIED,
        Err(e) => return e,
    };
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Record(rec)) = st.handles.get_mut(&h_record) else {
        return ERROR_INVALID_HANDLE;
    };
    let Some(slot) = rec.get_mut(i_field) else {
        return ERROR_INVALID_PARAMETER;
    };
    *slot = FieldVal::Stream { data, pos: 0 };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiRecordSetStreamA(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_file_path: LPCSTR,
) -> u32 {
    set_error_record(None);
    if sz_file_path.is_null() {
        return MsiRecordSetStreamW(h_record, i_field, std::ptr::null());
    }
    let w = to_wide_z(&read_ansi_z(sz_file_path, 32768));
    MsiRecordSetStreamW(h_record, i_field, w.as_ptr())
}

pub unsafe extern "win64" fn MsiRecordReadStream(
    h_record: MSIHANDLE,
    i_field: u32,
    sz_data_buf: LPSTR,
    pcb_data_buf: *mut u32,
) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Record(rec)) = st.handles.get_mut(&h_record) else {
        return ERROR_INVALID_HANDLE;
    };
    if pcb_data_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match rec.get_mut(i_field) {
        Some(FieldVal::Stream { data, pos }) => {
            let remaining = data.len().saturating_sub(*pos);
            if sz_data_buf.is_null() {
                std::ptr::write_unaligned(pcb_data_buf, remaining as u32);
                return ERROR_SUCCESS;
            }
            let req = std::ptr::read_unaligned(pcb_data_buf) as usize;
            let n = req.min(remaining);
            if n > 0 {
                std::ptr::copy_nonoverlapping(data[*pos..*pos + n].as_ptr(), sz_data_buf, n);
                *pos += n;
            }
            std::ptr::write_unaligned(pcb_data_buf, n as u32);
            ERROR_SUCCESS
        }
        Some(FieldVal::Null) => {
            std::ptr::write_unaligned(pcb_data_buf, 0);
            ERROR_INVALID_DATA
        }
        None => ERROR_INVALID_PARAMETER,
        _ => ERROR_INVALID_DATATYPE,
    }
}

const ERROR_INVALID_DATATYPE: u32 = 1804;

pub unsafe extern "win64" fn MsiRecordClearData(h_record: MSIHANDLE) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    st.origins.remove(&h_record);
    match st.handles.get_mut(&h_record) {
        Some(MsiObject::Record(rec)) => {
            for f in &mut rec.fields {
                *f = FieldVal::Null;
            }
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiFormatRecordW(
    h_install: MSIHANDLE,
    h_record: MSIHANDLE,
    sz_result_buf: LPWSTR,
    pcch_result_buf: *mut u32,
) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Record(rec)) = st.handles.get(&h_record) else {
        return ERROR_INVALID_HANDLE;
    };
    let install = match st.handles.get(&h_install) {
        Some(MsiObject::Install(inst)) => Some(inst),
        _ => None,
    };
    let formatted = match format_msi_record_text(install, rec) {
        Ok(value) => value,
        Err(error) => return error,
    };
    drop(st);
    write_msi_string_w(&formatted, sz_result_buf, pcch_result_buf)
}

pub unsafe extern "win64" fn MsiFormatRecordA(
    h_install: MSIHANDLE,
    h_record: MSIHANDLE,
    sz_result_buf: LPSTR,
    pcch_result_buf: *mut u32,
) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Record(rec)) = st.handles.get(&h_record) else {
        return ERROR_INVALID_HANDLE;
    };
    let install = match st.handles.get(&h_install) {
        Some(MsiObject::Install(inst)) => Some(inst),
        _ => None,
    };
    let formatted = match format_msi_record_text(install, rec) {
        Ok(value) => value,
        Err(error) => return error,
    };
    drop(st);
    write_msi_string_a(&formatted, sz_result_buf, pcch_result_buf)
}

// ---------------------------------------------------------------------------
// Database & SQL View APIs
// ---------------------------------------------------------------------------

fn open_database_inner(path_str: &str, persist_raw: usize, persist_path: Option<String>) -> Result<MsiDatabase, u32> {
    storage::open(path_str, persist_raw, persist_path, false)
}

pub unsafe extern "win64" fn MsiOpenDatabaseW(
    sz_database_path: LPCWSTR,
    sz_persist: LPCWSTR,
    ph_database: *mut MSIHANDLE,
) -> u32 {
    set_error_record(None);
    if ph_database.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_database, 0);
    if sz_database_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let path_str = read_wide_z(sz_database_path, 32768);
    let persist_raw = sz_persist as usize;
    let persist_path = if persist_raw > 0xFFFF {
        Some(read_wide_z(sz_persist, 32768))
    } else {
        None
    };
    match open_database_inner(&path_str, persist_raw, persist_path) {
        Ok(db) => {
            let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            let h = st.alloc(MsiObject::Database(Arc::new(Mutex::new(db))));
            std::ptr::write_unaligned(ph_database, h);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiOpenDatabaseA(
    sz_database_path: LPCSTR,
    sz_persist: LPCSTR,
    ph_database: *mut MSIHANDLE,
) -> u32 {
    set_error_record(None);
    if ph_database.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_database, 0);
    if sz_database_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let path_str = read_ansi_z(sz_database_path, 32768);
    let persist_raw = sz_persist as usize;
    let persist_path = if persist_raw > 0xFFFF {
        Some(read_ansi_z(sz_persist, 32768))
    } else {
        None
    };
    match open_database_inner(&path_str, persist_raw, persist_path) {
        Ok(db) => {
            let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            let h = st.alloc(MsiObject::Database(Arc::new(Mutex::new(db))));
            std::ptr::write_unaligned(ph_database, h);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiDatabaseCommit(h_database: MSIHANDLE) -> u32 {
    set_error_record(None);
    let db_arc = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_database) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    let db = db_arc.lock().unwrap_or_else(|e| e.into_inner());
    storage::commit(&db).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiGetDatabaseState(h_database: MSIHANDLE) -> i32 {
    let db_arc = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_database) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return MSIDBSTATE_ERROR,
        }
    };
    let db = db_arc.lock().unwrap_or_else(|e| e.into_inner());
    if db.read_only {
        MSIDBSTATE_READ
    } else {
        MSIDBSTATE_WRITE
    }
}

pub unsafe extern "win64" fn MsiDatabaseIsTablePersistentW(
    h_database: MSIHANDLE,
    sz_table_name: LPCWSTR,
) -> i32 {
    if sz_table_name.is_null() {
        return MSICONDITION_ERROR;
    }
    let name = read_wide_z(sz_table_name, 1024);
    let db_arc = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_database) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return MSICONDITION_ERROR,
        }
    };
    let db = db_arc.lock().unwrap_or_else(|e| e.into_inner());
    if view::virtual_table(&name) {
        return MSICONDITION_NONE;
    }
    match db.find_table_key(&name).and_then(|k| db.tables.get(&k)) {
        Some(t) if t.persistent => MSICONDITION_TRUE,
        Some(_) => MSICONDITION_FALSE,
        None => MSICONDITION_NONE,
    }
}

pub unsafe extern "win64" fn MsiDatabaseIsTablePersistentA(
    h_database: MSIHANDLE,
    sz_table_name: LPCSTR,
) -> i32 {
    if sz_table_name.is_null() {
        return MSICONDITION_ERROR;
    }
    let w = to_wide_z(&read_ansi_z(sz_table_name, 1024));
    MsiDatabaseIsTablePersistentW(h_database, w.as_ptr())
}

pub unsafe extern "win64" fn MsiDatabaseGetPrimaryKeysW(
    h_database: MSIHANDLE,
    sz_table_name: LPCWSTR,
    ph_record: *mut MSIHANDLE,
) -> u32 {
    if sz_table_name.is_null() || ph_record.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_record, 0);
    let name = read_wide_z(sz_table_name, 1024);
    let db_arc = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_database) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    let keys: Vec<String> = {
        let db = db_arc.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(tbl) = view::table(&db, &name) else {
            return ERROR_INVALID_TABLE;
        };
        tbl.columns
            .iter()
            .filter(|c| c.is_key)
            .map(|c| c.name.clone())
            .collect()
    };
    let mut rec = MsiRecord::new(keys.len() as u32);
    rec.fields[0] = FieldVal::Str(name);
    for (i, k) in keys.into_iter().enumerate() {
        rec.fields[i + 1] = FieldVal::Str(k);
    }
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let h = st.alloc(MsiObject::Record(rec));
    std::ptr::write_unaligned(ph_record, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiDatabaseGetPrimaryKeysA(
    h_database: MSIHANDLE,
    sz_table_name: LPCSTR,
    ph_record: *mut MSIHANDLE,
) -> u32 {
    if sz_table_name.is_null() || ph_record.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_table_name, 1024));
    MsiDatabaseGetPrimaryKeysW(h_database, w.as_ptr(), ph_record)
}

pub unsafe extern "win64" fn MsiDatabaseOpenViewW(
    h_database: MSIHANDLE,
    sz_query: LPCWSTR,
    ph_view: *mut MSIHANDLE,
) -> u32 {
    set_error_record(None);
    if sz_query.is_null() || ph_view.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_view, 0);
    let sql = read_wide_z(sz_query, 1024 * 1024);
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = match st.handles.get(&h_database) {
        Some(MsiObject::Database(db)) => Arc::clone(db),
        _ => return ERROR_INVALID_HANDLE,
    };
    let view = match MsiView::open(db, &sql) {
        Ok(view) => view,
        Err(error) => return error,
    };
    let h = st.alloc(MsiObject::View(view));
    std::ptr::write_unaligned(ph_view, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiDatabaseOpenViewA(
    h_database: MSIHANDLE,
    sz_query: LPCSTR,
    ph_view: *mut MSIHANDLE,
) -> u32 {
    set_error_record(None);
    if sz_query.is_null() || ph_view.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_query, 1024 * 1024));
    MsiDatabaseOpenViewW(h_database, w.as_ptr(), ph_view)
}

pub unsafe extern "win64" fn MsiViewExecute(h_view: MSIHANDLE, h_record: MSIHANDLE) -> u32 {
    set_error_record(None);
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    view::execute(&mut state, h_view, h_record)
}

pub unsafe extern "win64" fn MsiViewFetch(
    h_view: MSIHANDLE,
    ph_record: *mut MSIHANDLE,
) -> u32 {
    if ph_record.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ph_record.write_unaligned(0);
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match view::fetch(&mut state, h_view) {
        Ok(record) => {
            ph_record.write_unaligned(record);
            ERROR_SUCCESS
        }
        Err(error) => error,
    }
}

pub unsafe extern "win64" fn MsiViewClose(h_view: MSIHANDLE) -> u32 {
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    view::close(&mut state, h_view)
}

pub unsafe extern "win64" fn MsiViewModify(
    h_view: MSIHANDLE,
    e_modify_mode: i32,
    h_record: MSIHANDLE,
) -> u32 {
    set_error_record(None);
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    view::modify(&mut state, h_view, e_modify_mode, h_record)
}

pub unsafe extern "win64" fn MsiViewGetColumnInfo(
    h_view: MSIHANDLE,
    e_column_info: u32,
    ph_record: *mut MSIHANDLE,
) -> u32 {
    if ph_record.is_null() || !matches!(e_column_info, MSICOLINFO_NAMES | MSICOLINFO_TYPES) {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_record, 0);
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let cols = match st.handles.get(&h_view) {
        Some(MsiObject::View(v)) => v.result_cols.clone(),
        _ => return ERROR_INVALID_HANDLE,
    };
    if cols.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut rec = MsiRecord::new(cols.len() as u32);
    for (i, c) in cols.into_iter().enumerate() {
        let s = if e_column_info == MSICOLINFO_TYPES {
            c.col_type
        } else {
            c.name
        };
        rec.fields[i + 1] = FieldVal::Str(s);
    }
    let h = st.alloc(MsiObject::Record(rec));
    std::ptr::write_unaligned(ph_record, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiViewGetErrorW(
    h_view: MSIHANDLE,
    sz_column_name_buf: LPWSTR,
    pcch_buf: *mut u32,
) -> i32 {
    if pcch_buf.is_null() || sz_column_name_buf.is_null() {
        return -3; // MSIDBERROR_INVALIDARG
    }
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match state.handles.get_mut(&h_view) {
        Some(MsiObject::View(view)) => {
            view.error(|name| write_msi_string_w(name, sz_column_name_buf, pcch_buf))
        }
        _ => -3,
    }
}

pub unsafe extern "win64" fn MsiViewGetErrorA(
    h_view: MSIHANDLE,
    sz_column_name_buf: LPSTR,
    pcch_buf: *mut u32,
) -> i32 {
    if pcch_buf.is_null() || sz_column_name_buf.is_null() {
        return -3; // MSIDBERROR_INVALIDARG
    }
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match state.handles.get_mut(&h_view) {
        Some(MsiObject::View(view)) => {
            view.error(|name| write_msi_string_a(name, sz_column_name_buf, pcch_buf))
        }
        _ => -3,
    }
}

// ---------------------------------------------------------------------------
// Summary Information APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiGetSummaryInformationW(
    h_database: MSIHANDLE,
    sz_database_path: LPCWSTR,
    ui_update_count: u32,
    ph_summary_info: *mut MSIHANDLE,
) -> u32 {
    set_error_record(None);
    if ph_summary_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_summary_info, 0);
    let use_path = !sz_database_path.is_null() && std::ptr::read_unaligned(sz_database_path) != 0;
    let db_arc = if !use_path && h_database != 0 {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_database) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return ERROR_INVALID_HANDLE,
        }
    } else if use_path {
        let path_str = read_wide_z(sz_database_path, 32768);
        match storage::open(
            &path_str,
            if ui_update_count > 0 {
                MSIDBOPEN_TRANSACT
            } else {
                MSIDBOPEN_READONLY
            },
            None,
            true,
        ) {
            Ok(d) => Arc::new(Mutex::new(d)),
            Err(e) => return e,
        }
    } else {
        return ERROR_INVALID_PARAMETER;
    };
    let props = {
        let db = db_arc.lock().unwrap_or_else(|e| e.into_inner());
        if (db.read_only || db.output_copy) && ui_update_count != 0 {
            return ERROR_ACCESS_DENIED;
        }
        db.summary.clone()
    };
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let h = st.alloc(MsiObject::SummaryInfo(MsiSummaryInfo {
        db: db_arc,
        props,
        writable: ui_update_count > 0,
        remaining: ui_update_count,
        save_on_persist: use_path,
    }));
    std::ptr::write_unaligned(ph_summary_info, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiGetSummaryInformationA(
    h_database: MSIHANDLE,
    sz_database_path: LPCSTR,
    ui_update_count: u32,
    ph_summary_info: *mut MSIHANDLE,
) -> u32 {
    set_error_record(None);
    if sz_database_path.is_null() {
        return MsiGetSummaryInformationW(
            h_database,
            std::ptr::null(),
            ui_update_count,
            ph_summary_info,
        );
    }
    let w = to_wide_z(&read_ansi_z(sz_database_path, 32768));
    MsiGetSummaryInformationW(h_database, w.as_ptr(), ui_update_count, ph_summary_info)
}

pub unsafe extern "win64" fn MsiSummaryInfoGetPropertyCount(
    h_summary_info: MSIHANDLE,
    pui_property_count: *mut u32,
) -> u32 {
    if pui_property_count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_summary_info) {
        Some(MsiObject::SummaryInfo(si)) => {
            std::ptr::write_unaligned(pui_property_count, si.props.len() as u32);
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiSummaryInfoGetPropertyW(
    h_summary_info: MSIHANDLE,
    ui_property: u32,
    pui_data_type: *mut u32,
    pi_value: *mut i32,
    pft_value: *mut FILETIME,
    sz_value_buf: LPWSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    let prop = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_summary_info) {
            Some(MsiObject::SummaryInfo(_)) if ui_property >= 20 => return ERROR_UNKNOWN_PROPERTY,
            Some(MsiObject::SummaryInfo(si)) => si.props.get(&ui_property).cloned(),
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    match prop {
        None => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 0); // VT_EMPTY
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::Int(v)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, if ui_property == 1 { 2 } else { 3 });
            }
            if !pi_value.is_null() {
                std::ptr::write_unaligned(pi_value, v);
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::FileTime(ft)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 64); // VT_FILETIME
            }
            if !pft_value.is_null() {
                std::ptr::write_unaligned(pft_value, ft);
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::Str(s)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 30); // VT_LPSTR
            }
            write_msi_string_w(&s, sz_value_buf, pcch_value_buf)
        }
    }
}

pub unsafe extern "win64" fn MsiSummaryInfoGetPropertyA(
    h_summary_info: MSIHANDLE,
    ui_property: u32,
    pui_data_type: *mut u32,
    pi_value: *mut i32,
    pft_value: *mut FILETIME,
    sz_value_buf: LPSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    let prop = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_summary_info) {
            Some(MsiObject::SummaryInfo(_)) if ui_property >= 20 => return ERROR_UNKNOWN_PROPERTY,
            Some(MsiObject::SummaryInfo(si)) => si.props.get(&ui_property).cloned(),
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    match prop {
        None => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 0);
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::Int(v)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, if ui_property == 1 { 2 } else { 3 });
            }
            if !pi_value.is_null() {
                std::ptr::write_unaligned(pi_value, v);
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::FileTime(ft)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 64);
            }
            if !pft_value.is_null() {
                std::ptr::write_unaligned(pft_value, ft);
            }
            ERROR_SUCCESS
        }
        Some(SummaryProp::Str(s)) => {
            if !pui_data_type.is_null() {
                std::ptr::write_unaligned(pui_data_type, 30);
            }
            write_msi_string_a(&s, sz_value_buf, pcch_value_buf)
        }
    }
}

pub unsafe extern "win64" fn MsiSummaryInfoSetPropertyW(
    h_summary_info: MSIHANDLE,
    ui_property: u32,
    ui_data_type: u32,
    i_value: i32,
    pft_value: *const FILETIME,
    sz_value: LPCWSTR,
) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::SummaryInfo(si)) = st.handles.get_mut(&h_summary_info) else {
        return ERROR_INVALID_HANDLE;
    };
    // MSI exposes a fixed set of property IDs. Even the W API takes
    // VT_LPSTR for strings and converts the Unicode argument internally.
    let prop = match (ui_property, ui_data_type) {
        (1, 2) => SummaryProp::Int(i32::from(i_value as i16)),
        (14..=16 | 19, 3) => SummaryProp::Int(i_value),
        (2..=9 | 18, 30) => {
            if sz_value.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            SummaryProp::Str(read_wide_z(sz_value, 65536))
        }
        (10..=13, 64) => {
            if pft_value.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            SummaryProp::FileTime(std::ptr::read_unaligned(pft_value))
        }
        _ => return ERROR_DATATYPE_MISMATCH,
    };
    if !si.writable {
        return ERROR_FUNCTION_FAILED;
    }
    if !si.props.contains_key(&ui_property) {
        if si.remaining == 0 {
            return ERROR_FUNCTION_FAILED;
        }
        si.remaining -= 1;
    }
    si.props.insert(ui_property, prop);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiSummaryInfoSetPropertyA(
    h_summary_info: MSIHANDLE,
    ui_property: u32,
    ui_data_type: u32,
    i_value: i32,
    pft_value: *const FILETIME,
    sz_value: LPCSTR,
) -> u32 {
    if sz_value.is_null() || ui_data_type != 30 {
        return MsiSummaryInfoSetPropertyW(
            h_summary_info,
            ui_property,
            ui_data_type,
            i_value,
            pft_value,
            std::ptr::null(),
        );
    }
    let w = to_wide_z(&read_ansi_z(sz_value, 65536));
    MsiSummaryInfoSetPropertyW(
        h_summary_info,
        ui_property,
        ui_data_type,
        i_value,
        pft_value,
        w.as_ptr(),
    )
}

pub unsafe extern "win64" fn MsiSummaryInfoPersist(h_summary_info: MSIHANDLE) -> u32 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::SummaryInfo(si)) = st.handles.get(&h_summary_info) else {
        return ERROR_INVALID_HANDLE;
    };
    if !si.writable {
        return ERROR_FUNCTION_FAILED;
    }
    let target = Arc::clone(&si.db);
    let props = si.props.clone();
    let flush = si.save_on_persist;
    drop(st);
    let mut db = target.lock().unwrap_or_else(|e| e.into_inner());
    let old = std::mem::replace(&mut db.summary, props);
    if flush {
        if let Err(e) = storage::commit(&db) {
            db.summary = old;
            return e;
        }
    }
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Package / Install session & Properties
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiOpenPackageExW(
    sz_package_path: LPCWSTR,
    dw_options: u32,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    if sz_package_path.is_null() || ph_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_product, 0);
    const MSIOPENPACKAGEFLAGS_IGNOREMACHINESTATE: u32 = 1;
    if dw_options & !MSIOPENPACKAGEFLAGS_IGNOREMACHINESTATE != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let path_str = read_wide_z(sz_package_path, 32768);
    // `#<handle>` syntax opens a package on an existing database handle.
    let db_arc = if let Some(h_str) = path_str.strip_prefix('#') {
        let Ok(db_h) = h_str.parse::<MSIHANDLE>() else {
            return ERROR_INVALID_PARAMETER;
        };
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&db_h) {
            Some(MsiObject::Database(d)) => Arc::clone(d),
            _ => return ERROR_INVALID_HANDLE,
        }
    } else {
        match open_database_inner(&path_str, MSIDBOPEN_READONLY, None) {
            Ok(db) => Arc::new(Mutex::new(db)),
            Err(e) => return e,
        }
    };
    create_install_session(db_arc, None, dw_options == 0, ph_product)
}

fn initial_properties(db: &MsiDatabase) -> HashMap<String, String> {
    let mut props = HashMap::new();
    props.insert("VersionMsi".to_string(), "5.00".to_string());
    props.insert("VersionNT".to_string(), "1000".to_string());
    props.insert("VersionNT64".to_string(), "1000".to_string());
    if let Some(tbl) = db.tables.get("Property") {
        for row in &tbl.rows {
            if let (Some(FieldVal::Str(k)), Some(FieldVal::Str(v))) = (row.first(), row.get(1))
            {
                props.insert(k.clone(), v.clone());
            }
        }
    }
    if let Some(path) = db.path.as_deref().and_then(crate::path::to_win) {
        props.insert("OriginalDatabase".to_owned(), path.clone());
        props.insert("Database".to_owned(), path);
    }
    // Installed is a runtime property. A row in an untrusted package is not
    // evidence that the machine has registered that product.
    props.remove("Installed");
    props
}

unsafe fn create_install_session(
    db_arc: Arc<Mutex<MsiDatabase>>,
    expected_product: Option<&str>,
    check_registration: bool,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    let mut props = initial_properties(&db_arc.lock().unwrap_or_else(|e| e.into_inner()));
    let product_code = props.get("ProductCode");
    if let Some(expected) = expected_product {
        if !product_code.is_some_and(|code| code.eq_ignore_ascii_case(expected)) {
            const ERROR_BAD_CONFIGURATION: u32 = 1610;
            return ERROR_BAD_CONFIGURATION;
        }
    }
    if check_registration && product_code.is_some_and(|code| {
        registration::state::product_state(code) == INSTALLSTATE_DEFAULT
    }) {
        props.insert("Installed".to_owned(), "1".to_owned());
    }
    feature::standard_folders(&mut props);
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let ui_level = st.ui_level;
    props.insert("UILevel".to_owned(), (ui_level & 7).to_string());
    let log = st.log.clone();
    let h = st.alloc(MsiObject::Install(MsiInstall {
        log: log.clone(),
        ui_level,
        db: db_arc,
        properties: props,
        modes: HashMap::new(),
        feature_attrs: HashMap::new(),
        feature_plan: Default::default(),
        messages: Default::default(),
    }));
    drop(st);
    if let Some(log) = log {
        log.opened(h, ui_level);
    }
    std::ptr::write_unaligned(ph_product, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiOpenPackageExA(
    sz_package_path: LPCSTR,
    dw_options: u32,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    if sz_package_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_package_path, 32768));
    MsiOpenPackageExW(w.as_ptr(), dw_options, ph_product)
}

pub unsafe extern "win64" fn MsiOpenPackageW(
    sz_package_path: LPCWSTR,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    MsiOpenPackageExW(sz_package_path, 0, ph_product)
}

pub unsafe extern "win64" fn MsiOpenPackageA(
    sz_package_path: LPCSTR,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    MsiOpenPackageExA(sz_package_path, 0, ph_product)
}

pub unsafe extern "win64" fn MsiOpenProductW(
    sz_product: LPCWSTR,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    if sz_product.is_null() || ph_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ph_product, 0);
    let prod = read_wide_z(sz_product, 128);
    if !is_valid_guid_braced(&prod) {
        return ERROR_INVALID_PARAMETER;
    }
    let _pin = match install137::ContextPin::acquire(false) {
        Ok(pin) => pin,
        Err(error) => return error,
    };
    let props = match registration::product::open_product(&prod) {
        Ok(props) => props,
        Err(error) => return error,
    };
    let Some(cached) = props.get("LocalPackage").or_else(|| props.get("ManagedLocalPackage")) else {
        return ERROR_UNKNOWN_PRODUCT;
    };
    // Resolve the Installer cache exclusively through guest drive mappings.
    // Never treat a registry value as a POSIX path or a #database handle.
    if !registration::filelist::valid_cache_path(cached) {
        return ERROR_INSTALL_PACKAGE_OPEN_FAILED;
    }
    let offline_cache;
    let cached = if install137::is_offline_active() {
        let Some(mapped) = install137::remap_installer_path(cached) else {
            return ERROR_INSTALL_PACKAGE_OPEN_FAILED;
        };
        offline_cache = mapped;
        &offline_cache
    } else {
        cached
    };
    let mut db = match open_database_inner(cached, MSIDBOPEN_READONLY, None) {
        Ok(db) => db,
        Err(ERROR_OPEN_FAILED) => return ERROR_UNKNOWN_PRODUCT,
        Err(error) => return error,
    };
    if let Err(error) = registration::servicing::opened(&prod, cached, &mut db) {
        return error;
    }
    create_install_session(Arc::new(Mutex::new(db)), Some(&prod), true, ph_product)
}

pub unsafe extern "win64" fn MsiOpenProductA(
    sz_product: LPCSTR,
    ph_product: *mut MSIHANDLE,
) -> u32 {
    if sz_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_product, 128));
    MsiOpenProductW(w.as_ptr(), ph_product)
}

pub unsafe extern "win64" fn MsiGetActiveDatabase(h_install: MSIHANDLE) -> MSIHANDLE {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let db = match st.handles.get(&h_install) {
        Some(MsiObject::Install(inst)) => Arc::clone(&inst.db),
        _ => return 0,
    };
    st.alloc(MsiObject::Database(db))
}

pub unsafe extern "win64" fn MsiGetPropertyW(
    h_install: MSIHANDLE,
    sz_name: LPCWSTR,
    sz_value_buf: LPWSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    if sz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_wide_z(sz_name, 4096);
    let val = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_install) {
            Some(MsiObject::Install(inst)) => inst.properties.get(&name).cloned().unwrap_or_default(),
            Some(MsiObject::Database(db)) => {
                db.lock().unwrap_or_else(|e| e.into_inner()).get_property(&name).unwrap_or_default()
            }
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    write_msi_string_w(&val, sz_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiGetPropertyA(
    h_install: MSIHANDLE,
    sz_name: LPCSTR,
    sz_value_buf: LPSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    if sz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_ansi_z(sz_name, 4096);
    let val = {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        match st.handles.get(&h_install) {
            Some(MsiObject::Install(inst)) => inst.properties.get(&name).cloned().unwrap_or_default(),
            Some(MsiObject::Database(db)) => {
                db.lock().unwrap_or_else(|e| e.into_inner()).get_property(&name).unwrap_or_default()
            }
            _ => return ERROR_INVALID_HANDLE,
        }
    };
    write_msi_string_a(&val, sz_value_buf, pcch_value_buf)
}

pub unsafe extern "win64" fn MsiSetPropertyW(
    h_install: MSIHANDLE,
    sz_name: LPCWSTR,
    sz_value: LPCWSTR,
) -> u32 {
    if sz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_wide_z(sz_name, 4096);
    if name.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let value = if sz_value.is_null() {
        None
    } else {
        let s = read_wide_z(sz_value, 1024 * 1024);
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    };
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&h_install) {
        Some(MsiObject::Install(inst)) => {
            match value {
                Some(v) => {
                    inst.properties.insert(name, v);
                }
                None => {
                    inst.properties.remove(&name);
                }
            }
            ERROR_SUCCESS
        }
        Some(MsiObject::Database(db)) => {
            let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
            if db.read_only {
                return ERROR_ACCESS_DENIED;
            }
            db.set_property(&name, value.as_deref())
        }
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiSetPropertyA(
    h_install: MSIHANDLE,
    sz_name: LPCSTR,
    sz_value: LPCSTR,
) -> u32 {
    if sz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wn = to_wide_z(&read_ansi_z(sz_name, 4096));
    if sz_value.is_null() {
        MsiSetPropertyW(h_install, wn.as_ptr(), std::ptr::null())
    } else {
        let wv = to_wide_z(&read_ansi_z(sz_value, 1024 * 1024));
        MsiSetPropertyW(h_install, wn.as_ptr(), wv.as_ptr())
    }
}

// Read the persisted Property row, independent of the session overrides
// applied by MsiSetProperty. See Wine 12.0-rc2 dlls/msi/msi.c.
fn product_property(h_product: MSIHANDLE, property: Option<String>) -> Result<String, u32> {
    let name = property.ok_or(ERROR_INVALID_PARAMETER)?;
    let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Install(inst)) = state.handles.get(&h_product) else {
        return Err(ERROR_INVALID_HANDLE);
    };
    let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
    Ok(db.get_property(&name).unwrap_or_default())
}

pub unsafe extern "win64" fn MsiGetProductPropertyW(
    h_product: MSIHANDLE,
    sz_property: LPCWSTR,
    lp_value_buf: LPWSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    match product_property(h_product, crate::strings::from_wide_opt(sz_property)) {
        Ok(value) => write_msi_string_w(&value, lp_value_buf, pcch_value_buf),
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiGetProductPropertyA(
    h_product: MSIHANDLE,
    sz_property: LPCSTR,
    lp_value_buf: LPSTR,
    pcch_value_buf: *mut u32,
) -> u32 {
    match product_property(h_product, crate::strings::from_ansi_opt(sz_property)) {
        Ok(value) => write_msi_string_a(&value, lp_value_buf, pcch_value_buf),
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiGetLanguage(h_install: MSIHANDLE) -> u16 {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_install) {
        Some(MsiObject::Install(inst)) => inst.properties.get("ProductLanguage")
            .and_then(|value| value.parse::<u16>().ok()).unwrap_or(0),
        _ => ERROR_INVALID_HANDLE as u16,
    }
}

pub unsafe extern "win64" fn MsiGetMode(h_install: MSIHANDLE, e_run_mode: i32) -> BOOL {
    let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&h_install) {
        Some(MsiObject::Install(inst)) => {
            let active = match e_run_mode {
                2 => inst.properties.get("Installed").is_some_and(|v| v.parse::<i32>().is_ok_and(|n| n != 0)),
                4 => inst.log.is_some(),
                6 | 7 => inst.modes.get(&e_run_mode).copied().unwrap_or(false),
                _ => false,
            };
            i32::from(active)
        }
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn MsiSetMode(
    h_install: MSIHANDLE,
    e_run_mode: i32,
    f_state: BOOL,
) -> u32 {
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get_mut(&h_install) {
        Some(MsiObject::Install(inst)) => {
            // Only the in-session reboot flags are writable. Neither flag
            // requests any power change from the host.
            if !matches!(e_run_mode, 6 | 7) {
                return ERROR_ACCESS_DENIED;
            }
            inst.modes.insert(e_run_mode, f_state != 0);
            ERROR_SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    }
}

pub unsafe extern "win64" fn MsiEvaluateConditionW(
    h_install: MSIHANDLE,
    sz_condition: LPCWSTR,
) -> i32 {
    condition::evaluate_handle(h_install, &crate::strings::from_wide(sz_condition))
}

pub unsafe extern "win64" fn MsiEvaluateConditionA(
    h_install: MSIHANDLE,
    sz_condition: LPCSTR,
) -> i32 {
    condition::evaluate_handle(h_install, &crate::strings::from_ansi(sz_condition))
}

// ---------------------------------------------------------------------------
// Product, Component, and Feature queries
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiQueryProductStateW(sz_product: LPCWSTR) -> INSTALLSTATE {
    if sz_product.is_null() {
        return INSTALLSTATE_INVALIDARG;
    }
    let prod = read_wide_z(sz_product, 128);
    if prod.encode_utf16().count() != 38 {
        return INSTALLSTATE_INVALIDARG;
    }
    if !is_valid_guid_braced(&prod) {
        return INSTALLSTATE_UNKNOWN;
    }
    registration::state::product_state(&prod)
}

pub unsafe extern "win64" fn MsiQueryProductStateA(sz_product: LPCSTR) -> INSTALLSTATE {
    if sz_product.is_null() {
        return INSTALLSTATE_INVALIDARG;
    }
    let w = to_wide_z(&read_ansi_z(sz_product, 128));
    MsiQueryProductStateW(w.as_ptr())
}

fn registered_product_at(
    filter: Option<String>,
    user: Option<String>,
    contexts: u32,
    index: u32,
) -> Result<(String, u32, String), u32> {
    let list = registration::product::products(filter.as_deref(), user.as_deref(), contexts)?;
    list.into_iter().nth(index as usize).ok_or(ERROR_NO_MORE_ITEMS)
}

pub unsafe extern "win64" fn MsiEnumProductsW(i_product_index: u32, lp_product_buf: LPWSTR) -> u32 {
    if lp_product_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    MsiEnumProductsExW(
        std::ptr::null(), std::ptr::null(), 7, i_product_index, lp_product_buf,
        std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn MsiEnumProductsA(i_product_index: u32, lp_product_buf: LPSTR) -> u32 {
    if lp_product_buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    MsiEnumProductsExA(
        std::ptr::null(), std::ptr::null(), 7, i_product_index, lp_product_buf,
        std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn MsiEnumProductsExW(
    sz_product_code: LPCWSTR,
    sz_user_sid: LPCWSTR,
    dw_context: u32,
    dw_index: u32,
    sz_installed_product_code: LPWSTR,
    pdw_installed_context: *mut u32,
    sz_sid: LPWSTR,
    pcch_sid: *mut u32,
) -> u32 {
    if !sz_sid.is_null() && pcch_sid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (product, context, sid) = match registered_product_at(
        crate::strings::from_wide_opt(sz_product_code),
        crate::strings::from_wide_opt(sz_user_sid),
        dw_context, dw_index,
    ) {
        Ok(item) => item,
        Err(error) => return error,
    };
    if !sz_installed_product_code.is_null() {
        write_wide_z(sz_installed_product_code, 39, &product);
    }
    if !pdw_installed_context.is_null() {
        std::ptr::write_unaligned(pdw_installed_context, context);
    }
    write_msi_string_w(&sid, sz_sid, pcch_sid)
}

pub unsafe extern "win64" fn MsiEnumProductsExA(
    sz_product_code: LPCSTR,
    sz_user_sid: LPCSTR,
    dw_context: u32,
    dw_index: u32,
    sz_installed_product_code: LPSTR,
    pdw_installed_context: *mut u32,
    sz_sid: LPSTR,
    pcch_sid: *mut u32,
) -> u32 {
    if !sz_sid.is_null() && pcch_sid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (product, context, sid) = match registered_product_at(
        crate::strings::from_ansi_opt(sz_product_code),
        crate::strings::from_ansi_opt(sz_user_sid),
        dw_context, dw_index,
    ) {
        Ok(item) => item,
        Err(error) => return error,
    };
    if !sz_installed_product_code.is_null() {
        write_ansi_z(sz_installed_product_code, 39, &product);
    }
    if !pdw_installed_context.is_null() {
        std::ptr::write_unaligned(pdw_installed_context, context);
    }
    write_msi_string_a(&sid, sz_sid, pcch_sid)
}

pub unsafe extern "win64" fn MsiEnumRelatedProductsW(
    lp_upgrade_code: LPCWSTR,
    dw_reserved: u32,
    i_product_index: u32,
    lp_product_buf: LPWSTR,
) -> u32 {
    if lp_upgrade_code.is_null() || lp_product_buf.is_null() || dw_reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let up = read_wide_z(lp_upgrade_code, 128);
    if !is_valid_guid_braced(&up) {
        return ERROR_INVALID_PARAMETER;
    }
    let matches = match registration::product::related_products(&up) {
        Ok(registered) => registered,
        Err(error) => return error,
    };
    let Some(code) = matches.get(i_product_index as usize) else {
        return ERROR_NO_MORE_ITEMS;
    };
    write_wide_z(lp_product_buf, 39, code);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEnumRelatedProductsA(
    lp_upgrade_code: LPCSTR,
    dw_reserved: u32,
    i_product_index: u32,
    lp_product_buf: LPSTR,
) -> u32 {
    if lp_upgrade_code.is_null() || lp_product_buf.is_null() || dw_reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let wu = to_wide_z(&read_ansi_z(lp_upgrade_code, 128));
    let mut wbuf = [0u16; 40];
    let rc = MsiEnumRelatedProductsW(wu.as_ptr(), dw_reserved, i_product_index, wbuf.as_mut_ptr());
    if rc == ERROR_SUCCESS {
        let s = read_wide_z(wbuf.as_ptr(), 40);
        write_ansi_z(lp_product_buf, 39, &s);
    }
    rc
}

fn installed_property(
    product: Option<String>,
    user: Option<String>,
    context: Option<u32>,
    property: Option<String>,
) -> Result<String, u32> {
    let (Some(product), Some(property)) = (product, property) else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    if !is_valid_guid_braced(&product) || (context.is_some() && property.is_empty()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    registration::product::property(&product, user.as_deref(), context, &property)
}

pub unsafe extern "win64" fn MsiGetProductInfoW(
    sz_product: LPCWSTR,
    sz_property: LPCWSTR,
    sz_value: LPWSTR,
    pcch_value: *mut u32,
) -> u32 {
    if !sz_value.is_null() && pcch_value.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match installed_property(
        crate::strings::from_wide_opt(sz_product),
        None,
        None,
        crate::strings::from_wide_opt(sz_property),
    ) {
        Ok(value) => write_msi_string_w(&value, sz_value, pcch_value),
        Err(error) => error,
    }
}

pub unsafe extern "win64" fn MsiGetProductInfoA(
    sz_product: LPCSTR,
    sz_property: LPCSTR,
    sz_value: LPSTR,
    pcch_value: *mut u32,
) -> u32 {
    if !sz_value.is_null() && pcch_value.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match installed_property(
        crate::strings::from_ansi_opt(sz_product),
        None,
        None,
        crate::strings::from_ansi_opt(sz_property),
    ) {
        Ok(value) => write_msi_string_a(&value, sz_value, pcch_value),
        Err(error) => error,
    }
}

pub unsafe extern "win64" fn MsiGetProductInfoExW(
    sz_product: LPCWSTR,
    sz_user_sid: LPCWSTR,
    dw_context: u32,
    sz_property: LPCWSTR,
    sz_value: LPWSTR,
    pcch_value: *mut u32,
) -> u32 {
    if !sz_value.is_null() && pcch_value.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match installed_property(
        crate::strings::from_wide_opt(sz_product),
        crate::strings::from_wide_opt(sz_user_sid),
        Some(dw_context),
        crate::strings::from_wide_opt(sz_property),
    ) {
        Ok(value) => write_msi_string_w(&value, sz_value, pcch_value),
        Err(error) => error,
    }
}

pub unsafe extern "win64" fn MsiGetProductInfoExA(
    sz_product: LPCSTR,
    sz_user_sid: LPCSTR,
    dw_context: u32,
    sz_property: LPCSTR,
    sz_value: LPSTR,
    pcch_value: *mut u32,
) -> u32 {
    if !sz_value.is_null() && pcch_value.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match installed_property(
        crate::strings::from_ansi_opt(sz_product),
        crate::strings::from_ansi_opt(sz_user_sid),
        Some(dw_context),
        crate::strings::from_ansi_opt(sz_property),
    ) {
        Ok(value) => write_msi_string_a(&value, sz_value, pcch_value),
        Err(error) => error,
    }
}

pub unsafe extern "win64" fn MsiGetComponentPathW(
    product: LPCWSTR,
    component: LPCWSTR,
    out: LPWSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    MsiGetComponentPathExW(product, component, std::ptr::null(), 7, out, size)
}

pub unsafe extern "win64" fn MsiGetComponentPathA(
    product: LPCSTR,
    component: LPCSTR,
    out: LPSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    MsiGetComponentPathExA(product, component, std::ptr::null(), 7, out, size)
}

pub unsafe extern "win64" fn MsiGetComponentPathExW(
    product: LPCWSTR,
    component: LPCWSTR,
    user: LPCWSTR,
    context: u32,
    out: LPWSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    if product.is_null() || component.is_null() || (!out.is_null() && size.is_null()) {
        return INSTALLSTATE_INVALIDARG;
    }
    let product = crate::strings::from_wide_opt(product).unwrap_or_default();
    let component = crate::strings::from_wide_opt(component).unwrap_or_default();
    let user = crate::strings::from_wide_opt(user);
    match registration::state::component_path(&product, &component, user.as_deref(), context) {
        Ok((state, path)) => match write_msi_string_w(&path, out, size) {
            ERROR_SUCCESS => state,
            ERROR_MORE_DATA => INSTALLSTATE_MOREDATA,
            _ => INSTALLSTATE_INVALIDARG,
        },
        Err(state) => state,
    }
}

pub unsafe extern "win64" fn MsiGetComponentPathExA(
    product: LPCSTR,
    component: LPCSTR,
    user: LPCSTR,
    context: u32,
    out: LPSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    if product.is_null() || component.is_null() || (!out.is_null() && size.is_null()) {
        return INSTALLSTATE_INVALIDARG;
    }
    let product = crate::strings::from_ansi_opt(product).unwrap_or_default();
    let component = crate::strings::from_ansi_opt(component).unwrap_or_default();
    let user = crate::strings::from_ansi_opt(user);
    match registration::state::component_path(&product, &component, user.as_deref(), context) {
        Ok((state, path)) => match write_msi_string_a(&path, out, size) {
            ERROR_SUCCESS => state,
            ERROR_MORE_DATA => INSTALLSTATE_MOREDATA,
            _ => INSTALLSTATE_INVALIDARG,
        },
        Err(state) => state,
    }
}

pub unsafe extern "win64" fn MsiLocateComponentW(
    component: LPCWSTR,
    out: LPWSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    let mut product = [0u16; 39];
    match MsiGetProductCodeW(component, product.as_mut_ptr()) {
        ERROR_SUCCESS => MsiGetComponentPathW(product.as_ptr(), component, out, size),
        ERROR_INVALID_PARAMETER => INSTALLSTATE_INVALIDARG,
        _ => INSTALLSTATE_UNKNOWN,
    }
}

pub unsafe extern "win64" fn MsiLocateComponentA(
    component: LPCSTR,
    out: LPSTR,
    size: *mut u32,
) -> INSTALLSTATE {
    let mut product = [0u8; 39];
    match MsiGetProductCodeA(component, product.as_mut_ptr()) {
        ERROR_SUCCESS => MsiGetComponentPathA(product.as_ptr(), component, out, size),
        ERROR_INVALID_PARAMETER => INSTALLSTATE_INVALIDARG,
        _ => INSTALLSTATE_UNKNOWN,
    }
}

pub unsafe extern "win64" fn MsiEnumFeaturesW(
    product: LPCWSTR, index: u32, feature: LPWSTR, parent: LPWSTR,
) -> u32 {
    if product.is_null() || feature.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match registration::feature(&read_wide_z(product, 39), index) {
        Ok((name, parent_name)) => {
            write_wide_z(feature, 39, &name);
            write_wide_z(parent, 39, &parent_name);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiEnumFeaturesA(
    product: LPCSTR, index: u32, feature: LPSTR, parent: LPSTR,
) -> u32 {
    if product.is_null() || feature.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match registration::feature(&read_ansi_z(product, 39), index) {
        Ok((name, parent_name)) => {
            if name.len() > 38 || (!parent.is_null() && parent_name.len() > 38) {
                return ERROR_MORE_DATA;
            }
            write_ansi_z(feature, 39, &name);
            write_ansi_z(parent, 39, &parent_name);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiQueryFeatureStateW(
    sz_product: LPCWSTR,
    sz_feature: LPCWSTR,
) -> INSTALLSTATE {
    if sz_product.is_null() || sz_feature.is_null() {
        return INSTALLSTATE_INVALIDARG;
    }
    let prod = read_wide_z(sz_product, 128);
    if !is_valid_guid_braced(&prod) {
        return INSTALLSTATE_INVALIDARG;
    }
    let feature = crate::strings::from_wide(sz_feature);
    for context in [1, 2, 4] {
        match registration::state::feature_state(&prod, None, context, &feature) {
            Ok(state) => return state,
            Err(1610) => return INSTALLSTATE_BADCONFIG,
            Err(_) => (),
        }
    }
    INSTALLSTATE_UNKNOWN
}

pub unsafe extern "win64" fn MsiQueryFeatureStateA(
    sz_product: LPCSTR,
    sz_feature: LPCSTR,
) -> INSTALLSTATE {
    if sz_product.is_null() || sz_feature.is_null() {
        return INSTALLSTATE_INVALIDARG;
    }
    let wp = to_wide_z(&read_ansi_z(sz_product, 128));
    let wf = to_wide_z(&read_ansi_z(sz_feature, 256));
    MsiQueryFeatureStateW(wp.as_ptr(), wf.as_ptr())
}

pub unsafe extern "win64" fn MsiQueryFeatureStateExW(
    sz_product_code: LPCWSTR,
    sz_user_sid: LPCWSTR,
    dw_context: u32,
    sz_feature: LPCWSTR,
    pdw_state: *mut INSTALLSTATE,
) -> u32 {
    if sz_product_code.is_null() || sz_feature.is_null() || pdw_state.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let product = crate::strings::from_wide(sz_product_code);
    let sid = crate::strings::from_wide_opt(sz_user_sid);
    let feature = crate::strings::from_wide(sz_feature);
    match registration::state::feature_state(&product, sid.as_deref(), dw_context, &feature) {
        Ok(state) => {
            pdw_state.write_unaligned(state);
            ERROR_SUCCESS
        }
        Err(e) => {
            if e == 1610 { pdw_state.write_unaligned(INSTALLSTATE_BADCONFIG); }
            e
        }
    }
}

pub unsafe extern "win64" fn MsiQueryFeatureStateExA(
    sz_product_code: LPCSTR,
    sz_user_sid: LPCSTR,
    dw_context: u32,
    sz_feature: LPCSTR,
    pdw_state: *mut INSTALLSTATE,
) -> u32 {
    if sz_product_code.is_null() || sz_feature.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wp = to_wide_z(&read_ansi_z(sz_product_code, 128));
    let ws = (!sz_user_sid.is_null()).then(|| to_wide_z(&read_ansi_z(sz_user_sid, 256)));
    let wf = to_wide_z(&read_ansi_z(sz_feature, 256));
    MsiQueryFeatureStateExW(
        wp.as_ptr(),
        ws.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dw_context,
        wf.as_ptr(),
        pdw_state,
    )
}

// ---------------------------------------------------------------------------
// UI, Logging, File Version, File Hash (MD5), Package Verification & Install
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiSetInternalUI(
    dw_ui_level: INSTALLUILEVEL,
    ph_wnd: *mut HWND,
) -> INSTALLUILEVEL {
    // The low bits encode the level. Reject unknown options before reading
    // or modifying either the owner or the process UI state.
    const UI_FLAGS: u32 = 0x20 | 0x40 | 0x80 | 0x100 | 0x200;
    if dw_ui_level & !(7 | UI_FLAGS) != 0 || dw_ui_level & 7 > INSTALLUILEVEL_FULL {
        return INSTALLUILEVEL_NOCHANGE;
    }
    let mut st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let prev = st.ui_level;
    if dw_ui_level != INSTALLUILEVEL_NOCHANGE {
        st.ui_level = dw_ui_level;
    }
    if !ph_wnd.is_null() {
        let owner = ph_wnd.read_unaligned();
        ph_wnd.write_unaligned(st.ui_owner as HWND);
        st.ui_owner = owner as usize;
    }
    prev
}

pub unsafe extern "win64" fn MsiSetExternalUIW(
    pui_handler: usize,
    dw_message_filter: u32,
    pv_context: LPVOID,
) -> usize {
    ui::Handler::register(pui_handler, dw_message_filter, pv_context, true, false)
}

pub unsafe extern "win64" fn MsiSetExternalUIA(
    pui_handler: usize,
    dw_message_filter: u32,
    pv_context: LPVOID,
) -> usize {
    ui::Handler::register(pui_handler, dw_message_filter, pv_context, false, false)
}

pub unsafe extern "win64" fn MsiSetExternalUIRecord(
    pui_handler: usize,
    dw_message_filter: u32,
    pv_context: LPVOID,
    ppui_prev_handler: *mut usize,
) -> u32 {
    let prev = ui::Handler::register(pui_handler, dw_message_filter, pv_context, false, true);
    if !ppui_prev_handler.is_null() {
        ppui_prev_handler.write_unaligned(prev);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiEnableLogW(
    dw_log_mode: u32,
    sz_log_file: LPCWSTR,
    dw_log_attributes: u32,
) -> u32 {
    logging::enable(
        dw_log_mode,
        crate::strings::read_wide_z_opt(sz_log_file, 32768),
        dw_log_attributes,
    )
}

pub unsafe extern "win64" fn MsiEnableLogA(
    dw_log_mode: u32,
    sz_log_file: LPCSTR,
    dw_log_attributes: u32,
) -> u32 {
    if sz_log_file.is_null() {
        return MsiEnableLogW(dw_log_mode, std::ptr::null(), dw_log_attributes);
    }
    let w = to_wide_z(&read_ansi_z(sz_log_file, 32768));
    MsiEnableLogW(dw_log_mode, w.as_ptr(), dw_log_attributes)
}

pub unsafe extern "win64" fn MsiGetFileHashW(
    sz_file_path: LPCWSTR,
    dw_options: u32,
    p_hash: *mut MSIFILEHASHINFO,
) -> u32 {
    if sz_file_path.is_null() || dw_options != 0 || p_hash.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let path_str = read_wide_z(sz_file_path, 32768);
    if path_str.is_empty() {
        return ERROR_PATH_NOT_FOUND;
    }
    let size = p_hash.cast::<u32>().read_unaligned();
    if (size as usize) < std::mem::size_of::<MSIFILEHASHINFO>() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(file) = storage::Location::open(&path_str, false).and_then(|loc| loc.read_file()) else {
        return ERROR_FILE_NOT_FOUND;
    };
    let data = match installer_file_hash(file) {
        Ok(data) => data,
        Err(_) => return ERROR_FUNCTION_FAILED,
    };
    p_hash.write_unaligned(MSIFILEHASHINFO { dwFileHashInfoSize: size, dwData: data });
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiGetFileHashA(
    sz_file_path: LPCSTR,
    dw_options: u32,
    p_hash: *mut MSIFILEHASHINFO,
) -> u32 {
    if sz_file_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_file_path, 32768));
    MsiGetFileHashW(w.as_ptr(), dw_options, p_hash)
}

pub unsafe extern "win64" fn MsiGetFileVersionW(
    sz_file_path: LPCWSTR,
    lp_version_buf: LPWSTR,
    pcch_version_buf: *mut u32,
    lp_lang_buf: LPWSTR,
    pcch_lang_buf: *mut u32,
) -> u32 {
    if sz_file_path.is_null()
        || (!lp_version_buf.is_null() && pcch_version_buf.is_null())
        || (!lp_lang_buf.is_null() && pcch_lang_buf.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let path = read_wide_z(sz_file_path, 32768);
    let Some(file) = storage::Location::open(&path, false).and_then(|loc| loc.read_file()) else {
        return ERROR_FILE_NOT_FOUND;
    };
    let (version, language) = match feature::file_version(&file) {
        Ok(values) => values,
        Err(error) => return error,
    };
    // Both capacities are in/out parameters. Report both required lengths
    // even when one of the two buffers is too small.
    let vr = write_msi_string_w(&version, lp_version_buf, pcch_version_buf);
    let lr = write_msi_string_w(&language, lp_lang_buf, pcch_lang_buf);
    if vr == ERROR_SUCCESS { lr } else { vr }
}

pub unsafe extern "win64" fn MsiGetFileVersionA(
    sz_file_path: LPCSTR,
    lp_version_buf: LPSTR,
    pcch_version_buf: *mut u32,
    lp_lang_buf: LPSTR,
    pcch_lang_buf: *mut u32,
) -> u32 {
    if sz_file_path.is_null()
        || (!lp_version_buf.is_null() && pcch_version_buf.is_null())
        || (!lp_lang_buf.is_null() && pcch_lang_buf.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let path = read_ansi_z(sz_file_path, 32768);
    let Some(file) = storage::Location::open(&path, false).and_then(|loc| loc.read_file()) else {
        return ERROR_FILE_NOT_FOUND;
    };
    let (version, language) = match feature::file_version(&file) {
        Ok(values) => values,
        Err(error) => return error,
    };
    // Both capacities are in/out parameters. Report both required lengths
    // even when one of the two buffers is too small.
    let vr = write_msi_string_a(&version, lp_version_buf, pcch_version_buf);
    let lr = write_msi_string_a(&language, lp_lang_buf, pcch_lang_buf);
    if vr == ERROR_SUCCESS { lr } else { vr }
}

pub unsafe extern "win64" fn MsiVerifyPackageW(sz_package_path: LPCWSTR) -> u32 {
    if sz_package_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut h: MSIHANDLE = 0;
    let rc = MsiOpenDatabaseW(sz_package_path, MSIDBOPEN_READONLY as LPCWSTR, &mut h);
    if h != 0 {
        let _ = MsiCloseHandle(h);
    }
    rc
}

pub unsafe extern "win64" fn MsiVerifyPackageA(sz_package_path: LPCSTR) -> u32 {
    if sz_package_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = to_wide_z(&read_ansi_z(sz_package_path, 32768));
    MsiVerifyPackageW(w.as_ptr())
}

pub unsafe extern "win64" fn MsiInstallProductW(
    sz_package_path: LPCWSTR,
    _sz_command_line: LPCWSTR,
) -> u32 {
    if sz_package_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let rc = MsiVerifyPackageW(sz_package_path);
    if rc != ERROR_SUCCESS {
        return rc;
    }
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn MsiInstallProductA(
    sz_package_path: LPCSTR,
    sz_command_line: LPCSTR,
) -> u32 {
    if sz_package_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wp = to_wide_z(&read_ansi_z(sz_package_path, 32768));
    let wc = (!sz_command_line.is_null()).then(|| to_wide_z(&read_ansi_z(sz_command_line, 32768)));
    MsiInstallProductW(wp.as_ptr(), wc.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()))
}

pub unsafe extern "win64" fn MsiConfigureProductExW(
    sz_product: LPCWSTR,
    _i_install_level: i32,
    _e_install_state: INSTALLSTATE,
    _sz_command_line: LPCWSTR,
) -> u32 {
    if sz_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let prod = read_wide_z(sz_product, 128);
    if !is_valid_guid_braced(&prod) {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_UNKNOWN_PRODUCT
}

pub unsafe extern "win64" fn MsiConfigureProductExA(
    sz_product: LPCSTR,
    i_install_level: i32,
    e_install_state: INSTALLSTATE,
    sz_command_line: LPCSTR,
) -> u32 {
    if sz_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wp = to_wide_z(&read_ansi_z(sz_product, 128));
    let wc = (!sz_command_line.is_null()).then(|| to_wide_z(&read_ansi_z(sz_command_line, 32768)));
    MsiConfigureProductExW(
        wp.as_ptr(),
        i_install_level,
        e_install_state,
        wc.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
    )
}

pub unsafe extern "win64" fn MsiConfigureProductW(
    sz_product: LPCWSTR,
    i_install_level: i32,
    e_install_state: INSTALLSTATE,
) -> u32 {
    MsiConfigureProductExW(sz_product, i_install_level, e_install_state, std::ptr::null())
}

pub unsafe extern "win64" fn MsiConfigureProductA(
    sz_product: LPCSTR,
    i_install_level: i32,
    e_install_state: INSTALLSTATE,
) -> u32 {
    MsiConfigureProductExA(sz_product, i_install_level, e_install_state, std::ptr::null())
}

pub unsafe extern "win64" fn MsiReinstallProductW(
    sz_product: LPCWSTR,
    _dw_reinstall_mode: u32,
) -> u32 {
    if sz_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let prod = read_wide_z(sz_product, 128);
    if !is_valid_guid_braced(&prod) {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_UNKNOWN_PRODUCT
}

pub unsafe extern "win64" fn MsiReinstallProductA(
    sz_product: LPCSTR,
    dw_reinstall_mode: u32,
) -> u32 {
    if sz_product.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wp = to_wide_z(&read_ansi_z(sz_product, 128));
    MsiReinstallProductW(wp.as_ptr(), dw_reinstall_mode)
}

// ---------------------------------------------------------------------------
// COM Automation server (`CLSID_MsiInstaller`) & DLL entry exports
// ---------------------------------------------------------------------------

static MSI_DLL_LOCKS: AtomicU32 = AtomicU32::new(0);

// A client may hold the factory, a dispatch object or a LockServer
// reference independently. An unmatched unlock cannot release other locks.
static MSI_FACTORIES: AtomicU32 = AtomicU32::new(0);

struct MsiClassFactory;

impl Drop for MsiClassFactory {
    fn drop(&mut self) {
        MSI_FACTORIES.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<MsiClassFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<MsiClassFactory>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let obj: *mut ComObj<MsiInstallerObj> = automation::new_installer();
    let hr = installer_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<MsiClassFactory>,
    f_lock: BOOL,
) -> HRESULT {
    if f_lock != 0 {
        MSI_DLL_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = MSI_DLL_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<MsiClassFactory> as *const () as usize,
            com_release::<MsiClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetVersion(pdvi: *mut DLLVERSIONINFO) -> HRESULT {
    if pdvi.is_null() {
        return E_INVALIDARG;
    }
    let mut info = std::ptr::read_unaligned(pdvi);
    if (info.cbSize as usize) < std::mem::size_of::<DLLVERSIONINFO>() {
        return E_INVALIDARG;
    }
    info.dwMajorVersion = 5;
    info.dwMinorVersion = 0;
    info.dwBuildNumber = 19041;
    info.dwPlatformID = 2; // DLLVER_PLATFORM_WINDOWS
    std::ptr::write_unaligned(pdvi, info);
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
    let Some(clsid) = read_guid(rclsid) else {
        return E_POINTER;
    };
    if clsid == CLSID_MsiInstaller {
        MSI_FACTORIES.fetch_add(1, Ordering::AcqRel);
        let cf = ComObj::new(cf_vtbl(), MsiClassFactory);
        let hr = cf_qi(cf, riid, ppv);
        ComObj::release(cf);
        return hr;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if MSI_DLL_LOCKS.load(Ordering::Acquire) == 0
        && MSI_FACTORIES.load(Ordering::Acquire) == 0
        && !automation::busy()
    {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};

    #[test]
    fn msi_record_database_sql_views_and_properties() {
        unsafe {
            // Record lifecycle & formatting
            let rec = MsiCreateRecord(3);
            assert_ne!(rec, 0);
            assert_eq!(MsiRecordGetFieldCount(rec), 3);
            assert_eq!(MsiRecordIsNull(rec, 1), TRUE);
            assert_eq!(MsiRecordSetInteger(rec, 1, 77), ERROR_SUCCESS);
            assert_eq!(MsiRecordGetInteger(rec, 1), 77);
            assert_eq!(MsiRecordIsNull(rec, 1), FALSE);
            assert_eq!(MsiRecordSetStringA(rec, 2, b"alpha\0".as_ptr()), ERROR_SUCCESS);
            assert_eq!(MsiRecordDataSize(rec, 2), 5);
            let mut buf = [0u8; 32];
            let mut len = buf.len() as u32;
            assert_eq!(MsiRecordGetStringA(rec, 2, buf.as_mut_ptr(), &mut len), ERROR_SUCCESS);
            assert_eq!(&buf[..len as usize], b"alpha");
            assert_eq!(MsiRecordSetStringA(rec, 0, b"id=[1] name=[2]\0".as_ptr()), ERROR_SUCCESS);
            let mut fbuf = [0u8; 64];
            let mut flen = fbuf.len() as u32;
            assert_eq!(MsiFormatRecordA(0, rec, fbuf.as_mut_ptr(), &mut flen), ERROR_SUCCESS);
            assert_eq!(&fbuf[..flen as usize], b"id=77 name=alpha");
            assert_eq!(MsiCloseHandle(rec), ERROR_SUCCESS);

            // Create database on temp path, run CREATE TABLE / INSERT / SELECT / UPDATE / DELETE, commit & reopen
            let tmp_dir = std::env::temp_dir().join("pf_msi_test_db");
            let _ = std::fs::create_dir_all(&tmp_dir);
            let db_file = tmp_dir.join("sample.msi");
            let _ = std::fs::remove_file(&db_file);
            let _mount = crate::path::tests::scoped_mount_for_test("D:", &tmp_dir);
            let db_path_w = to_wide_z(r"D:\sample.msi");

            let mut hdb: MSIHANDLE = 0;
            assert_eq!(
                MsiOpenDatabaseW(db_path_w.as_ptr(), MSIDBOPEN_CREATE as LPCWSTR, &mut hdb),
                ERROR_SUCCESS
            );
            assert_eq!(MsiGetDatabaseState(hdb), MSIDBSTATE_WRITE);

            // CREATE TABLE
            let mut hv: MSIHANDLE = 0;
            let q_create = to_wide_z(
                "CREATE TABLE `Items` (`Id` INTEGER NOT NULL, `Name` CHAR(64) PRIMARY KEY `Id`)",
            );
            assert_eq!(MsiDatabaseOpenViewW(hdb, q_create.as_ptr(), &mut hv), ERROR_SUCCESS);
            assert_eq!(MsiViewExecute(hv, 0), ERROR_SUCCESS);
            assert_eq!(MsiViewClose(hv), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(hv), ERROR_SUCCESS);
            assert_eq!(
                MsiDatabaseIsTablePersistentW(hdb, to_wide_z("Items").as_ptr()),
                MSICONDITION_TRUE
            );

            // INSERT with ? parameters
            let q_ins = to_wide_z("INSERT INTO `Items` (`Id`, `Name`) VALUES (?, ?)");
            assert_eq!(MsiDatabaseOpenViewW(hdb, q_ins.as_ptr(), &mut hv), ERROR_SUCCESS);
            let p1 = MsiCreateRecord(2);
            MsiRecordSetInteger(p1, 1, 10);
            MsiRecordSetStringA(p1, 2, b"Widget\0".as_ptr());
            assert_eq!(MsiViewExecute(hv, p1), ERROR_SUCCESS);
            MsiRecordSetInteger(p1, 1, 20);
            MsiRecordSetStringA(p1, 2, b"Gadget\0".as_ptr());
            assert_eq!(MsiViewExecute(hv, p1), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(p1), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(hv), ERROR_SUCCESS);

            // Commit and reopen readonly
            assert_eq!(MsiDatabaseCommit(hdb), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(hdb), ERROR_SUCCESS);
            assert!(std::fs::read(&db_file).unwrap().starts_with(&OLE_CF_MAGIC));
            assert_eq!(MsiVerifyPackageW(db_path_w.as_ptr()), ERROR_SUCCESS);

            let mut hdb2: MSIHANDLE = 0;
            assert_eq!(
                MsiOpenDatabaseW(db_path_w.as_ptr(), MSIDBOPEN_READONLY as LPCWSTR, &mut hdb2),
                ERROR_SUCCESS
            );
            assert_eq!(MsiGetDatabaseState(hdb2), MSIDBSTATE_READ);

            let q_sel = to_wide_z("SELECT `Id`, `Name` FROM `Items` WHERE `Id` = 20");
            assert_eq!(MsiDatabaseOpenViewW(hdb2, q_sel.as_ptr(), &mut hv), ERROR_SUCCESS);
            assert_eq!(MsiViewExecute(hv, 0), ERROR_SUCCESS);
            let mut row_rec: MSIHANDLE = 0;
            assert_eq!(MsiViewFetch(hv, &mut row_rec), ERROR_SUCCESS);
            assert_eq!(MsiRecordGetInteger(row_rec, 1), 20);
            let mut nb = [0u8; 32];
            let mut nl = 32u32;
            assert_eq!(MsiRecordGetStringA(row_rec, 2, nb.as_mut_ptr(), &mut nl), ERROR_SUCCESS);
            assert_eq!(&nb[..nl as usize], b"Gadget");
            assert_eq!(MsiCloseHandle(row_rec), ERROR_SUCCESS);
            assert_eq!(MsiViewFetch(hv, &mut row_rec), ERROR_NO_MORE_ITEMS);
            assert_eq!(MsiCloseHandle(hv), ERROR_SUCCESS);

            // OpenPackage via `#<handle>` and test MsiSetProperty / MsiGetProperty
            let pkg_spec = to_wide_z(&format!("#{hdb2}"));
            let mut hpkg: MSIHANDLE = 0;
            assert_eq!(MsiOpenPackageW(pkg_spec.as_ptr(), &mut hpkg), ERROR_SUCCESS);
            assert_eq!(
                MsiSetPropertyA(hpkg, b"APPDIR\0".as_ptr(), b"C:\\Game\0".as_ptr()),
                ERROR_SUCCESS
            );
            let mut pbuf = [0u8; 32];
            let mut plen = 32u32;
            assert_eq!(
                MsiGetPropertyA(hpkg, b"APPDIR\0".as_ptr(), pbuf.as_mut_ptr(), &mut plen),
                ERROR_SUCCESS
            );
            assert_eq!(&pbuf[..plen as usize], b"C:\\Game");
            assert_eq!(MsiCloseHandle(hpkg), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(hdb2), ERROR_SUCCESS);
            let _ = std::fs::remove_file(&db_file);
        }
    }

    #[test]
    fn msi_file_hash_ui_log_products_and_com_factory() {
        unsafe {
            // File hash (RFC 1321 MD5 of "abc" = 90015098 3cd24fb0 d6963f7d 28e17f72)
            let tmp_dir = std::env::temp_dir().join(format!("pf-msi-hash-{}", std::process::id()));
            std::fs::create_dir(&tmp_dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"P:\MsiHash", &tmp_dir);
            let f_abc = tmp_dir.join("abc.bin");
            let f_empty = tmp_dir.join("empty.bin");
            std::fs::write(&f_abc, b"abc").unwrap();
            std::fs::write(&f_empty, b"").unwrap();

            let mut hi = MSIFILEHASHINFO {
                dwFileHashInfoSize: std::mem::size_of::<MSIFILEHASHINFO>() as u32,
                dwData: [0; 4],
            };
            let w_abc = to_wide_z(r"P:\MsiHash\abc.bin");
            assert_eq!(MsiGetFileHashW(w_abc.as_ptr(), 0, &mut hi), ERROR_SUCCESS);
            assert_eq!(
                hi.dwData,
                [
                    u32::from_le_bytes([0x90, 0x01, 0x50, 0x98]),
                    u32::from_le_bytes([0x3c, 0xd2, 0x4f, 0xb0]),
                    u32::from_le_bytes([0xd6, 0x96, 0x3f, 0x7d]),
                    u32::from_le_bytes([0x28, 0xe1, 0x7f, 0x72]),
                ]
            );

            // Empty file -> all-zero hash per Windows Installer spec
            let w_empty = to_wide_z(r"P:\MsiHash\empty.bin");
            assert_eq!(MsiGetFileHashW(w_empty.as_ptr(), 0, &mut hi), ERROR_SUCCESS);
            assert_eq!(hi.dwData, [0, 0, 0, 0]);
            let _ = std::fs::remove_file(&f_abc);
            let _ = std::fs::remove_file(&f_empty);
            // Keep the requested log and all writes on the mounted fixture.
            assert_eq!(MsiEnableLogA(0xFF, b"P:\\MsiHash\\msi.log\0".as_ptr(), 0), ERROR_SUCCESS);
            assert_eq!(MsiEnableLogW(0, std::ptr::null(), 0), ERROR_SUCCESS);
            std::fs::remove_file(tmp_dir.join("msi.log")).unwrap();
            std::fs::remove_dir(&tmp_dir).unwrap();

            // UI level
            let prev = MsiSetInternalUI(INSTALLUILEVEL_NONE, std::ptr::null_mut());
            assert_eq!(MsiSetInternalUI(prev, std::ptr::null_mut()), INSTALLUILEVEL_NONE);

            // Product state checks
            assert_eq!(
                MsiQueryProductStateA(b"{12345678-1234-1234-1234-1234567890AB}\0".as_ptr()),
                INSTALLSTATE_UNKNOWN
            );
            assert_eq!(MsiQueryProductStateA(b"not-a-guid\0".as_ptr()), INSTALLSTATE_INVALIDARG);

            // DllGetVersion & COM factory
            let mut dvi = DLLVERSIONINFO {
                cbSize: std::mem::size_of::<DLLVERSIONINFO>() as u32,
                ..Default::default()
            };
            assert_eq!(DllGetVersion(&mut dvi), S_OK);
            assert_eq!(dvi.dwMajorVersion, 5);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_MsiInstaller, &IID_IClassFactory, &mut cf), S_OK);
            let mut disp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IDispatch as *const Guid) as u64,
                    (&mut disp as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert!(!disp.is_null());
            // IMsiServer is a distinct non-IDispatch interface; must return E_NOINTERFACE
            // rather than exposing the 7-slot IDispatch vtable.
            let mut srv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                installer_qi(disp as *mut ComObj<MsiInstallerObj>, &IID_IMsiServer, &mut srv),
                E_NOINTERFACE
            );
            assert!(srv.is_null());
            com_call_release(disp);
            com_call_release(cf);
        }
    }

    #[test]
    fn exports_present_in_msi_table() {
        for sym in [
            "MsiOpenDatabaseA",
            "MsiOpenDatabaseW",
            "MsiCloseHandle",
            "MsiCloseAllHandles",
            "MsiDatabaseOpenViewA",
            "MsiDatabaseOpenViewW",
            "MsiViewExecute",
            "MsiViewFetch",
            "MsiViewClose",
            "MsiCreateRecord",
            "MsiRecordGetInteger",
            "MsiRecordGetStringA",
            "MsiRecordGetStringW",
            "MsiRecordDataSize",
            "MsiRecordSetInteger",
            "MsiRecordSetStringA",
            "MsiRecordSetStringW",
            "MsiRecordGetFieldCount",
            "MsiGetPropertyA",
            "MsiGetPropertyW",
            "MsiSetPropertyA",
            "MsiSetPropertyW",
            "MsiQueryProductStateA",
            "MsiQueryProductStateW",
            "MsiEnumProductsA",
            "MsiEnumProductsW",
            "MsiGetProductInfoA",
            "MsiGetProductInfoW",
            "MsiGetComponentPathA",
            "MsiGetComponentPathW",
            "MsiSetInternalUI",
            "MsiEnableLogA",
            "MsiEnableLogW",
            "MsiGetFileVersionA",
            "MsiGetFileVersionW",
            "MsiGetFileHashA",
            "MsiGetFileHashW",
            "MsiVerifyPackageA",
            "MsiVerifyPackageW",
        ] {
            assert!(
                crate::lookup("msi.dll", sym).is_some(),
                "missing msi.dll!{sym}"
            );
        }
    }
}
