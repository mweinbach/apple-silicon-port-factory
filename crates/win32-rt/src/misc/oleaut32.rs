//! oleaut32.dll Automation strings, variants, safe arrays and scalar conversions.
//!
//! Scalar APIs and ordinals adapted from Wine 12.0-rc2, dlls/oleaut32/{vartype.c,oleaut32.spec}.
//! Copyright 2003 Jon Griffiths, LGPL-2.1-or-later.

use std::ffi::c_void;

mod typeinfo;

mod picture;
pub use picture::{
    OleLoadPictureEx, OleLoadPictureFile, OleLoadPictureFileEx, OleLoadPicturePath,
    OleSavePictureFile,
};
// @exports OleLoadPictureEx OleLoadPictureFile OleLoadPictureFileEx OleLoadPicturePath OleSavePictureFile

mod operators;
pub use operators::{VarAdd, VarAnd, VarDiv, VarEqv, VarImp, VarMul, VarOr, VarSub, VarXor};
// @exports VarAdd VarAnd VarDiv VarEqv VarImp VarMul VarOr VarSub VarXor

mod numparse;
pub use numparse::{GetAltMonthNames, VarNumFromParseNum, VarParseNumFromStr};
// @exports GetAltMonthNames VarNumFromParseNum VarParseNumFromStr

mod format;
pub use format::{
    VarFormat, VarFormatCurrency, VarFormatDateTime, VarFormatFromTokens, VarFormatNumber,
    VarFormatPercent, VarTokenizeFormatString,
};
// @exports VarFormat VarFormatCurrency VarFormatDateTime VarFormatFromTokens VarFormatNumber
// @exports VarFormatPercent VarTokenizeFormatString

mod dispatch;
pub use dispatch::{
    DispCallFunc, VarBoolFromDisp, VarBstrFromDisp, VarCyFromDisp, VarDateFromDisp, VarDecFromDisp,
    VarI1FromDisp, VarI2FromDisp, VarI4FromDisp, VarI8FromDisp, VarR4FromDisp, VarR8FromDisp,
    VarUI1FromDisp, VarUI2FromDisp, VarUI4FromDisp, VarUI8FromDisp,
};
// @exports DispCallFunc VarBoolFromDisp VarBstrFromDisp VarCyFromDisp VarDateFromDisp VarDecFromDisp
// @exports VarI1FromDisp VarI2FromDisp VarI4FromDisp VarI8FromDisp VarR4FromDisp VarR8FromDisp
// @exports VarUI1FromDisp VarUI2FromDisp VarUI4FromDisp VarUI8FromDisp

mod active;
pub use active::{GetActiveObject, RegisterActiveObject, RevokeActiveObject};
// @exports GetActiveObject RegisterActiveObject RevokeActiveObject

mod typelib;
pub(in crate::misc) use typelib::with_rpc_type_info;
pub use typelib::{
    CreateDispTypeInfo, CreateTypeLib, CreateTypeLib2, CreateTypeLib2 as OACreateTypeLib2,
    GetRecordInfoFromGuids, GetRecordInfoFromTypeInfo, LHashValOfNameSys, LHashValOfNameSysA,
    LoadRegTypeLib, LoadTypeLib, LoadTypeLibEx, QueryPathOfRegTypeLib, RegisterTypeLib,
    RegisterTypeLibForUser, UnRegisterTypeLib, UnRegisterTypeLibForUser,
};
// @exports CreateDispTypeInfo CreateTypeLib CreateTypeLib2 OACreateTypeLib2 GetRecordInfoFromGuids
// @exports GetRecordInfoFromTypeInfo LHashValOfNameSys LHashValOfNameSysA LoadRegTypeLib LoadTypeLib
// @exports LoadTypeLibEx QueryPathOfRegTypeLib RegisterTypeLib RegisterTypeLibForUser UnRegisterTypeLib
// @exports UnRegisterTypeLibForUser

mod locale;
pub use locale::{GetVarConversionLocaleSetting, SetVarConversionLocaleSetting};
// @exports GetVarConversionLocaleSetting SetVarConversionLocaleSetting

pub(crate) mod marshal;
pub use marshal::{
    LPSAFEARRAY_Marshal, LPSAFEARRAY_Size, LPSAFEARRAY_Unmarshal, LPSAFEARRAY_UserFree,
    LPSAFEARRAY_UserMarshal, LPSAFEARRAY_UserSize, LPSAFEARRAY_UserUnmarshal, VARIANT_UserFree,
    VARIANT_UserMarshal, VARIANT_UserSize, VARIANT_UserUnmarshal,
};
// @exports LPSAFEARRAY_Marshal LPSAFEARRAY_Size LPSAFEARRAY_Unmarshal LPSAFEARRAY_UserFree
// @exports LPSAFEARRAY_UserMarshal LPSAFEARRAY_UserSize LPSAFEARRAY_UserUnmarshal VARIANT_UserFree
// @exports VARIANT_UserMarshal VARIANT_UserSize VARIANT_UserUnmarshal

mod user_wire;
pub use user_wire::{
    UserBSTR_free_inst, UserBSTR_free_local, UserBSTR_from_local, UserBSTR_to_local,
    UserEXCEPINFO_free_inst, UserEXCEPINFO_free_local, UserEXCEPINFO_from_local,
    UserEXCEPINFO_to_local, UserHWND_free_inst, UserHWND_free_local, UserHWND_from_local,
    UserHWND_to_local, UserMSG_free_inst, UserMSG_free_local, UserMSG_from_local, UserMSG_to_local,
    UserVARIANT_free_inst, UserVARIANT_free_local, UserVARIANT_from_local, UserVARIANT_to_local,
};
// @exports UserHWND_from_local UserHWND_to_local UserHWND_free_inst UserHWND_free_local
// @exports UserBSTR_from_local UserBSTR_to_local UserBSTR_free_inst UserBSTR_free_local
// @exports UserVARIANT_from_local UserVARIANT_to_local UserVARIANT_free_inst UserVARIANT_free_local
// @exports UserEXCEPINFO_from_local UserEXCEPINFO_to_local UserEXCEPINFO_free_inst UserEXCEPINFO_free_local
// @exports UserMSG_from_local UserMSG_to_local UserMSG_free_inst UserMSG_free_local

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "VarBstrFromDate", ptr: crate::Ptr(crate::bridge_entry!(VarBstrFromDate)) },
    crate::Export { name: "VarUdateFromDate", ptr: crate::Ptr(crate::bridge_entry!(VarUdateFromDate)) },
    crate::Export { name: "VarBstrFromR8", ptr: crate::Ptr(crate::bridge_entry!(VarBstrFromR8)) },
    crate::Export { name: "VarBstrFromR4", ptr: crate::Ptr(crate::bridge_entry!(VarBstrFromR4)) },
    crate::Export { name: "CreateErrorInfo", ptr: crate::Ptr(super::combase::CreateErrorInfo as *const ()) },
    crate::Export { name: "OleIconToCursor", ptr: crate::Ptr(super::olepro32::OleIconToCursor as *const ()) },
    crate::Export { name: "OleCreatePropertyFrameIndirect", ptr: crate::Ptr(super::olepro32::OleCreatePropertyFrameIndirect as *const ()) },
    crate::Export { name: "OleCreatePropertyFrame", ptr: crate::Ptr(super::olepro32::OleCreatePropertyFrame as *const ()) },
    crate::Export { name: "OleLoadPicture", ptr: crate::Ptr(super::olepro32::OleLoadPicture as *const ()) },
    crate::Export { name: "OleCreatePictureIndirect", ptr: crate::Ptr(super::olepro32::OleCreatePictureIndirect as *const ()) },
    crate::Export { name: "OleCreateFontIndirect", ptr: crate::Ptr(super::olepro32::OleCreateFontIndirect as *const ()) },
    crate::Export { name: "OleTranslateColor", ptr: crate::Ptr(super::olepro32::OleTranslateColor as *const ()) },
    crate::Export { name: "VariantTimeToDosDateTime", ptr: crate::Ptr(crate::bridge_entry!(VariantTimeToDosDateTime)) },
    crate::Export { name: "VarI2FromR4", ptr: crate::Ptr(crate::bridge_entry!(VarI2FromR4)) },
    crate::Export { name: "VarI2FromR8", ptr: crate::Ptr(crate::bridge_entry!(VarI2FromR8)) },
    crate::Export { name: "VarI2FromDate", ptr: crate::Ptr(crate::bridge_entry!(VarI2FromDate)) },
    crate::Export { name: "VarI4FromR4", ptr: crate::Ptr(crate::bridge_entry!(VarI4FromR4)) },
    crate::Export { name: "VarI4FromR8", ptr: crate::Ptr(crate::bridge_entry!(VarI4FromR8)) },
    crate::Export { name: "VarI4FromDate", ptr: crate::Ptr(crate::bridge_entry!(VarI4FromDate)) },
    crate::Export { name: "VarR4FromR8", ptr: crate::Ptr(crate::bridge_entry!(VarR4FromR8)) },
    crate::Export { name: "VarR4FromDate", ptr: crate::Ptr(crate::bridge_entry!(VarR4FromDate)) },
    crate::Export { name: "VarR8FromR4", ptr: crate::Ptr(crate::bridge_entry!(VarR8FromR4)) },
    crate::Export { name: "VarR8FromDate", ptr: crate::Ptr(crate::bridge_entry!(VarR8FromDate)) },
    crate::Export { name: "VarDateFromR4", ptr: crate::Ptr(crate::bridge_entry!(VarDateFromR4)) },
    crate::Export { name: "VarDateFromR8", ptr: crate::Ptr(crate::bridge_entry!(VarDateFromR8)) },
    crate::Export { name: "VarCyFromR4", ptr: crate::Ptr(crate::bridge_entry!(VarCyFromR4)) },
    crate::Export { name: "VarCyFromR8", ptr: crate::Ptr(crate::bridge_entry!(VarCyFromR8)) },
    crate::Export { name: "VarCyFromDate", ptr: crate::Ptr(crate::bridge_entry!(VarCyFromDate)) },
    crate::Export { name: "VarBoolFromR4", ptr: crate::Ptr(crate::bridge_entry!(VarBoolFromR4)) },
    crate::Export { name: "VarBoolFromR8", ptr: crate::Ptr(crate::bridge_entry!(VarBoolFromR8)) },
    crate::Export { name: "VarBoolFromDate", ptr: crate::Ptr(crate::bridge_entry!(VarBoolFromDate)) },
    crate::Export { name: "VarUI1FromR4", ptr: crate::Ptr(crate::bridge_entry!(VarUI1FromR4)) },
    crate::Export { name: "VarUI1FromR8", ptr: crate::Ptr(crate::bridge_entry!(VarUI1FromR8)) },
    crate::Export { name: "VarUI1FromDate", ptr: crate::Ptr(crate::bridge_entry!(VarUI1FromDate)) },
    crate::Export { name: "VariantTimeToSystemTime", ptr: crate::Ptr(crate::bridge_entry!(variant_time_to_system_time_impl)) },
    crate::Export { name: "VarDecFromR4", ptr: crate::Ptr(crate::bridge_entry!(VarDecFromR4)) },
    crate::Export { name: "VarDecFromR8", ptr: crate::Ptr(crate::bridge_entry!(VarDecFromR8)) },
    crate::Export { name: "VarDecFromDate", ptr: crate::Ptr(crate::bridge_entry!(VarDecFromDate)) },
    crate::Export { name: "VarI1FromR4", ptr: crate::Ptr(crate::bridge_entry!(VarI1FromR4)) },
    crate::Export { name: "VarI1FromR8", ptr: crate::Ptr(crate::bridge_entry!(VarI1FromR8)) },
    crate::Export { name: "VarI1FromDate", ptr: crate::Ptr(crate::bridge_entry!(VarI1FromDate)) },
    crate::Export { name: "VarUI2FromR4", ptr: crate::Ptr(crate::bridge_entry!(VarUI2FromR4)) },
    crate::Export { name: "VarUI2FromR8", ptr: crate::Ptr(crate::bridge_entry!(VarUI2FromR8)) },
    crate::Export { name: "VarUI2FromDate", ptr: crate::Ptr(crate::bridge_entry!(VarUI2FromDate)) },
    crate::Export { name: "VarUI4FromR4", ptr: crate::Ptr(crate::bridge_entry!(VarUI4FromR4)) },
    crate::Export { name: "VarUI4FromR8", ptr: crate::Ptr(crate::bridge_entry!(VarUI4FromR8)) },
    crate::Export { name: "VarUI4FromDate", ptr: crate::Ptr(crate::bridge_entry!(VarUI4FromDate)) },
    crate::Export { name: "VarDecCmpR8", ptr: crate::Ptr(crate::bridge_entry!(VarDecCmpR8)) },
    crate::Export { name: "VarCyCmpR8", ptr: crate::Ptr(crate::bridge_entry!(VarCyCmpR8)) },
    crate::Export { name: "VarR8Pow", ptr: crate::Ptr(crate::bridge_entry!(VarR8Pow)) },
    crate::Export { name: "VarR8Round", ptr: crate::Ptr(crate::bridge_entry!(VarR8Round)) },
    crate::Export { name: "VarI8FromR4", ptr: crate::Ptr(crate::bridge_entry!(VarI8FromR4)) },
    crate::Export { name: "VarI8FromR8", ptr: crate::Ptr(crate::bridge_entry!(VarI8FromR8)) },
    crate::Export { name: "VarI8FromDate", ptr: crate::Ptr(crate::bridge_entry!(VarI8FromDate)) },
    crate::Export { name: "VarUI8FromR4", ptr: crate::Ptr(crate::bridge_entry!(VarUI8FromR4)) },
    crate::Export { name: "VarUI8FromR8", ptr: crate::Ptr(crate::bridge_entry!(VarUI8FromR8)) },
    crate::Export { name: "VarUI8FromDate", ptr: crate::Ptr(crate::bridge_entry!(VarUI8FromDate)) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (2, "SysAllocString"),
    (3, "SysReAllocString"),
    (4, "SysAllocStringLen"),
    (5, "SysReAllocStringLen"),
    (6, "SysFreeString"),
    (7, "SysStringLen"),
    (8, "VariantInit"),
    (9, "VariantClear"),
    (10, "VariantCopy"),
    (11, "VariantCopyInd"),
    (12, "VariantChangeType"),
    (13, "VariantTimeToDosDateTime"),
    (14, "DosDateTimeToVariantTime"),
    (15, "SafeArrayCreate"),
    (16, "SafeArrayDestroy"),
    (17, "SafeArrayGetDim"),
    (18, "SafeArrayGetElemsize"),
    (19, "SafeArrayGetUBound"),
    (20, "SafeArrayGetLBound"),
    (21, "SafeArrayLock"),
    (22, "SafeArrayUnlock"),
    (23, "SafeArrayAccessData"),
    (24, "SafeArrayUnaccessData"),
    (25, "SafeArrayGetElement"),
    (26, "SafeArrayPutElement"),
    (27, "SafeArrayCopy"),
    (28, "DispGetParam"),
    (29, "DispGetIDsOfNames"),
    (30, "DispInvoke"),
    (31, "CreateDispTypeInfo"),
    (32, "CreateStdDispatch"),
    (33, "RegisterActiveObject"),
    (34, "RevokeActiveObject"),
    (35, "GetActiveObject"),
    (36, "SafeArrayAllocDescriptor"),
    (37, "SafeArrayAllocData"),
    (38, "SafeArrayDestroyDescriptor"),
    (39, "SafeArrayDestroyData"),
    (40, "SafeArrayRedim"),
    (41, "SafeArrayAllocDescriptorEx"),
    (42, "SafeArrayCreateEx"),
    (43, "SafeArrayCreateVectorEx"),
    (44, "SafeArraySetRecordInfo"),
    (45, "SafeArrayGetRecordInfo"),
    (46, "VarParseNumFromStr"),
    (47, "VarNumFromParseNum"),
    (48, "VarI2FromUI1"),
    (49, "VarI2FromI4"),
    (50, "VarI2FromR4"),
    (51, "VarI2FromR8"),
    (52, "VarI2FromCy"),
    (53, "VarI2FromDate"),
    (54, "VarI2FromStr"),
    (55, "VarI2FromDisp"),
    (56, "VarI2FromBool"),
    (57, "SafeArraySetIID"),
    (58, "VarI4FromUI1"),
    (59, "VarI4FromI2"),
    (60, "VarI4FromR4"),
    (61, "VarI4FromR8"),
    (62, "VarI4FromCy"),
    (63, "VarI4FromDate"),
    (64, "VarI4FromStr"),
    (65, "VarI4FromDisp"),
    (66, "VarI4FromBool"),
    (67, "SafeArrayGetIID"),
    (68, "VarR4FromUI1"),
    (69, "VarR4FromI2"),
    (70, "VarR4FromI4"),
    (71, "VarR4FromR8"),
    (72, "VarR4FromCy"),
    (73, "VarR4FromDate"),
    (74, "VarR4FromStr"),
    (75, "VarR4FromDisp"),
    (76, "VarR4FromBool"),
    (77, "SafeArrayGetVartype"),
    (78, "VarR8FromUI1"),
    (79, "VarR8FromI2"),
    (80, "VarR8FromI4"),
    (81, "VarR8FromR4"),
    (82, "VarR8FromCy"),
    (83, "VarR8FromDate"),
    (84, "VarR8FromStr"),
    (85, "VarR8FromDisp"),
    (86, "VarR8FromBool"),
    (87, "VarFormat"),
    (88, "VarDateFromUI1"),
    (89, "VarDateFromI2"),
    (90, "VarDateFromI4"),
    (91, "VarDateFromR4"),
    (92, "VarDateFromR8"),
    (93, "VarDateFromCy"),
    (94, "VarDateFromStr"),
    (95, "VarDateFromDisp"),
    (96, "VarDateFromBool"),
    (97, "VarFormatDateTime"),
    (98, "VarCyFromUI1"),
    (99, "VarCyFromI2"),
    (100, "VarCyFromI4"),
    (101, "VarCyFromR4"),
    (102, "VarCyFromR8"),
    (103, "VarCyFromDate"),
    (104, "VarCyFromStr"),
    (105, "VarCyFromDisp"),
    (106, "VarCyFromBool"),
    (107, "VarFormatNumber"),
    (108, "VarBstrFromUI1"),
    (109, "VarBstrFromI2"),
    (110, "VarBstrFromI4"),
    (111, "VarBstrFromR4"),
    (112, "VarBstrFromR8"),
    (113, "VarBstrFromCy"),
    (114, "VarBstrFromDate"),
    (115, "VarBstrFromDisp"),
    (116, "VarBstrFromBool"),
    (117, "VarFormatPercent"),
    (118, "VarBoolFromUI1"),
    (119, "VarBoolFromI2"),
    (120, "VarBoolFromI4"),
    (121, "VarBoolFromR4"),
    (122, "VarBoolFromR8"),
    (123, "VarBoolFromDate"),
    (124, "VarBoolFromCy"),
    (125, "VarBoolFromStr"),
    (126, "VarBoolFromDisp"),
    (127, "VarFormatCurrency"),
    (128, "VarWeekdayName"),
    (129, "VarMonthName"),
    (130, "VarUI1FromI2"),
    (131, "VarUI1FromI4"),
    (132, "VarUI1FromR4"),
    (133, "VarUI1FromR8"),
    (134, "VarUI1FromCy"),
    (135, "VarUI1FromDate"),
    (136, "VarUI1FromStr"),
    (137, "VarUI1FromDisp"),
    (138, "VarUI1FromBool"),
    (139, "VarFormatFromTokens"),
    (140, "VarTokenizeFormatString"),
    (141, "VarAdd"),
    (142, "VarAnd"),
    (143, "VarDiv"),
    (144, "OACreateTypeLib2"),
    (146, "DispCallFunc"),
    (147, "VariantChangeTypeEx"),
    (148, "SafeArrayPtrOfIndex"),
    (149, "SysStringByteLen"),
    (150, "SysAllocStringByteLen"),
    (152, "VarEqv"),
    (153, "VarIdiv"),
    (154, "VarImp"),
    (155, "VarMod"),
    (156, "VarMul"),
    (157, "VarOr"),
    (158, "VarPow"),
    (159, "VarSub"),
    (160, "CreateTypeLib"),
    (161, "LoadTypeLib"),
    (162, "LoadRegTypeLib"),
    (163, "RegisterTypeLib"),
    (164, "QueryPathOfRegTypeLib"),
    (165, "LHashValOfNameSys"),
    (166, "LHashValOfNameSysA"),
    (167, "VarXor"),
    (168, "VarAbs"),
    (169, "VarFix"),
    (170, "OaBuildVersion"),
    (171, "ClearCustData"),
    (172, "VarInt"),
    (173, "VarNeg"),
    (174, "VarNot"),
    (175, "VarRound"),
    (176, "VarCmp"),
    (177, "VarDecAdd"),
    (178, "VarDecDiv"),
    (179, "VarDecMul"),
    (180, "CreateTypeLib2"),
    (181, "VarDecSub"),
    (182, "VarDecAbs"),
    (183, "LoadTypeLibEx"),
    (184, "SystemTimeToVariantTime"),
    (185, "VariantTimeToSystemTime"),
    (186, "UnRegisterTypeLib"),
    (187, "VarDecFix"),
    (188, "VarDecInt"),
    (189, "VarDecNeg"),
    (190, "VarDecFromUI1"),
    (191, "VarDecFromI2"),
    (192, "VarDecFromI4"),
    (193, "VarDecFromR4"),
    (194, "VarDecFromR8"),
    (195, "VarDecFromDate"),
    (196, "VarDecFromCy"),
    (197, "VarDecFromStr"),
    (198, "VarDecFromDisp"),
    (199, "VarDecFromBool"),
    (200, "GetErrorInfo"),
    (201, "SetErrorInfo"),
    (202, "CreateErrorInfo"),
    (203, "VarDecRound"),
    (204, "VarDecCmp"),
    (205, "VarI2FromI1"),
    (206, "VarI2FromUI2"),
    (207, "VarI2FromUI4"),
    (208, "VarI2FromDec"),
    (209, "VarI4FromI1"),
    (210, "VarI4FromUI2"),
    (211, "VarI4FromUI4"),
    (212, "VarI4FromDec"),
    (213, "VarR4FromI1"),
    (214, "VarR4FromUI2"),
    (215, "VarR4FromUI4"),
    (216, "VarR4FromDec"),
    (217, "VarR8FromI1"),
    (218, "VarR8FromUI2"),
    (219, "VarR8FromUI4"),
    (220, "VarR8FromDec"),
    (221, "VarDateFromI1"),
    (222, "VarDateFromUI2"),
    (223, "VarDateFromUI4"),
    (224, "VarDateFromDec"),
    (225, "VarCyFromI1"),
    (226, "VarCyFromUI2"),
    (227, "VarCyFromUI4"),
    (228, "VarCyFromDec"),
    (229, "VarBstrFromI1"),
    (230, "VarBstrFromUI2"),
    (231, "VarBstrFromUI4"),
    (232, "VarBstrFromDec"),
    (233, "VarBoolFromI1"),
    (234, "VarBoolFromUI2"),
    (235, "VarBoolFromUI4"),
    (236, "VarBoolFromDec"),
    (237, "VarUI1FromI1"),
    (238, "VarUI1FromUI2"),
    (239, "VarUI1FromUI4"),
    (240, "VarUI1FromDec"),
    (241, "VarDecFromI1"),
    (242, "VarDecFromUI2"),
    (243, "VarDecFromUI4"),
    (244, "VarI1FromUI1"),
    (245, "VarI1FromI2"),
    (246, "VarI1FromI4"),
    (247, "VarI1FromR4"),
    (248, "VarI1FromR8"),
    (249, "VarI1FromDate"),
    (250, "VarI1FromCy"),
    (251, "VarI1FromStr"),
    (252, "VarI1FromDisp"),
    (253, "VarI1FromBool"),
    (254, "VarI1FromUI2"),
    (255, "VarI1FromUI4"),
    (256, "VarI1FromDec"),
    (257, "VarUI2FromUI1"),
    (258, "VarUI2FromI2"),
    (259, "VarUI2FromI4"),
    (260, "VarUI2FromR4"),
    (261, "VarUI2FromR8"),
    (262, "VarUI2FromDate"),
    (263, "VarUI2FromCy"),
    (264, "VarUI2FromStr"),
    (265, "VarUI2FromDisp"),
    (266, "VarUI2FromBool"),
    (267, "VarUI2FromI1"),
    (268, "VarUI2FromUI4"),
    (269, "VarUI2FromDec"),
    (270, "VarUI4FromUI1"),
    (271, "VarUI4FromI2"),
    (272, "VarUI4FromI4"),
    (273, "VarUI4FromR4"),
    (274, "VarUI4FromR8"),
    (275, "VarUI4FromDate"),
    (276, "VarUI4FromCy"),
    (277, "VarUI4FromStr"),
    (278, "VarUI4FromDisp"),
    (279, "VarUI4FromBool"),
    (280, "VarUI4FromI1"),
    (281, "VarUI4FromUI2"),
    (282, "VarUI4FromDec"),
    (283, "BSTR_UserSize"),
    (284, "BSTR_UserMarshal"),
    (285, "BSTR_UserUnmarshal"),
    (286, "BSTR_UserFree"),
    (287, "VARIANT_UserSize"),
    (288, "VARIANT_UserMarshal"),
    (289, "VARIANT_UserUnmarshal"),
    (290, "VARIANT_UserFree"),
    (291, "LPSAFEARRAY_UserSize"),
    (292, "LPSAFEARRAY_UserMarshal"),
    (293, "LPSAFEARRAY_UserUnmarshal"),
    (294, "LPSAFEARRAY_UserFree"),
    (295, "LPSAFEARRAY_Size"),
    (296, "LPSAFEARRAY_Marshal"),
    (297, "LPSAFEARRAY_Unmarshal"),
    (298, "VarDecCmpR8"),
    (299, "VarCyAdd"),
    (303, "VarCyMul"),
    (304, "VarCyMulI4"),
    (305, "VarCySub"),
    (306, "VarCyAbs"),
    (307, "VarCyFix"),
    (308, "VarCyInt"),
    (309, "VarCyNeg"),
    (310, "VarCyRound"),
    (311, "VarCyCmp"),
    (312, "VarCyCmpR8"),
    (313, "VarBstrCat"),
    (314, "VarBstrCmp"),
    (315, "VarR8Pow"),
    (316, "VarR4CmpR8"),
    (317, "VarR8Round"),
    (318, "VarCat"),
    (319, "VarDateFromUdateEx"),
    (322, "GetRecordInfoFromGuids"),
    (323, "GetRecordInfoFromTypeInfo"),
    (325, "SetVarConversionLocaleSetting"),
    (326, "GetVarConversionLocaleSetting"),
    (327, "SetOaNoCache"),
    (329, "VarCyMulI8"),
    (330, "VarDateFromUdate"),
    (331, "VarUdateFromDate"),
    (332, "GetAltMonthNames"),
    (333, "VarI8FromUI1"),
    (334, "VarI8FromI2"),
    (335, "VarI8FromR4"),
    (336, "VarI8FromR8"),
    (337, "VarI8FromCy"),
    (338, "VarI8FromDate"),
    (339, "VarI8FromStr"),
    (340, "VarI8FromDisp"),
    (341, "VarI8FromBool"),
    (342, "VarI8FromI1"),
    (343, "VarI8FromUI2"),
    (344, "VarI8FromUI4"),
    (345, "VarI8FromDec"),
    (346, "VarI2FromI8"),
    (347, "VarI2FromUI8"),
    (348, "VarI4FromI8"),
    (349, "VarI4FromUI8"),
    (360, "VarR4FromI8"),
    (361, "VarR4FromUI8"),
    (362, "VarR8FromI8"),
    (363, "VarR8FromUI8"),
    (364, "VarDateFromI8"),
    (365, "VarDateFromUI8"),
    (366, "VarCyFromI8"),
    (367, "VarCyFromUI8"),
    (368, "VarBstrFromI8"),
    (369, "VarBstrFromUI8"),
    (370, "VarBoolFromI8"),
    (371, "VarBoolFromUI8"),
    (372, "VarUI1FromI8"),
    (373, "VarUI1FromUI8"),
    (374, "VarDecFromI8"),
    (375, "VarDecFromUI8"),
    (376, "VarI1FromI8"),
    (377, "VarI1FromUI8"),
    (378, "VarUI2FromI8"),
    (379, "VarUI2FromUI8"),
    (380, "UserHWND_from_local"),
    (381, "UserHWND_to_local"),
    (382, "UserHWND_free_inst"),
    (383, "UserHWND_free_local"),
    (384, "UserBSTR_from_local"),
    (385, "UserBSTR_to_local"),
    (386, "UserBSTR_free_inst"),
    (387, "UserBSTR_free_local"),
    (388, "UserVARIANT_from_local"),
    (389, "UserVARIANT_to_local"),
    (390, "UserVARIANT_free_inst"),
    (391, "UserVARIANT_free_local"),
    (392, "UserEXCEPINFO_from_local"),
    (393, "UserEXCEPINFO_to_local"),
    (394, "UserEXCEPINFO_free_inst"),
    (395, "UserEXCEPINFO_free_local"),
    (396, "UserMSG_from_local"),
    (397, "UserMSG_to_local"),
    (398, "UserMSG_free_inst"),
    (399, "UserMSG_free_local"),
    (401, "OleLoadPictureEx"),
    (402, "OleLoadPictureFileEx"),
    (411, "SafeArrayCreateVector"),
    (412, "SafeArrayCopyData"),
    (413, "VectorFromBstr"),
    (414, "BstrFromVector"),
    (415, "OleIconToCursor"),
    (416, "OleCreatePropertyFrameIndirect"),
    (417, "OleCreatePropertyFrame"),
    (418, "OleLoadPicture"),
    (419, "OleCreatePictureIndirect"),
    (420, "OleCreateFontIndirect"),
    (421, "OleTranslateColor"),
    (422, "OleLoadPictureFile"),
    (423, "OleSavePictureFile"),
    (424, "OleLoadPicturePath"),
    (425, "VarUI4FromI8"),
    (426, "VarUI4FromUI8"),
    (427, "VarI8FromUI8"),
    (428, "VarUI8FromI8"),
    (429, "VarUI8FromUI1"),
    (430, "VarUI8FromI2"),
    (431, "VarUI8FromR4"),
    (432, "VarUI8FromR8"),
    (433, "VarUI8FromCy"),
    (434, "VarUI8FromDate"),
    (435, "VarUI8FromStr"),
    (436, "VarUI8FromDisp"),
    (437, "VarUI8FromBool"),
    (438, "VarUI8FromI1"),
    (439, "VarUI8FromUI2"),
    (440, "VarUI8FromUI4"),
    (441, "VarUI8FromDec"),
    (442, "RegisterTypeLibForUser"),
    (443, "UnRegisterTypeLibForUser"),
];

/// Permanently disable Automation's BSTR cache (Wine 12.0-rc2
/// dlls/oleaut32/oleaut.c, ordinal 327). This is an idempotent request.
/// Both allocation and free already go directly through the process heap
/// for every thread. There are no previously cached blocks to release and
/// no enable operation. If a BSTR cache is introduced, this entry point
/// must disable it process-wide, including for subsequent frees.
pub unsafe extern "win64" fn SetOaNoCache() {
    // The direct heap policy is permanent, even before the first call.
}

/// BSTR = u16 data preceded by a u32 byte length; NUL-terminated.
unsafe fn alloc_bstr(src: *const u8, bytes: usize) -> *mut u16 {
    // The byte prefix is a DWORD. Reject wrapped lengths before reading src.
    if bytes >= u32::MAX as usize - 6 {
        return std::ptr::null_mut();
    }
    // A byte-length BSTR ends with a byte NUL and a full WCHAR NUL at
    // the next even boundary, including when the length is odd.
    let padding = 2 + (bytes & 1);
    let p = crate::heap::alloc(4 + bytes + padding, false) as *mut u8;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::write_unaligned(p as *mut u32, bytes as u32);
    if !src.is_null() {
        std::ptr::copy_nonoverlapping(src, p.add(4), bytes);
    } else {
        std::ptr::write_bytes(p.add(4), 0, bytes);
    }
    std::ptr::write_bytes(p.add(4 + bytes), 0, padding);
    p.add(4) as *mut u16
}

pub unsafe extern "win64" fn SysAllocString(s: *const u16) -> *mut u16 {
    if s.is_null() {
        return std::ptr::null_mut();
    }
    alloc_bstr(s as *const u8, crate::strings::wcslen(s) * 2)
}
pub unsafe extern "win64" fn SysAllocStringLen(s: *const u16, n: u32) -> *mut u16 {
    alloc_bstr(s as *const u8, n as usize * 2)
}
pub unsafe extern "win64" fn SysAllocStringByteLen(s: *const u8, n: u32) -> *mut u16 {
    alloc_bstr(s, n as usize)
}
pub unsafe extern "win64" fn SysFreeString(b: *mut u16) {
    if !b.is_null() {
        crate::heap::free((b as *mut u8).sub(4) as *mut c_void);
    }
}
pub unsafe extern "win64" fn SysStringLen(b: *const u16) -> u32 {
    if b.is_null() {
        0
    } else {
        std::ptr::read_unaligned((b as *const u8).sub(4) as *const u32) / 2
    }
}
pub unsafe extern "win64" fn SysStringByteLen(b: *const u16) -> u32 {
    if b.is_null() {
        0
    } else {
        std::ptr::read_unaligned((b as *const u8).sub(4) as *const u32)
    }
}

struct ThreadErrorInfo(std::cell::Cell<*mut c_void>);

impl Drop for ThreadErrorInfo {
    fn drop(&mut self) {
        let p = self.0.replace(std::ptr::null_mut());
        if !p.is_null() {
            unsafe {
                crate::com::com_call_release(p);
            }
        }
    }
}

thread_local! {
    static THREAD_ERROR_INFO: ThreadErrorInfo = const { ThreadErrorInfo(std::cell::Cell::new(std::ptr::null_mut())) };
}

/// Clear and release any `IErrorInfo` stored on the current thread (used by `CoUninitialize`).
pub(crate) fn clear_thread_error_info() {
    let old = THREAD_ERROR_INFO
        .try_with(|slot| slot.0.replace(std::ptr::null_mut()))
        .unwrap_or(std::ptr::null_mut());
    if !old.is_null() {
        unsafe {
            crate::com::com_call_release(old);
        }
    }
}

/// `HRESULT SetErrorInfo(ULONG dwReserved, IErrorInfo *perrinfo)` (oleaut32 ordinal #201).
pub unsafe extern "win64" fn SetErrorInfo(dw_reserved: u32, perrinfo: *mut c_void) -> i32 {
    if dw_reserved != 0 {
        return crate::types::E_INVALIDARG;
    }
    if !perrinfo.is_null() && super::ole32::thread_state_closing() {
        return E_UNEXPECTED;
    }
    let Ok(old) = THREAD_ERROR_INFO.try_with(|slot| {
        if !perrinfo.is_null() {
            crate::com::com_call_add_ref(perrinfo);
        }
        slot.0.replace(perrinfo)
    }) else {
        return crate::types::S_OK;
    };
    if !old.is_null() {
        crate::com::com_call_release(old);
    }
    crate::types::S_OK
}

/// `HRESULT GetErrorInfo(ULONG dwReserved, IErrorInfo **pperrinfo)` (oleaut32 ordinal #200).
/// Transfers ownership of the thread's current `IErrorInfo` pointer to the caller and clears
/// the thread slot, returning `S_OK` when present or `S_FALSE` when none is set.
pub unsafe extern "win64" fn GetErrorInfo(dw_reserved: u32, pperrinfo: *mut *mut c_void) -> i32 {
    if dw_reserved != 0 || pperrinfo.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let cur = THREAD_ERROR_INFO
        .try_with(|slot| slot.0.replace(std::ptr::null_mut()))
        .unwrap_or(std::ptr::null_mut());
    std::ptr::write_unaligned(pperrinfo, cur);
    if cur.is_null() {
        crate::types::S_FALSE
    } else {
        crate::types::S_OK
    }
}
const DISP_E_TYPEMISMATCH: i32 = 0x8002_0005u32 as i32;
const DISP_E_BADVARTYPE: i32 = 0x8002_0008u32 as i32;
const DISP_E_OVERFLOW: i32 = 0x8002_000Au32 as i32;
const DISP_E_BADINDEX: i32 = 0x8002_000Bu32 as i32;
const DISP_E_ARRAYISLOCKED: i32 = 0x8002_000Du32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;

const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_DECIMAL: u16 = 14;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_VOID: u16 = 24;
const VT_SAFEARRAY: u16 = 27;
const VT_RECORD: u16 = 36;
const VT_INT_PTR: u16 = 37;
const VT_UINT_PTR: u16 = 38;
const VT_CLSID: u16 = 72;
const VT_TYPEMASK: u16 = 0x0FFF;
const VT_VECTOR: u16 = 0x1000;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;
const VT_RESERVED: u16 = 0x8000;

const VARIANT_ALPHABOOL: u16 = 0x0002;
const VARIANT_LOCALBOOL: u16 = 0x0010;

const FADF_AUTO: u16 = 0x0001;
const FADF_STATIC: u16 = 0x0002;
const FADF_EMBEDDED: u16 = 0x0004;
const FADF_FIXEDSIZE: u16 = 0x0010;
const FADF_RECORD: u16 = 0x0020;
const FADF_HAVEIID: u16 = 0x0040;
const FADF_HAVEVARTYPE: u16 = 0x0080;
const FADF_BSTR: u16 = 0x0100;
const FADF_UNKNOWN: u16 = 0x0200;
const FADF_DISPATCH: u16 = 0x0400;
const FADF_VARIANT: u16 = 0x0800;
const FADF_CREATEVECTOR: u16 = 0x2000;
const FADF_DATADELETED: u16 = 0x1000;

const IGNORED_COPY_FEATURES: u16 =
    FADF_AUTO | FADF_STATIC | FADF_EMBEDDED | FADF_FIXEDSIZE | FADF_CREATEVECTOR;

const SAFEARRAY_HIDDEN_SIZE: usize = 16;

const IRECORDINFO_RECORD_CLEAR: usize = 4;
const IRECORDINFO_RECORD_COPY: usize = 5;
const IRECORDINFO_GET_SIZE: usize = 8;
const IRECORDINFO_RECORD_CREATE: usize = 16;
const IRECORDINFO_RECORD_DESTROY: usize = 18;

/// Validate a `VARTYPE` according to Wine 11.23 `dlls/oleaut32/variant.c` (`VARIANT_ValidateType`,
/// LGPL-2.1-or-later).
fn variant_validate_type(vt: u16) -> i32 {
    let extra = vt & !VT_TYPEMASK;
    let base = vt & VT_TYPEMASK;
    if (extra & (VT_VECTOR | VT_RESERVED)) == 0
        && (base < VT_VOID || base == VT_RECORD || base == VT_CLSID)
    {
        if (extra & (VT_BYREF | VT_ARRAY)) != 0 && base <= VT_NULL {
            return DISP_E_BADVARTYPE;
        }
        if base != 15 {
            return crate::types::S_OK;
        }
    }
    DISP_E_BADVARTYPE
}

pub unsafe extern "win64" fn VariantInit(v: *mut u8) {
    if !v.is_null() {
        std::ptr::write_bytes(v, 0, 24);
    }
}

/// VARIANT: frees BSTRs and owned SAFEARRAYs, destroys VT_RECORD via IRecordInfo,
/// and releases IUnknown/IDispatch via vtable slot 2. Never frees VT_BYREF payloads.
/// Based on Wine 11.23 `dlls/oleaut32/variant.c` (`VariantClear`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn VariantClear(v: *mut u8) -> i32 {
    if v.is_null() {
        return crate::types::S_OK;
    }
    let vt = std::ptr::read_unaligned(v as *const u16);
    if vt != VT_SAFEARRAY {
        let valid = variant_validate_type(vt);
        if valid != crate::types::S_OK {
            return valid;
        }
    }
    if (vt & VT_BYREF) == 0 {
        if (vt & VT_ARRAY) != 0 || vt == VT_SAFEARRAY {
            let psa = std::ptr::read_unaligned(v.add(8) as *const *mut u8);
            if !psa.is_null() {
                let hr = SafeArrayDestroy(psa);
                if hr != crate::types::S_OK {
                    return hr;
                }
            }
        } else {
            match vt {
                VT_BSTR => SysFreeString(std::ptr::read_unaligned(v.add(8) as *const *mut u16)),
                VT_DISPATCH | VT_UNKNOWN => {
                    let obj = std::ptr::read_unaligned(v.add(8) as *const *mut c_void);
                    if !obj.is_null() {
                        crate::com::com_call_release(obj);
                    }
                }
                VT_RECORD => {
                    let pv_rec = std::ptr::read_unaligned(v.add(8) as *const *mut c_void);
                    let rec_info = std::ptr::read_unaligned(v.add(16) as *const *mut c_void);
                    if !rec_info.is_null() {
                        if !pv_rec.is_null() {
                            let _ = crate::com::com_call_slot(
                                rec_info,
                                IRECORDINFO_RECORD_DESTROY,
                                pv_rec as u64,
                                0,
                                0,
                            );
                        }
                        crate::com::com_call_release(rec_info);
                    }
                }
                _ => {}
            }
        }
    }
    std::ptr::write_bytes(v, 0, 24);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayGetDim(psa: *const u16) -> u32 {
    if psa.is_null() {
        0
    } else {
        std::ptr::read_unaligned(psa) as u32
    }
}

pub unsafe extern "win64" fn SysReAllocString(pbstr: *mut *mut u16, s: *const u16) -> i32 {
    if pbstr.is_null() {
        return 0;
    }
    let old = std::ptr::read_unaligned(pbstr);
    let new = SysAllocString(s);
    if !old.is_null() {
        SysFreeString(old);
    }
    std::ptr::write_unaligned(pbstr, new);
    1
}

pub unsafe extern "win64" fn SysReAllocStringLen(pbstr: *mut *mut u16, s: *const u16, n: u32) -> i32 {
    if pbstr.is_null() {
        return 0;
    }
    if n >= (u32::MAX - 6) / 2 {
        return 0;
    }
    let old = pbstr.read_unaligned();
    let preserve = !old.is_null() && (s.is_null() || std::ptr::eq(s, old.cast_const()));
    let new = SysAllocStringLen(if preserve { std::ptr::null() } else { s }, n);
    if new.is_null() {
        return 0;
    }
    if preserve {
        let copy = (SysStringByteLen(old) as usize).min(n as usize * 2);
        std::ptr::copy_nonoverlapping(old.cast::<u8>(), new.cast::<u8>(), copy);
    }
    pbstr.write_unaligned(new);
    SysFreeString(old);
    1
}

unsafe fn copy_bstr(s: *const u16) -> Result<*mut u16, i32> {
    if s.is_null() {
        return Ok(std::ptr::null_mut());
    }
    let bytes = SysStringByteLen(s as *mut u16);
    let dup = SysAllocStringByteLen(s as *const u8, bytes);
    if dup.is_null() {
        Err(E_OUTOFMEMORY)
    } else {
        Ok(dup)
    }
}

unsafe fn copy_record_into(out: &mut [u8; 24], pv_rec: *mut c_void, rec_info: *mut c_void) -> i32 {
    if rec_info.is_null() {
        if !pv_rec.is_null() {
            return DISP_E_BADVARTYPE;
        }
        std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, VT_RECORD);
        return crate::types::S_OK;
    }
    let new_rec = if pv_rec.is_null() {
        std::ptr::null_mut()
    } else {
        let Some(raw) = crate::com::com_call_slot_raw(rec_info, IRECORDINFO_RECORD_CREATE, &[]) else {
            return DISP_E_BADVARTYPE;
        };
        let created = raw as *mut c_void;
        if created.is_null() {
            return E_OUTOFMEMORY;
        }
        let hr = crate::com::com_call_slot(
            rec_info,
            IRECORDINFO_RECORD_COPY,
            pv_rec as u64,
            created as u64,
            0,
        );
        if hr < 0 {
            let _ = crate::com::com_call_slot(
                rec_info,
                IRECORDINFO_RECORD_DESTROY,
                created as u64,
                0,
                0,
            );
            return hr;
        }
        created
    };
    crate::com::com_call_add_ref(rec_info);
    std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, VT_RECORD);
    std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut c_void, new_rec);
    std::ptr::write_unaligned(out.as_mut_ptr().add(16) as *mut *mut c_void, rec_info);
    crate::types::S_OK
}

unsafe fn variant_copy_into_buf(out: &mut [u8; 24], src: *const u8) -> i32 {
    *out = [0u8; 24];
    let vt = std::ptr::read_unaligned(src as *const u16);

    if (vt & VT_BYREF) != 0 {
        // VT_BYREF: copy pointer without taking ownership.
        std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), 24);
        return crate::types::S_OK;
    }

    if (vt & VT_ARRAY) != 0 {
        std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), 24);
        let psa = std::ptr::read_unaligned(src.add(8) as *const *const u8);
        let mut dup: *mut u8 = std::ptr::null_mut();
        if !psa.is_null() {
            let hr = SafeArrayCopy(psa, &mut dup);
            if hr != crate::types::S_OK {
                *out = [0u8; 24];
                return hr;
            }
        }
        std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut u8, dup);
        return crate::types::S_OK;
    }

    match vt {
        VT_BSTR => {
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), 24);
            let s = std::ptr::read_unaligned(src.add(8) as *const *const u16);
            match copy_bstr(s) {
                Ok(dup) => {
                    std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut u16, dup);
                    crate::types::S_OK
                }
                Err(hr) => {
                    *out = [0u8; 24];
                    hr
                }
            }
        }
        VT_UNKNOWN | VT_DISPATCH => {
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), 24);
            let obj = std::ptr::read_unaligned(src.add(8) as *const *mut c_void);
            if !obj.is_null() {
                crate::com::com_call_add_ref(obj);
            }
            crate::types::S_OK
        }
        VT_RECORD => {
            let pv_rec = std::ptr::read_unaligned(src.add(8) as *const *mut c_void);
            let rec_info = std::ptr::read_unaligned(src.add(16) as *const *mut c_void);
            copy_record_into(out, pv_rec, rec_info)
        }
        _ => {
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), 24);
            crate::types::S_OK
        }
    }
}

pub unsafe extern "win64" fn VariantCopy(dst: *mut u8, src: *const u8) -> i32 {
    if dst.is_null() || src.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let src_vt = std::ptr::read_unaligned(src as *const u16);
    let valid = variant_validate_type(src_vt);
    if valid != crate::types::S_OK {
        return valid;
    }
    if dst as *const u8 == src {
        return crate::types::S_OK;
    }
    let mut tmp = [0u8; 24];
    let hr = variant_copy_into_buf(&mut tmp, src);
    if hr != crate::types::S_OK {
        return hr;
    }
    let clr_hr = VariantClear(dst);
    if clr_hr != crate::types::S_OK {
        let _ = VariantClear(tmp.as_mut_ptr());
        return clr_hr;
    }
    std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, 24);
    crate::types::S_OK
}

unsafe fn variant_copy_ind_into_buf(out: &mut [u8; 24], src: *const u8, depth: u8) -> i32 {
    if depth > 8 {
        return crate::types::E_INVALIDARG;
    }
    *out = [0u8; 24];
    let vt = std::ptr::read_unaligned(src as *const u16);
    if (vt & VT_BYREF) == 0 {
        return variant_copy_into_buf(out, src);
    }

    let inner_vt = vt & !VT_BYREF;
    let ref_ptr = std::ptr::read_unaligned(src.add(8) as *const *const u8);

    if inner_vt == VT_VARIANT {
        if ref_ptr.is_null() {
            return crate::types::E_INVALIDARG;
        }
        // Per Windows semantics, a VT_BYREF|VT_VARIANT cannot point to another VT_BYREF|VT_VARIANT.
        let nested_vt = std::ptr::read_unaligned(ref_ptr as *const u16);
        if nested_vt == (VT_BYREF | VT_VARIANT) {
            return crate::types::E_INVALIDARG;
        }
        return variant_copy_ind_into_buf(out, ref_ptr, depth + 1);
    }

    if (inner_vt & VT_ARRAY) != 0 {
        if ref_ptr.is_null() {
            return crate::types::E_INVALIDARG;
        }
        let psa = std::ptr::read_unaligned(ref_ptr as *const *const u8);
        let mut dup: *mut u8 = std::ptr::null_mut();
        if !psa.is_null() {
            let hr = SafeArrayCopy(psa, &mut dup);
            if hr != crate::types::S_OK {
                return hr;
            }
        }
        std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
        std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut u8, dup);
        return crate::types::S_OK;
    }

    match inner_vt {
        VT_BSTR => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            let s = std::ptr::read_unaligned(ref_ptr as *const *const u16);
            match copy_bstr(s) {
                Ok(dup) => {
                    std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, VT_BSTR);
                    std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut u16, dup);
                    crate::types::S_OK
                }
                Err(hr) => hr,
            }
        }
        VT_UNKNOWN | VT_DISPATCH => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            let obj = std::ptr::read_unaligned(ref_ptr as *const *mut c_void);
            if !obj.is_null() {
                crate::com::com_call_add_ref(obj);
            }
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
            std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut c_void, obj);
            crate::types::S_OK
        }
        VT_RECORD => {
            let rec_info = std::ptr::read_unaligned(src.add(16) as *const *mut c_void);
            copy_record_into(out, ref_ptr as *mut c_void, rec_info)
        }
        VT_DECIMAL => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::copy_nonoverlapping(ref_ptr, out.as_mut_ptr(), 16);
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, VT_DECIMAL);
            crate::types::S_OK
        }
        VT_I1 | VT_UI1 => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
            out[8] = std::ptr::read_unaligned(ref_ptr);
            crate::types::S_OK
        }
        VT_I2 | VT_UI2 | VT_BOOL => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
            std::ptr::copy_nonoverlapping(ref_ptr, out.as_mut_ptr().add(8), 2);
            crate::types::S_OK
        }
        VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
            std::ptr::copy_nonoverlapping(ref_ptr, out.as_mut_ptr().add(8), 4);
            crate::types::S_OK
        }
        VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
            std::ptr::copy_nonoverlapping(ref_ptr, out.as_mut_ptr().add(8), 8);
            crate::types::S_OK
        }
        _ => DISP_E_BADVARTYPE,
    }
}

pub unsafe extern "win64" fn VariantCopyInd(dst: *mut u8, src: *const u8) -> i32 {
    if dst.is_null()
        || crate::kernel32::memory::inaccessible(dst as usize, 24, true).is_some()
        || !format::readable_scalar_variant(src)
    {
        return crate::types::E_INVALIDARG;
    }
    let vt = std::ptr::read_unaligned(src as *const u16);
    if (vt & VT_BYREF) == 0 {
        return VariantCopy(dst, src);
    }
    let mut tmp = [0u8; 24];
    let hr = variant_copy_ind_into_buf(&mut tmp, src, 0);
    if hr != crate::types::S_OK {
        return hr;
    }
    // Note: if dst == src, src was VT_BYREF so clearing dst does not free the pointed-to data
    // (which we already deep-copied/AddRef'd into `tmp`).
    let clr_hr = VariantClear(dst);
    if clr_hr != crate::types::S_OK {
        let _ = VariantClear(tmp.as_mut_ptr());
        return clr_hr;
    }
    std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, 24);
    crate::types::S_OK
}

// ---------------------------------------------------------------------------
// `VariantChangeType` / `VariantChangeTypeEx`
// Based on Wine 11.23 `dlls/oleaut32/variant.c` (LGPL-2.1-or-later).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct DecVal {
    neg: bool,
    scale: u8,
    mantissa: u128, // 96-bit unsigned integer (max = 2^96 - 1)
}

const DEC_MAX_MANTISSA: u128 = (1u128 << 96) - 1;

impl DecVal {
    const ZERO: Self = Self { neg: false, scale: 0, mantissa: 0 };

    unsafe fn read_from_variant(v: *const u8) -> Result<Self, i32> {
        let scale = std::ptr::read_unaligned(v.add(2));
        let sign = std::ptr::read_unaligned(v.add(3));
        if scale > 28 || (sign & !0x80) != 0 {
            return Err(crate::types::E_INVALIDARG);
        }
        let hi32 = std::ptr::read_unaligned(v.add(4) as *const u32) as u128;
        let lo64 = std::ptr::read_unaligned(v.add(8) as *const u64) as u128;
        let mantissa = (hi32 << 64) | lo64;
        Ok(Self { neg: (sign & 0x80) != 0 && mantissa != 0, scale, mantissa })
    }

    unsafe fn write_to_variant(self, v: *mut u8) {
        std::ptr::write_bytes(v, 0, 24);
        std::ptr::write_unaligned(v as *mut u16, VT_DECIMAL);
        std::ptr::write_unaligned(v.add(2), self.scale);
        std::ptr::write_unaligned(v.add(3), if self.neg && self.mantissa != 0 { 0x80 } else { 0 });
        std::ptr::write_unaligned(v.add(4) as *mut u32, (self.mantissa >> 64) as u32);
        std::ptr::write_unaligned(v.add(8) as *mut u64, self.mantissa as u64);
    }

    fn from_i64(n: i64) -> Self {
        Self { neg: n < 0, scale: 0, mantissa: n.unsigned_abs() as u128 }
    }

    fn from_u64(n: u64) -> Self {
        Self { neg: false, scale: 0, mantissa: n as u128 }
    }

    fn from_cy(cy: i64) -> Self {
        Self { neg: cy < 0, scale: 4, mantissa: cy.unsigned_abs() as u128 }
    }

    // Wine VARIANT_DI_FromR4/R8 and VARIANT_DI_normalize. Widening an R4
    // preserves its exact binary value, but the source precision still controls
    // the final reduction of its fractional mantissa.
    fn from_float(f: f64, precision: Precision) -> Result<Self, i32> {
        if f.is_nan() {
            return Err(DISP_E_BADVARTYPE);
        }
        if !f.is_finite() {
            return Err(DISP_E_OVERFLOW);
        }
        if f == 0.0 {
            return Ok(Self::ZERO);
        }
        let bits = f.to_bits();
        let exponent = ((bits >> 52) & 0x7ff) as i32;
        let mut mantissa = u128::from(bits & ((1u64 << 52) - 1));
        if exponent != 0 {
            mantissa |= 1 << 52;
        }
        let exp2 = exponent.max(1) - 1023 - 52;
        let mut scale = 0;
        if exp2 > 0 {
            if exp2 >= 96 || mantissa > (DEC_MAX_MANTISSA >> exp2) {
                return Err(DISP_E_OVERFLOW);
            }
            mantissa <<= exp2;
        } else {
            // Apply each division by 2 exactly when possible. Otherwise use
            // 5 / 10 until the 96-bit mantissa can no longer grow.
            for _ in exp2..0 {
                if mantissa & 1 == 0 || mantissa > DEC_MAX_MANTISSA / 5 {
                    mantissa >>= 1;
                } else {
                    mantissa *= 5;
                    scale += 1;
                }
            }
        }
        let max_fractional = match precision {
            Precision::Single => 9_999_999,
            Precision::Double => (1 << 53) - 1,
        };
        while scale > 0 && (scale > 28 || mantissa > max_fractional) {
            let digit = mantissa % 10;
            mantissa /= 10;
            if mantissa == 0 {
                return Ok(Self::ZERO);
            }
            mantissa += u128::from(digit >= 5);
            scale -= 1;
        }
        while scale > 0 && mantissa % 10 == 0 {
            mantissa /= 10;
            scale -= 1;
        }
        Ok(Self { neg: f.is_sign_negative(), scale: scale as u8, mantissa })
    }

    fn to_f64(self) -> f64 {
        if self.mantissa == 0 {
            return 0.0;
        }
        let mut val = self.mantissa as f64;
        if self.scale > 0 {
            val /= 10f64.powi(self.scale as i32);
        }
        if self.neg { -val } else { val }
    }

    fn div_pow10_ties_even(mantissa: u128, drop_digits: u8) -> u128 {
        if drop_digits == 0 || mantissa == 0 {
            return mantissa;
        }
        let mut q = mantissa;
        let mut rem_nonzero_below = false;
        let mut last_digit = 0u128;
        for step in 0..drop_digits {
            if step > 0 && last_digit != 0 {
                rem_nonzero_below = true;
            }
            last_digit = q % 10;
            q /= 10;
        }
        let round_up = last_digit > 5
            || (last_digit == 5 && (rem_nonzero_below || (q & 1) == 1));
        if round_up { q + 1 } else { q }
    }

    fn to_i128_rounded(self) -> i128 {
        let mag = Self::div_pow10_ties_even(self.mantissa, self.scale) as i128;
        if self.neg { -mag } else { mag }
    }

    fn to_cy(self) -> Result<i64, i32> {
        let scaled = if self.scale == 4 {
            self.mantissa
        } else if self.scale < 4 {
            let factor = 10u128.pow((4 - self.scale) as u32);
            self.mantissa.checked_mul(factor).ok_or(DISP_E_OVERFLOW)?
        } else {
            Self::div_pow10_ties_even(self.mantissa, self.scale - 4)
        };
        if self.neg {
            if scaled == (i64::MIN as i128).unsigned_abs() {
                Ok(i64::MIN)
            } else if scaled <= i64::MAX as u128 {
                Ok(-(scaled as i64))
            } else {
                Err(DISP_E_OVERFLOW)
            }
        } else if scaled <= i64::MAX as u128 {
            Ok(scaled as i64)
        } else {
            Err(DISP_E_OVERFLOW)
        }
    }

    fn format_str(self) -> String {
        if self.mantissa == 0 {
            return "0".into();
        }
        let digits = self.mantissa.to_string();
        let mut out = String::new();
        if self.neg {
            out.push('-');
        }
        let sc = self.scale as usize;
        if sc == 0 {
            out.push_str(&digits);
        } else if digits.len() <= sc {
            out.push_str("0.");
            for _ in 0..(sc - digits.len()) {
                out.push('0');
            }
            out.push_str(&digits);
        } else {
            let split = digits.len() - sc;
            out.push_str(&digits[..split]);
            out.push('.');
            out.push_str(&digits[split..]);
        }
        if sc > 0 {
            while out.ends_with('0') {
                out.pop();
            }
            if out.ends_with('.') {
                out.pop();
            }
        }
        out
    }

    fn parse_str(raw: &str) -> Result<Self, i32> {
        let mut s = raw.trim();
        if s.is_empty() {
            return Err(DISP_E_TYPEMISMATCH);
        }
        let mut neg = false;
        if let Some(rest) = s.strip_prefix('-') {
            neg = true;
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix('+') {
            s = rest.trim_start();
        }
        let (mant_part, exp_val) = if let Some(pos) = s.find(['e', 'E']) {
            let e = s[pos + 1..].trim().parse::<i32>().map_err(|_| DISP_E_TYPEMISMATCH)?;
            (&s[..pos], e)
        } else {
            (s, 0i32)
        };
        let mut digits = String::new();
        let mut frac_digits: i32 = 0;
        let mut seen_dot = false;
        let mut seen_digit = false;
        for ch in mant_part.chars() {
            if ch == '.' {
                if seen_dot {
                    return Err(DISP_E_TYPEMISMATCH);
                }
                seen_dot = true;
            } else if ch.is_ascii_digit() {
                seen_digit = true;
                digits.push(ch);
                if seen_dot {
                    frac_digits += 1;
                }
            } else {
                return Err(DISP_E_TYPEMISMATCH);
            }
        }
        if !seen_digit {
            return Err(DISP_E_TYPEMISMATCH);
        }
        let trimmed = digits.trim_start_matches('0');
        if trimmed.is_empty() {
            return Ok(Self::ZERO);
        }
        let mut scale = frac_digits.saturating_sub(exp_val);
        let mut sig: Vec<u8> = trimmed.bytes().map(|b| b - b'0').collect();
        while scale < 0 {
            sig.push(0);
            scale += 1;
            if sig.len() > 30 {
                return Err(DISP_E_OVERFLOW);
            }
        }
        // Fit into 96-bit mantissa & scale <= 28 by rounding trailing fractional digits.
        let mut mant: u128 = 0;
        let mut i = 0usize;
        while i < sig.len() {
            let d = sig[i] as u128;
            if let Some(next) = mant.checked_mul(10).and_then(|m| m.checked_add(d)) {
                if next <= DEC_MAX_MANTISSA {
                    mant = next;
                    i += 1;
                    continue;
                }
            }
            // Out of mantissa space; drop remaining digits if they are fractional.
            let remaining = (sig.len() - i) as i32;
            if scale < remaining {
                return Err(DISP_E_OVERFLOW);
            }
            let next_d = sig[i];
            let tail_nz = sig[i + 1..].iter().any(|&x| x != 0);
            if next_d > 5 || (next_d == 5 && (tail_nz || (mant & 1) == 1)) {
                mant = mant.checked_add(1).ok_or(DISP_E_OVERFLOW)?;
                if mant > DEC_MAX_MANTISSA {
                    return Err(DISP_E_OVERFLOW);
                }
            }
            scale -= remaining;
            break;
        }
        if scale > 28 {
            // The mantissa has at most 29 significant digits, so dropping
            // 30 or more is always zero. Never truncate a large exponent to u8.
            let drop = (scale - 28).min(30) as u8;
            mant = Self::div_pow10_ties_even(mant, drop);
            scale = 28;
        }
        while scale > 0 && mant % 10 == 0 {
            mant /= 10;
            scale -= 1;
        }
        Ok(Self { neg: neg && mant != 0, scale: scale as u8, mantissa: mant })
    }
}

#[derive(Clone, Copy)]
enum Precision {
    Single,
    Double,
}

enum CoercedVal {
    Empty,
    I64(i64),
    U64(u64),
    Float(f64, Precision),
    Cy(i64),
    Date(f64),
    Dec(DecVal),
    Bool(i16),
    Str(String),
}

unsafe fn read_bstr_string(bstr: *const u16) -> String {
    if bstr.is_null() {
        return String::new();
    }
    let len = SysStringLen(bstr as *mut u16) as usize;
    let mut units = Vec::with_capacity(len);
    for i in 0..len {
        units.push(std::ptr::read_unaligned(bstr.add(i)));
    }
    String::from_utf16_lossy(&units)
}

unsafe fn read_variant_value(src: *const u8, vt: u16) -> Result<CoercedVal, i32> {
    let p = src.add(8);
    match vt {
        VT_EMPTY => Ok(CoercedVal::Empty),
        VT_I1 => Ok(CoercedVal::I64(std::ptr::read_unaligned(p as *const i8) as i64)),
        VT_UI1 => Ok(CoercedVal::U64(std::ptr::read_unaligned(p) as u64)),
        VT_I2 => Ok(CoercedVal::I64(std::ptr::read_unaligned(p as *const i16) as i64)),
        VT_UI2 => Ok(CoercedVal::U64(std::ptr::read_unaligned(p as *const u16) as u64)),
        VT_I4 | VT_INT => Ok(CoercedVal::I64(std::ptr::read_unaligned(p as *const i32) as i64)),
        VT_UI4 | VT_UINT => Ok(CoercedVal::U64(std::ptr::read_unaligned(p as *const u32) as u64)),
        VT_I8 => Ok(CoercedVal::I64(std::ptr::read_unaligned(p as *const i64))),
        VT_UI8 => Ok(CoercedVal::U64(std::ptr::read_unaligned(p as *const u64))),
        VT_R4 => Ok(CoercedVal::Float(p.cast::<f32>().read_unaligned().into(), Precision::Single)),
        VT_R8 => Ok(CoercedVal::Float(p.cast::<f64>().read_unaligned(), Precision::Double)),
        VT_CY => Ok(CoercedVal::Cy(std::ptr::read_unaligned(p as *const i64))),
        VT_DATE => Ok(CoercedVal::Date(std::ptr::read_unaligned(p as *const f64))),
        VT_DECIMAL => Ok(CoercedVal::Dec(DecVal::read_from_variant(src)?)),
        VT_BOOL => Ok(CoercedVal::Bool(std::ptr::read_unaligned(p as *const i16))),
        VT_BSTR => {
            let bstr = std::ptr::read_unaligned(p as *const *const u16);
            Ok(CoercedVal::Str(read_bstr_string(bstr)))
        }
        _ => Err(DISP_E_TYPEMISMATCH),
    }
}

/// Parse VB/OLE Automation `&H` hex or `&O` octal prefix if present.
fn parse_ole_radix_i128(s: &str) -> Option<Result<i128, i32>> {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("&H").or_else(|| t.strip_prefix("&h")) {
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(Err(DISP_E_TYPEMISMATCH));
        }
        return Some(
            u64::from_str_radix(rest, 16)
                .map(|u| u as i64 as i128)
                .map_err(|_| DISP_E_OVERFLOW),
        );
    }
    if let Some(rest) = t.strip_prefix("&O").or_else(|| t.strip_prefix("&o")) {
        if rest.is_empty() || !rest.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
            return Some(Err(DISP_E_TYPEMISMATCH));
        }
        return Some(
            u64::from_str_radix(rest, 8)
                .map(|u| u as i64 as i128)
                .map_err(|_| DISP_E_OVERFLOW),
        );
    }
    None
}

fn parse_ole_radix_u64(s: &str) -> Option<Result<u64, i32>> {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("&H").or_else(|| t.strip_prefix("&h")) {
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(Err(DISP_E_TYPEMISMATCH));
        }
        return Some(u64::from_str_radix(rest, 16).map_err(|_| DISP_E_OVERFLOW));
    }
    if let Some(rest) = t.strip_prefix("&O").or_else(|| t.strip_prefix("&o")) {
        if rest.is_empty() || !rest.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
            return Some(Err(DISP_E_TYPEMISMATCH));
        }
        return Some(u64::from_str_radix(rest, 8).map_err(|_| DISP_E_OVERFLOW));
    }
    None
}

fn coerced_to_i64(v: &CoercedVal) -> Result<i64, i32> {
    match v {
        CoercedVal::Empty => Ok(0),
        CoercedVal::I64(n) => Ok(*n),
        CoercedVal::U64(n) => i64::try_from(*n).map_err(|_| DISP_E_OVERFLOW),
        CoercedVal::Float(f, _) | CoercedVal::Date(f) => {
            if !f.is_finite() {
                return Err(DISP_E_OVERFLOW);
            }
            let r = f.round_ties_even();
            if r < i64::MIN as f64 || r >= (i64::MAX as f64) {
                return Err(DISP_E_OVERFLOW);
            }
            Ok(r as i64)
        }
        CoercedVal::Cy(c) => {
            let rounded = DecVal::from_cy(*c).to_i128_rounded();
            i64::try_from(rounded).map_err(|_| DISP_E_OVERFLOW)
        }
        CoercedVal::Dec(d) => i64::try_from(d.to_i128_rounded()).map_err(|_| DISP_E_OVERFLOW),
        CoercedVal::Bool(b) => Ok(i64::from(*b)),
        CoercedVal::Str(s) => {
            if let Some(r) = parse_ole_radix_i128(s) {
                return r.and_then(|n| i64::try_from(n).map_err(|_| DISP_E_OVERFLOW));
            }
            let d = DecVal::parse_str(s)?;
            i64::try_from(d.to_i128_rounded()).map_err(|_| DISP_E_OVERFLOW)
        }
    }
}

fn coerced_to_u64(v: &CoercedVal) -> Result<u64, i32> {
    match v {
        CoercedVal::Empty => Ok(0),
        CoercedVal::I64(n) => u64::try_from(*n).map_err(|_| DISP_E_OVERFLOW),
        CoercedVal::U64(n) => Ok(*n),
        CoercedVal::Float(f, _) | CoercedVal::Date(f) => {
            if !f.is_finite() || *f < -0.5 || *f >= (u64::MAX as f64) {
                return Err(DISP_E_OVERFLOW);
            }
            Ok(f.round_ties_even() as u64)
        }
        CoercedVal::Cy(c) => {
            let rounded = DecVal::from_cy(*c).to_i128_rounded();
            u64::try_from(rounded).map_err(|_| DISP_E_OVERFLOW)
        }
        CoercedVal::Dec(d) => u64::try_from(d.to_i128_rounded()).map_err(|_| DISP_E_OVERFLOW),
        CoercedVal::Bool(b) => Ok(*b as u64),
        CoercedVal::Str(s) => {
            if let Some(r) = parse_ole_radix_u64(s) {
                return r;
            }
            let d = DecVal::parse_str(s)?;
            u64::try_from(d.to_i128_rounded()).map_err(|_| DISP_E_OVERFLOW)
        }
    }
}

fn coerced_to_f64(v: &CoercedVal) -> Result<f64, i32> {
    match v {
        CoercedVal::Empty => Ok(0.0),
        CoercedVal::I64(n) => Ok(*n as f64),
        CoercedVal::U64(n) => Ok(*n as f64),
        CoercedVal::Float(f, _) | CoercedVal::Date(f) => Ok(*f),
        CoercedVal::Cy(c) => Ok(*c as f64 / 10_000.0),
        CoercedVal::Dec(d) => Ok(d.to_f64()),
        CoercedVal::Bool(b) => Ok(f64::from(*b)),
        CoercedVal::Str(s) => {
            if let Some(r) = parse_ole_radix_i128(s) {
                return r.map(|n| n as f64);
            }
            let t = s.trim();
            if t.is_empty() {
                return Err(DISP_E_TYPEMISMATCH);
            }
            let f = t.parse::<f64>().map_err(|_| DISP_E_TYPEMISMATCH)?;
            if !f.is_finite() {
                return Err(DISP_E_OVERFLOW);
            }
            Ok(f)
        }
    }
}

fn coerced_to_cy(v: &CoercedVal) -> Result<i64, i32> {
    match v {
        CoercedVal::Empty => Ok(0),
        CoercedVal::I64(n) => n.checked_mul(10_000).ok_or(DISP_E_OVERFLOW),
        CoercedVal::U64(n) => {
            let scaled = (*n as u128).checked_mul(10_000).ok_or(DISP_E_OVERFLOW)?;
            i64::try_from(scaled).map_err(|_| DISP_E_OVERFLOW)
        }
        CoercedVal::Float(f, _) | CoercedVal::Date(f) => {
            if !f.is_finite() {
                return Err(DISP_E_OVERFLOW);
            }
            let scaled = (f * 10_000.0).round_ties_even();
            if scaled < i64::MIN as f64 || scaled >= i64::MAX as f64 {
                return Err(DISP_E_OVERFLOW);
            }
            Ok(scaled as i64)
        }
        CoercedVal::Cy(c) => Ok(*c),
        CoercedVal::Dec(d) => d.to_cy(),
        CoercedVal::Bool(b) => Ok(i64::from(*b) * 10_000),
        CoercedVal::Str(s) => {
            let cleaned = s.trim().trim_start_matches('$').trim();
            DecVal::parse_str(cleaned)?.to_cy()
        }
    }
}

fn coerced_to_decimal(v: &CoercedVal) -> Result<DecVal, i32> {
    match v {
        CoercedVal::Empty => Ok(DecVal::ZERO),
        CoercedVal::I64(n) => Ok(DecVal::from_i64(*n)),
        CoercedVal::U64(n) => Ok(DecVal::from_u64(*n)),
        CoercedVal::Float(f, precision) => DecVal::from_float(*f, *precision),
        CoercedVal::Date(f) => DecVal::from_float(*f, Precision::Double),
        CoercedVal::Cy(c) => Ok(DecVal::from_cy(*c)),
        CoercedVal::Dec(d) => Ok(*d),
        CoercedVal::Bool(b) => Ok(DecVal::from_i64(if *b != 0 { -1 } else { 0 })),
        CoercedVal::Str(s) => DecVal::parse_str(s),
    }
}

// Wine 12.0-rc2 dlls/oleaut32/vartype.c, VARIANT_MakeDate and
// VarDateFromStr. Try the locale's field order first, then alternate valid
// orders. A named month fixes its position even when the layout is ambiguous.
unsafe fn calendar_fields(
    fields: &[u16], month_at: Option<usize>, order: &str,
) -> Result<(u16, u16, u16), i32> {
    if fields.is_empty() {
        return Ok((1899, 12, 30));
    }
    if !matches!(fields.len(), 2 | 3) {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let mut current = crate::types::SYSTEMTIME::default();
    if fields.len() == 2 {
        crate::kernel32::time::GetSystemTime(&mut current);
    }
    let values = [fields[0], fields[1], fields.get(2).copied().unwrap_or(current.wYear)];
    const MDY: [usize; 3] = [2, 0, 1];
    const DMY: [usize; 3] = [2, 1, 0];
    const YMD: [usize; 3] = [0, 1, 2];
    const YDM: [usize; 3] = [0, 2, 1];
    let orders = match order {
        "1" => [DMY, YMD, MDY, YDM],
        "2" => [YMD, MDY, YDM, DMY],
        _ => [MDY, YMD, YDM, DMY],
    };
    let expand_year = |y| match y {
        0..=49 => 2000 + y,
        50..=99 => 1900 + y,
        _ => y,
    };
    for [y, m, d] in orders {
        if (fields.len() == 2 && y != 2) || month_at.is_some_and(|i| i != m) {
            continue;
        }
        let (year, month, day) = (expand_year(values[y]), values[m], values[d]);
        if year <= 9999 && day > 0 && u32::from(day) <= days_in_month(year.into(), month.into()) {
            return Ok((year, month, day));
        }
    }
    // Two fields can also specify a month and year, e.g. "Jan 1970".
    if fields.len() == 2 {
        for m in [1, 0] {
            let year = expand_year(values[1 - m]);
            if month_at.is_none_or(|i| i == m) && year <= 9999 && (1..=12).contains(&values[m]) {
                return Ok((year, values[m], 1));
            }
        }
    }
    Err(DISP_E_TYPEMISMATCH)
}

unsafe fn parse_ole_date_str(raw: &str, lcid: u32) -> Result<f64, i32> {
    let loc = automation_locale(lcid)?;
    let date_sep = locale_value(&loc, 0x1d, "/");
    let order = locale_value(&loc, 0x21, "0");
    let mut text = raw.trim();
    let mut fields = Vec::<u16>::with_capacity(6);
    let mut month_at = None;
    let mut am_pm = None;
    let mut time_seps = Vec::with_capacity(2);
    let mut date_seps = 0;
    let mut need_field = false;
    while let Some(c) = text.chars().next() {
        if c.is_ascii_digit() {
            let n = text.bytes().take_while(u8::is_ascii_digit).count();
            let field = text[..n].parse::<u16>().map_err(|_| DISP_E_TYPEMISMATCH)?;
            fields.push(field);
            need_field = false;
            text = &text[n..];
        } else if c.is_alphabetic() {
            let n = text.find(|ch: char| !ch.is_alphabetic()).unwrap_or(text.len());
            let word = text[..n].to_lowercase();
            text = &text[n..];
            let token_matches = |index| {
                crate::kernel32::string::locale_info_for(&loc, index)
                    .is_some_and(|s| s.trim_end_matches('.').to_lowercase() == word)
            };
            let meridiem = match word.as_str() {
                "a" | "am" => Some(false),
                "p" | "pm" => Some(true),
                _ if token_matches(0x28) => Some(false),
                _ if token_matches(0x29) => Some(true),
                _ => None,
            };
            if let Some(pm) = meridiem {
                if fields.is_empty() || need_field || am_pm.is_some() {
                    return Err(DISP_E_TYPEMISMATCH);
                }
                am_pm = Some((fields.len() - 1, pm));
            } else if let Some(month) = (0..12).find(|i| token_matches(0x38 + i) || token_matches(0x44 + i)) {
                if month_at.replace(fields.len()).is_some() {
                    return Err(DISP_E_TYPEMISMATCH);
                }
                fields.push(month as u16 + 1);
                need_field = false;
                text = text.strip_prefix('.').unwrap_or(text);
            } else if (0..7).any(|i| token_matches(0x2a + i) || token_matches(0x31 + i)) {
                text = text.strip_prefix('.').unwrap_or(text);
            } else {
                return Err(DISP_E_TYPEMISMATCH);
            }
        } else {
            text = &text[c.len_utf8()..];
            if c.is_whitespace() || (c == ',' && !text.is_empty()) {
                continue;
            }
            if fields.is_empty() || need_field || text.is_empty() {
                return Err(DISP_E_TYPEMISMATCH);
            }
            if matches!(c, '-' | '/') || date_sep.starts_with(c) {
                date_seps += 1;
            } else if matches!(c, ':' | '.') {
                time_seps.push(fields.len() - 1);
            } else {
                return Err(DISP_E_TYPEMISMATCH);
            }
            need_field = true;
        }
        if fields.len() > 6 || time_seps.len() > 2 || date_seps > 2 {
            return Err(DISP_E_TYPEMISMATCH);
        }
    }
    if fields.is_empty() || need_field {
        return Err(DISP_E_TYPEMISMATCH);
    }
    // Every time field is contiguous, and the time must precede or follow
    // the complete date. A lone hour requires a meridiem designator.
    let (start, len) = match time_seps.as_slice() {
        [] => match am_pm {
            Some((i, _)) => (i, 1),
            None => (0, 0),
        },
        [i] => (*i, 2),
        [i, j] if *i + 1 == *j => (*i, 3),
        _ => return Err(DISP_E_TYPEMISMATCH),
    };
    let end = start + len;
    if end > fields.len() || (start != 0 && end != fields.len())
        || am_pm.is_some_and(|(i, _)| i + 1 != end)
        || month_at.is_some_and(|i| (start..end).contains(&i))
    {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let time = &fields[start..end];
    let mut hour = time.first().copied().unwrap_or(0);
    let minute = time.get(1).copied().unwrap_or(0);
    let second = time.get(2).copied().unwrap_or(0);
    match am_pm {
        Some((_, true)) if hour < 12 => hour += 12,
        Some((_, false)) if hour == 12 => hour = 0,
        _ => {}
    }
    let dates = if start == 0 { &fields[end..] } else { &fields[..start] };
    let month_at = month_at.map(|i| if start == 0 { i - len } else { i });
    let (year, month, day) = calendar_fields(dates, month_at, &order)?;
    let st = [year, month, 0, day, hour, minute, second, 0];
    let mut value = 0.0;
    if SystemTimeToVariantTime(st.as_ptr(), &mut value) == 0 {
        return Err(DISP_E_TYPEMISMATCH);
    }
    Ok(value)
}

pub unsafe extern "win64" fn VarDateFromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut f64,
) -> i32 {
    if out.is_null() || flags & (VAR_TIMEVALUEONLY | VAR_DATEVALUEONLY) == 3 {
        return crate::types::E_INVALIDARG;
    }
    if input.is_null() {
        return DISP_E_TYPEMISMATCH;
    }
    let text = crate::strings::from_wide(input);
    out.write_unaligned(0.0);
    let value = match parse_ole_date_str(&text, lcid) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    out.write_unaligned(if flags & VAR_TIMEVALUEONLY != 0 {
        value.fract().abs()
    } else if flags & VAR_DATEVALUEONLY != 0 {
        value.trunc()
    } else {
        value
    });
    crate::types::S_OK
}

// OLE DATE starts in 0100, whereas GetDateFormatW validates a FILETIME
// calendar starting in 1601. Gregorian leap days and weekdays repeat after
// 400 years. Format early dates in the equivalent cycle and insert the real
// year for full-year tokens. The shorter y and yy keep the same last digits.
fn automation_date_picture(picture: &str, year: u16) -> String {
    let mut out = String::with_capacity(picture.len());
    let mut chars = picture.chars().peekable();
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            quoted = !quoted;
        }
        if !quoted && ch == 'y' {
            let mut n = 1;
            while chars.next_if_eq(&'y').is_some() {
                n += 1;
            }
            match n {
                1 => out.push('y'),
                2 => out.push_str("yy"),
                _ => out.push_str(&year.to_string()),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

unsafe fn format_ole_date(value: f64, lcid: u32, mut flags: u32) -> Result<String, i32> {
    use crate::kernel32::string::{GetDateFormatW, GetTimeFormatW};
    let loc = automation_locale(lcid)?;
    let lcid = loc.lcid;
    let mut fields = unpack_date(value)?;
    if flags & 0x80 != 0 {
        // VAR_CALENDAR_THAI, including the offset used by Automation.
        fields[0] += 553;
    }
    let year = fields[0];
    if year < 1601 {
        fields[0] = 2000 + year % 400;
    }
    if flags & LOCALE_USE_NLS != 0 {
        flags &= !(VAR_TIMEVALUEONLY | VAR_DATEVALUEONLY);
    } else if value.trunc() == 0.0 {
        flags |= VAR_TIMEVALUEONLY;
    } else if value.fract().abs() < 1e-12 {
        flags |= VAR_DATEVALUEONLY;
    }
    let mut parts = Vec::with_capacity(2);
    for date_part in [true, false] {
        let format = if date_part {
            if flags & VAR_TIMEVALUEONLY != 0 { continue; }
            automation_date_picture(&locale_value(&loc, 0x1f, "M/d/yyyy"), year)
        } else {
            if flags & VAR_DATEVALUEONLY != 0 { continue; }
            locale_value(&loc, 0x1003, "h:mm:ss tt")
        };
        let fmt = crate::strings::to_wide_z(&format);
        let mut buffer = [0u16; 256];
        let st = fields.as_ptr().cast::<crate::types::SYSTEMTIME>();
        let n = if date_part {
            GetDateFormatW(lcid, 0, st, fmt.as_ptr(), buffer.as_mut_ptr(), 256)
        } else {
            GetTimeFormatW(lcid, 0, st, fmt.as_ptr(), buffer.as_mut_ptr(), 256)
        };
        if n <= 0 {
            return Err(crate::types::E_INVALIDARG);
        }
        let mut text = String::from_utf16_lossy(&buffer[..n as usize - 1]);
        if !date_part {
            // ICU can leave a narrow no-break space before the time marker.
            text = text.replace(['\u{202f}', '\u{a0}'], " ");
            if format.contains("tt") {
                let pm = fields[4] >= 12;
                let label = if pm { "PM" } else { "AM" };
                text = text.replace(label, &locale_value(&loc, if pm { 0x29 } else { 0x28 }, label));
            }
        }
        parts.push(text);
    }
    Ok(parts.join(" "))
}

crate::win64_bridge!(fn VarBstrFromDate(f64, u32, u32, *mut *mut u16) -> i32);
unsafe extern "win64" fn VarBstrFromDate(
    value: f64, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    match format_ole_date(value, lcid, flags) {
        Ok(text) => automation_text_out(&text, out),
        Err(hr) => hr,
    }
}

unsafe fn coerced_to_date(v: &CoercedVal) -> Result<f64, i32> {
    let dt = match v {
        CoercedVal::Str(s) => parse_ole_date_str(s, 0)?,
        other => coerced_to_f64(other)?,
    };
    if !dt.is_finite() || dt <= (OLE_MIN_DAY - 1) as f64 || dt >= (OLE_MAX_DAY + 1) as f64 {
        return Err(DISP_E_OVERFLOW);
    }
    Ok(dt)
}

fn coerced_to_bool(v: &CoercedVal) -> Result<bool, i32> {
    match v {
        CoercedVal::Empty => Ok(false),
        CoercedVal::I64(n) => Ok(*n != 0),
        CoercedVal::U64(n) => Ok(*n != 0),
        CoercedVal::Float(f, _) | CoercedVal::Date(f) => Ok(*f != 0.0),
        CoercedVal::Cy(c) => Ok(*c != 0),
        CoercedVal::Dec(d) => Ok(d.mantissa != 0),
        CoercedVal::Bool(b) => Ok(*b != 0),
        CoercedVal::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "#true#" => Ok(true),
            "false" | "#false#" => Ok(false),
            other => {
                if let Some(r) = parse_ole_radix_i128(other) {
                    return r.map(|n| n != 0);
                }
                other
                    .parse::<f64>()
                    .map(|f| f != 0.0)
                    .map_err(|_| DISP_E_TYPEMISMATCH)
            }
        },
    }
}

// VariantChangeTypeEx uses a different flag layout to the low-level Var*
// routines, e.g. VARIANT_ALPHABOOL is not VAR_DATEVALUEONLY.
fn variant_text_flags(flags: u16) -> u32 {
    let flags = u32::from(flags);
    (flags & 0x18) | ((flags & 0x60) << 2)
        | if flags & 4 != 0 { 0x8000_0000 } else { 0 }
        | if flags & 0x80 != 0 { LOCALE_USE_NLS } else { 0 }
}

/// Based on Wine 12.0-rc2 dlls/oleaut32/variant.c, VariantChangeTypeEx (LGPL-2.1-or-later).
pub unsafe extern "win64" fn VariantChangeTypeEx(
    dst: *mut u8,
    src: *const u8,
    lcid: u32,
    flags: u16,
    vt: u16,
) -> i32 {
    if dst.is_null() || src.is_null() {
        return crate::types::E_INVALIDARG;
    }
    if (vt & VT_BYREF) != 0 {
        return DISP_E_BADVARTYPE;
    }
    let valid_dst = variant_validate_type(vt);
    if valid_dst != crate::types::S_OK {
        return valid_dst;
    }
    if crate::kernel32::memory::inaccessible(dst as usize, 24, true).is_some()
        || !format::readable_scalar_variant(src)
    {
        return crate::types::E_INVALIDARG;
    }
    let raw_src_vt = std::ptr::read_unaligned(src as *const u16);
    let valid_src = variant_validate_type(raw_src_vt);
    if valid_src != crate::types::S_OK {
        return valid_src;
    }

    // Dereference `VT_BYREF` source first (Wine calls `VariantCopyInd` into a temporary).
    let mut deref_buf = [0u8; 24];
    let mut has_deref = false;
    let eff_src = if (raw_src_vt & VT_BYREF) != 0 {
        let hr = variant_copy_ind_into_buf(&mut deref_buf, src, 0);
        if hr != crate::types::S_OK {
            return hr;
        }
        has_deref = true;
        deref_buf.as_ptr()
    } else {
        src
    };

    let cleanup_deref = |buf: &mut [u8; 24], owned: bool| {
        if owned {
            let _ = VariantClear(buf.as_mut_ptr());
        }
    };

    let cur_vt = std::ptr::read_unaligned(eff_src as *const u16);
    if cur_vt == vt {
        if has_deref {
            let clr_hr = VariantClear(dst);
            if clr_hr != crate::types::S_OK {
                cleanup_deref(&mut deref_buf, true);
                return clr_hr;
            }
            std::ptr::copy_nonoverlapping(deref_buf.as_ptr(), dst, 24);
            return crate::types::S_OK;
        }
        return VariantCopy(dst, src);
    }
    // VARIANT_NOVALUEPROP also blocks conversions to VT_EMPTY and VT_NULL
    // when they would discard a dispatch value. QI for IUnknown is allowed.
    if cur_vt == VT_DISPATCH && flags & 1 != 0 && vt != VT_UNKNOWN {
        cleanup_deref(&mut deref_buf, has_deref);
        return DISP_E_TYPEMISMATCH;
    }
    if matches!(vt, VT_EMPTY | VT_NULL) {
        cleanup_deref(&mut deref_buf, has_deref);
        if cur_vt > VT_UINT || cur_vt == VT_ERROR || cur_vt == VT_NULL {
            return DISP_E_TYPEMISMATCH;
        }
        let hr = VariantClear(dst);
        if hr >= 0 {
            dst.cast::<u16>().write_unaligned(vt);
        }
        return hr;
    }
    if cur_vt == VT_NULL {
        cleanup_deref(&mut deref_buf, has_deref);
        return DISP_E_TYPEMISMATCH;
    }

    // Build converted 24-byte VARIANT in a local buffer first so `dst == src` is safe.
    let mut out = [0u8; 24];
    std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, vt);
    let payload = out.as_mut_ptr().add(8);

    // Special conversions: `(VT_ARRAY | VT_UI1) <-> VT_BSTR` and `VT_UNKNOWN <-> VT_DISPATCH`.
    let conv: Result<(), i32> = if cur_vt == (VT_ARRAY | VT_UI1) && vt == VT_BSTR {
        let psa = std::ptr::read_unaligned(eff_src.add(8) as *const *mut u8);
        let mut bstr: *mut u16 = std::ptr::null_mut();
        let hr = BstrFromVector(psa, &mut bstr);
        if hr == crate::types::S_OK {
            std::ptr::write_unaligned(payload as *mut *mut u16, bstr);
            Ok(())
        } else {
            Err(hr)
        }
    } else if cur_vt == VT_BSTR && vt == (VT_ARRAY | VT_UI1) {
        let bstr = std::ptr::read_unaligned(eff_src.add(8) as *const *mut u16);
        let mut psa: *mut u8 = std::ptr::null_mut();
        let hr = VectorFromBstr(bstr, &mut psa);
        if hr == crate::types::S_OK {
            std::ptr::write_unaligned(payload as *mut *mut u8, psa);
            Ok(())
        } else {
            Err(hr)
        }
    } else if (vt == VT_UNKNOWN || vt == VT_DISPATCH)
        && (cur_vt == VT_UNKNOWN || cur_vt == VT_DISPATCH)
    {
        let obj = std::ptr::read_unaligned(eff_src.add(8) as *const *mut c_void);
        if obj.is_null() {
            std::ptr::write_unaligned(payload as *mut *mut c_void, std::ptr::null_mut());
            Ok(())
        } else {
            let target_iid = if vt == VT_DISPATCH {
                &crate::com::IID_IDispatch
            } else {
                &crate::com::IID_IUnknown
            };
            let mut queried: *mut c_void = std::ptr::null_mut();
            let hr = crate::com::com_call_qi(obj, target_iid, &mut queried);
            if hr >= 0 {
                std::ptr::write_unaligned(payload as *mut *mut c_void, queried);
                Ok(())
            } else {
                Err(DISP_E_TYPEMISMATCH)
            }
        }
    } else if (vt & VT_ARRAY) != 0 || (cur_vt & VT_ARRAY) != 0 {
        Err(DISP_E_TYPEMISMATCH)
    } else if cur_vt == VT_DISPATCH {
        let obj = eff_src.add(8).cast::<*mut c_void>().read_unaligned();
        // Conversion can invoke guest code. Keep the source (including a
        // BYREF temporary) alive until conversion into a fresh value finishes.
        out.fill(0);
        dispatch::coerce_dispatch(obj, lcid, flags, vt, out.as_mut_ptr())
    } else {
        let text_flags = variant_text_flags(flags);
        read_variant_value(eff_src, cur_vt).and_then(|value| {
            if vt == VT_BSTR {
                // Only the low-level Boolean helper always uses words.
                let value = match value {
                    CoercedVal::Bool(b) if flags & (VARIANT_ALPHABOOL | VARIANT_LOCALBOOL) == 0 => {
                        CoercedVal::I64(i64::from(b))
                    }
                    other => other,
                };
                let hr = number_to_bstr(value, lcid, text_flags, payload.cast());
                return if hr < 0 { Err(hr) } else { Ok(()) };
            }
            let value = match value {
                CoercedVal::Str(s) => automation_string_value(&s, lcid, text_flags, vt)?,
                other => other,
            };
            if vt == VT_DECIMAL {
                coerced_to_decimal(&value).map(|d| d.write_to_variant(out.as_mut_ptr()))
            } else {
                write_scalar(&value, vt, payload)
            }
        })
    };

    cleanup_deref(&mut deref_buf, has_deref);
    if let Err(hr) = conv {
        return hr;
    }
    let clr_hr = VariantClear(dst);
    if clr_hr != crate::types::S_OK {
        let _ = VariantClear(out.as_mut_ptr());
        return clr_hr;
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), dst, 24);
    crate::types::S_OK
}

pub unsafe extern "win64" fn VariantChangeType(
    dst: *mut u8,
    src: *const u8,
    flags: u16,
    vt: u16,
) -> i32 {
    VariantChangeTypeEx(dst, src, 0, flags, vt)
}

// ---------------------------------------------------------------------------
// `SafeArray*`, `VectorFromBstr`, `BstrFromVector`
// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (LGPL-2.1-or-later).
// ---------------------------------------------------------------------------

fn vt_elem_size(vt: u16) -> Option<u32> {
    match vt {
        VT_I1 | VT_UI1 => Some(1),
        VT_I2 | VT_BOOL | VT_UI2 => Some(2),
        VT_I4 | VT_R4 | VT_ERROR | VT_UI4 | VT_INT | VT_UINT => Some(4),
        VT_R8 | VT_CY | VT_DATE | VT_BSTR | VT_DISPATCH | VT_UNKNOWN | VT_I8 | VT_UI8
        | VT_INT_PTR | VT_UINT_PTR => Some(8),
        VT_DECIMAL => Some(16),
        VT_VARIANT => Some(24),
        VT_RECORD => Some(32),
        _ => None,
    }
}

unsafe fn safearray_set_hidden_u32(psa: *mut u8, val: u32) {
    std::ptr::write_unaligned(psa.sub(4) as *mut u32, val);
}

unsafe fn safearray_get_hidden_u32(psa: *const u8) -> u32 {
    std::ptr::read_unaligned(psa.sub(4) as *const u32)
}

unsafe fn safearray_set_hidden_guid(psa: *mut u8, guid: &[u8; 16]) {
    std::ptr::copy_nonoverlapping(guid.as_ptr(), psa.sub(SAFEARRAY_HIDDEN_SIZE), 16);
}

unsafe fn safearray_get_hidden_guid(psa: *const u8) -> [u8; 16] {
    let mut out = [0u8; 16];
    std::ptr::copy_nonoverlapping(psa.sub(SAFEARRAY_HIDDEN_SIZE), out.as_mut_ptr(), 16);
    out
}

unsafe fn safearray_set_hidden_rec_info(psa: *mut u8, rec_info: *mut c_void) {
    std::ptr::write_unaligned(psa.sub(std::mem::size_of::<*mut c_void>()) as *mut *mut c_void, rec_info);
}

unsafe fn safearray_get_hidden_rec_info(psa: *const u8) -> *mut c_void {
    std::ptr::read_unaligned(psa.sub(std::mem::size_of::<*mut c_void>()) as *const *mut c_void)
}

unsafe fn safearray_free_desc(psa: *mut u8) {
    let prefixed = psa.sub(SAFEARRAY_HIDDEN_SIZE) as *mut c_void;
    if crate::heap::is_ours(prefixed) {
        crate::heap::free(prefixed);
    } else if crate::heap::is_ours(psa as *mut c_void) {
        crate::heap::free(psa as *mut c_void);
    }
}

unsafe fn safearray_total_elems(psa: *const u8) -> Option<usize> {
    let dims = std::ptr::read_unaligned(psa as *const u16) as usize;
    if dims == 0 {
        return Some(0);
    }
    let mut total: usize = 1;
    for i in 0..dims {
        let cnt = std::ptr::read_unaligned(psa.add(24 + i * 8) as *const u32) as usize;
        if cnt == 0 {
            return Some(0);
        }
        total = total.checked_mul(cnt)?;
    }
    Some(total)
}

unsafe fn safearray_set_features_for_vt(vt: u16, psa: *mut u8) {
    match vt {
        VT_DISPATCH => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_HAVEIID | FADF_DISPATCH);
            safearray_set_hidden_guid(psa, &crate::com::IID_IDispatch.to_bytes());
        }
        VT_UNKNOWN => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_HAVEIID | FADF_UNKNOWN);
            safearray_set_hidden_guid(psa, &crate::com::IID_IUnknown.to_bytes());
        }
        VT_RECORD => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_RECORD);
        }
        VT_BSTR => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_HAVEVARTYPE | FADF_BSTR);
            safearray_set_hidden_u32(psa, vt as u32);
        }
        VT_VARIANT => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_HAVEVARTYPE | FADF_VARIANT);
            safearray_set_hidden_u32(psa, vt as u32);
        }
        _ => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_HAVEVARTYPE);
            safearray_set_hidden_u32(psa, vt as u32);
        }
    }
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayAllocDescriptor`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayAllocDescriptor(dims: u32, ppsa_out: *mut *mut u8) -> i32 {
    if ppsa_out.is_null() {
        return crate::types::E_POINTER;
    }
    std::ptr::write_unaligned(ppsa_out, std::ptr::null_mut());
    if dims == 0 || dims >= 0x10000 {
        return crate::types::E_INVALIDARG;
    }
    let hdr_sz = 24 + (dims as usize) * 8;
    let raw = crate::heap::alloc(SAFEARRAY_HIDDEN_SIZE + hdr_sz, true) as *mut u8;
    if raw.is_null() {
        return E_OUTOFMEMORY;
    }
    let sa = raw.add(SAFEARRAY_HIDDEN_SIZE);
    std::ptr::write_unaligned(sa as *mut u16, dims as u16);
    std::ptr::write_unaligned(ppsa_out, sa);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayAllocDescriptorEx`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayAllocDescriptorEx(
    vt: u16,
    dims: u32,
    ppsa_out: *mut *mut u8,
) -> i32 {
    let hr = SafeArrayAllocDescriptor(dims, ppsa_out);
    if hr != crate::types::S_OK {
        return hr;
    }
    let sa = std::ptr::read_unaligned(ppsa_out);
    safearray_set_features_for_vt(vt, sa);
    std::ptr::write_unaligned(sa.add(4) as *mut u32, vt_elem_size(vt).unwrap_or(0));
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayAllocData`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayAllocData(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32) as usize;
    let Some(total) = safearray_total_elems(psa) else {
        return E_OUTOFMEMORY;
    };
    let Some(bytes) = total.checked_mul(elem_sz) else {
        return E_OUTOFMEMORY;
    };
    let data = if bytes > 0 {
        let p = crate::heap::alloc(bytes, true);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        p
    } else {
        std::ptr::null_mut()
    };
    std::ptr::write_unaligned(psa.add(16) as *mut *mut c_void, data);
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    std::ptr::write_unaligned(psa.add(2) as *mut u16, features & !FADF_DATADELETED);
    crate::types::S_OK
}

unsafe fn safearray_destroy_cells(psa: *mut u8, start_cell: usize) -> i32 {
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let data = std::ptr::read_unaligned(psa.add(16) as *const *mut u8);
    if data.is_null() || (features & FADF_DATADELETED) != 0 {
        return crate::types::S_OK;
    }
    let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32) as usize;
    let total = safearray_total_elems(psa).unwrap_or(0);
    if start_cell > total {
        return E_UNEXPECTED;
    }
    if (features & FADF_BSTR) != 0 && elem_sz == std::mem::size_of::<*mut u16>() {
        for i in start_cell..total {
            let slot = data.add(i * elem_sz) as *mut *mut u16;
            let b = std::ptr::read_unaligned(slot);
            if !b.is_null() {
                SysFreeString(b);
                std::ptr::write_unaligned(slot, std::ptr::null_mut());
            }
        }
    } else if (features & (FADF_UNKNOWN | FADF_DISPATCH)) != 0
        && elem_sz == std::mem::size_of::<*mut c_void>()
    {
        for i in start_cell..total {
            let slot = data.add(i * elem_sz) as *mut *mut c_void;
            let obj = std::ptr::read_unaligned(slot);
            if !obj.is_null() {
                crate::com::com_call_release(obj);
                std::ptr::write_unaligned(slot, std::ptr::null_mut());
            }
        }
    } else if (features & FADF_VARIANT) != 0 && elem_sz == 24 {
        for i in start_cell..total {
            let _ = VariantClear(data.add(i * 24));
        }
    } else if (features & FADF_RECORD) != 0 && elem_sz > 0 {
        let rec_info = safearray_get_hidden_rec_info(psa);
        if !rec_info.is_null() {
            for i in start_cell..total {
                let _ = crate::com::com_call_slot(
                    rec_info,
                    IRECORDINFO_RECORD_CLEAR,
                    data.add(i * elem_sz) as u64,
                    0,
                    0,
                );
            }
        }
    }
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayDestroyData`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayDestroyData(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::S_OK;
    }
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    if locks > 0 {
        return DISP_E_ARRAYISLOCKED;
    }
    let hr = safearray_destroy_cells(psa, 0);
    if hr != crate::types::S_OK {
        return hr;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let data = std::ptr::read_unaligned(psa.add(16) as *const *mut c_void);
    if !data.is_null() && (features & (FADF_AUTO | FADF_STATIC | FADF_EMBEDDED)) == 0 {
        if crate::heap::is_ours(data) {
            crate::heap::free(data);
        }
        std::ptr::write_unaligned(psa.add(16) as *mut *mut c_void, std::ptr::null_mut());
    }
    std::ptr::write_unaligned(psa.add(2) as *mut u16, features | FADF_DATADELETED);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayDestroyDescriptor`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayDestroyDescriptor(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::S_OK;
    }
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    if locks > 0 {
        return DISP_E_ARRAYISLOCKED;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_RECORD) != 0 {
        let rec_info = safearray_get_hidden_rec_info(psa);
        if !rec_info.is_null() {
            safearray_set_hidden_rec_info(psa, std::ptr::null_mut());
            crate::com::com_call_release(rec_info);
        }
    }
    if (features & (FADF_AUTO | FADF_STATIC | FADF_EMBEDDED)) == 0 {
        safearray_free_desc(psa);
    }
    crate::types::S_OK
}

unsafe fn safearray_create_internal(
    vt: u16,
    dims: u32,
    bounds: *const u8,
    override_elem_sz: u32,
) -> *mut u8 {
    if dims == 0 || dims > 64 || bounds.is_null() {
        return std::ptr::null_mut();
    }
    let elem_sz = if override_elem_sz != 0 {
        override_elem_sz
    } else {
        match vt_elem_size(vt) {
            Some(sz) => sz,
            None => return std::ptr::null_mut(),
        }
    };
    let mut sa: *mut u8 = std::ptr::null_mut();
    if SafeArrayAllocDescriptorEx(vt, dims, &mut sa) != crate::types::S_OK || sa.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::write_unaligned(sa.add(4) as *mut u32, elem_sz);
    // Windows stores rgsabound in reverse order (dim 1 last, dim `dims` at index 0).
    for i in 0..dims as usize {
        let src_b = bounds.add(i * 8);
        let dst_b = sa.add(24 + (dims as usize - 1 - i) * 8);
        std::ptr::copy_nonoverlapping(src_b, dst_b, 8);
    }
    if SafeArrayAllocData(sa) != crate::types::S_OK {
        let _ = SafeArrayDestroyDescriptor(sa);
        return std::ptr::null_mut();
    }
    sa
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCreate`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCreate(vt: u16, dims: u32, bounds: *const u8) -> *mut u8 {
    if vt == VT_RECORD {
        return std::ptr::null_mut();
    }
    safearray_create_internal(vt, dims, bounds, 0)
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCreateEx`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCreateEx(
    vt: u16,
    dims: u32,
    bounds: *const u8,
    pv_extra: *mut c_void,
) -> *mut u8 {
    let mut override_sz = 0u32;
    if vt == VT_RECORD {
        if pv_extra.is_null() {
            return std::ptr::null_mut();
        }
        let hr = crate::com::com_call_slot(
            pv_extra,
            IRECORDINFO_GET_SIZE,
            &mut override_sz as *mut u32 as u64,
            0,
            0,
        );
        if hr < 0 || override_sz == 0 {
            return std::ptr::null_mut();
        }
    }
    let psa = safearray_create_internal(vt, dims, bounds, override_sz);
    if psa.is_null() {
        return std::ptr::null_mut();
    }
    if !pv_extra.is_null() {
        match vt {
            VT_RECORD => {
                let _ = SafeArraySetRecordInfo(psa, pv_extra);
            }
            VT_UNKNOWN | VT_DISPATCH => {
                let _ = SafeArraySetIID(psa, pv_extra as *const u8);
            }
            _ => {}
        }
    }
    psa
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCreateVector`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCreateVector(vt: u16, lbound: i32, count: u32) -> *mut u8 {
    if vt == VT_RECORD {
        return std::ptr::null_mut();
    }
    let mut bound = [0u8; 8];
    bound[0..4].copy_from_slice(&count.to_le_bytes());
    bound[4..8].copy_from_slice(&lbound.to_le_bytes());
    let psa = safearray_create_internal(vt, 1, bound.as_ptr(), 0);
    if !psa.is_null() {
        let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
        std::ptr::write_unaligned(psa.add(2) as *mut u16, features | FADF_CREATEVECTOR);
    }
    psa
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCreateVectorEx`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCreateVectorEx(
    vt: u16,
    lbound: i32,
    count: u32,
    pv_extra: *mut c_void,
) -> *mut u8 {
    let mut bound = [0u8; 8];
    bound[0..4].copy_from_slice(&count.to_le_bytes());
    bound[4..8].copy_from_slice(&lbound.to_le_bytes());
    let psa = SafeArrayCreateEx(vt, 1, bound.as_ptr(), pv_extra);
    if !psa.is_null() {
        let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
        std::ptr::write_unaligned(psa.add(2) as *mut u16, features | FADF_CREATEVECTOR);
    }
    psa
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayDestroy`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayDestroy(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::S_OK;
    }
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    if locks > 0 {
        return DISP_E_ARRAYISLOCKED;
    }
    let hr = SafeArrayDestroyData(psa);
    if hr != crate::types::S_OK {
        return hr;
    }
    SafeArrayDestroyDescriptor(psa)
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayRedim`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayRedim(psa: *mut u8, psabound: *const u8) -> i32 {
    if psa.is_null() || psabound.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let dims = std::ptr::read_unaligned(psa as *const u16) as usize;
    if dims == 0 {
        return crate::types::E_INVALIDARG;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    if (features & FADF_FIXEDSIZE) != 0 || locks > 0 {
        return DISP_E_ARRAYISLOCKED;
    }
    let hr = SafeArrayLock(psa);
    if hr != crate::types::S_OK {
        return hr;
    }
    let new_cnt = std::ptr::read_unaligned(psabound as *const u32);
    let new_lb = std::ptr::read_unaligned(psabound.add(4) as *const i32);
    let old_cnt = std::ptr::read_unaligned(psa.add(24) as *const u32);
    // `rgsabound[0]` is always the rightmost (last) dimension.
    std::ptr::write_unaligned(psa.add(28) as *mut i32, new_lb);

    if new_cnt != old_cnt {
        // Compute product of all other dimensions (`1..dims`).
        let mut inner_stride: usize = 1;
        for i in 1..dims {
            let c = std::ptr::read_unaligned(psa.add(24 + i * 8) as *const u32) as usize;
            inner_stride = inner_stride.saturating_mul(c);
        }
        let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32) as usize;
        let old_total = inner_stride.saturating_mul(old_cnt as usize);
        let new_total = match inner_stride.checked_mul(new_cnt as usize) {
            Some(t) => t,
            None => {
                let _ = SafeArrayUnlock(psa);
                return E_OUTOFMEMORY;
            }
        };

        if new_cnt < old_cnt {
            let _ = safearray_destroy_cells(psa, new_total);
            if new_total == 0 {
                let old_data = std::ptr::read_unaligned(psa.add(16) as *const *mut c_void);
                if !old_data.is_null() && crate::heap::is_ours(old_data) {
                    crate::heap::free(old_data);
                }
                std::ptr::write_unaligned(psa.add(16) as *mut *mut c_void, std::ptr::null_mut());
            }
        } else {
            let Some(new_bytes) = new_total.checked_mul(elem_sz) else {
                let _ = SafeArrayUnlock(psa);
                return E_OUTOFMEMORY;
            };
            let new_data = if new_bytes > 0 {
                let p = crate::heap::alloc(new_bytes, true) as *mut u8;
                if p.is_null() {
                    let _ = SafeArrayUnlock(psa);
                    return E_OUTOFMEMORY;
                }
                let old_data = std::ptr::read_unaligned(psa.add(16) as *const *mut u8);
                let old_bytes = old_total.saturating_mul(elem_sz);
                if !old_data.is_null() && old_bytes > 0 {
                    std::ptr::copy_nonoverlapping(old_data, p, old_bytes);
                }
                if !old_data.is_null() && crate::heap::is_ours(old_data as *mut c_void) {
                    crate::heap::free(old_data as *mut c_void);
                }
                p as *mut c_void
            } else {
                std::ptr::null_mut()
            };
            std::ptr::write_unaligned(psa.add(16) as *mut *mut c_void, new_data);
            let cur_feat = std::ptr::read_unaligned(psa.add(2) as *const u16);
            std::ptr::write_unaligned(psa.add(2) as *mut u16, cur_feat & !FADF_DATADELETED);
        }
        std::ptr::write_unaligned(psa.add(24) as *mut u32, new_cnt);
    }

    let _ = SafeArrayUnlock(psa);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayGetVartype`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayGetVartype(psa: *const u8, pvt: *mut u16) -> i32 {
    if psa.is_null() || pvt.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_RECORD) != 0 {
        std::ptr::write_unaligned(pvt, VT_RECORD);
    } else if (features & (FADF_HAVEIID | FADF_DISPATCH)) == (FADF_HAVEIID | FADF_DISPATCH) {
        std::ptr::write_unaligned(pvt, VT_DISPATCH);
    } else if (features & FADF_HAVEIID) != 0 {
        std::ptr::write_unaligned(pvt, VT_UNKNOWN);
    } else if (features & FADF_HAVEVARTYPE) != 0 {
        std::ptr::write_unaligned(pvt, safearray_get_hidden_u32(psa) as u16);
    } else {
        return crate::types::E_INVALIDARG;
    }
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArraySetIID`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArraySetIID(psa: *mut u8, guid: *const u8) -> i32 {
    if psa.is_null() || guid.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_HAVEIID) == 0 {
        return crate::types::E_INVALIDARG;
    }
    let mut bytes = [0u8; 16];
    std::ptr::copy_nonoverlapping(guid, bytes.as_mut_ptr(), 16);
    safearray_set_hidden_guid(psa, &bytes);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayGetIID`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayGetIID(psa: *const u8, pguid: *mut u8) -> i32 {
    if psa.is_null() || pguid.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_HAVEIID) == 0 {
        return crate::types::E_INVALIDARG;
    }
    let bytes = safearray_get_hidden_guid(psa);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pguid, 16);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArraySetRecordInfo`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArraySetRecordInfo(
    psa: *mut u8,
    rec_info: *mut c_void,
) -> i32 {
    if psa.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_RECORD) == 0 {
        return crate::types::E_INVALIDARG;
    }
    let old = safearray_get_hidden_rec_info(psa);
    if !rec_info.is_null() {
        crate::com::com_call_add_ref(rec_info);
    }
    safearray_set_hidden_rec_info(psa, rec_info);
    if !old.is_null() {
        crate::com::com_call_release(old);
    }
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayGetRecordInfo`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayGetRecordInfo(
    psa: *const u8,
    prec_info: *mut *mut c_void,
) -> i32 {
    if psa.is_null() || prec_info.is_null() {
        return crate::types::E_INVALIDARG;
    }
    std::ptr::write_unaligned(prec_info, std::ptr::null_mut());
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_RECORD) == 0 {
        return crate::types::E_INVALIDARG;
    }
    let cur = safearray_get_hidden_rec_info(psa);
    if !cur.is_null() {
        crate::com::com_call_add_ref(cur);
    }
    std::ptr::write_unaligned(prec_info, cur);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayGetElemsize(psa: *const u8) -> u32 {
    if psa.is_null() {
        0
    } else {
        std::ptr::read_unaligned(psa.add(4) as *const u32)
    }
}

pub unsafe extern "win64" fn SafeArrayGetLBound(psa: *const u8, dim: u32, out: *mut i32) -> i32 {
    if psa.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let dims = std::ptr::read_unaligned(psa as *const u16) as u32;
    if dim == 0 || dim > dims {
        return DISP_E_BADINDEX;
    }
    let idx = (dims - dim) as usize;
    let lb = std::ptr::read_unaligned(psa.add(24 + idx * 8 + 4) as *const i32);
    std::ptr::write_unaligned(out, lb);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayGetUBound(psa: *const u8, dim: u32, out: *mut i32) -> i32 {
    if psa.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let dims = std::ptr::read_unaligned(psa as *const u16) as u32;
    if dim == 0 || dim > dims {
        return DISP_E_BADINDEX;
    }
    let idx = (dims - dim) as usize;
    let cnt = std::ptr::read_unaligned(psa.add(24 + idx * 8) as *const u32) as i32;
    let lb = std::ptr::read_unaligned(psa.add(24 + idx * 8 + 4) as *const i32);
    std::ptr::write_unaligned(out, lb.wrapping_add(cnt).wrapping_sub(1));
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayLock(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    std::ptr::write_unaligned(psa.add(8) as *mut u32, locks.saturating_add(1));
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayUnlock(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    if locks == 0 {
        return E_UNEXPECTED;
    }
    std::ptr::write_unaligned(psa.add(8) as *mut u32, locks - 1);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayAccessData(psa: *mut u8, out: *mut *mut c_void) -> i32 {
    if psa.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let _ = SafeArrayLock(psa);
    let data = std::ptr::read_unaligned(psa.add(16) as *const *mut c_void);
    std::ptr::write_unaligned(out, data);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayUnaccessData(psa: *mut u8) -> i32 {
    SafeArrayUnlock(psa)
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayPtrOfIndex`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayPtrOfIndex(
    psa: *mut u8,
    indices: *const i32,
    out: *mut *mut c_void,
) -> i32 {
    if psa.is_null() || indices.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let dims = std::ptr::read_unaligned(psa as *const u16) as usize;
    let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32) as usize;
    let data = std::ptr::read_unaligned(psa.add(16) as *const *mut u8);
    if dims == 0 || data.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let mut flat: usize = 0;
    let mut stride: usize = 1;
    for d in 0..dims {
        let b_idx = dims - 1 - d;
        let cnt = std::ptr::read_unaligned(psa.add(24 + b_idx * 8) as *const u32) as i64;
        let lb = std::ptr::read_unaligned(psa.add(24 + b_idx * 8 + 4) as *const i32) as i64;
        let idx = std::ptr::read_unaligned(indices.add(d)) as i64;
        let off = idx - lb;
        if off < 0 || off >= cnt {
            return DISP_E_BADINDEX;
        }
        flat = flat.saturating_add((off as usize).saturating_mul(stride));
        stride = stride.saturating_mul(cnt as usize);
    }
    std::ptr::write_unaligned(out, data.add(flat.saturating_mul(elem_sz)) as *mut c_void);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayGetElement(
    psa: *mut u8,
    indices: *const i32,
    out: *mut c_void,
) -> i32 {
    if psa.is_null() || indices.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let _ = SafeArrayLock(psa);
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let hr = SafeArrayPtrOfIndex(psa, indices, &mut ptr);
    if hr != crate::types::S_OK {
        let _ = SafeArrayUnlock(psa);
        return hr;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let sz = SafeArrayGetElemsize(psa) as usize;
    let res = if (features & FADF_BSTR) != 0 && sz == std::mem::size_of::<*mut u16>() {
        let src_bstr = std::ptr::read_unaligned(ptr as *const *const u16);
        match copy_bstr(src_bstr) {
            Ok(dup) => {
                std::ptr::write_unaligned(out as *mut *mut u16, dup);
                crate::types::S_OK
            }
            Err(e) => e,
        }
    } else if (features & (FADF_UNKNOWN | FADF_DISPATCH)) != 0
        && sz == std::mem::size_of::<*mut c_void>()
    {
        let obj = std::ptr::read_unaligned(ptr as *const *mut c_void);
        if !obj.is_null() {
            crate::com::com_call_add_ref(obj);
        }
        std::ptr::write_unaligned(out as *mut *mut c_void, obj);
        crate::types::S_OK
    } else if (features & FADF_VARIANT) != 0 && sz == 24 {
        let mut tmp = [0u8; 24];
        let copy_hr = variant_copy_into_buf(&mut tmp, ptr as *const u8);
        if copy_hr != crate::types::S_OK {
            copy_hr
        } else {
            std::ptr::copy_nonoverlapping(tmp.as_ptr(), out as *mut u8, 24);
            crate::types::S_OK
        }
    } else if (features & FADF_RECORD) != 0 {
        let rec_info = safearray_get_hidden_rec_info(psa);
        if !rec_info.is_null() {
            crate::com::com_call_slot(
                rec_info,
                IRECORDINFO_RECORD_COPY,
                ptr as u64,
                out as u64,
                0,
            )
        } else {
            std::ptr::copy_nonoverlapping(ptr as *const u8, out as *mut u8, sz);
            crate::types::S_OK
        }
    } else {
        std::ptr::copy_nonoverlapping(ptr as *const u8, out as *mut u8, sz);
        crate::types::S_OK
    };
    let _ = SafeArrayUnlock(psa);
    res
}

pub unsafe extern "win64" fn SafeArrayPutElement(
    psa: *mut u8,
    indices: *const i32,
    val: *const c_void,
) -> i32 {
    if psa.is_null() || indices.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let _ = SafeArrayLock(psa);
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let hr = SafeArrayPtrOfIndex(psa, indices, &mut ptr);
    if hr != crate::types::S_OK {
        let _ = SafeArrayUnlock(psa);
        return hr;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let sz = SafeArrayGetElemsize(psa) as usize;
    // Per Windows SafeArrayPutElement ABI, `val` is the BSTR or COM interface pointer itself
    // (and may be NULL) for VT_BSTR / VT_UNKNOWN / VT_DISPATCH, and a pointer to the value
    // for all other types (including VT_VARIANT, VT_RECORD, and scalars).
    let res = if (features & FADF_BSTR) != 0 && sz == std::mem::size_of::<*mut u16>() {
        match copy_bstr(val as *const u16) {
            Ok(dup) => {
                let old = std::ptr::read_unaligned(ptr as *const *mut u16);
                std::ptr::write_unaligned(ptr as *mut *mut u16, dup);
                if !old.is_null() {
                    SysFreeString(old);
                }
                crate::types::S_OK
            }
            Err(e) => e,
        }
    } else if (features & (FADF_UNKNOWN | FADF_DISPATCH)) != 0
        && sz == std::mem::size_of::<*mut c_void>()
    {
        let new_obj = val as *mut c_void;
        if !new_obj.is_null() {
            crate::com::com_call_add_ref(new_obj);
        }
        let old = std::ptr::read_unaligned(ptr as *const *mut c_void);
        std::ptr::write_unaligned(ptr as *mut *mut c_void, new_obj);
        if !old.is_null() {
            crate::com::com_call_release(old);
        }
        crate::types::S_OK
    } else if (features & FADF_VARIANT) != 0 && sz == 24 {
        if val.is_null() {
            crate::types::E_INVALIDARG
        } else {
            VariantCopy(ptr as *mut u8, val as *const u8)
        }
    } else if (features & FADF_RECORD) != 0 {
        if val.is_null() {
            crate::types::E_INVALIDARG
        } else {
            let rec_info = safearray_get_hidden_rec_info(psa);
            if !rec_info.is_null() {
                crate::com::com_call_slot(
                    rec_info,
                    IRECORDINFO_RECORD_COPY,
                    val as u64,
                    ptr as u64,
                    0,
                )
            } else {
                std::ptr::copy_nonoverlapping(val as *const u8, ptr as *mut u8, sz);
                crate::types::S_OK
            }
        }
    } else if val.is_null() {
        crate::types::E_INVALIDARG
    } else {
        std::ptr::copy_nonoverlapping(val as *const u8, ptr as *mut u8, sz);
        crate::types::S_OK
    };
    let _ = SafeArrayUnlock(psa);
    res
}

unsafe fn safearray_copy_data_inner(src: *const u8, dst: *mut u8) -> i32 {
    let features = std::ptr::read_unaligned(src.add(2) as *const u16);
    let elem_sz = std::ptr::read_unaligned(src.add(4) as *const u32) as usize;
    let total = safearray_total_elems(src).unwrap_or(0);
    let src_data = std::ptr::read_unaligned(src.add(16) as *const *const u8);
    let dst_data = std::ptr::read_unaligned(dst.add(16) as *const *mut u8);

    if total > 0 && !src_data.is_null() && !dst_data.is_null() {
        if (features & FADF_BSTR) != 0 && elem_sz == std::mem::size_of::<*mut u16>() {
            for i in 0..total {
                let s = std::ptr::read_unaligned(src_data.add(i * elem_sz) as *const *const u16);
                let cloned = match copy_bstr(s) {
                    Ok(c) => c,
                    Err(hr) => return hr,
                };
                let slot = dst_data.add(i * elem_sz) as *mut *mut u16;
                let old = std::ptr::read_unaligned(slot);
                std::ptr::write_unaligned(slot, cloned);
                if !old.is_null() {
                    SysFreeString(old);
                }
            }
        } else if (features & (FADF_UNKNOWN | FADF_DISPATCH)) != 0
            && elem_sz == std::mem::size_of::<*mut c_void>()
        {
            for i in 0..total {
                let obj = std::ptr::read_unaligned(src_data.add(i * elem_sz) as *const *mut c_void);
                if !obj.is_null() {
                    crate::com::com_call_add_ref(obj);
                }
                let slot = dst_data.add(i * elem_sz) as *mut *mut c_void;
                let old = std::ptr::read_unaligned(slot);
                std::ptr::write_unaligned(slot, obj);
                if !old.is_null() {
                    crate::com::com_call_release(old);
                }
            }
        } else if (features & FADF_VARIANT) != 0 && elem_sz == 24 {
            for i in 0..total {
                let hr = VariantCopy(dst_data.add(i * 24), src_data.add(i * 24));
                if hr != crate::types::S_OK {
                    return hr;
                }
            }
        } else if (features & FADF_RECORD) != 0 {
            let rec_info = safearray_get_hidden_rec_info(src);
            if !rec_info.is_null() {
                for i in 0..total {
                    let hr = crate::com::com_call_slot(
                        rec_info,
                        IRECORDINFO_RECORD_COPY,
                        src_data.add(i * elem_sz) as u64,
                        dst_data.add(i * elem_sz) as u64,
                        0,
                    );
                    if hr < 0 {
                        return hr;
                    }
                }
                let _ = SafeArraySetRecordInfo(dst, rec_info);
            } else {
                std::ptr::copy_nonoverlapping(src_data, dst_data, total.saturating_mul(elem_sz));
            }
        } else {
            std::ptr::copy_nonoverlapping(src_data, dst_data, total.saturating_mul(elem_sz));
        }
    }

    if (features & FADF_HAVEIID) != 0 {
        let g = safearray_get_hidden_guid(src);
        let dst_feat = std::ptr::read_unaligned(dst.add(2) as *const u16);
        if (dst_feat & FADF_HAVEIID) != 0 {
            safearray_set_hidden_guid(dst, &g);
        }
    } else if (features & FADF_HAVEVARTYPE) != 0 {
        let dst_feat = std::ptr::read_unaligned(dst.add(2) as *const u16);
        if (dst_feat & FADF_HAVEVARTYPE) != 0 {
            safearray_set_hidden_u32(dst, safearray_get_hidden_u32(src));
        }
    }
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCopyData`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCopyData(psa_src: *const u8, psa_dst: *mut u8) -> i32 {
    if psa_src.is_null() || psa_dst.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let dims_src = std::ptr::read_unaligned(psa_src as *const u16);
    let dims_dst = std::ptr::read_unaligned(psa_dst as *const u16);
    let sz_src = std::ptr::read_unaligned(psa_src.add(4) as *const u32);
    let sz_dst = std::ptr::read_unaligned(psa_dst.add(4) as *const u32);
    if dims_src != dims_dst || sz_src != sz_dst {
        return crate::types::E_INVALIDARG;
    }
    for d in 0..dims_src as usize {
        let c1 = std::ptr::read_unaligned(psa_src.add(24 + d * 8) as *const u32);
        let c2 = std::ptr::read_unaligned(psa_dst.add(24 + d * 8) as *const u32);
        if c1 != c2 {
            return crate::types::E_INVALIDARG;
        }
    }
    safearray_copy_data_inner(psa_src, psa_dst)
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCopy`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCopy(psa: *const u8, out: *mut *mut u8) -> i32 {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if psa.is_null() {
        return crate::types::S_OK;
    }
    let dims = std::ptr::read_unaligned(psa as *const u16) as u32;
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32);
    let mut dup: *mut u8 = std::ptr::null_mut();
    let hr = SafeArrayAllocDescriptor(dims, &mut dup);
    if hr != crate::types::S_OK || dup.is_null() {
        return hr;
    }
    std::ptr::write_unaligned(dup.add(2) as *mut u16, features & !IGNORED_COPY_FEATURES);
    std::ptr::write_unaligned(dup.add(4) as *mut u32, elem_sz);
    std::ptr::copy_nonoverlapping(psa.add(24), dup.add(24), (dims as usize) * 8);

    if (features & FADF_RECORD) != 0 {
        let rec_info = safearray_get_hidden_rec_info(psa);
        if !rec_info.is_null() {
            let _ = SafeArraySetRecordInfo(dup, rec_info);
        }
    } else if (features & FADF_HAVEIID) != 0 {
        safearray_set_hidden_guid(dup, &safearray_get_hidden_guid(psa));
    } else if (features & FADF_HAVEVARTYPE) != 0 {
        safearray_set_hidden_u32(dup, safearray_get_hidden_u32(psa));
    }

    let hr_alloc = SafeArrayAllocData(dup);
    if hr_alloc != crate::types::S_OK {
        let _ = SafeArrayDestroyDescriptor(dup);
        return hr_alloc;
    }
    let hr_copy = safearray_copy_data_inner(psa, dup);
    if hr_copy != crate::types::S_OK {
        let _ = SafeArrayDestroy(dup);
        return hr_copy;
    }
    std::ptr::write_unaligned(out, dup);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`VectorFromBstr`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn VectorFromBstr(bstr: *const u16, ppsa: *mut *mut u8) -> i32 {
    if ppsa.is_null() {
        return crate::types::E_INVALIDARG;
    }
    std::ptr::write_unaligned(ppsa, std::ptr::null_mut());
    let byte_len = SysStringByteLen(bstr as *mut u16);
    let psa = SafeArrayCreateVector(VT_UI1, 0, byte_len);
    if psa.is_null() {
        return E_OUTOFMEMORY;
    }
    if byte_len > 0 && !bstr.is_null() {
        let dst = std::ptr::read_unaligned(psa.add(16) as *const *mut u8);
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(bstr as *const u8, dst, byte_len as usize);
        }
    }
    std::ptr::write_unaligned(ppsa, psa);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`BstrFromVector`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn BstrFromVector(psa: *const u8, pbstr: *mut *mut u16) -> i32 {
    if psa.is_null() || pbstr.is_null() {
        return crate::types::E_INVALIDARG;
    }
    std::ptr::write_unaligned(pbstr, std::ptr::null_mut());
    let dims = std::ptr::read_unaligned(psa as *const u16);
    let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32);
    if dims != 1 || elem_sz != 1 {
        return crate::types::E_INVALIDARG;
    }
    let cnt = std::ptr::read_unaligned(psa.add(24) as *const u32);
    let data = std::ptr::read_unaligned(psa.add(16) as *const *const u8);
    let bstr = SysAllocStringByteLen(if cnt > 0 { data } else { std::ptr::null() }, cnt);
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pbstr, bstr);
    crate::types::S_OK
}

const OLE_EPOCH_CIVIL_DAYS: i64 = -25_569; // 1899-12-30 relative to 1970-01-01
const OLE_MIN_DAY: i64 = -657_434; // 0100-01-01
const OLE_MAX_DAY: i64 = 2_958_465; // 9999-12-31

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Proleptic Gregorian civil date -> days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Days since 1970-01-01 -> proleptic Gregorian `(year, month, day)`.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32)
}

pub unsafe extern "win64" fn SystemTimeToVariantTime(st: *const u16, out: *mut f64) -> i32 {
    if st.is_null() || out.is_null() {
        return 0;
    }
    let raw_year = std::ptr::read_unaligned(st.add(0)) as i64;
    let month = std::ptr::read_unaligned(st.add(1)) as u32;
    let day = std::ptr::read_unaligned(st.add(3)) as u32;
    let hour = std::ptr::read_unaligned(st.add(4)) as u32;
    let minute = std::ptr::read_unaligned(st.add(5)) as u32;
    let second = std::ptr::read_unaligned(st.add(6)) as u32;

    if raw_year > 9999 || !(1..=12).contains(&month) || hour >= 24 || minute >= 60 || second >= 60 {
        return 0;
    }
    // Windows 10 1903+ Y2K two-digit year window: 0..=49 -> 2000..=2049, 50..=99 -> 1950..=1999.
    let year = if raw_year <= 49 {
        2000 + raw_year
    } else if raw_year < 100 {
        1900 + raw_year
    } else {
        raw_year
    };
    let max_day = days_in_month(year, month);
    if day > max_day {
        return 0;
    }
    // Day == 0 rolls back one calendar day from the 1st of the month.
    let civil_days = if day == 0 {
        days_from_civil(year, month, 1) - 1
    } else {
        days_from_civil(year, month, day)
    };
    let day_offset = civil_days - OLE_EPOCH_CIVIL_DAYS;
    if !(OLE_MIN_DAY..=OLE_MAX_DAY).contains(&day_offset) {
        return 0;
    }
    let frac = (hour * 3600 + minute * 60 + second) as f64 / 86_400.0;
    let vt = if day_offset >= 0 {
        day_offset as f64 + frac
    } else {
        day_offset as f64 - frac
    };
    std::ptr::write_unaligned(out, vt);
    1
}

crate::win64_bridge!(fn variant_time_to_system_time_impl(f64, *mut u16) -> i32);

/// Bridged via `EXTRA_EXPORTS` + `win64_bridge!` so ARM64 reads `vt` from Win64 XMM0
/// and `st` from Win64 RDX.
pub(crate) unsafe extern "win64" fn variant_time_to_system_time_impl(vt: f64, st: *mut u16) -> i32 {
    if st.is_null() || !vt.is_finite() {
        return 0;
    }
    let mut day_offset = vt.trunc() as i64;
    if !(OLE_MIN_DAY..=OLE_MAX_DAY).contains(&day_offset) {
        return 0;
    }
    let frac = (vt - vt.trunc()).abs();
    // Round at millisecond precision so IEEE-754 noise does not under-count exact seconds
    // while sub-second fractions like .999999 stay on 23:59:59.
    let total_ms = (frac * 86_400_000.0 + 0.5).floor() as i64;
    let mut total_secs = total_ms / 1000;
    if total_secs >= 86_400 {
        total_secs -= 86_400;
        day_offset += 1;
        if day_offset > OLE_MAX_DAY {
            return 0;
        }
    }
    let civil_days = day_offset + OLE_EPOCH_CIVIL_DAYS;
    let (year, month, day) = civil_from_days(civil_days);
    let dow = (civil_days + 4).rem_euclid(7) as u16;
    let hour = (total_secs / 3600) as u16;
    let minute = ((total_secs % 3600) / 60) as u16;
    let second = (total_secs % 60) as u16;

    std::ptr::write_unaligned(st.add(0), year as u16);
    std::ptr::write_unaligned(st.add(1), month as u16);
    std::ptr::write_unaligned(st.add(2), dow);
    std::ptr::write_unaligned(st.add(3), day as u16);
    std::ptr::write_unaligned(st.add(4), hour);
    std::ptr::write_unaligned(st.add(5), minute);
    std::ptr::write_unaligned(st.add(6), second);
    std::ptr::write_unaligned(st.add(7), 0u16);
    1
}


// Both VariantChangeTypeEx and the low-level Var*From* entry points use these
// conversions. The caller handles VT_DECIMAL separately for VARIANT because
// DECIMAL overlays the type tag instead of starting at offset eight.
unsafe fn read_decimal(src: *const u8) -> Result<DecVal, i32> {
    if src.is_null() {
        return Err(crate::types::E_INVALIDARG);
    }
    DecVal::read_from_variant(src)
}

unsafe fn write_scalar(v: &CoercedVal, vt: u16, out: *mut u8) -> Result<(), i32> {
    macro_rules! integer {
        ($ty:ty, $conversion:ident) => {{
            // VARIANT_BOOL is a signed WORD and is cast directly, including
            // the noncanonical values applications sometimes pass.
            let n = match v {
                CoercedVal::Bool(b) => *b as $ty,
                _ => <$ty>::try_from($conversion(v)?).map_err(|_| DISP_E_OVERFLOW)?,
            };
            out.cast::<$ty>().write_unaligned(n);
        }};
    }
    match vt {
        VT_I1 => integer!(i8, coerced_to_i64),
        VT_UI1 => integer!(u8, coerced_to_u64),
        VT_I2 => integer!(i16, coerced_to_i64),
        VT_UI2 => integer!(u16, coerced_to_u64),
        VT_I4 | VT_INT => integer!(i32, coerced_to_i64),
        VT_UI4 | VT_UINT => integer!(u32, coerced_to_u64),
        VT_I8 => {
            let n = match v {
                // Wine's VarI8FromCy follows the Windows quirk for negatives,
                // even exact negative multiples of 10,000.
                CoercedVal::Cy(c) if *c < 0 => c / 10_000 - 1,
                CoercedVal::Float(f, _) | CoercedVal::Date(f)
                    if !(-4611686018427387904.0..4611686018427387904.0).contains(f) =>
                {
                    return Err(DISP_E_OVERFLOW);
                }
                _ => coerced_to_i64(v)?,
            };
            out.cast::<i64>().write_unaligned(n);
        }
        VT_UI8 => out.cast::<u64>().write_unaligned(coerced_to_u64(v)?),
        VT_R4 => {
            let n = match v {
                // Avoid rounding 64-bit integers twice through a double.
                CoercedVal::I64(n) => *n as f32,
                CoercedVal::U64(n) => *n as f32,
                _ => {
                    let f = coerced_to_f64(v)?;
                    if f.abs() > f32::MAX as f64 {
                        return Err(DISP_E_OVERFLOW);
                    }
                    f as f32
                }
            };
            out.cast::<f32>().write_unaligned(n);
        }
        VT_R8 => out.cast::<f64>().write_unaligned(coerced_to_f64(v)?),
        VT_CY => out.cast::<i64>().write_unaligned(coerced_to_cy(v)?),
        VT_DATE => {
            let date = match v {
                CoercedVal::Cy(_) | CoercedVal::Dec(_) => coerced_to_f64(v)?,
                _ => coerced_to_date(v)?,
            };
            out.cast::<f64>().write_unaligned(date);
        }
        VT_BOOL => out.cast::<i16>().write_unaligned(if coerced_to_bool(v)? { -1 } else { 0 }),
        VT_DECIMAL => {
            // Standalone DECIMALs have only 16 bytes. Leave wReserved alone.
            let decimal = coerced_to_decimal(v)?;
            out.add(2).write(decimal.scale);
            out.add(3).write(if decimal.neg { 0x80 } else { 0 });
            out.add(4).cast::<u32>().write_unaligned((decimal.mantissa >> 64) as u32);
            out.add(8).cast::<u64>().write_unaligned(decimal.mantissa as u64);
        }
        _ => return Err(DISP_E_TYPEMISMATCH),
    }
    Ok(())
}

// Each row names the destination VARTYPE and the actual pointee type from
// oleauto.h. Keep mixed float/integer signatures out of the plain export table.
macro_rules! scalar_exports {
    // win64-abi rewrites literal function signatures before macro expansion.
    // For macro-generated entries take the raw register on ARM explicitly.
    // An x86 guest may leave every bit above the source width unspecified.
    (narrow, $arg:ident: $source:ty => $value:expr; $($name:ident => $vt:ident, $target:ty;)+) => {
        #[cfg(target_arch = "aarch64")]
        scalar_exports!(plain, $arg: u32 => {
            let $arg = $arg as $source;
            $value
        }; $($name => $vt, $target;)+);
        #[cfg(not(target_arch = "aarch64"))]
        scalar_exports!(plain, $arg: $source => $value; $($name => $vt, $target;)+);
    };
    (bridged, $arg:ident: $source:ty => $value:expr; $($name:ident => $vt:ident, $target:ty;)+) => {
        scalar_exports!(plain, $arg: $source => $value; $($name => $vt, $target;)+);
        $(crate::win64_bridge!(fn $name($source, *mut $target) -> i32);)+
    };
    (plain, $arg:ident: $source:ty => $value:expr; $($name:ident => $vt:ident, $target:ty;)+) => {
        $(pub unsafe extern "win64" fn $name($arg: $source, out: *mut $target) -> i32 {
            if out.is_null() {
                return crate::types::E_INVALIDARG;
            }
            match write_scalar(&$value, $vt, out.cast()) {
                Ok(()) => crate::types::S_OK,
                Err(hr) => hr,
            }
        })+
    };
}

// @exports VarUI1FromI1 VarI2FromI1 VarUI2FromI1 VarI4FromI1 VarUI4FromI1 VarI8FromI1
// @exports VarUI8FromI1 VarBoolFromI1 VarCyFromI1 VarDateFromI1 VarR4FromI1 VarR8FromI1
// @exports VarDecFromI1
scalar_exports!(narrow, value: i8 => CoercedVal::I64(value.into());
    VarUI1FromI1 => VT_UI1, u8;
    VarI2FromI1 => VT_I2, i16;
    VarUI2FromI1 => VT_UI2, u16;
    VarI4FromI1 => VT_I4, i32;
    VarUI4FromI1 => VT_UI4, u32;
    VarI8FromI1 => VT_I8, i64;
    VarUI8FromI1 => VT_UI8, u64;
    VarBoolFromI1 => VT_BOOL, i16;
    VarCyFromI1 => VT_CY, i64;
    VarDateFromI1 => VT_DATE, f64;
    VarR4FromI1 => VT_R4, f32;
    VarR8FromI1 => VT_R8, f64;
    VarDecFromI1 => VT_DECIMAL, u8;
);

// @exports VarI1FromUI1 VarI2FromUI1 VarUI2FromUI1 VarI4FromUI1 VarUI4FromUI1 VarI8FromUI1
// @exports VarUI8FromUI1 VarBoolFromUI1 VarCyFromUI1 VarDateFromUI1 VarR4FromUI1 VarR8FromUI1
// @exports VarDecFromUI1
scalar_exports!(narrow, value: u8 => CoercedVal::U64(value.into());
    VarI1FromUI1 => VT_I1, i8;
    VarI2FromUI1 => VT_I2, i16;
    VarUI2FromUI1 => VT_UI2, u16;
    VarI4FromUI1 => VT_I4, i32;
    VarUI4FromUI1 => VT_UI4, u32;
    VarI8FromUI1 => VT_I8, i64;
    VarUI8FromUI1 => VT_UI8, u64;
    VarBoolFromUI1 => VT_BOOL, i16;
    VarCyFromUI1 => VT_CY, i64;
    VarDateFromUI1 => VT_DATE, f64;
    VarR4FromUI1 => VT_R4, f32;
    VarR8FromUI1 => VT_R8, f64;
    VarDecFromUI1 => VT_DECIMAL, u8;
);

// @exports VarI1FromI2 VarUI1FromI2 VarUI2FromI2 VarI4FromI2 VarUI4FromI2 VarI8FromI2
// @exports VarUI8FromI2 VarBoolFromI2 VarCyFromI2 VarDateFromI2 VarR4FromI2 VarR8FromI2
// @exports VarDecFromI2
scalar_exports!(narrow, value: i16 => CoercedVal::I64(value.into());
    VarI1FromI2 => VT_I1, i8;
    VarUI1FromI2 => VT_UI1, u8;
    VarUI2FromI2 => VT_UI2, u16;
    VarI4FromI2 => VT_I4, i32;
    VarUI4FromI2 => VT_UI4, u32;
    VarI8FromI2 => VT_I8, i64;
    VarUI8FromI2 => VT_UI8, u64;
    VarBoolFromI2 => VT_BOOL, i16;
    VarCyFromI2 => VT_CY, i64;
    VarDateFromI2 => VT_DATE, f64;
    VarR4FromI2 => VT_R4, f32;
    VarR8FromI2 => VT_R8, f64;
    VarDecFromI2 => VT_DECIMAL, u8;
);

// @exports VarI1FromUI2 VarUI1FromUI2 VarI2FromUI2 VarI4FromUI2 VarUI4FromUI2 VarI8FromUI2
// @exports VarUI8FromUI2 VarBoolFromUI2 VarCyFromUI2 VarDateFromUI2 VarR4FromUI2 VarR8FromUI2
// @exports VarDecFromUI2
scalar_exports!(narrow, value: u16 => CoercedVal::U64(value.into());
    VarI1FromUI2 => VT_I1, i8;
    VarUI1FromUI2 => VT_UI1, u8;
    VarI2FromUI2 => VT_I2, i16;
    VarI4FromUI2 => VT_I4, i32;
    VarUI4FromUI2 => VT_UI4, u32;
    VarI8FromUI2 => VT_I8, i64;
    VarUI8FromUI2 => VT_UI8, u64;
    VarBoolFromUI2 => VT_BOOL, i16;
    VarCyFromUI2 => VT_CY, i64;
    VarDateFromUI2 => VT_DATE, f64;
    VarR4FromUI2 => VT_R4, f32;
    VarR8FromUI2 => VT_R8, f64;
    VarDecFromUI2 => VT_DECIMAL, u8;
);

// @exports VarI1FromI4 VarUI1FromI4 VarI2FromI4 VarUI2FromI4 VarUI4FromI4 VarBoolFromI4
// @exports VarCyFromI4 VarDateFromI4 VarR4FromI4 VarR8FromI4 VarDecFromI4
scalar_exports!(plain, value: i32 => CoercedVal::I64(value.into());
    VarI1FromI4 => VT_I1, i8;
    VarUI1FromI4 => VT_UI1, u8;
    VarI2FromI4 => VT_I2, i16;
    VarUI2FromI4 => VT_UI2, u16;
    VarUI4FromI4 => VT_UI4, u32;
    VarBoolFromI4 => VT_BOOL, i16;
    VarCyFromI4 => VT_CY, i64;
    VarDateFromI4 => VT_DATE, f64;
    VarR4FromI4 => VT_R4, f32;
    VarR8FromI4 => VT_R8, f64;
    VarDecFromI4 => VT_DECIMAL, u8;
);

// @exports VarI1FromUI4 VarUI1FromUI4 VarI2FromUI4 VarUI2FromUI4 VarI4FromUI4 VarI8FromUI4
// @exports VarUI8FromUI4 VarBoolFromUI4 VarCyFromUI4 VarDateFromUI4 VarR4FromUI4 VarR8FromUI4
// @exports VarDecFromUI4
scalar_exports!(plain, value: u32 => CoercedVal::U64(value.into());
    VarI1FromUI4 => VT_I1, i8;
    VarUI1FromUI4 => VT_UI1, u8;
    VarI2FromUI4 => VT_I2, i16;
    VarUI2FromUI4 => VT_UI2, u16;
    VarI4FromUI4 => VT_I4, i32;
    VarI8FromUI4 => VT_I8, i64;
    VarUI8FromUI4 => VT_UI8, u64;
    VarBoolFromUI4 => VT_BOOL, i16;
    VarCyFromUI4 => VT_CY, i64;
    VarDateFromUI4 => VT_DATE, f64;
    VarR4FromUI4 => VT_R4, f32;
    VarR8FromUI4 => VT_R8, f64;
    VarDecFromUI4 => VT_DECIMAL, u8;
);

// @exports VarI1FromI8 VarUI1FromI8 VarI2FromI8 VarUI2FromI8 VarI4FromI8 VarUI4FromI8
// @exports VarUI8FromI8 VarBoolFromI8 VarCyFromI8 VarDateFromI8 VarR4FromI8 VarR8FromI8
// @exports VarDecFromI8
scalar_exports!(plain, value: i64 => CoercedVal::I64(value);
    VarI1FromI8 => VT_I1, i8;
    VarUI1FromI8 => VT_UI1, u8;
    VarI2FromI8 => VT_I2, i16;
    VarUI2FromI8 => VT_UI2, u16;
    VarI4FromI8 => VT_I4, i32;
    VarUI4FromI8 => VT_UI4, u32;
    VarUI8FromI8 => VT_UI8, u64;
    VarBoolFromI8 => VT_BOOL, i16;
    VarCyFromI8 => VT_CY, i64;
    VarDateFromI8 => VT_DATE, f64;
    VarR4FromI8 => VT_R4, f32;
    VarR8FromI8 => VT_R8, f64;
    VarDecFromI8 => VT_DECIMAL, u8;
);

// @exports VarI1FromUI8 VarUI1FromUI8 VarI2FromUI8 VarUI2FromUI8 VarI4FromUI8 VarUI4FromUI8
// @exports VarI8FromUI8 VarBoolFromUI8 VarCyFromUI8 VarDateFromUI8 VarR4FromUI8 VarR8FromUI8
// @exports VarDecFromUI8
scalar_exports!(plain, value: u64 => CoercedVal::U64(value);
    VarI1FromUI8 => VT_I1, i8;
    VarUI1FromUI8 => VT_UI1, u8;
    VarI2FromUI8 => VT_I2, i16;
    VarUI2FromUI8 => VT_UI2, u16;
    VarI4FromUI8 => VT_I4, i32;
    VarUI4FromUI8 => VT_UI4, u32;
    VarI8FromUI8 => VT_I8, i64;
    VarBoolFromUI8 => VT_BOOL, i16;
    VarCyFromUI8 => VT_CY, i64;
    VarDateFromUI8 => VT_DATE, f64;
    VarR4FromUI8 => VT_R4, f32;
    VarR8FromUI8 => VT_R8, f64;
    VarDecFromUI8 => VT_DECIMAL, u8;
);

// @exports VarI1FromBool VarUI1FromBool VarI2FromBool VarUI2FromBool VarI4FromBool VarUI4FromBool
// @exports VarI8FromBool VarUI8FromBool VarCyFromBool VarDateFromBool VarR4FromBool VarR8FromBool
// @exports VarDecFromBool
scalar_exports!(narrow, value: i16 => CoercedVal::Bool(value);
    VarI1FromBool => VT_I1, i8;
    VarUI1FromBool => VT_UI1, u8;
    VarI2FromBool => VT_I2, i16;
    VarUI2FromBool => VT_UI2, u16;
    VarI4FromBool => VT_I4, i32;
    VarUI4FromBool => VT_UI4, u32;
    VarI8FromBool => VT_I8, i64;
    VarUI8FromBool => VT_UI8, u64;
    VarCyFromBool => VT_CY, i64;
    VarDateFromBool => VT_DATE, f64;
    VarR4FromBool => VT_R4, f32;
    VarR8FromBool => VT_R8, f64;
    VarDecFromBool => VT_DECIMAL, u8;
);

// @exports VarI1FromCy VarUI1FromCy VarI2FromCy VarUI2FromCy VarI4FromCy VarUI4FromCy
// @exports VarI8FromCy VarUI8FromCy VarBoolFromCy VarDateFromCy VarR4FromCy VarR8FromCy
// @exports VarDecFromCy
scalar_exports!(plain, value: i64 => CoercedVal::Cy(value);
    VarI1FromCy => VT_I1, i8;
    VarUI1FromCy => VT_UI1, u8;
    VarI2FromCy => VT_I2, i16;
    VarUI2FromCy => VT_UI2, u16;
    VarI4FromCy => VT_I4, i32;
    VarUI4FromCy => VT_UI4, u32;
    VarI8FromCy => VT_I8, i64;
    VarUI8FromCy => VT_UI8, u64;
    VarBoolFromCy => VT_BOOL, i16;
    VarDateFromCy => VT_DATE, f64;
    VarR4FromCy => VT_R4, f32;
    VarR8FromCy => VT_R8, f64;
    VarDecFromCy => VT_DECIMAL, u8;
);

scalar_exports!(bridged, value: f64 => CoercedVal::Date(value);
    VarI1FromDate => VT_I1, i8;
    VarUI1FromDate => VT_UI1, u8;
    VarI2FromDate => VT_I2, i16;
    VarUI2FromDate => VT_UI2, u16;
    VarI4FromDate => VT_I4, i32;
    VarUI4FromDate => VT_UI4, u32;
    VarI8FromDate => VT_I8, i64;
    VarUI8FromDate => VT_UI8, u64;
    VarBoolFromDate => VT_BOOL, i16;
    VarCyFromDate => VT_CY, i64;
    VarR4FromDate => VT_R4, f32;
    VarR8FromDate => VT_R8, f64;
    VarDecFromDate => VT_DECIMAL, u8;
);

scalar_exports!(bridged, value: f32 => CoercedVal::Float(value.into(), Precision::Single);
    VarI1FromR4 => VT_I1, i8;
    VarUI1FromR4 => VT_UI1, u8;
    VarI2FromR4 => VT_I2, i16;
    VarUI2FromR4 => VT_UI2, u16;
    VarI4FromR4 => VT_I4, i32;
    VarUI4FromR4 => VT_UI4, u32;
    VarI8FromR4 => VT_I8, i64;
    VarUI8FromR4 => VT_UI8, u64;
    VarBoolFromR4 => VT_BOOL, i16;
    VarCyFromR4 => VT_CY, i64;
    VarDateFromR4 => VT_DATE, f64;
    VarR8FromR4 => VT_R8, f64;
    VarDecFromR4 => VT_DECIMAL, u8;
);

scalar_exports!(bridged, value: f64 => CoercedVal::Float(value, Precision::Double);
    VarI1FromR8 => VT_I1, i8;
    VarUI1FromR8 => VT_UI1, u8;
    VarI2FromR8 => VT_I2, i16;
    VarUI2FromR8 => VT_UI2, u16;
    VarI4FromR8 => VT_I4, i32;
    VarUI4FromR8 => VT_UI4, u32;
    VarI8FromR8 => VT_I8, i64;
    VarUI8FromR8 => VT_UI8, u64;
    VarBoolFromR8 => VT_BOOL, i16;
    VarCyFromR8 => VT_CY, i64;
    VarDateFromR8 => VT_DATE, f64;
    VarR4FromR8 => VT_R4, f32;
    VarDecFromR8 => VT_DECIMAL, u8;
);

// @exports VarI1FromDec VarUI1FromDec VarI2FromDec VarUI2FromDec VarI4FromDec VarUI4FromDec
// @exports VarI8FromDec VarUI8FromDec VarBoolFromDec VarCyFromDec VarDateFromDec VarR4FromDec
// @exports VarR8FromDec
scalar_exports!(plain, value: *const u8 => CoercedVal::Dec(match read_decimal(value) { Ok(d) => d, Err(hr) => return hr });
    VarI1FromDec => VT_I1, i8;
    VarUI1FromDec => VT_UI1, u8;
    VarI2FromDec => VT_I2, i16;
    VarUI2FromDec => VT_UI2, u16;
    VarI4FromDec => VT_I4, i32;
    VarUI4FromDec => VT_UI4, u32;
    VarI8FromDec => VT_I8, i64;
    VarUI8FromDec => VT_UI8, u64;
    VarBoolFromDec => VT_BOOL, i16;
    VarCyFromDec => VT_CY, i64;
    VarDateFromDec => VT_DATE, f64;
    VarR4FromDec => VT_R4, f32;
    VarR8FromDec => VT_R8, f64;
);

unsafe fn write_currency(out: *mut i64, value: Option<i64>) -> i32 {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let Some(n) = value else { return DISP_E_OVERFLOW };
    out.write_unaligned(n);
    crate::types::S_OK
}

pub unsafe extern "win64" fn VarCyAdd(a: i64, b: i64, out: *mut i64) -> i32 {
    write_currency(out, a.checked_add(b))
}

pub unsafe extern "win64" fn VarCySub(a: i64, b: i64, out: *mut i64) -> i32 {
    write_currency(out, a.checked_sub(b))
}

pub unsafe extern "win64" fn VarCyMul(a: i64, b: i64, out: *mut i64) -> i32 {
    // Exact 128-bit product, dropping four excess fractional digits once.
    let product = i128::from(a) * i128::from(b);
    let rounded = DecVal::div_pow10_ties_even(product.unsigned_abs(), 4) as i128;
    let signed = if product < 0 { -rounded } else { rounded };
    write_currency(out, i64::try_from(signed).ok())
}

pub unsafe extern "win64" fn VarCyMulI4(a: i64, b: i32, out: *mut i64) -> i32 {
    write_currency(out, a.checked_mul(i64::from(b)))
}

pub unsafe extern "win64" fn VarCyMulI8(a: i64, b: i64, out: *mut i64) -> i32 {
    write_currency(out, a.checked_mul(b))
}

pub unsafe extern "win64" fn VarCyAbs(a: i64, out: *mut i64) -> i32 {
    write_currency(out, a.checked_abs())
}

pub unsafe extern "win64" fn VarCyNeg(a: i64, out: *mut i64) -> i32 {
    write_currency(out, a.checked_neg())
}

pub unsafe extern "win64" fn VarCyFix(a: i64, out: *mut i64) -> i32 {
    write_currency(out, Some(a / 10_000 * 10_000))
}

pub unsafe extern "win64" fn VarCyInt(a: i64, out: *mut i64) -> i32 {
    write_currency(out, a.div_euclid(10_000).checked_mul(10_000))
}

pub unsafe extern "win64" fn VarCyRound(a: i64, digits: i32, out: *mut i64) -> i32 {
    if digits < 0 {
        return crate::types::E_INVALIDARG;
    }
    if digits >= 4 {
        return write_currency(out, Some(a));
    }
    let drop = 4 - digits as u8;
    let rounded = DecVal::div_pow10_ties_even(a.unsigned_abs().into(), drop) as i64;
    let signed = if a < 0 { -rounded } else { rounded };
    write_currency(out, signed.checked_mul(10_i64.pow(drop.into())))
}

pub unsafe extern "win64" fn VarCyCmp(a: i64, b: i64) -> i32 {
    match a.checked_sub(b) {
        Some(n) => 1 + n.signum() as i32, // VARCMP_LT, VARCMP_EQ, VARCMP_GT
        None => DISP_E_OVERFLOW,
    }
}

crate::win64_bridge!(fn VarCyCmpR8(i64, f64) -> i32);
unsafe extern "win64" fn VarCyCmpR8(a: i64, b: f64) -> i32 {
    match coerced_to_cy(&CoercedVal::Float(b, Precision::Double)) {
        Ok(n) => VarCyCmp(a, n),
        Err(hr) => hr,
    }
}

crate::win64_bridge!(fn VarR8Pow(f64, f64, *mut f64) -> i32);
unsafe extern "win64" fn VarR8Pow(a: f64, b: f64, out: *mut f64) -> i32 {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    out.write_unaligned(a.powf(b));
    crate::types::S_OK
}

crate::win64_bridge!(fn VarR8Round(f64, i32, *mut f64) -> i32);
unsafe extern "win64" fn VarR8Round(n: f64, digits: i32, out: *mut f64) -> i32 {
    if out.is_null() || digits < 0 {
        return crate::types::E_INVALIDARG;
    }
    let scale = 10_f64.powf(f64::from(digits));
    out.write_unaligned((n * scale).round_ties_even() / scale);
    crate::types::S_OK
}

pub unsafe extern "win64" fn VarR4CmpR8(a: f32, b: f64) -> i32 {
    let a = f64::from(a);
    if a < b { 0 } else if a > b { 2 } else { 1 }
}

pub unsafe extern "win64" fn VarBstrCat(a: *const u16, b: *const u16, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let left = SysStringByteLen(a);
    let right = SysStringByteLen(b);
    let Some(bytes) = left.checked_add(right) else {
        return E_OUTOFMEMORY;
    };
    let result = SysAllocStringByteLen(std::ptr::null(), bytes);
    out.write_unaligned(result);
    if result.is_null() {
        return E_OUTOFMEMORY;
    }
    if left != 0 {
        std::ptr::copy_nonoverlapping(a.cast::<u8>(), result.cast(), left as usize);
    }
    if right != 0 {
        std::ptr::copy_nonoverlapping(b.cast::<u8>(), result.cast::<u8>().add(left as usize), right as usize);
    }
    crate::types::S_OK
}

// Wine 12.0-rc2 dlls/oleaut32/variant.c, Copyright 1998 Jean-Claude Cote,
// 2003 Jon Griffiths, 2005 Daniel Remenak, 2006 Google (Benjamin Arai).
// LGPL-2.1-or-later. OLE accepts only the 1980..2099 subset of the DOS years.
pub unsafe extern "win64" fn DosDateTimeToVariantTime(date: u16, time: u16, out: *mut f64) -> i32 {
    let year = 1980 + (date >> 9);
    let month = (date >> 5) & 15;
    let day = date & 31;
    let hour = time >> 11;
    let minute = (time >> 5) & 63;
    let second = (time & 31) * 2;
    if out.is_null() || year > 2099 || month > 12 || hour > 23 || minute > 59 || second > 59 {
        return 0;
    }
    // VarDateFromUdate normalizes month zero and out-of-month days.
    let (y, m) = if month == 0 { (year - 1, 12) } else { (year, month) };
    let days = days_from_civil(i64::from(y), u32::from(m), 1) - OLE_EPOCH_CIVIL_DAYS + i64::from(day) - 1;
    let seconds = u32::from(hour) * 3600 + u32::from(minute) * 60 + u32::from(second);
    out.write_unaligned(days as f64 + f64::from(seconds) / 86_400.0);
    1
}

crate::win64_bridge!(fn VariantTimeToDosDateTime(f64, *mut u16, *mut u16) -> i32);
pub(crate) unsafe extern "win64" fn VariantTimeToDosDateTime(v: f64, date: *mut u16, time: *mut u16) -> i32 {
    let mut st = [0u16; 8];
    if date.is_null() || time.is_null() || variant_time_to_system_time_impl(v, st.as_mut_ptr()) == 0
        || !(1980..=2099).contains(&st[0])
    {
        return 0;
    }
    date.write_unaligned(((st[0] - 1980) << 9) | (st[1] << 5) | st[3]);
    time.write_unaligned((st[4] << 11) | (st[5] << 5) | (st[6] >> 1));
    1
}

// Automation helpers adapted from Wine 12.0-rc2 dlls/oleaut32/dispatch.c,
// oleaut.c and typelib.c. Copyright 1997-2000 Marcus Meissner, 1999 Rein Klazes,
// 2000 Francois Jacques (Macadamian Technologies), 2001 Huw D M Davies,
// 2004 Alastair Bridgewater, 2005 Robert Shearman, 2013 Andrew Eikum.
// BSTR user marshalling from dlls/oleaut32/usrmarshal.c, copyright 2002
// Ove Kaaven and 2003 Mike Hearn. LGPL-2.1-or-later.

pub unsafe extern "win64" fn OaBuildVersion() -> u32 {
    let major = match crate::kernel32::sysinfo::GetVersion() & 0x8000_ffff {
        0x8000_0a03 => 20,
        0x0000_3303 => 30,
        0x8000_0004 | 0x8000_0a04 | 4 | 5 => 40,
        _ => 50,
    };
    (major << 16) | 0xffff
}

pub unsafe extern "win64" fn DispGetIDsOfNames(
    info: *mut c_void,
    names: *const *const u16,
    count: u32,
    ids: *mut i32,
) -> i32 {
    crate::com::com_call_slot(info, 10, names as u64, count as u64, ids as u64)
}

pub unsafe extern "win64" fn DispInvoke(
    instance: *mut c_void,
    info: *mut c_void,
    id: i32,
    flags: u16,
    params: *mut u8,
    result: *mut u8,
    exception: *mut u8,
    arg_error: *mut u32,
) -> i32 {
    // ITypeInfo::Invoke has exactly seven parameters after this. In
    // particular the argument error pointer occupies the last bridge slot.
    if info.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let args = [
        instance as u64, id as u64, flags as u64, params as u64,
        result as u64, exception as u64, arg_error as u64,
    ];
    crate::com::com_call_slot_raw(info, 11, &args)
        .map_or(crate::types::E_NOTIMPL, |hr| hr as i32)
}

// CreateStdDispatch owns a nondelegating IUnknown and a distinct IDispatch.
// The controlling unknown is borrowed, even in the aggregated case.
#[repr(C)]
struct StdDispatch {
    inner_vtable: *const usize,
    dispatch_vtable: *const usize,
    refs: std::sync::atomic::AtomicU32,
    outer: *mut c_void,
    instance: *mut c_void,
    info: crate::com::ComPtr,
}

unsafe fn dispatch_owner(this: *mut c_void) -> *mut StdDispatch {
    this.cast::<u8>().sub(std::mem::offset_of!(StdDispatch, dispatch_vtable)).cast()
}

unsafe extern "win64" fn dispatch_inner_qi(
    this: *mut StdDispatch, iid: *const crate::com::Guid, out: *mut *mut c_void,
) -> i32 {
    if out.is_null() { return crate::types::E_POINTER; }
    out.write_unaligned(std::ptr::null_mut());
    let Some(iid) = crate::com::read_guid(iid) else { return crate::types::E_POINTER };
    let interface = if iid == crate::com::IID_IUnknown {
        this.cast()
    } else if iid == crate::com::IID_IDispatch {
        std::ptr::addr_of_mut!((*this).dispatch_vtable).cast()
    } else {
        return crate::types::E_NOINTERFACE;
    };
    crate::com::com_call_add_ref(interface);
    out.write_unaligned(interface);
    crate::types::S_OK
}

unsafe extern "win64" fn dispatch_inner_add(this: *mut StdDispatch) -> u32 {
    (*this).refs.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

unsafe extern "win64" fn dispatch_inner_release(this: *mut StdDispatch) -> u32 {
    let remaining = (*this).refs.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) - 1;
    if remaining == 0 {
        drop(Box::from_raw(this));
    }
    remaining
}

unsafe extern "win64" fn dispatch_qi(
    this: *mut c_void, iid: *const crate::com::Guid, out: *mut *mut c_void,
) -> i32 {
    crate::com::com_call_qi((*dispatch_owner(this)).outer, iid, out)
}

unsafe extern "win64" fn dispatch_add(this: *mut c_void) -> u32 {
    crate::com::com_call_add_ref((*dispatch_owner(this)).outer)
}

unsafe extern "win64" fn dispatch_release(this: *mut c_void) -> u32 {
    crate::com::com_call_release((*dispatch_owner(this)).outer)
}

unsafe extern "win64" fn dispatch_count(_this: *mut c_void, count: *mut u32) -> i32 {
    if count.is_null() { return crate::types::E_POINTER; }
    count.write_unaligned(1);
    crate::types::S_OK
}

unsafe extern "win64" fn dispatch_type_info(
    this: *mut c_void, index: u32, _lcid: u32, out: *mut *mut c_void,
) -> i32 {
    if out.is_null() { return crate::types::E_POINTER; }
    out.write_unaligned(std::ptr::null_mut());
    if index != 0 { return DISP_E_BADINDEX; }
    let info = (*dispatch_owner(this)).info.as_ptr();
    crate::com::com_call_add_ref(info);
    out.write_unaligned(info);
    crate::types::S_OK
}

unsafe extern "win64" fn dispatch_names(
    this: *mut c_void, iid: *const crate::com::Guid, names: *const *const u16,
    count: u32, _lcid: u32, ids: *mut i32,
) -> i32 {
    if crate::com::read_guid(iid) != Some(crate::com::Guid::default()) {
        return crate::types::E_INVALIDARG;
    }
    DispGetIDsOfNames((*dispatch_owner(this)).info.as_ptr(), names, count, ids)
}

unsafe extern "win64" fn dispatch_invoke(
    this: *mut c_void, id: i32, iid: *const crate::com::Guid, _lcid: u32, flags: u16,
    params: *mut u8, result: *mut u8, exception: *mut u8, arg_error: *mut u32,
) -> i32 {
    if crate::com::read_guid(iid) != Some(crate::com::Guid::default()) {
        return crate::types::E_INVALIDARG;
    }
    let owner = dispatch_owner(this);
    DispInvoke((*owner).instance, (*owner).info.as_ptr(), id, flags, params, result, exception, arg_error)
}

pub unsafe extern "win64" fn CreateStdDispatch(
    outer: *mut c_void, instance: *mut c_void, info: *mut c_void, out: *mut *mut c_void,
) -> i32 {
    use std::sync::OnceLock;
    static INNER: OnceLock<[usize; 3]> = OnceLock::new();
    static DISPATCH: OnceLock<[usize; 7]> = OnceLock::new();
    if instance.is_null() || out.is_null() || info.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let inner_vtable = crate::com::register_vtable_once(&INNER, || [
        dispatch_inner_qi as *const () as usize,
        dispatch_inner_add as *const () as usize,
        dispatch_inner_release as *const () as usize,
    ]);
    let dispatch_vtable = crate::com::register_vtable_once(&DISPATCH, || [
        dispatch_qi as *const () as usize,
        dispatch_add as *const () as usize,
        dispatch_release as *const () as usize,
        dispatch_count as *const () as usize,
        dispatch_type_info as *const () as usize,
        dispatch_names as *const () as usize,
        dispatch_invoke as *const () as usize,
    ]);
    let object = Box::into_raw(Box::new(StdDispatch {
        inner_vtable, dispatch_vtable, refs: std::sync::atomic::AtomicU32::new(1),
        outer, instance, info: crate::com::ComPtr::retain(info).unwrap(),
    }));
    if outer.is_null() {
        (*object).outer = object.cast();
    }
    out.write_unaligned(object.cast());
    crate::types::S_OK
}

const DISP_E_PARAMNOTFOUND: i32 = 0x8002_0004u32 as i32;

pub unsafe extern "win64" fn DispGetParam(
    params: *const u8,
    position: u32,
    target: u16,
    out: *mut u8,
    error: *mut u32,
) -> i32 {
    if params.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let args = params.cast::<*const u8>().read_unaligned();
    let names = params.add(8).cast::<*const u32>().read_unaligned();
    let count = params.add(16).cast::<u32>().read_unaligned();
    let named = params.add(20).cast::<u32>().read_unaligned();
    let index = if position < count {
        count - 1 - position
    } else {
        if named > count || (named != 0 && names.is_null()) {
            return crate::types::E_INVALIDARG;
        }
        let Some(i) = (0..named).find(|&i| names.add(i as usize).read_unaligned() == position) else {
            return DISP_E_PARAMNOTFOUND;
        };
        i
    };
    let hr = if args.is_null() || out.is_null() {
        crate::types::E_INVALIDARG
    } else {
        VariantChangeType(out, args.add(24 * index as usize), 0, target)
    };
    if hr < 0 && !error.is_null() {
        error.write_unaligned(index);
    }
    hr
}

pub unsafe extern "win64" fn ClearCustData(data: *mut u8) {
    if data.is_null() {
        return;
    }
    let count = data.cast::<u32>().read_unaligned();
    if count == 0 {
        return;
    }
    let items = data.add(8).cast::<*mut u8>().read_unaligned();
    // Detach before VariantClear can reenter through IUnknown::Release.
    data.cast::<u32>().write_unaligned(0);
    data.add(8).cast::<*mut u8>().write_unaligned(std::ptr::null_mut());
    if !items.is_null() {
        // CUSTDATAITEM consists of a GUID and a Win64 VARIANT.
        for i in 0..count as usize {
            VariantClear(items.add(i * 40 + 16));
        }
        super::ole32::CoTaskMemFree(items.cast());
    }
}

pub unsafe extern "win64" fn VarBstrCmp(
    left: *const u16,
    right: *const u16,
    lcid: u32,
    flags: u32,
) -> i32 {
    let empty_left = left.is_null() || left.read_unaligned() == 0;
    let empty_right = right.is_null() || right.read_unaligned() == 0;
    if empty_left != empty_right {
        return if empty_left { 0 } else { 2 };
    }
    let a = SysStringByteLen(left);
    let b = SysStringByteLen(right);
    if lcid == 0 {
        // LCID zero requests a binary comparison, including embedded NULs
        // and the last byte of a byte-length string.
        let common = a.min(b) as usize;
        if common != 0 {
            let cmp = libc::memcmp(left.cast(), right.cast(), common);
            if cmp != 0 {
                return cmp.signum() + 1;
            }
        }
        return 1 + a.cmp(&b) as i32;
    }
    let (a, b) = ((a / 2) as i32, (b / 2) as i32);
    if a == 0 || b == 0 {
        return 1 + a.cmp(&b) as i32;
    }
    crate::kernel32::string::CompareStringW(lcid, flags, left, a, right, b) - 1
}

macro_rules! bstr_marshal_error {
    ($entry:ident, $code:expr, $fallback:expr) => {{
        crate::unwind::raise_export_exception(
            $entry as *const () as usize,
            "oleaut32.dll",
            stringify!($entry),
            $code,
            &[],
        );
        return $fallback;
    }};
}

pub unsafe extern "win64" fn BSTR_UserSize(
    _flags: *const u32,
    start: u32,
    value: *const *mut u16,
) -> u32 {
    if value.is_null() {
        bstr_marshal_error!(BSTR_UserSize, 1783, start);
    }
    let bytes = SysStringByteLen(value.read_unaligned());
    let end = start.checked_add(3).map(|n| n & !3).and_then(|n| n.checked_add(12))
        .and_then(|n| n.checked_add(bytes)).and_then(|n| n.checked_add(bytes & 1));
    let Some(end) = end else {
        bstr_marshal_error!(BSTR_UserSize, 1734, start);
    };
    end
}

pub unsafe extern "win64" fn BSTR_UserMarshal(
    _flags: *const u32,
    buffer: *mut u8,
    value: *const *mut u16,
) -> *mut u8 {
    if buffer.is_null() || value.is_null() {
        bstr_marshal_error!(BSTR_UserMarshal, 1783, buffer);
    }
    let wire = buffer.wrapping_add(buffer.align_offset(4));
    let string = value.read_unaligned();
    let bytes = SysStringByteLen(string);
    let units = bytes.div_ceil(2);
    let total = 12 + units as usize * 2;
    if total > u32::MAX as usize
        || crate::kernel32::memory::inaccessible(wire as usize, total, true).is_some()
    {
        bstr_marshal_error!(BSTR_UserMarshal, 1734, buffer);
    }
    wire.cast::<u32>().write_unaligned(units);
    wire.add(4).cast::<u32>().write_unaligned(if string.is_null() { u32::MAX } else { bytes });
    wire.add(8).cast::<u32>().write_unaligned(units);
    if units != 0 {
        std::ptr::copy(string.cast::<u8>(), wire.add(12), units as usize * 2);
    }
    wire.add(total)
}

pub unsafe extern "win64" fn BSTR_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut *mut u16,
) -> *mut u8 {
    if buffer.is_null() || value.is_null() {
        bstr_marshal_error!(BSTR_UserUnmarshal, 1783, buffer);
    }
    let wire = buffer.wrapping_add(buffer.align_offset(4));
    if wire.is_null() || crate::kernel32::memory::inaccessible(wire as usize, 12, false).is_some() {
        bstr_marshal_error!(BSTR_UserUnmarshal, 1783, buffer);
    }
    let units = wire.cast::<u32>().read_unaligned();
    let bytes = wire.add(4).cast::<u32>().read_unaligned();
    let total = 12 + units as usize * 2;
    if units != wire.add(8).cast::<u32>().read_unaligned()
        || (bytes == u32::MAX && units != 0)
        || (bytes != u32::MAX && units != bytes.div_ceil(2))
        || total > u32::MAX as usize
        || crate::kernel32::memory::inaccessible(wire as usize, total, false).is_some()
    {
        bstr_marshal_error!(BSTR_UserUnmarshal, 1783, buffer);
    }
    if bytes == u32::MAX {
        BSTR_UserFree(flags, value);
    } else if SysReAllocStringLen(value, wire.add(12).cast(), units) == 0 {
        bstr_marshal_error!(BSTR_UserUnmarshal, 14, buffer);
    }
    wire.add(total)
}

pub unsafe extern "win64" fn BSTR_UserFree(_flags: *const u32, value: *mut *mut u16) {
    if !value.is_null() {
        SysFreeString(value.read_unaligned());
        value.write_unaligned(std::ptr::null_mut());
    }
}

// DECIMAL arithmetic, following Wine 12.0-rc2 dlls/oleaut32/vartype.c
// (VarDec*, VARIANT_DecScale and VARIANT_DI_mul). Operate on the 96-bit
// significands throughout, including when the inputs alias the destination.
const DISP_E_DIVBYZERO: i32 = 0x8002_0012u32 as i32;

impl DecVal {
    fn compare(self, other: Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        if self.neg != other.neg {
            return other.neg.cmp(&self.neg);
        }
        if self.scale > other.scale {
            return other.compare(self).reverse();
        }
        // Compare before rounding. The larger-scale operand may have a
        // significant fractional tail even if the whole parts are equal.
        let divisor = 10u128.pow((other.scale - self.scale) as u32);
        let order = self.mantissa.cmp(&(other.mantissa / divisor));
        let order = if order == Ordering::Equal && other.mantissa % divisor != 0 {
            Ordering::Less
        } else {
            order
        };
        if self.neg { order.reverse() } else { order }
    }

    fn add(self, other: Self) -> Result<Self, i32> {
        let (mut coarse, fine) = if self.scale <= other.scale {
            (self, other)
        } else {
            (other, self)
        };
        while coarse.scale < fine.scale && coarse.mantissa <= DEC_MAX_MANTISSA / 10 {
            coarse.mantissa *= 10;
            coarse.scale += 1;
        }
        let factor = 10u128.pow((fine.scale - coarse.scale) as u32);
        let fine_mag = (fine.mantissa + factor / 2) / factor;
        let signed = |mag: u128, neg: bool| if neg { -(mag as i128) } else { mag as i128 };
        let sum = signed(coarse.mantissa, coarse.neg) + signed(fine_mag, fine.neg);
        let mut magnitude = sum.unsigned_abs();
        let mut scale = coarse.scale;
        if magnitude > DEC_MAX_MANTISSA {
            if scale == 0 {
                return Err(DISP_E_OVERFLOW);
            }
            magnitude = (magnitude + 5) / 10;
            scale -= 1;
        }
        Ok(Self { neg: sum < 0, scale, mantissa: magnitude })
    }

    fn multiply(self, other: Self) -> Result<Self, i32> {
        if self.mantissa == 0 || other.mantissa == 0 {
            return Ok(Self::ZERO);
        }
        // A 96 x 96 product needs six 32-bit limbs. Each inner sum fits
        // exactly in a u64, including the previous digit and the carry.
        let mut product = [0u32; 6];
        for i in 0..3 {
            let a = (self.mantissa >> (32 * i)) as u32 as u64;
            let mut carry = 0u64;
            for j in 0..3 {
                let b = (other.mantissa >> (32 * j)) as u32 as u64;
                let sum = a * b + product[i + j] as u64 + carry;
                product[i + j] = sum as u32;
                carry = sum >> 32;
            }
            product[i + 3] = carry as u32;
        }
        let mut scale = self.scale + other.scale;
        let mut discarded = 0;
        while product[3..].iter().any(|&word| word != 0) {
            if scale == 0 {
                return Err(DISP_E_OVERFLOW);
            }
            discarded = 0u64;
            for word in product.iter_mut().rev() {
                let val = (discarded << 32) | *word as u64;
                *word = (val / 10) as u32;
                discarded = val % 10;
            }
            scale -= 1;
        }
        let mut mantissa = product[0] as u128
            | ((product[1] as u128) << 32)
            | ((product[2] as u128) << 64);
        mantissa += u128::from(discarded >= 5);
        if mantissa > DEC_MAX_MANTISSA {
            return Err(DISP_E_OVERFLOW);
        }
        if scale > 28 {
            mantissa /= 10u128.pow((scale - 28) as u32);
            if mantissa == 0 {
                return Ok(Self::ZERO);
            }
            scale = 28;
        }
        Ok(Self { neg: self.neg ^ other.neg, scale, mantissa })
    }

    fn divide(self, other: Self) -> Result<Self, i32> {
        if other.mantissa == 0 {
            return Err(DISP_E_DIVBYZERO);
        }
        if self.mantissa == 0 {
            return Ok(Self::ZERO);
        }
        let denominator = other.mantissa;
        let mut scale = self.scale as i32 - other.scale as i32;
        let mut mantissa = self.mantissa / denominator;
        let mut remainder = self.mantissa % denominator;
        // Long division only expands a 96-bit remainder by a factor of ten.
        // A negative initial scale requires whole digits even after an exact
        // division, e.g. 5 / 0.1.
        while scale < 28 && (remainder != 0 || scale < 0) {
            let next = mantissa * 10 + remainder * 10 / denominator;
            if next > DEC_MAX_MANTISSA {
                break;
            }
            mantissa = next;
            remainder = remainder * 10 % denominator;
            scale += 1;
        }
        if scale < 0 {
            return Err(DISP_E_OVERFLOW);
        }
        if remainder * 2 > denominator || (remainder * 2 == denominator && mantissa & 1 != 0) {
            mantissa += 1;
            if mantissa > DEC_MAX_MANTISSA {
                if scale == 0 {
                    return Err(DISP_E_OVERFLOW);
                }
                mantissa = (mantissa + 4) / 10;
                scale -= 1;
            }
        }
        Ok(Self { neg: self.neg ^ other.neg, scale: scale as u8, mantissa })
    }
}

unsafe fn write_dec_result(out: *mut u8, result: Result<DecVal, i32>) -> i32 {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    result.and_then(|value| write_scalar(&CoercedVal::Dec(value), VT_DECIMAL, out))
        .map_or_else(|hr| hr, |()| crate::types::S_OK)
}

unsafe fn decimal_binary(
    left: *const u8,
    right: *const u8,
    out: *mut u8,
    operation: fn(DecVal, DecVal) -> Result<DecVal, i32>,
) -> i32 {
    let result = read_decimal(left).and_then(|a| operation(a, read_decimal(right)?));
    write_dec_result(out, result)
}

pub unsafe extern "win64" fn VarDecAdd(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    decimal_binary(left, right, out, DecVal::add)
}

pub unsafe extern "win64" fn VarDecSub(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    decimal_binary(left, right, out, |a, b| a.add(DecVal { neg: !b.neg, ..b }))
}

pub unsafe extern "win64" fn VarDecMul(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    decimal_binary(left, right, out, DecVal::multiply)
}

pub unsafe extern "win64" fn VarDecDiv(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    decimal_binary(left, right, out, DecVal::divide)
}

unsafe fn decimal_sign_change(value: *const u8, out: *mut u8, negate: bool) -> i32 {
    if value.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    // These two APIs operate on the sign bit alone, even for negative zero,
    // nonzero reserved fields or otherwise malformed input.
    let mut bytes = value.cast::<[u8; 16]>().read_unaligned();
    if negate { bytes[3] ^= 0x80; } else { bytes[3] &= 0x7f; }
    out.cast::<[u8; 16]>().write_unaligned(bytes);
    crate::types::S_OK
}

pub unsafe extern "win64" fn VarDecNeg(value: *const u8, out: *mut u8) -> i32 {
    decimal_sign_change(value, out, true)
}

pub unsafe extern "win64" fn VarDecAbs(value: *const u8, out: *mut u8) -> i32 {
    decimal_sign_change(value, out, false)
}

unsafe fn decimal_integer(value: *const u8, out: *mut u8, floor: bool) -> i32 {
    let result = read_decimal(value).map(|dec| {
        let divisor = 10u128.pow(dec.scale as u32);
        let round_down = floor && dec.neg && dec.mantissa % divisor != 0;
        let mantissa = dec.mantissa / divisor + u128::from(round_down);
        DecVal { scale: 0, neg: dec.neg && mantissa != 0, mantissa }
    });
    write_dec_result(out, result)
}

pub unsafe extern "win64" fn VarDecFix(value: *const u8, out: *mut u8) -> i32 {
    decimal_integer(value, out, false)
}

pub unsafe extern "win64" fn VarDecInt(value: *const u8, out: *mut u8) -> i32 {
    decimal_integer(value, out, true)
}

pub unsafe extern "win64" fn VarDecRound(value: *const u8, digits: i32, out: *mut u8) -> i32 {
    if digits < 0 || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let mut decimal = match read_decimal(value) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if digits >= decimal.scale as i32 {
        std::ptr::copy(value, out, 16);
        return crate::types::S_OK;
    }
    decimal.mantissa = DecVal::div_pow10_ties_even(decimal.mantissa, decimal.scale - digits as u8);
    decimal.scale = digits as u8;
    write_dec_result(out, Ok(decimal))
}

pub unsafe extern "win64" fn VarDecCmp(left: *const u8, right: *const u8) -> i32 {
    if left.is_null() || right.is_null() {
        return 3; // VARCMP_NULL
    }
    match (read_decimal(left), read_decimal(right)) {
        (Ok(a), Ok(b)) => 1 + a.compare(b) as i32,
        (Err(hr), _) | (_, Err(hr)) => hr,
    }
}

crate::win64_bridge!(fn VarDecCmpR8(*const u8, f64) -> i32);
unsafe extern "win64" fn VarDecCmpR8(left: *const u8, right: f64) -> i32 {
    match DecVal::from_float(right, Precision::Double) {
        Err(hr) => hr,
        Ok(_) if left.is_null() => 3,
        Ok(b) => read_decimal(left).map_or_else(|hr| hr, |a| 1 + a.compare(b) as i32),
    }
}

// Unpacked dates and locale names follow Wine 12.0-rc2, dlls/oleaut32/
// variant.c and varformat.c (LGPL-2.1-or-later). Copyright 1998 Jean-Claude
// Cote, 2003 Jon Griffiths, 2005 Daniel Remenak, 2006 Google (Benjamin Arai),
// 2008 Damjan Jovanovic.
const VAR_TIMEVALUEONLY: u32 = 1;
const VAR_DATEVALUEONLY: u32 = 2;

/// UDATE consists of a SYSTEMTIME followed by wDayOfYear. Despite their
/// unsigned storage, all calendar and clock fields roll as signed 16-bit
/// values. Day-of-week, day-of-year and milliseconds are ignored on input.
pub unsafe extern "win64" fn VarDateFromUdateEx(
    input: *const u16, _lcid: u32, flags: u32, out: *mut f64,
) -> i32 {
    if input.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let fields = input.cast::<[i16; 9]>().read_unaligned();
    let mut year = fields[0] as i64;
    year += match year {
        0..=49 => 2000,
        50..=99 => 1900,
        -9999..=9999 => 0,
        _ => return crate::types::E_INVALIDARG,
    };
    let month = fields[1] as i64 - 1;
    year += month.div_euclid(12);
    let month = month.rem_euclid(12) as u32 + 1;
    let seconds = fields[4] as i64 * 3600 + fields[5] as i64 * 60 + fields[6] as i64;
    let mut civil = days_from_civil(year, month, 1) + fields[3] as i64 - 1
        + seconds.div_euclid(86_400);
    let (year, month, day) = civil_from_days(civil);
    if year <= 0 {
        civil = days_from_civil(year + 2000, month, day);
    }
    let whole = civil - OLE_EPOCH_CIVIL_DAYS;
    let fraction = seconds.rem_euclid(86_400) as f64 / 86_400.0;
    let value = if flags & VAR_TIMEVALUEONLY != 0 {
        fraction
    } else if !(OLE_MIN_DAY..=OLE_MAX_DAY).contains(&whole) {
        return crate::types::E_INVALIDARG;
    } else if flags & VAR_DATEVALUEONLY != 0 {
        whole as f64
    } else if whole < 0 {
        whole as f64 - fraction
    } else {
        whole as f64 + fraction
    };
    out.write_unaligned(value);
    crate::types::S_OK
}

pub unsafe extern "win64" fn VarDateFromUdate(
    input: *const u16, flags: u32, out: *mut f64,
) -> i32 {
    VarDateFromUdateEx(input, 0x409, flags, out)
}

fn unpack_date(value: f64) -> Result<[u16; 9], i32> {
    if !value.is_finite() || value <= (OLE_MIN_DAY - 1) as f64 || value >= (OLE_MAX_DAY + 1) as f64 {
        return Err(crate::types::E_INVALIDARG);
    }
    let mut whole = value.trunc() as i64;
    // Wine compensates for truncation by adding 1e-11 of a day before
    // rounding to the nearest whole second. Never advance past 9999-12-31.
    let mut seconds = ((value.fract().abs() + 1e-11) * 86_400.0).round() as i64;
    if seconds == 86_400 {
        if whole == OLE_MAX_DAY {
            seconds = 86_399;
        } else {
            whole += 1;
            seconds = 0;
        }
    }
    let civil = whole + OLE_EPOCH_CIVIL_DAYS;
    let (year, month, day) = civil_from_days(civil);
    Ok([
        year as u16, month as u16, (civil + 4).rem_euclid(7) as u16, day as u16,
        (seconds / 3600) as u16, (seconds / 60 % 60) as u16, (seconds % 60) as u16,
        0, (civil - days_from_civil(year, 1, 1) + 1) as u16,
    ])
}

crate::win64_bridge!(fn VarUdateFromDate(f64, u32, *mut u16) -> i32);
unsafe extern "win64" fn VarUdateFromDate(value: f64, _flags: u32, out: *mut u16) -> i32 {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    match unpack_date(value) {
        Ok(fields) => {
            out.cast::<[u16; 9]>().write_unaligned(fields);
            crate::types::S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn VarMonthName(
    month: i32, abbreviated: i32, _flags: u32, out: *mut *mut u16,
) -> i32 {
    if !(1..=12).contains(&month) || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let loc = match automation_locale(0x400) {
        Ok(loc) => loc,
        Err(hr) => return hr,
    };
    let start = if abbreviated != 0 { 0x44 } else { 0x38 };
    match crate::kernel32::string::locale_info_for(&loc, start + month as u32 - 1) {
        Some(text) => automation_text_out(&text, out),
        None => crate::types::E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn VarWeekdayName(
    weekday: i32, abbreviated: i32, first_day: i32, _flags: u32, out: *mut *mut u16,
) -> i32 {
    if !(1..=7).contains(&weekday) || !(0..=7).contains(&first_day) || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let loc = match automation_locale(0x400) {
        Ok(loc) => loc,
        Err(hr) => return hr,
    };
    // VB counts first_day from Sunday=1. NLS counts from Monday=0.
    let first = if first_day == 0 {
        locale_value(&loc, 0x100c, "6").parse::<i32>().unwrap_or(6)
    } else {
        first_day - 2
    };
    let start = if abbreviated != 0 { 0x31 } else { 0x2a };
    let index = (weekday - 1 + first).rem_euclid(7) as u32;
    match crate::kernel32::string::locale_info_for(&loc, start + index) {
        Some(text) => automation_text_out(&text, out),
        None => crate::types::E_INVALIDARG,
    }
}

// Low-level numeric string conversions use the caller's LCID. OLE's
// LOCALE_USE_NLS flag additionally requests grouped, locale-formatted output.
const LOCALE_USE_NLS: u32 = 0x1000_0000;
const VAR_LOCALBOOL: u32 = 0x10;
const VAR_BOOLONOFF: u32 = 0x400;
const VAR_BOOLYESNO: u32 = 0x800;

fn automation_locale(lcid: u32) -> Result<crate::kernel32::string::ResolvedLocale, i32> {
    crate::kernel32::string::resolve_lcid(locale::conversion_lcid(lcid))
        .ok_or(crate::types::E_INVALIDARG)
}

fn locale_value(
    loc: &crate::kernel32::string::ResolvedLocale,
    field: u32,
    fallback: &str,
) -> String {
    crate::kernel32::string::locale_info_for(loc, field).filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

// Automation text resources matching Wine 12.0-rc2 oleaut32.rc and
// po/{de,es,fr,it,pt_BR}.po. Use the neutral English forms as fallback.
fn automation_bool_text(lcid: u32, flags: u32, value: bool) -> &'static str {
    let style = flags & (VAR_LOCALBOOL | VAR_BOOLONOFF | VAR_BOOLYESNO);
    let offset = match style {
        VAR_BOOLONOFF => 2,
        VAR_BOOLYESNO => 4,
        _ => 0,
    };
    let language = if matches!(style, VAR_LOCALBOOL | VAR_BOOLONOFF | VAR_BOOLYESNO) {
        locale::conversion_lcid(lcid) & 0x3ff
    } else {
        9
    };
    let forms = match language {
        0x07 => ["Wahr", "Falsch", "Ein", "Aus", "Ja", "Nein"],
        0x0a => ["Verdadero", "Falso", "Activado", "Desactivado", "Sí", "No"],
        0x0c => ["Vrai", "Faux", "Actif", "Inactif", "Oui", "Non"],
        0x10 => ["Vero", "Falso", "On", "Off", "Sì", "No"],
        0x16 => ["Verdadeiro", "Falso", "Ligado", "Desligado", "Sim", "Não"],
        _ => ["True", "False", "On", "Off", "Yes", "No"],
    };
    forms[offset + usize::from(!value)]
}

fn normalize_automation_number(text: &str, lcid: u32) -> Result<String, i32> {
    let mut s = text.trim();
    if s.is_empty() {
        return Err(DISP_E_TYPEMISMATCH);
    }
    if parse_ole_radix_i128(s).is_some() {
        return Ok(s.to_owned());
    }
    let loc = automation_locale(lcid)?;
    let currency = locale_value(&loc, 0x14, "$");
    let monetary = s.contains(&currency);
    let decimal = locale_value(&loc, if monetary { 0x16 } else { 0x0e }, ".");
    let group = locale_value(&loc, if monetary { 0x17 } else { 0x0f }, ",");
    let minus = locale_value(&loc, 0x51, "-");
    let plus = locale_value(&loc, 0x50, "+");
    let mut sign = None;
    if let Some(enclosed) = s.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        sign = Some(true);
        s = enclosed.trim();
    }
    let mut had_currency = false;
    loop {
        if !had_currency {
            if let Some(rest) = s.strip_prefix(&currency).or_else(|| s.strip_suffix(&currency)) {
                had_currency = true;
                s = rest.trim();
                continue;
            }
        }
        if sign.is_none() {
            if let Some(rest) = s.strip_prefix(&minus).or_else(|| s.strip_suffix(&minus)) {
                sign = Some(true);
                s = rest.trim();
                continue;
            }
            if let Some(rest) = s.strip_prefix(&plus).or_else(|| s.strip_suffix(&plus)) {
                sign = Some(false);
                s = rest.trim();
                continue;
            }
        }
        break;
    }
    let mut out = String::with_capacity(s.len() + 1);
    if sign == Some(true) {
        out.push('-');
    }
    let mut point = false;
    let mut exponent = false;
    let mut digit = false;
    let mut prev_digit = false;
    while !s.is_empty() {
        if !point && !exponent {
            if let Some(rest) = s.strip_prefix(&decimal) {
                point = true;
                prev_digit = false;
                out.push('.');
                s = rest;
                continue;
            }
            if let Some(rest) = s.strip_prefix(&group).or_else(|| {
                if group.chars().all(char::is_whitespace) { s.strip_prefix(' ') } else { None }
            }) {
                if !prev_digit || !rest.starts_with(|ch: char| ch.is_ascii_digit()) {
                    return Err(DISP_E_TYPEMISMATCH);
                }
                prev_digit = false;
                s = rest;
                continue;
            }
        }
        let ch = s.as_bytes()[0];
        match ch {
            b'0'..=b'9' => {
                prev_digit = true;
                digit = true;
            }
            b'e' | b'E' if !exponent && digit => {
                prev_digit = false;
                exponent = true;
                digit = false;
            }
            b'+' | b'-' if exponent && matches!(out.as_bytes().last(), Some(b'e' | b'E')) => {}
            _ => return Err(DISP_E_TYPEMISMATCH),
        }
        out.push(ch as char);
        s = &s[1..];
    }
    if !digit { return Err(DISP_E_TYPEMISMATCH); }
    Ok(out)
}

unsafe fn automation_string_value(
    text: &str, lcid: u32, flags: u32, vt: u16,
) -> Result<CoercedVal, i32> {
    if vt == VT_DATE {
        return parse_ole_date_str(text, lcid).map(CoercedVal::Date);
    }
    if vt == VT_BOOL {
        for value in [true, false] {
            let token = automation_bool_text(lcid, flags & VAR_LOCALBOOL, value);
            let english = automation_bool_text(0, 0, value);
            if text.eq_ignore_ascii_case(token) || text.eq_ignore_ascii_case(english)
                || text == if value { "#TRUE#" } else { "#FALSE#" }
            {
                return Ok(CoercedVal::Bool(if value { -1 } else { 0 }));
            }
        }
    }
    normalize_automation_number(text, lcid).map(CoercedVal::Str)
}

unsafe fn number_from_string(
    input: *const u16, lcid: u32, flags: u32, vt: u16, out: *mut u8,
) -> i32 {
    if input.is_null() || out.is_null() {
        return DISP_E_TYPEMISMATCH;
    }
    let text = crate::strings::from_wide(input);
    automation_string_value(&text, lcid, flags, vt)
        .and_then(|value| write_scalar(&value, vt, out))
        .map_or_else(|hr| hr, |()| crate::types::S_OK)
}

fn automation_real(value: f64, precision: usize) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if !value.is_finite() {
        return value.to_string().to_ascii_uppercase();
    }
    // Wine's VARIANT_BstrFromReal uses %G at source precision. It expands
    // small exponents when all the significant digits fit in fixed form.
    let formatted = format!("{:.*e}", precision - 1, value.abs());
    let Some((significand, power)) = formatted.split_once('e') else {
        return formatted;
    };
    let exponent = power.parse::<i32>().unwrap_or(0);
    let significand = significand.trim_end_matches('0').trim_end_matches('.');
    let digits = significand.replace('.', "");
    let mut text = if value < 0.0 { String::from("-") } else { String::new() };
    if exponent >= precision as i32
        || (exponent < -4 && (-exponent) as usize + digits.len().saturating_sub(2) >= precision)
    {
        text.push_str(&format!("{significand}E{exponent:+03}"));
    } else if exponent < 0 {
        text.push_str("0.");
        text.extend(std::iter::repeat_n('0', (-exponent - 1) as usize));
        text.push_str(&digits);
    } else {
        let point = exponent as usize + 1;
        if point >= digits.len() {
            text.push_str(&digits);
            text.extend(std::iter::repeat_n('0', point - digits.len()));
        } else {
            text.push_str(&digits[..point]);
            text.push('.');
            text.push_str(&digits[point..]);
        }
    }
    text
}

// ICURRENCY / INEGCURR ordering is shared by conversion and VarFormatCurrency.
fn automation_currency_pattern(negative: bool, order: usize) -> &'static str {
    let patterns: &[&str] = if negative {
        &[
            "($n)", "-$n", "$-n", "$n-", "(n$)", "-n$", "n-$", "n$-",
            "-n $", "-$ n", "n $-", "$ n-", "$ -n", "n- $", "($ n)", "(n $)",
        ]
    } else {
        &["$n", "n$", "$ n", "n $"]
    };
    patterns.get(order).copied().unwrap_or(patterns[0])
}

unsafe fn automation_nls_number(
    raw: &str,
    lcid: u32,
    flags: u32,
    currency: bool,
) -> Result<String, i32> {
    use crate::kernel32::string::GetNumberFormatW;
    let loc = automation_locale(lcid)?;
    let lcid = loc.lcid;
    let neg = raw.starts_with('-');
    let input = crate::strings::to_wide_z(if currency { raw.trim_start_matches('-') } else { raw });
    let mut buffer = [0u16; 512];
    let n = if currency {
        // NUMBERFMTW with the monetary precision and separators. Position
        // the sign and symbol separately according to ICURRENCY/INEGCURR.
        let decimal = crate::strings::to_wide_z(&locale_value(&loc, 0x16, "."));
        let group = crate::strings::to_wide_z(&locale_value(&loc, 0x17, ","));
        let grouping = locale_value(&loc, 0x18, "3;0").trim_end_matches(";0").replace(';', "");
        let mut fmt = [0u8; 40];
        let ptr = fmt.as_mut_ptr();
        ptr.cast::<u32>().write_unaligned(locale_value(&loc, 0x19, "2").parse().unwrap_or(2));
        ptr.add(4).cast::<u32>().write_unaligned(1);
        ptr.add(8).cast::<u32>().write_unaligned(grouping.parse().unwrap_or(3));
        ptr.add(16).cast::<*const u16>().write_unaligned(decimal.as_ptr());
        ptr.add(24).cast::<*const u16>().write_unaligned(group.as_ptr());
        GetNumberFormatW(lcid, 0, input.as_ptr(), ptr.cast(), buffer.as_mut_ptr(), 512)
    } else {
        GetNumberFormatW(lcid, flags & 0x8000_0000, input.as_ptr(), std::ptr::null(), buffer.as_mut_ptr(), 512)
    };
    if n <= 0 {
        return Err(crate::types::E_INVALIDARG);
    }
    let number = String::from_utf16_lossy(&buffer[..n as usize - 1]);
    if !currency {
        return Ok(number);
    }
    let symbol = locale_value(&loc, 0x14, "$");
    let order = locale_value(&loc, if neg { 0x1c } else { 0x1b }, "0").parse().unwrap_or(0);
    let pattern = automation_currency_pattern(neg, order);
    Ok(pattern.replace('n', &number).replace('$', &symbol))
}

unsafe fn automation_text_out(text: &str, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let result = SysAllocStringLen(units.as_ptr(), units.len() as u32);
    out.write_unaligned(result);
    if result.is_null() { E_OUTOFMEMORY } else { crate::types::S_OK }
}

unsafe fn number_to_bstr(value: CoercedVal, lcid: u32, flags: u32, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let currency = matches!(value, CoercedVal::Cy(_));
    let raw = match value {
        CoercedVal::Empty => return automation_text_out("", out),
        CoercedVal::Str(s) => return automation_text_out(&s, out),
        CoercedVal::Bool(b) => return automation_text_out(automation_bool_text(lcid, flags, b != 0), out),
        CoercedVal::Float(f, Precision::Single) => automation_real(f, 7),
        CoercedVal::Float(f, Precision::Double) => automation_real(f, 15),
        CoercedVal::Date(d) => return VarBstrFromDate(d, lcid, flags, out),
        CoercedVal::I64(n) => n.to_string(),
        CoercedVal::U64(n) => n.to_string(),
        CoercedVal::Dec(d) => d.format_str(),
        CoercedVal::Cy(c) => DecVal::from_cy(c).format_str(),
    };
    let text = if flags & LOCALE_USE_NLS != 0 {
        match automation_nls_number(&raw, lcid, flags, currency) {
            Ok(text) => text,
            Err(hr) => return hr,
        }
    } else if raw.contains('.') {
        let loc = match automation_locale(lcid) {
            Ok(loc) => loc,
            Err(hr) => return hr,
        };
        raw.replace('.', &locale_value(&loc, 0x0e, "."))
    } else {
        raw
    };
    automation_text_out(&text, out)
}

pub unsafe extern "win64" fn VarI1FromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut i8,
) -> i32 {
    number_from_string(input, lcid, flags, VT_I1, out.cast())
}

pub unsafe extern "win64" fn VarUI1FromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut u8,
) -> i32 {
    number_from_string(input, lcid, flags, VT_UI1, out.cast())
}

pub unsafe extern "win64" fn VarI2FromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut i16,
) -> i32 {
    number_from_string(input, lcid, flags, VT_I2, out.cast())
}

pub unsafe extern "win64" fn VarUI2FromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut u16,
) -> i32 {
    number_from_string(input, lcid, flags, VT_UI2, out.cast())
}

pub unsafe extern "win64" fn VarI4FromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut i32,
) -> i32 {
    number_from_string(input, lcid, flags, VT_I4, out.cast())
}

pub unsafe extern "win64" fn VarUI4FromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut u32,
) -> i32 {
    number_from_string(input, lcid, flags, VT_UI4, out.cast())
}

pub unsafe extern "win64" fn VarI8FromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut i64,
) -> i32 {
    number_from_string(input, lcid, flags, VT_I8, out.cast())
}

pub unsafe extern "win64" fn VarUI8FromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut u64,
) -> i32 {
    number_from_string(input, lcid, flags, VT_UI8, out.cast())
}

pub unsafe extern "win64" fn VarCyFromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut i64,
) -> i32 {
    number_from_string(input, lcid, flags, VT_CY, out.cast())
}

pub unsafe extern "win64" fn VarR4FromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut f32,
) -> i32 {
    number_from_string(input, lcid, flags, VT_R4, out.cast())
}

pub unsafe extern "win64" fn VarR8FromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut f64,
) -> i32 {
    number_from_string(input, lcid, flags, VT_R8, out.cast())
}

pub unsafe extern "win64" fn VarBoolFromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut i16,
) -> i32 {
    number_from_string(input, lcid, flags, VT_BOOL, out.cast())
}

pub unsafe extern "win64" fn VarDecFromStr(
    input: *const u16, lcid: u32, flags: u32, out: *mut u8,
) -> i32 {
    number_from_string(input, lcid, flags, VT_DECIMAL, out.cast())
}

pub unsafe extern "win64" fn VarBstrFromI1(
    value: i8, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::I64(i64::from(value)), lcid, flags, out)
}

pub unsafe extern "win64" fn VarBstrFromUI1(
    value: u8, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::U64(u64::from(value)), lcid, flags, out)
}

pub unsafe extern "win64" fn VarBstrFromI2(
    value: i16, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::I64(i64::from(value)), lcid, flags, out)
}

pub unsafe extern "win64" fn VarBstrFromUI2(
    value: u16, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::U64(u64::from(value)), lcid, flags, out)
}

pub unsafe extern "win64" fn VarBstrFromI4(
    value: i32, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::I64(i64::from(value)), lcid, flags, out)
}

pub unsafe extern "win64" fn VarBstrFromUI4(
    value: u32, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::U64(u64::from(value)), lcid, flags, out)
}

pub unsafe extern "win64" fn VarBstrFromI8(
    value: i64, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::I64(value), lcid, flags, out)
}

pub unsafe extern "win64" fn VarBstrFromUI8(
    value: u64, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::U64(value), lcid, flags, out)
}

pub unsafe extern "win64" fn VarBstrFromCy(
    value: i64, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::Cy(value), lcid, flags, out)
}

crate::win64_bridge!(fn VarBstrFromR4(f32, u32, u32, *mut *mut u16) -> i32);
unsafe extern "win64" fn VarBstrFromR4(
    value: f32, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::Float(value as f64, Precision::Single), lcid, flags, out)
}

crate::win64_bridge!(fn VarBstrFromR8(f64, u32, u32, *mut *mut u16) -> i32);
unsafe extern "win64" fn VarBstrFromR8(
    value: f64, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::Float(value, Precision::Double), lcid, flags, out)
}

pub unsafe extern "win64" fn VarBstrFromBool(
    value: i16, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::Bool(value), lcid, flags, out)
}

pub unsafe extern "win64" fn VarBstrFromDec(
    value: *const u8, lcid: u32, flags: u32, out: *mut *mut u16,
) -> i32 {
    number_to_bstr(CoercedVal::Dec(match read_decimal(value) { Ok(d) => d, Err(hr) => return hr }), lcid, flags, out)
}

// VARIANT operators adapted from Wine 12.0-rc2 dlls/oleaut32/variant.c.
// Copyright 1998 Jean-Claude Cote, 2003 Jon Griffiths, 2005 Daniel Remenak,
// 2006 Google (Benjamin Arai). LGPL-2.1-or-later.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UnaryOp { Abs, Fix, Int, Neg, Not, Round(i32) }

unsafe fn unary_value(input: *const u8, op: UnaryOp, dest: *mut u8) -> Result<(), i32> {
    use UnaryOp::*;
    let mut vt = input.cast::<u16>().read_unaligned();
    let payload = dest.add(8);
    let tag = dest.cast::<u16>();
    if vt == VT_NULL {
        tag.write_unaligned(VT_NULL);
        return Ok(());
    }
    if vt & VT_ARRAY != 0 && op == Abs {
        return Err(DISP_E_TYPEMISMATCH);
    }
    if variant_validate_type(vt) < 0 || vt & VT_TYPEMASK == VT_CLSID {
        return Err(DISP_E_BADVARTYPE);
    }
    // Unary operators fetch the default property once. If the result is
    // itself an object, do not recursively invoke a potentially cyclic chain.
    if vt == VT_DISPATCH {
        return Err(DISP_E_TYPEMISMATCH);
    }
    if matches!(op, Round(_)) && !matches!(vt, VT_EMPTY | VT_I2 | VT_I4 | VT_UI1 | VT_R4
        | VT_R8 | VT_CY | VT_DATE | VT_BOOL | VT_DECIMAL | VT_BSTR)
    {
        return Err(DISP_E_BADVARTYPE);
    }
    if !matches!(op, Abs | Not) && matches!(vt, VT_I1 | VT_UI2 | VT_UI4 | VT_UI8 | VT_INT | VT_UINT) {
        return Err(DISP_E_TYPEMISMATCH);
    }
    if op == Abs && (vt == VT_VARIANT || vt & VT_BYREF != 0) {
        return Err(DISP_E_BADVARTYPE);
    }
    let value = if vt == VT_BSTR {
        let bstr = input.add(8).cast::<*const u16>().read_unaligned();
        let mut f = 0.0;
        let status = VarR8FromStr(bstr, 0x400, 0, &mut f);
        if status >= 0 {
            vt = VT_R8;
            CoercedVal::Float(f, Precision::Double)
        } else if op == Not {
            let mut b = 0;
            let hr = VarBoolFromStr(bstr, 0x400, VAR_LOCALBOOL, &mut b);
            if hr < 0 { return Err(hr); }
            vt = VT_BOOL;
            CoercedVal::Bool(b)
        } else {
            return Err(status);
        }
    } else {
        read_variant_value(input, vt)?
    };
    if op == Not {
        match vt {
            VT_UI1 => {
                tag.write_unaligned(VT_UI1);
                payload.write(!(coerced_to_u64(&value)? as u8));
            }
            VT_I2 | VT_BOOL | VT_EMPTY => {
                tag.write_unaligned(if vt == VT_BOOL { VT_BOOL } else { VT_I2 });
                payload.cast::<i16>().write_unaligned(!(coerced_to_i64(&value)? as i16));
            }
            VT_I8 => {
                tag.write_unaligned(VT_I8);
                payload.cast::<i64>().write_unaligned(!coerced_to_i64(&value)?);
            }
            _ => {
                let n = if let CoercedVal::U64(n) = value {
                    n as i32
                } else {
                    i32::try_from(coerced_to_i64(&value)?).map_err(|_| DISP_E_OVERFLOW)?
                };
                tag.write_unaligned(VT_I4);
                payload.cast::<i32>().write_unaligned(!n);
            }
        }
        return Ok(());
    }
    if vt == VT_DECIMAL {
        let hr = match op {
            Abs => VarDecAbs(input, dest),
            Neg => VarDecNeg(input, dest),
            Fix => VarDecFix(input, dest),
            Int => VarDecInt(input, dest),
            Round(digits) => {
                // VarRound uses the scaled, rounded integer mantissa here.
                // The standalone VarDecRound instead retains the scale.
                let rounded = (coerced_to_f64(&value)? * 10f64.powi(digits)).round();
                VarDecFromR8(rounded, dest)
            }
            Not => unreachable!(),
        };
        if hr < 0 { return Err(hr); }
        tag.write_unaligned(VT_DECIMAL);
        return Ok(());
    }
    if let CoercedVal::Cy(cy) = value {
        let out = payload.cast::<i64>();
        let hr = match op {
            Abs => VarCyAbs(cy, out),
            Neg => VarCyNeg(cy, out),
            Fix => VarCyFix(cy, out),
            Int => VarCyInt(cy, out),
            Round(digits) => {
                // The VARIANT form truncates currency at the requested
                // position, unlike the independent VarCyRound API.
                let n = (4 - i64::from(digits)).clamp(0, 19);
                let scale = 10_i128.pow(n as u32);
                out.write_unaligned((i128::from(cy) / scale * scale) as i64);
                crate::types::S_OK
            }
            Not => unreachable!(),
        };
        if hr < 0 { return Err(hr); }
        tag.write_unaligned(VT_CY);
        return Ok(());
    }
    if matches!(vt, VT_R4 | VT_R8 | VT_DATE) {
        let n = coerced_to_f64(&value)?;
        let result = match op {
            Abs => n.abs(),
            Fix => n.trunc(),
            Int => n.floor(),
            Neg => -n,
            Round(digits) => {
                let scale = 10f64.powi(digits);
                (n * scale).round() / scale
            }
            Not => unreachable!(),
        };
        tag.write_unaligned(vt);
        if vt == VT_R4 {
            payload.cast::<f32>().write_unaligned(result as f32);
        } else {
            payload.cast::<f64>().write_unaligned(result);
        }
        return Ok(());
    }
    if matches!(vt, VT_EMPTY | VT_BOOL) || (vt == VT_UI1 && op == Neg) {
        vt = VT_I2;
    }
    if op == Abs && matches!(value, CoercedVal::U64(_)) {
        tag.write_unaligned(vt);
        return write_scalar(&value, vt, payload);
    }
    let n = coerced_to_i64(&value)?;
    if op == Neg {
        if vt == VT_I2 && n == i64::from(i16::MIN) {
            vt = VT_I4;
        } else if (vt == VT_I4 && n == i64::from(i32::MIN)) || n == i64::MIN {
            tag.write_unaligned(VT_R8);
            payload.cast::<f64>().write_unaligned(-(n as f64));
            return Ok(());
        }
    }
    let result = match op {
        Abs => n.checked_abs().ok_or(DISP_E_OVERFLOW)?,
        Neg => n.checked_neg().ok_or(DISP_E_OVERFLOW)?,
        _ => n,
    };
    tag.write_unaligned(vt);
    write_scalar(&CoercedVal::I64(result), vt, payload)
}

unsafe fn unary_variant(input: *const u8, out: *mut u8, op: UnaryOp) -> i32 {
    if input.is_null() || out.is_null() { return crate::types::E_INVALIDARG; }
    let mut temp = [0u8; 24];
    let input_type = input.cast::<u16>().read_unaligned();
    let result = if input_type == VT_DISPATCH {
        let object = input.add(8).cast::<*mut c_void>().read_unaligned();
        let mut fetched = [0u64; 3];
        let value = fetched.as_mut_ptr().cast::<u8>();
        let hr = dispatch::default_value(object, 0x0400, value);
        let result = if hr < 0 { Err(hr) } else { unary_value(value, op, temp.as_mut_ptr()) };
        VariantClear(value);
        result
    } else {
        unary_value(input, op, temp.as_mut_ptr())
    };
    match result {
        Ok(()) => {
            if std::ptr::eq(input, out) && matches!(input_type, VT_BSTR | VT_DISPATCH) {
                VariantClear(out);
            }
            out.cast::<[u8; 24]>().write_unaligned(temp);
            crate::types::S_OK
        }
        Err(hr) => {
            if !std::ptr::eq(input, out) && op != UnaryOp::Abs {
                out.cast::<u16>().write_unaligned(VT_EMPTY);
            }
            hr
        }
    }
}

pub unsafe extern "win64" fn VarAbs(input: *const u8, out: *mut u8) -> i32 {
    unary_variant(input, out, UnaryOp::Abs)
}

pub unsafe extern "win64" fn VarFix(input: *const u8, out: *mut u8) -> i32 {
    unary_variant(input, out, UnaryOp::Fix)
}

pub unsafe extern "win64" fn VarInt(input: *const u8, out: *mut u8) -> i32 {
    unary_variant(input, out, UnaryOp::Int)
}

pub unsafe extern "win64" fn VarNeg(input: *const u8, out: *mut u8) -> i32 {
    unary_variant(input, out, UnaryOp::Neg)
}

pub unsafe extern "win64" fn VarNot(input: *const u8, out: *mut u8) -> i32 {
    unary_variant(input, out, UnaryOp::Not)
}

pub unsafe extern "win64" fn VarRound(input: *const u8, digits: i32, out: *mut u8) -> i32 {
    unary_variant(input, out, UnaryOp::Round(digits))
}

// Fetch each default property once, retaining both temporary VARIANTs
// until all conversions have finished. Aliasing either operand is valid.
// On success its old contents transfer to VariantClear only after the
// operation has finished reading the original inputs.
unsafe fn binary_inputs(
    left: *const u8,
    right: *const u8,
    out: *mut u8,
    operation: impl FnOnce(*const u8, *const u8, *mut u8) -> i32,
) -> i32 {
    if left.is_null() || right.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let alias = std::ptr::eq(left, out) || std::ptr::eq(right, out);
    let mut fetched = [[0u64; 3]; 2];
    let mut inputs = [left, right];
    let mut result = [0u64; 3];
    let status = (|| {
        for (input, value) in inputs.iter_mut().zip(&mut fetched) {
            if input.cast::<u16>().read_unaligned() == VT_DISPATCH {
                let object = input.add(8).cast::<*mut c_void>().read_unaligned();
                let raw = value.as_mut_ptr().cast::<u8>();
                let hr = dispatch::default_value(object, 0x0400, raw);
                if hr < 0 { return hr; }
                *input = raw;
            }
        }
        operation(inputs[0], inputs[1], result.as_mut_ptr().cast())
    })();
    for value in &mut fetched {
        VariantClear(value.as_mut_ptr().cast());
    }
    if status >= 0 {
        if alias && matches!(out.cast::<u16>().read_unaligned(), VT_BSTR | VT_DISPATCH) {
            VariantClear(out);
        }
        out.cast::<[u64; 3]>().write_unaligned(result);
    } else if !alias {
        out.cast::<u16>().write_unaligned(VT_EMPTY);
    }
    status
}

pub unsafe extern "win64" fn VarCat(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary_inputs(left, right, out, |a, b, result| variant_cat(a, b, result))
}

unsafe fn variant_cat(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    let tags = [left.cast::<u16>().read_unaligned(), right.cast::<u16>().read_unaligned()];
    if tags == [VT_NULL; 2] {
        out.cast::<u16>().write_unaligned(VT_NULL);
        return crate::types::S_OK;
    }
    let mut strings = [std::ptr::null_mut(); 2];
    let result = (|| {
        for (i, input) in [left, right].into_iter().enumerate() {
            match tags[i] {
                VT_NULL | VT_EMPTY => continue,
                VT_BSTR => strings[i] = input.add(8).cast::<*mut u16>().read_unaligned(),
                VT_ERROR | VT_VARIANT | VT_DISPATCH => return DISP_E_TYPEMISMATCH,
                vt => {
                    let Ok(value) = read_variant_value(input, vt) else { return DISP_E_BADVARTYPE };
                    let hr = number_to_bstr(value, 0, VAR_LOCALBOOL, &mut strings[i]);
                    if hr < 0 { return hr; }
                }
            }
        }
        let mut combined = std::ptr::null_mut();
        let hr = VarBstrCat(strings[0], strings[1], &mut combined);
        if hr >= 0 {
            out.cast::<u16>().write_unaligned(VT_BSTR);
            out.add(8).cast::<*mut u16>().write_unaligned(combined);
        }
        hr
    })();
    for (i, string) in strings.into_iter().enumerate() {
        if tags[i] != VT_BSTR { SysFreeString(string); }
    }
    result
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BinaryOp { Idiv, Mod, Pow }

unsafe fn variant_binary_value(
    left: *const u8, right: *const u8, dest: *mut u8, op: BinaryOp,
) -> Result<(), i32> {
    let l = left.cast::<u16>().read_unaligned();
    let r = right.cast::<u16>().read_unaligned();
    let types = [l, r];
    if (l | r) & !VT_TYPEMASK != 0 {
        return Err(DISP_E_BADVARTYPE);
    }
    if types.contains(&VT_NULL) {
        dest.cast::<u16>().write_unaligned(VT_NULL);
        return Ok(());
    }
    if types.contains(&VT_DISPATCH) {
        return Err(DISP_E_TYPEMISMATCH);
    }
    for vt in types {
        if !matches!(vt, VT_EMPTY | VT_I2..=VT_BSTR | VT_BOOL | VT_DECIMAL | VT_I1..=VT_UINT) {
            return Err(if op != BinaryOp::Pow && matches!(vt, VT_VARIANT | VT_ERROR | VT_RECORD | VT_UNKNOWN) {
                DISP_E_TYPEMISMATCH
            } else {
                DISP_E_BADVARTYPE
            });
        }
    }
    let payload = dest.add(8);
    if op == BinaryOp::Pow {
        let as_double = |input| {
            let mut value = [0u8; 24];
            let hr = VariantChangeType(value.as_mut_ptr(), input, 0, VT_R8);
            if hr < 0 { return Err(crate::types::E_FAIL); }
            Ok(value.as_ptr().add(8).cast::<f64>().read_unaligned())
        };
        let result = as_double(left)?.powf(as_double(right)?);
        dest.cast::<u16>().write_unaligned(VT_R8);
        payload.cast::<f64>().write_unaligned(result);
        return Ok(());
    }
    if types.contains(&VT_INT) && types.contains(&VT_I8) {
        return Err(if op == BinaryOp::Mod { DISP_E_TYPEMISMATCH } else { DISP_E_BADVARTYPE });
    }
    if op == BinaryOp::Idiv && r == VT_EMPTY {
        return Err(DISP_E_BADVARTYPE);
    }
    if op == BinaryOp::Mod && l == VT_EMPTY && !matches!(r, VT_BSTR | VT_DATE | VT_EMPTY | VT_DECIMAL) {
        dest.cast::<u16>().write_unaligned(VT_I4);
        payload.cast::<i32>().write_unaligned(0);
        return Ok(());
    }
    let target = if types.contains(&VT_I8) {
        VT_I8
    } else if types == [VT_UI1; 2] {
        VT_UI1
    } else if types.iter().all(|&vt| matches!(vt, VT_EMPTY | VT_I2 | VT_UI1 | VT_BOOL)) {
        VT_I2
    } else {
        VT_I4
    };
    // VarIdiv converts to the result width first. VarMod always takes the
    // remainder in 64 bits and only then narrows the output.
    let work_type = if op == BinaryOp::Mod { VT_I8 } else { target };
    let as_integer = |input| {
        let mut value = [0u8; 24];
        let hr = VariantChangeType(value.as_mut_ptr(), input, 0, work_type);
        if hr < 0 { return Err(hr); }
        coerced_to_i64(&read_variant_value(value.as_ptr(), work_type)?)
    };
    let a = as_integer(left)?;
    let b = as_integer(right)?;
    if b == 0 { return Err(DISP_E_DIVBYZERO); }
    let result = if op == BinaryOp::Mod {
        // Widening also handles i64::MIN % -1 without a host trap.
        (i128::from(a) % i128::from(b)) as i64
    } else {
        a.checked_div(b).ok_or(DISP_E_OVERFLOW)?
    };
    write_scalar(&CoercedVal::I64(result), target, payload)?;
    dest.cast::<u16>().write_unaligned(target);
    Ok(())
}

unsafe fn binary_variant(left: *const u8, right: *const u8, out: *mut u8, op: BinaryOp) -> i32 {
    binary_inputs(left, right, out, |a, b, result| {
        variant_binary_value(a, b, result, op).map_or_else(|hr| hr, |()| crate::types::S_OK)
    })
}

pub unsafe extern "win64" fn VarIdiv(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary_variant(left, right, out, BinaryOp::Idiv)
}

pub unsafe extern "win64" fn VarMod(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary_variant(left, right, out, BinaryOp::Mod)
}

pub unsafe extern "win64" fn VarPow(left: *const u8, right: *const u8, out: *mut u8) -> i32 {
    binary_variant(left, right, out, BinaryOp::Pow)
}

/// Compare two scalar VARIANTs. Wine's VarCmp accepts VT_RESERVED as a
/// coercion hint, unlike VariantChangeTypeEx which rejects that bit.
pub unsafe extern "win64" fn VarCmp(
    left: *const u8, right: *const u8, lcid: u32, flags: u32,
) -> i32 {
    if left.is_null() || right.is_null() { return crate::types::E_INVALIDARG; }
    let lt = left.cast::<u16>().read_unaligned();
    let rt = right.cast::<u16>().read_unaligned();
    let (l, r) = (lt & VT_TYPEMASK, rt & VT_TYPEMASK);
    if (lt | rt) & !(VT_TYPEMASK | VT_RESERVED) != 0 || l > VT_INT || r > VT_I8 {
        return DISP_E_BADVARTYPE;
    }
    let types = [l, r];
    if types.iter().any(|&vt| matches!(vt, VT_I1 | VT_UI2 | VT_UI4 | VT_UI8
        | VT_DISPATCH | VT_VARIANT | VT_UNKNOWN | 15))
    {
        return DISP_E_TYPEMISMATCH;
    }
    if types.contains(&VT_ERROR) {
        return if l == r { 1 } else { DISP_E_TYPEMISMATCH };
    }
    if types.contains(&VT_NULL) { return 3; }
    let bstr = |p: *const u8| p.add(8).cast::<*const u16>().read_unaligned();
    if l == VT_BSTR && r == VT_BSTR {
        return VarBstrCmp(bstr(left), bstr(right), lcid, flags);
    }
    if types.contains(&VT_BSTR) {
        let (string, other, svt, ovt) = if l == VT_BSTR {
            (bstr(left), right, lt, rt)
        } else {
            (bstr(right), left, rt, lt)
        };
        let empty = string.is_null() || string.read_unaligned() == 0;
        let order = match (svt & VT_RESERVED != 0, ovt & VT_RESERVED != 0) {
            _ if ovt & VT_TYPEMASK == VT_EMPTY => if empty { 1 } else { 2 },
            (false, false) => 2,
            (true, false) => {
                let mut converted = [0u8; 24];
                let hr = VariantChangeTypeEx(converted.as_mut_ptr(), other, lcid, 0, VT_BSTR);
                if hr < 0 { return hr; }
                let cmp = VarBstrCmp(string, bstr(converted.as_ptr()), lcid, flags);
                VariantClear(converted.as_mut_ptr());
                cmp
            }
            (both, true) => {
                let mut n = 0.0;
                if empty || VarR8FromStr(string, lcid, 0, &mut n) < 0 {
                    2
                } else if both {
                    if n < 0.0 { 0 } else { 2 }
                } else {
                    3 // continue with numeric coercion below
                }
            }
        };
        if order != 3 {
            return if l != VT_BSTR && (0..=2).contains(&order) { 2 - order } else { order };
        }
    }
    let target = if types.contains(&VT_DECIMAL) {
        VT_DECIMAL
    } else if types.contains(&VT_BSTR) {
        VT_R8
    } else if types.contains(&VT_R4) {
        VT_R4
    } else if types.contains(&VT_R8) || types.contains(&VT_DATE) {
        VT_R8
    } else if types.contains(&VT_CY) {
        VT_CY
    } else {
        VT_I8
    };
    let compare = |vt: u16| {
        let mut a = [0u8; 24];
        let mut b = [0u8; 24];
        for (source, source_type, dest) in [(left, l, &mut a), (right, r, &mut b)] {
            let mut input = [0u8; 24];
            std::ptr::copy_nonoverlapping(source, input.as_mut_ptr(), 24);
            input.as_mut_ptr().cast::<u16>().write_unaligned(source_type);
            let hr = VariantChangeTypeEx(dest.as_mut_ptr(), input.as_ptr(), lcid, 0, vt);
            if hr < 0 { return hr; }
        }
        let (x, y) = (a.as_ptr().add(8), b.as_ptr().add(8));
        macro_rules! cmp {
            ($t:ty) => {{
                let (x, y) = (x.cast::<$t>().read_unaligned(), y.cast::<$t>().read_unaligned());
                if x == y { 1 } else if x < y { 0 } else { 2 }
            }};
        }
        match vt {
            VT_DECIMAL => VarDecCmp(a.as_ptr(), b.as_ptr()),
            VT_CY => VarCyCmp(x.cast::<i64>().read_unaligned(), y.cast::<i64>().read_unaligned()),
            VT_I8 => cmp!(i64),
            VT_R4 => cmp!(f32),
            _ => cmp!(f64),
        }
    };
    let result = compare(target);
    if result == DISP_E_OVERFLOW && target != VT_R8 && target != VT_CY {
        compare(VT_R8)
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automation_variant_division_modulus_and_power() {
        unsafe {
            let mut bytes = [0u8; 74];
            let l = bytes.as_mut_ptr().add(1);
            let r = l.add(24);
            let out = r.add(24);
            l.cast::<u16>().write_unaligned(VT_I2);
            l.add(8).cast::<i16>().write_unaligned(-11);
            r.cast::<u16>().write_unaligned(VT_UI1);
            r.add(8).write(3);
            assert_eq!(VarIdiv(l, r, out), 0);
            assert_eq!(out.cast::<u16>().read_unaligned(), VT_I2);
            assert_eq!(out.add(8).cast::<i16>().read_unaligned(), -3);
            assert_eq!(VarMod(l, r, out), 0);
            assert_eq!(out.add(8).cast::<i16>().read_unaligned(), -2);
            assert_eq!(VarPow(l, r, out), 0);
            assert_eq!(out.cast::<u16>().read_unaligned(), VT_R8);
            assert_eq!(out.add(8).cast::<f64>().read_unaligned(), -1331.0);
            r.add(8).write(0);
            assert_eq!(VarIdiv(l, r, out), DISP_E_DIVBYZERO);
            assert_eq!(out.cast::<u16>().read_unaligned(), VT_EMPTY);
            assert_eq!(VarMod(l, r, out), DISP_E_DIVBYZERO);
            for (p, value) in [(l, i64::MIN), (r, -1)] {
                p.cast::<u16>().write_unaligned(VT_I8);
                p.add(8).cast::<i64>().write_unaligned(value);
            }
            assert_eq!(VarIdiv(l, r, out), DISP_E_OVERFLOW);
            assert_eq!(VarMod(l, r, l), 0);
            assert_eq!(l.add(8).cast::<i64>().read_unaligned(), 0);
            l.cast::<u16>().write_unaligned(VT_BSTR);
            l.add(8).cast::<*mut u16>().write_unaligned(SysAllocString(crate::strings::to_wide_z("2").as_ptr()));
            assert_eq!(VarPow(l, r, l), 0);
            assert_eq!(l.add(8).cast::<f64>().read_unaligned(), 0.5);
            r.cast::<u16>().write_unaligned(VT_NULL);
            assert_eq!(VarIdiv(l, r, out), 0);
            assert_eq!(out.cast::<u16>().read_unaligned(), VT_NULL);
        }
    }

    #[test]
    fn automation_unary_operator_types_overflow_rounding_and_aliases() {
        unsafe {
            let mut buf = [0x77u8; 26];
            let v = buf.as_mut_ptr().add(1);
            let tag = v.cast::<u16>();
            let p = v.add(8);
            let mut out = [0u8; 24];
            tag.write_unaligned(VT_I2);
            p.cast::<i16>().write_unaligned(i16::MIN);
            assert_eq!(VarAbs(v, out.as_mut_ptr()), DISP_E_OVERFLOW);
            assert_eq!(VarNeg(v, v), 0);
            assert_eq!(tag.read_unaligned(), VT_I4);
            assert_eq!(p.cast::<i32>().read_unaligned(), 32768);
            p.cast::<i32>().write_unaligned(i32::MIN);
            assert_eq!(VarNeg(v, v), 0);
            assert_eq!(tag.read_unaligned(), VT_R8);
            assert_eq!(p.cast::<f64>().read_unaligned(), 2147483648.0);
            p.cast::<f64>().write_unaligned(-1.25);
            assert_eq!(VarFix(v, out.as_mut_ptr()), 0);
            assert_eq!(out.as_ptr().add(8).cast::<f64>().read_unaligned(), -1.0);
            assert_eq!(VarRound(v, 1, v), 0);
            assert_eq!(p.cast::<f64>().read_unaligned(), -1.3);
            assert_eq!(VarInt(v, v), 0);
            assert_eq!(p.cast::<f64>().read_unaligned(), -2.0);
            assert_eq!(VarAbs(v, v), 0);
            assert_eq!(p.cast::<f64>().read_unaligned(), 2.0);
            assert_eq!(VarNot(v, v), 0);
            assert_eq!(tag.read_unaligned(), VT_I4);
            assert_eq!(p.cast::<i32>().read_unaligned(), -3);
            tag.write_unaligned(VT_BSTR);
            p.cast::<*mut u16>().write_unaligned(SysAllocString(crate::strings::to_wide_z("True").as_ptr()));
            assert_eq!(VarNot(v, v), 0);
            assert_eq!(tag.read_unaligned(), VT_BOOL);
            assert_eq!(p.cast::<i16>().read_unaligned(), 0);
            DecVal { neg: true, scale: 2, mantissa: 199 }.write_to_variant(v);
            assert_eq!(VarInt(v, v), 0);
            assert_eq!(tag.read_unaligned(), VT_DECIMAL);
            assert_eq!((v.add(2).read(), v.add(3).read(), p.cast::<u64>().read_unaligned()), (0, 0x80, 2));
            tag.write_unaligned(VT_UI2);
            assert_eq!(VarNeg(v, out.as_mut_ptr()), DISP_E_TYPEMISMATCH);
            assert_eq!(out.as_ptr().cast::<u16>().read_unaligned(), VT_EMPTY);
            assert_eq!((buf[0], buf[25]), (0x77, 0x77));
        }
    }

    #[test]
    fn automation_variant_string_concat_and_compare_reserved_modes() {
        unsafe {
            let mut x = [0u8; 24];
            let mut y = [0u8; 24];
            let (l, r) = (x.as_mut_ptr(), y.as_mut_ptr());
            l.cast::<u16>().write_unaligned(VT_I4);
            l.add(8).cast::<i32>().write_unaligned(10);
            r.cast::<u16>().write_unaligned(VT_BSTR);
            let p = r.add(8).cast::<*mut u16>();
            p.write_unaligned(SysAllocString(crate::strings::to_wide_z("2").as_ptr()));
            assert_eq!(VarCmp(l, r, 0x409, 0), 0);
            assert_eq!(VarCmp(r, l, 0x409, 0), 2);
            l.cast::<u16>().write_unaligned(VT_I4 | VT_RESERVED);
            assert_eq!(VarCmp(l, r, 0x409, 0), 2);
            r.cast::<u16>().write_unaligned(VT_BSTR | VT_RESERVED);
            assert_eq!(VarCmp(l, r, 0x409, 0), 0);
            l.cast::<u16>().write_unaligned(VT_I4);
            assert_eq!(VarCmp(l, r, 0x409, 0), 0);
            r.cast::<u16>().write_unaligned(VT_BSTR);
            assert_eq!(VarCat(l, r, r), 0);
            assert_eq!(crate::strings::from_wide(p.read_unaligned()), "102");
            l.cast::<u16>().write_unaligned(VT_BOOL);
            l.add(8).cast::<i16>().write_unaligned(-1);
            assert_eq!(VarCat(r, l, r), 0);
            assert_eq!(crate::strings::from_wide(p.read_unaligned()), "102True");
            assert_eq!(VariantClear(r), 0);
            l.cast::<u16>().write_unaligned(VT_NULL);
            assert_eq!(VarCat(l, l, r), 0);
            assert_eq!(r.cast::<u16>().read_unaligned(), VT_NULL);
            assert_eq!(VarCmp(l, r, 0x409, 0), 3);
            DecVal { neg: false, scale: 0, mantissa: DEC_MAX_MANTISSA }.write_to_variant(l);
            DecVal { neg: false, scale: 0, mantissa: DEC_MAX_MANTISSA - 1 }.write_to_variant(r);
            assert_eq!(VarCmp(l, r, 0x409, 0), 2);
            assert_eq!(VarCmp(r, l, 0x409, 0), 0);
            assert_eq!(VarCmp(l, l, 0x409, 0), 1);
        }
    }

    #[test]
    fn automation_date_string_order_named_months_and_rejections() {
        use crate::strings::to_wide_z;
        unsafe {
            let mut date = 0.0;
            for (text, lcid, expected) in [
                ("1 am", 0x409, 1.0 / 24.0),
                ("00:00 p", 0x409, 0.5),
                ("13:00 AM", 0x409, 13.0 / 24.0),
                ("2 January, 1970", 0x409, 25570.0),
                ("2-Jan-1970", 0x409, 25570.0),
                ("6/30/2011\u{3000}1:20:34 PM", 0x409, 40724.55594907407),
                ("2013-05-14 02:04:12", 0x409, 41408.08625),
                ("02.01.1970", 0x407, 25570.0),
                ("02-13-1970", 0x407, 25612.0),
                ("1970-1-13", 0x409, 25581.0),
                ("1 1 50", 0x409, 18264.0),
                ("1.2.3 4 5 6", 0x409, 38812.04309027778),
            ] {
                assert_eq!(VarDateFromStr(to_wide_z(text).as_ptr(), lcid, 0, &mut date), 0, "{text}");
                assert!((date - expected).abs() < 1e-8, "{text}: {date} vs {expected}");
            }
            for bad in ["", "02.01.1970", "-1.1", "24:00", "1:60", "1 2 am", "1 am 2", "1:2 3:4",
                "1.2 3 4 am", "1 2 3 4", "2013-05-14 02:04:12.017000000", "1/1/2020 13:00 PM PM"] {
                date = 123.0;
                assert_eq!(VarDateFromStr(to_wide_z(bad).as_ptr(), 0x409, 0, &mut date), DISP_E_TYPEMISMATCH, "{bad}");
                assert_eq!(date, 0.0);
            }
            let input = to_wide_z("12/25/1899 6:00");
            assert_eq!(VarDateFromStr(input.as_ptr(), 0x409, 1, &mut date), 0);
            assert_eq!(date, 0.25);
            assert_eq!(VarDateFromStr(input.as_ptr(), 0x409, 2, &mut date), 0);
            assert_eq!(date, -5.0);
            assert_eq!(VarDateFromStr(input.as_ptr(), 0x409, 3, &mut date), crate::types::E_INVALIDARG);
            assert_eq!(date, -5.0);
            for (value, expected) in [
                (0.0, "12:00:00 AM"),
                (3.34, "1/2/1900 8:09:36 AM"),
                (-49192.24, "4/24/1765 5:45:36 AM"),
                (-657434.0, "1/1/100"),
                (-547803.0, "2/29/400"),
                (-109206.0, "12/31/1600"),
                (-109205.0, "1/1/1601"),
                (2958465.0, "12/31/9999"),
            ] {
                let mut bstr = std::ptr::null_mut();
                assert_eq!(VarBstrFromDate(value, 0x409, 0, &mut bstr), 0, "{value}");
                assert_eq!(crate::strings::from_wide(bstr), expected);
                SysFreeString(bstr);
            }
        }
    }

    #[test]
    fn automation_variant_uses_string_lcid_and_preserves_decimal_overlay() {
        unsafe {
            let mut storage = [0u8; 25];
            let v = storage.as_mut_ptr().add(1);
            v.cast::<u16>().write_unaligned(VT_BSTR);
            let p = v.add(8).cast::<*mut u16>();
            p.write_unaligned(SysAllocString(crate::strings::to_wide_z("-1.234,50").as_ptr()));
            assert_eq!(VariantChangeTypeEx(v, v, 0x407, 0, VT_DECIMAL), 0);
            assert_eq!(v.cast::<u16>().read_unaligned(), VT_DECIMAL);
            assert_eq!((v.add(2).read(), v.add(3).read()), (1, 0x80));
            assert_eq!(v.add(8).cast::<u64>().read_unaligned(), 12345);
            assert_eq!(VariantChangeTypeEx(v, v, 0x407, 0, VT_BSTR), 0);
            assert_eq!(crate::strings::from_wide(p.read_unaligned()), "-1234,5");
            assert_eq!(VariantClear(v), 0);
            v.cast::<u16>().write_unaligned(VT_BOOL);
            v.add(8).cast::<i16>().write_unaligned(-1);
            assert_eq!(VariantChangeTypeEx(v, v, 0x407, VARIANT_LOCALBOOL, VT_BSTR), 0);
            assert_eq!(crate::strings::from_wide(p.read_unaligned()), "Wahr");
            assert_eq!(VariantChangeTypeEx(v, v, 0x407, VARIANT_LOCALBOOL, VT_BOOL), 0);
            assert_eq!(v.add(8).cast::<i16>().read_unaligned(), -1);
            assert_eq!(VariantClear(v), 0);
        }
    }

    #[test]
    fn automation_unpacked_dates_roll_signed_fields_and_preserve_bounds() {
        unsafe {
            let mut storage = [0xa5u8; 20];
            let p = storage.as_mut_ptr().add(1).cast::<u16>();
            for (date, expected) in [
                (0.0, [1899, 12, 6, 30, 0, 0, 0, 0, 364]),
                (-0.25, [1899, 12, 6, 30, 6, 0, 0, 0, 364]),
                (-5.25, [1899, 12, 1, 25, 6, 0, 0, 0, 359]),
                (-657434.0, [100, 1, 5, 1, 0, 0, 0, 0, 1]),
                (29221.7508765432, [1980, 1, 2, 1, 18, 1, 16, 0, 1]),
                (2958465.999999, [9999, 12, 5, 31, 23, 59, 59, 0, 365]),
            ] {
                assert_eq!(VarUdateFromDate(date, 0, p), 0);
                assert_eq!(p.cast::<[u16; 9]>().read_unaligned(), expected);
            }
            let before = storage;
            for bad in [f64::NAN, f64::INFINITY, -657435.0, 2958466.0] {
                assert_eq!(VarUdateFromDate(bad, 0, p), crate::types::E_INVALIDARG);
            }
            assert_eq!(storage, before);
            for (y, m, d, h, min, sec, expected) in [
                (1980, 300, 1, 18, 1, 16, 38322.75087962963),
                (1980, -300, 1, 18, 1, 16, 20059.75087962963),
                (1980, 1, 3, -30, 1, 16, 29221.75087962963),
                (1980, 1, 1, 20, -119, 16, 29221.75087962963),
                (1980, 1, 1, 18, 3, -104, 29221.75087962963),
                (-1020, 12001, 1, 18, 1, 16, 29221.75087962963),
                (1980, 3, -59, 18, 1, 16, 29221.75087962963),
                (0, 1, 1, 0, 0, 0, 36526.0),
                (90, 12, 31, 0, 0, 0, 33238.0),
                (1899, 12, 25, 6, 0, 0, -5.25),
            ] {
                p.cast::<[i16; 9]>().write_unaligned([y, m, 13, d, h, min, sec, 999, 300]);
                let mut out = 0.0;
                assert_eq!(VarDateFromUdate(p, 0, &mut out), 0);
                assert!((out - expected).abs() < 1e-9, "{out} vs {expected}");
                assert_eq!(VarDateFromUdateEx(p, 0x407, VAR_TIMEVALUEONLY | VAR_DATEVALUEONLY, &mut out), 0);
                assert!((out - expected.fract().abs()).abs() < 1e-9);
                assert_eq!(VarDateFromUdate(p, VAR_DATEVALUEONLY, &mut out), 0);
                assert_eq!(out, expected.trunc());
            }
            assert_eq!((storage[0], storage[19]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn automation_month_and_weekday_names() {
        unsafe {
            let mut p = std::ptr::null_mut();
            assert_eq!(VarMonthName(2, 0, 0, &mut p), 0);
            assert_eq!(crate::strings::from_wide(p), "February");
            SysFreeString(p);
            assert_eq!(VarWeekdayName(1, 0, 2, 0, &mut p), 0);
            assert_eq!(crate::strings::from_wide(p), "Monday");
            SysFreeString(p);
            assert_eq!(VarWeekdayName(7, 1, 1, 0, &mut p), 0);
            assert_eq!(crate::strings::from_wide(p), "Sat");
            SysFreeString(p);
            assert_eq!(VarMonthName(13, 0, 0, &mut p), crate::types::E_INVALIDARG);
            assert_eq!(VarWeekdayName(0, 0, 1, 0, &mut p), crate::types::E_INVALIDARG);
            assert_eq!(VarWeekdayName(1, 0, 8, 0, &mut p), crate::types::E_INVALIDARG);
        }
    }

    #[test]
    fn automation_numeric_string_input_locales_and_boundaries() {
        use crate::strings::to_wide_z;
        unsafe {
            let mut bytes = [0xa5u8; 10];
            let p = bytes.as_mut_ptr().add(1);
            for (input, lcid, expected) in [
                ("2.5", 0x409, 2),
                ("1.234,5", 0x407, 1234),
                ("1,234.5", 0x409, 1234),
                ("+2.75e1", 0x409, 28),
                ("&H7fff", 0x409, 32767),
                ("&O10", 0x409, 8),
            ] {
                assert_eq!(VarI4FromStr(to_wide_z(input).as_ptr(), lcid, 0, p.cast()), 0, "{input}");
                assert_eq!(p.cast::<i32>().read_unaligned(), expected, "{input}");
            }
            assert_eq!(VarCyFromStr(to_wide_z("($1,234.50)").as_ptr(), 0x409, 0, p.cast()), 0);
            assert_eq!(p.cast::<i64>().read_unaligned(), -12_345_000);
            assert_eq!(VarUI8FromStr(to_wide_z("18446744073709551615").as_ptr(), 0x409, 0, p.cast()), 0);
            assert_eq!(p.cast::<u64>().read_unaligned(), u64::MAX);
            for input in ["", ".", "--1", "1e+", "1,2x", "(+2)", "3..0"] {
                assert_eq!(VarI4FromStr(to_wide_z(input).as_ptr(), 0x409, 0, p.cast()), DISP_E_TYPEMISMATCH, "{input}");
            }
            assert_eq!(VarI2FromStr(to_wide_z("32767.5").as_ptr(), 0x409, 0, p.cast()), DISP_E_OVERFLOW);
            assert_eq!(p.cast::<u64>().read_unaligned(), u64::MAX);
            assert_eq!(VarBoolFromStr(to_wide_z("falsch").as_ptr(), 0x407, VAR_LOCALBOOL, p.cast()), 0);
            assert_eq!(p.cast::<i16>().read_unaligned(), 0);
            assert_eq!(VarBoolFromStr(to_wide_z("Falsch").as_ptr(), 0x407, 0, p.cast()), DISP_E_TYPEMISMATCH);
            assert_eq!(VarBoolFromStr(to_wide_z("#True#").as_ptr(), 0x409, 0, p.cast()), DISP_E_TYPEMISMATCH);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn automation_numeric_bstr_precision_and_locales() {
        unsafe {
            let mut storage = [0x42u8; 10];
            let p = storage.as_mut_ptr().add(1).cast::<*mut u16>();
            let check = |hr: i32, expected: &str| {
                assert_eq!(hr, 0, "{expected}");
                let bstr = p.read_unaligned();
                assert!(!bstr.is_null());
                assert_eq!(crate::strings::from_wide(bstr), expected);
                assert_eq!(SysStringLen(bstr) as usize, expected.encode_utf16().count());
                SysFreeString(bstr);
            };
            check(VarBstrFromR4(1.0e8, 0x409, 0, p), "1E+08");
            check(VarBstrFromR8(5.6789e-11, 0x409, 0, p), "0.000000000056789");
            check(VarBstrFromR8(5.6789e-12, 0x409, 0, p), "5.6789E-12");
            check(VarBstrFromR8(-0.0, 0x409, 0, p), "0");
            check(VarBstrFromI8(i64::MIN, 0x409, 0, p), "-9223372036854775808");
            check(VarBstrFromUI8(u64::MAX, 0x409, 0, p), "18446744073709551615");
            check(VarBstrFromCy(-15_000, 0x407, 0, p), "-1,5");
            check(VarBstrFromBool(-1, 0x407, VAR_LOCALBOOL, p), "Wahr");
            check(VarBstrFromBool(0, 0x409, VAR_BOOLYESNO, p), "No");
            check(VarBstrFromI4(1234, 0x409, LOCALE_USE_NLS, p), "1,234.00");
            assert_eq!((storage[0], storage[9]), (0x42, 0x42));
        }
    }

    #[test]
    fn automation_bstr_wire_binary_null_and_empty() {
        unsafe {
            let flags = 2u32;
            let mut storage = [0xcccc_ccccu32; 10];
            let start = storage.as_mut_ptr().cast::<u8>();
            let buffer = start.add(1);
            let mut odd = [0u8; 10];
            let out = odd.as_mut_ptr().add(1).cast::<*mut u16>();
            out.write_unaligned(SysAllocStringLen(std::ptr::null(), 1));
            for (bytes, (unit_count, byte_count)) in [
                (None, (0, u32::MAX)),
                (Some(&[][..]), (0, 0)),
                (Some(&b"abc"[..]), (2, 3)),
                (Some(&b"a\0\0\0b\0"[..]), (3, 6)),
            ] {
                let string = bytes.map_or(std::ptr::null_mut(), |b| {
                    SysAllocStringByteLen(b.as_ptr(), b.len() as u32)
                });
                if byte_count == 3 {
                    assert_eq!(string.add(2).read_unaligned(), 0);
                    string.cast::<u8>().add(3).write(b'd');
                }
                let size = BSTR_UserSize(&flags, 1, &string);
                assert_eq!(size, 16 + 2 * unit_count);
                let end = start.add(size as usize);
                assert_eq!(BSTR_UserMarshal(&flags, buffer, &string), end);
                assert_eq!(storage[1..4], [unit_count, byte_count, unit_count]);
                assert_eq!(BSTR_UserUnmarshal(&flags, buffer, out), end);
                assert_eq!(out.read_unaligned().is_null(), bytes.is_none());
                if byte_count == 3 {
                    assert_eq!(std::slice::from_raw_parts(out.read_unaligned().cast::<u8>(), 4), b"abcd");
                }
                if let Some(bytes) = bytes {
                    assert_eq!(std::slice::from_raw_parts(out.read_unaligned().cast::<u8>(), bytes.len()), bytes);
                }
                SysFreeString(string);
            }
            let before = out.read_unaligned();
            storage[3] = 0xffff_ffff;
            assert_eq!(BSTR_UserUnmarshal(&flags, buffer, out), buffer);
            assert_eq!(storage[3], 0xffff_ffff);
            assert_eq!(out.read_unaligned(), before);
            BSTR_UserFree(&flags, out);
            assert!(out.read_unaligned().is_null());
        }
    }

    #[test]
    fn automation_bstr_reallocation_and_comparison() {
        unsafe {
            let mut a = SysAllocStringByteLen(b"abc".as_ptr(), 3);
            let b = SysAllocStringByteLen(b"abd".as_ptr(), 3);
            assert_eq!(VarBstrCmp(a, b, 0, 0), 0);
            assert_eq!(VarBstrCmp(b, a, 0, 0), 2);
            assert_eq!(VarBstrCmp(a, a, 0, 0), 1);
            assert_eq!(VarBstrCmp(std::ptr::null(), std::ptr::null(), 0, 0), 1);
            let old = a;
            assert_eq!(SysReAllocStringLen(&mut a, std::ptr::null(), u32::MAX), 0);
            assert_eq!(a, old);
            assert_eq!(SysReAllocStringLen(&mut a, std::ptr::null(), 4), 1);
            assert_eq!(std::slice::from_raw_parts(a.cast::<u8>(), 3), b"abc");
            assert_eq!(SysStringLen(a), 4);
            SysFreeString(a);
            SysFreeString(b);
            let upper = SysAllocString(crate::strings::to_wide_z("TEXT").as_ptr());
            let lower = SysAllocString(crate::strings::to_wide_z("text").as_ptr());
            assert_eq!(VarBstrCmp(upper, lower, 0x409, 1), 1);
            SysFreeString(upper);
            SysFreeString(lower);
        }
    }

    #[test]
    fn standard_dispatch_identity_aggregation_and_type_info_forwarding() {
        use crate::com::{com_add_ref, com_release, com_call_qi, com_call_release, ComObj, Guid};
        unsafe extern "win64" fn names(
            _info: *mut c_void, _names: *const *const u16, count: u32, ids: *mut i32,
        ) -> i32 {
            ids.write_unaligned(count as i32 + 17);
            0
        }
        unsafe extern "win64" fn invoke(
            _info: *mut c_void, instance: *mut c_void, id: i32, flags: u16,
            params: *mut u8, result: *mut u8, exception: *mut u8, error: *mut u32,
        ) -> i32 {
            if instance as usize != 0x1234 || id != -10 || flags != 2
                || params as usize != 3 || result as usize != 4 || exception as usize != 5 {
                return crate::types::E_FAIL;
            }
            error.write_unaligned(42);
            DISP_E_PARAMNOTFOUND
        }
        unsafe {
            let mut table = [0usize; 12];
            table[1] = com_add_ref::<()> as *const () as usize;
            table[2] = com_release::<()> as *const () as usize;
            table[10] = names as *const () as usize;
            table[11] = invoke as *const () as usize;
            crate::com::register_vtable_ptrs(&table);
            let info = ComObj::new(table.as_ptr(), ()).cast::<c_void>();
            let instance = 0x1234usize as *mut c_void;
            let null = std::ptr::null_mut();
            let mut inner = null;
            assert_eq!(CreateStdDispatch(null, instance, info, &mut inner), 0);
            let mut dispatch = null;
            assert_eq!(com_call_qi(inner, &crate::com::IID_IDispatch, &mut dispatch), 0);
            assert_ne!(inner, dispatch);
            let mut identity = null;
            assert_eq!(com_call_qi(dispatch, &crate::com::IID_IUnknown, &mut identity), 0);
            assert_eq!(identity, inner);
            assert_eq!(com_call_release(identity), 2);
            let mut output = null;
            assert_eq!(dispatch_type_info(dispatch, 1, 0, &mut output), DISP_E_BADINDEX);
            assert!(output.is_null());
            assert_eq!(dispatch_type_info(dispatch, 0, 0, &mut output), 0);
            assert_eq!(output, info);
            assert_eq!(com_call_release(output), 2);
            let iid = Guid::default();
            let mut id = 0;
            assert_eq!(dispatch_names(dispatch, &iid, std::ptr::null(), 3, 0, &mut id), 0);
            assert_eq!(id, 20);
            let mut error = 0;
            assert_eq!(dispatch_invoke(dispatch, -10, &iid, 0, 2, 3usize as *mut u8, 4usize as *mut u8,
                5usize as *mut u8, &mut error), DISP_E_PARAMNOTFOUND);
            assert_eq!(error, 42);
            assert_eq!(com_call_release(dispatch), 1);
            assert_eq!(com_call_release(inner), 0);

            let mut outer = null;
            let mut creator = null;
            assert_eq!(super::super::combase::CreateErrorInfo(&mut creator), 0);
            // ICreateErrorInfo is a secondary interface on the controlling object.
            assert_eq!(com_call_qi(creator, &crate::com::IID_IUnknown, &mut outer), 0);
            assert_eq!(com_call_release(creator), 1);
            assert_eq!(CreateStdDispatch(outer, instance, info, &mut inner), 0);
            assert_eq!(com_call_qi(inner, &crate::com::IID_IDispatch, &mut dispatch), 0);
            assert_eq!(com_call_qi(dispatch, &crate::com::IID_IUnknown, &mut identity), 0);
            assert_eq!(identity, outer);
            assert_eq!(com_call_release(identity), 2);
            assert_eq!(com_call_release(dispatch), 1);
            assert_eq!(com_call_release(inner), 0);
            assert_eq!(com_call_release(outer), 0);
            assert_eq!(com_call_release(info), 0);
        }
    }

    #[test]
    fn dispatch_reverse_order_named_arguments_and_error_index() {
        unsafe {
            let mut params = [0u8; 25];
            let mut variants = [0u8; 49];
            let mut result = [0u8; 25];
            let params = params.as_mut_ptr().add(1);
            let args = variants.as_mut_ptr().add(1);
            let out = result.as_mut_ptr().add(1);
            let id = -3i32; // DISPID_PROPERTYPUT
            params.cast::<*mut u8>().write_unaligned(args);
            params.add(8).cast::<*const i32>().write_unaligned(&id);
            params.add(16).cast::<u32>().write_unaligned(2);
            params.add(20).cast::<u32>().write_unaligned(1);
            args.cast::<u16>().write_unaligned(VT_I4);
            args.add(8).cast::<i32>().write_unaligned(400);
            args.add(24).cast::<u16>().write_unaligned(VT_I2);
            args.add(32).cast::<i16>().write_unaligned(17);
            let mut error = 99;
            assert_eq!(DispGetParam(params, 0, VT_I4, out, &mut error), 0);
            assert_eq!(out.add(8).cast::<i32>().read_unaligned(), 17);
            assert_eq!(DispGetParam(params, id as u32, VT_I4, out, &mut error), 0);
            assert_eq!(out.add(8).cast::<i32>().read_unaligned(), 400);
            assert_eq!(DispGetParam(params, 9, VT_I4, out, &mut error), DISP_E_PARAMNOTFOUND);
            assert_eq!(error, 99);
            assert_eq!(DispGetParam(params, 1, VT_UI1, out, &mut error), DISP_E_OVERFLOW);
            assert_eq!(error, 0);
            assert_eq!(out.add(8).cast::<i32>().read_unaligned(), 400);
            assert_eq!(VariantClear(out), 0);
        }
    }

    #[test]
    fn clear_custom_data_releases_nested_values_once() {
        unsafe {
            let mut data = [0u8; 17];
            let data = data.as_mut_ptr().add(1);
            let item = crate::misc::ole32::CoTaskMemAlloc(40).cast::<u8>();
            assert!(!item.is_null());
            item.write_bytes(0, 40);
            let mut info = std::ptr::null_mut();
            assert_eq!(crate::misc::combase::CreateErrorInfo(&mut info), 0);
            assert_eq!(crate::com::com_call_add_ref(info), 2);
            item.add(16).cast::<u16>().write_unaligned(VT_UNKNOWN);
            item.add(24).cast::<*mut c_void>().write_unaligned(info);
            data.cast::<u32>().write_unaligned(1);
            data.add(8).cast::<*mut u8>().write_unaligned(item);
            ClearCustData(data);
            ClearCustData(data);
            assert_eq!(data.cast::<u32>().read_unaligned(), 0);
            assert!(data.add(8).cast::<*mut u8>().read_unaligned().is_null());
            assert_eq!(crate::com::com_call_release(info), 0);
        }
    }

    #[test]
    fn automation_decimal_math_rounding_full_width_and_aliases() {
        unsafe {
            let decimal = |mantissa: u128, scale: u8, neg: bool| {
                let mut bytes = [0xa5u8; 18];
                let d = DecVal { mantissa, scale, neg };
                assert_eq!(write_dec_result(bytes.as_mut_ptr().add(1), Ok(d)), 0);
                bytes
            };
            let check = |raw: &[u8; 18], mantissa: u128, scale: u8, neg: bool| {
                let d = read_decimal(raw.as_ptr().add(1)).unwrap();
                assert_eq!((d.mantissa, d.scale, d.neg), (mantissa, scale, neg));
                assert_eq!((raw[0], raw[1], raw[2], raw[17]), (0xa5, 0xa5, 0xa5, 0xa5));
            };
            let mut a = decimal(15, 1, true);
            let b = decimal(301, 2, false);
            let x = a.as_mut_ptr().add(1);
            let y = b.as_ptr().add(1);
            assert_eq!(VarDecAdd(x, y, x), 0);
            check(&a, 151, 2, false);
            assert_eq!(VarDecSub(x, y, x), 0);
            check(&a, 150, 2, true);
            assert_eq!(VarDecFix(x, x), 0);
            check(&a, 1, 0, true);
            assert_eq!(VarDecNeg(x, x), 0);
            check(&a, 1, 0, false);
            assert_eq!(VarDecCmp(x, y), 0);
            assert_eq!(VarDecCmpR8(x, 1.0), 1);
            assert_eq!(VarDecCmp(std::ptr::null(), y), 3);

            let mut huge = decimal(DEC_MAX_MANTISSA, 0, false);
            let h = huge.as_mut_ptr().add(1);
            assert_eq!(VarDecAdd(h, x, h), DISP_E_OVERFLOW);
            check(&huge, DEC_MAX_MANTISSA, 0, false);
            assert_eq!(VarDecMul(h, h, h), DISP_E_OVERFLOW);
            let mut product = decimal(u64::MAX as u128, 1, false);
            let p = product.as_mut_ptr().add(1);
            let multiplier = decimal(20_000_000_000, 0, false);
            assert_eq!(VarDecMul(p, multiplier.as_ptr().add(1), p), 0);
            check(&product, u64::MAX as u128 * 2_000_000_000, 0, false);
            let fraction = decimal(1, 28, false);
            assert_eq!(VarDecCmp(h, fraction.as_ptr().add(1)), 2);

            let three = decimal(3, 0, false);
            assert_eq!(VarDecDiv(x, three.as_ptr().add(1), x), 0);
            check(&a, 10u128.pow(28) / 3, 28, false);
            let zero = decimal(0, 0, false);
            assert_eq!(VarDecDiv(x, zero.as_ptr().add(1), x), DISP_E_DIVBYZERO);
            let mut rounded = decimal(25, 1, true);
            let r = rounded.as_mut_ptr().add(1);
            assert_eq!(VarDecRound(r, -1, r), crate::types::E_INVALIDARG);
            assert_eq!(VarDecInt(r, x), 0);
            check(&a, 3, 0, true);
            assert_eq!(VarDecRound(r, 0, r), 0);
            check(&rounded, 2, 0, true);
            assert_eq!(VarDecAbs(r, r), 0);
            check(&rounded, 2, 0, false);
            assert_eq!(VarDecNeg(zero.as_ptr().add(1), r), 0);
            assert_eq!(rounded[4], 0x80); // Signed zero survives VarDecNeg.
        }
    }

    #[test]
    fn automation_bridge_table_and_ordinal_consistency() {
        use std::collections::HashSet;
        let mut names = HashSet::new();
        let mut ordinals = HashSet::new();
        for &(ordinal, name) in ORDINALS {
            assert!(names.insert(name), "duplicate Automation symbol {name}");
            assert!(ordinals.insert(ordinal), "duplicate Automation ordinal {ordinal}");
            let entry = crate::lookup("oleaut32.dll", name).unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!(crate::lookup_ordinal("oleaut32.dll", ordinal), Some(entry), "{name}");
        }
        for &(ordinal, name, entry) in &[
            (13, "VariantTimeToDosDateTime", crate::bridge_entry!(VariantTimeToDosDateTime)),
            (60, "VarI4FromR4", crate::bridge_entry!(VarI4FromR4)),
            (61, "VarI4FromR8", crate::bridge_entry!(VarI4FromR8)),
            (63, "VarI4FromDate", crate::bridge_entry!(VarI4FromDate)),
            (111, "VarBstrFromR4", crate::bridge_entry!(VarBstrFromR4)),
            (112, "VarBstrFromR8", crate::bridge_entry!(VarBstrFromR8)),
            (114, "VarBstrFromDate", crate::bridge_entry!(VarBstrFromDate)),
            (194, "VarDecFromR8", crate::bridge_entry!(VarDecFromR8)),
            (298, "VarDecCmpR8", crate::bridge_entry!(VarDecCmpR8)),
            (312, "VarCyCmpR8", crate::bridge_entry!(VarCyCmpR8)),
            (315, "VarR8Pow", crate::bridge_entry!(VarR8Pow)),
            (317, "VarR8Round", crate::bridge_entry!(VarR8Round)),
            (331, "VarUdateFromDate", crate::bridge_entry!(VarUdateFromDate)),
        ] {
            assert_eq!(crate::lookup("oleaut32.dll", name), Some(entry));
            assert_eq!(crate::lookup_ordinal("oleaut32.dll", ordinal), Some(entry));
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn automation_narrow_dirty_bits_and_mixed_registers() {
        unsafe {
            // Win64 does not promise that bits above the source width are clear.
            for (name, bits, expected) in [
                ("VarI4FromI1", 0x7abc_00ff, -1),
                ("VarI4FromUI1", 0xff00_01fe, 254),
                ("VarI4FromI2", 0x7012_8000, -32768),
                ("VarI4FromUI2", 0xdead_beef, 0xbeef),
                ("VarI4FromBool", 0x2468_ffff, -1),
            ] {
                let entry = crate::lookup("oleaut32.dll", name).unwrap();
                let call: unsafe extern "C" fn(u32, *mut i32) -> i32 = std::mem::transmute(entry);
                let mut result = 42;
                assert_eq!(call(bits, &mut result), crate::types::S_OK, "{name}");
                assert_eq!(result, expected, "{name}");
            }

            type Mixed = unsafe extern "C" fn(
                u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64,
                f64, f64, f64, f64,
            ) -> i32;
            let invoke = |ordinal, rcx, rdx, r8, xmm0, xmm1| {
                let entry = crate::lookup_ordinal("oleaut32.dll", ordinal).unwrap();
                let call: Mixed = std::mem::transmute(entry);
                call(rcx, rdx, r8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, xmm0, xmm1, -99.0, -99.0)
            };
            let mut val = [0x55u8; 12];
            let out = val.as_mut_ptr().add(1);
            let r4 = f64::from_bits(0x1000_0000_0000_0000 | u64::from((-1.5f32).to_bits()));
            assert_eq!(invoke(60, 0, out as u64, 0, r4, 100.0), crate::types::S_OK);
            assert_eq!(out.cast::<i32>().read_unaligned(), -2);
            assert_eq!(invoke(61, 0, out as u64, 0, 6.5, 100.0), crate::types::S_OK);
            assert_eq!(out.cast::<i32>().read_unaligned(), 6);
            assert_eq!(invoke(312, 20_000, 0, 0, -99.0, 2.0), 1);
            assert_eq!(invoke(315, 0, 0, out as u64, 2.0, 5.0), crate::types::S_OK);
            assert_eq!(out.cast::<f64>().read_unaligned(), 32.0);
            assert_eq!(invoke(317, 0, 1, out as u64, 2.25, 99.0), crate::types::S_OK);
            assert_eq!(out.cast::<f64>().read_unaligned(), 2.2);
            assert_eq!((val[0], val[9]), (0x55, 0x55));
        }
    }

    #[test]
    fn automation_decimal_binary_precision_and_nonfinite_inputs() {
        unsafe {
            for (f, scale, magnitude) in [
                (0.6_f32, 1, 6),
                (-0.6, 1, 6),
                (0.001, 3, 1),
                (0.006, 3, 6),
                (0.008, 3, 8),
                (0.005, 3, 5),
                (1.0, 0, 1),
                (16_777_216.0, 0, 16_777_216),
            ] {
                let mut standalone = [0xf5u8; 16];
                assert_eq!(VarDecFromR4(f, standalone.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(&standalone[..2], &[0xf5, 0xf5]);
                let decimal = read_decimal(standalone.as_ptr()).unwrap();
                assert_eq!((decimal.scale, decimal.mantissa, decimal.neg), (scale, magnitude, f < 0.0));

                let mut variant = [0u8; 24];
                let p = variant.as_mut_ptr();
                p.cast::<u16>().write_unaligned(VT_R4);
                p.add(8).cast::<f32>().write_unaligned(f);
                assert_eq!(VariantChangeType(p, p, 0, VT_DECIMAL), crate::types::S_OK);
                assert_eq!(p.cast::<u16>().read_unaligned(), VT_DECIMAL);
                assert_eq!(&variant[2..16], &standalone[2..]);
            }

            let mut decimal = [0xa5; 16];
            let p = decimal.as_mut_ptr();
            assert_eq!(VarDecFromR8(f64::NAN, p), DISP_E_BADVARTYPE);
            assert_eq!(VarDecFromR4(f32::INFINITY, p), DISP_E_OVERFLOW);
            assert_eq!(VarDecFromR8(2f64.powi(96), p), DISP_E_OVERFLOW);
            assert_eq!(decimal, [0xa5; 16]);
            assert_eq!(VarDecFromR8(2f64.powi(95), p), crate::types::S_OK);
            assert_eq!(read_decimal(p).unwrap().mantissa, 1u128 << 95);
            assert_eq!(VarDecFromR8(f64::from_bits(1), p), crate::types::S_OK);
            assert_eq!(read_decimal(p).unwrap().mantissa, 0);
            assert_eq!(VarDecFromR8(-0.6, p), crate::types::S_OK);
            let d = read_decimal(p).unwrap();
            assert_eq!((d.mantissa, d.scale, d.neg), (6, 1, true));
        }
    }

    #[test]
    fn automation_scalar_boundaries_and_odd_addresses() {
        use crate::types::{E_INVALIDARG, S_OK};
        unsafe {
            let mut bytes = [0xa5u8; 26];
            let p = bytes.as_mut_ptr().add(1);
            assert_eq!(VarUI1FromR8(-0.5, p), S_OK);
            assert_eq!(p.read(), 0);
            assert_eq!(VarUI1FromR8(-0.50001, p), DISP_E_OVERFLOW);
            assert_eq!(VarUI1FromR8(255.5, p), DISP_E_OVERFLOW);
            assert_eq!(VarUI1FromR8(254.5, p), S_OK);
            assert_eq!(p.read(), 254);
            assert_eq!(VarI1FromR8(-128.5, p.cast()), S_OK);
            assert_eq!(p.cast::<i8>().read(), -128);
            assert_eq!(VarI1FromR8(127.5, p.cast()), DISP_E_OVERFLOW);
            assert_eq!(VarI4FromR8(f64::NAN, p.cast()), DISP_E_OVERFLOW);
            assert_eq!(VarI4FromR8(1.0, std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(VarI8FromCy(-10_000, p.cast()), S_OK);
            assert_eq!(p.cast::<i64>().read_unaligned(), -2);
            assert_eq!(VarI8FromR8(2f64.powi(62), p.cast()), DISP_E_OVERFLOW);
            assert_eq!(VarUI8FromR8(2f64.powi(64), p.cast()), DISP_E_OVERFLOW);
            assert_eq!(VarI8FromUI8(u64::MAX, p.cast()), DISP_E_OVERFLOW);
            assert_eq!(VarR4FromR8(f64::MAX, p.cast()), DISP_E_OVERFLOW);
            assert_eq!(VarCyFromI8(i64::MAX, p.cast()), DISP_E_OVERFLOW);
            assert_eq!(VarCyMul(5_000, 3, p.cast()), S_OK);
            assert_eq!(p.cast::<i64>().read_unaligned(), 2);
            assert_eq!(VarCyRound(-15_000, 0, p.cast()), S_OK);
            assert_eq!(p.cast::<i64>().read_unaligned(), -20_000);
            assert_eq!(VarCyRound(123, -1, p.cast()), E_INVALIDARG);
            assert_eq!(VarCyInt(-1, p.cast()), S_OK);
            assert_eq!(p.cast::<i64>().read_unaligned(), -10_000);
            assert_eq!(VarCyFix(-1, p.cast()), S_OK);
            assert_eq!(p.cast::<i64>().read_unaligned(), 0);
            assert_eq!(VarCyAbs(i64::MIN, p.cast()), DISP_E_OVERFLOW);
            assert_eq!(VarCyCmp(i64::MIN, i64::MAX), DISP_E_OVERFLOW);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));

            // A standalone DECIMAL has a reserved WORD rather than a VARIANT tag.
            bytes.fill(0xa5);
            assert_eq!(VarDecFromCy(-12345, p), S_OK);
            assert_eq!(p.cast::<u16>().read_unaligned(), 0xa5a5);
            assert_eq!((p.add(2).read(), p.add(3).read()), (4, 0x80));
            assert_eq!(p.add(8).cast::<u64>().read_unaligned(), 12345);
            assert_eq!((bytes[0], bytes[17]), (0xa5, 0xa5));
            let mut n = 0;
            assert_eq!(VarCyFromDec(p, &mut n), S_OK);
            assert_eq!(n, -12345);
            p.add(2).write(29);
            assert_eq!(VarCyFromDec(p, &mut n), E_INVALIDARG);
            assert_eq!(VarCyFromDec(std::ptr::null(), &mut n), E_INVALIDARG);
            assert_eq!(n, -12345);

            // A variant DECIMAL overlays the tag at offset zero instead.
            VariantInit(p);
            p.cast::<u16>().write_unaligned(VT_CY);
            p.add(8).cast::<i64>().write_unaligned(-12345);
            assert_eq!(VariantChangeType(p, p, 0, VT_DECIMAL), S_OK);
            assert_eq!(p.cast::<u16>().read_unaligned(), VT_DECIMAL);
            assert_eq!((p.add(2).read(), p.add(3).read()), (4, 0x80));
            assert_eq!(p.add(8).cast::<u64>().read_unaligned(), 12345);
            assert_eq!(VariantClear(p), S_OK);
            assert_eq!((bytes[0], bytes[25]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn automation_bstr_binary_and_dos_date_roundtrip() {
        unsafe {
            let a = SysAllocStringByteLen(b"A\0B".as_ptr(), 3);
            let b = SysAllocStringByteLen(b"CD".as_ptr(), 2);
            let mut result = std::ptr::null_mut();
            assert_eq!(VarBstrCat(a, b, &mut result), crate::types::S_OK);
            assert_eq!(SysStringByteLen(result), 5);
            assert_eq!(std::slice::from_raw_parts(result.cast::<u8>(), 7), b"A\0BCD\0\0");
            for s in [a, b, result] {
                SysFreeString(s);
            }
            assert!(SysAllocStringLen(std::ptr::null(), u32::MAX).is_null());
            assert!(SysAllocStringByteLen(std::ptr::null(), u32::MAX).is_null());

            let d = (20 << 9) | (2 << 5) | 29; // 2000-02-29
            let t = (23 << 11) | (59 << 5) | 29;
            let mut v = 0.0;
            assert_eq!(DosDateTimeToVariantTime(d, t, &mut v), 1);
            let (mut back_d, mut back_t) = (0, 0);
            assert_eq!(VariantTimeToDosDateTime(v, &mut back_d, &mut back_t), 1);
            assert_eq!((back_d, back_t), (d, t));
            assert_eq!(DosDateTimeToVariantTime(120 << 9, 0, &mut v), 0);
            assert_eq!(VariantTimeToDosDateTime(f64::NAN, &mut back_d, &mut back_t), 0);
            assert_eq!((back_d, back_t), (d, t));
        }
    }

    #[test]
    fn variant_clear_frees_safearray_and_change_type_coerces() {
        unsafe {
            // 1. VariantClear frees VT_ARRAY | VT_I4 without leaking or hitting a stub.
            let mut bounds = [0u8; 8];
            (bounds.as_mut_ptr() as *mut u32).write_unaligned(4); // cElements = 4
            (bounds.as_mut_ptr().add(4) as *mut i32).write_unaligned(0); // lLbound = 0
            let psa = SafeArrayCreate(VT_I4, 1, bounds.as_ptr());
            assert!(!psa.is_null());
            let mut var = [0u8; 24];
            VariantInit(var.as_mut_ptr());
            (var.as_mut_ptr() as *mut u16).write_unaligned(0x2000 | VT_I4);
            (var.as_mut_ptr().add(8) as *mut *mut u8).write_unaligned(psa);
            assert_eq!(VariantClear(var.as_mut_ptr()), crate::types::S_OK);
            assert_eq!((var.as_ptr() as *const u16).read_unaligned(), VT_EMPTY);

            // 2. VariantChangeType: I4 -> BSTR -> R8 -> BOOL -> I2 (including in-place)
            let mut v_i4 = [0u8; 24];
            VariantInit(v_i4.as_mut_ptr());
            (v_i4.as_mut_ptr() as *mut u16).write_unaligned(VT_I4);
            (v_i4.as_mut_ptr().add(8) as *mut i32).write_unaligned(-42);

            let mut v_str = [0u8; 24];
            VariantInit(v_str.as_mut_ptr());
            assert_eq!(VariantChangeType(v_str.as_mut_ptr(), v_i4.as_ptr(), 0, VT_BSTR), crate::types::S_OK);
            assert_eq!((v_str.as_ptr() as *const u16).read_unaligned(), VT_BSTR);
            let bstr = (v_str.as_ptr().add(8) as *const *const u16).read_unaligned();
            assert_eq!(crate::strings::from_wide(bstr), "-42");

            // In-place BSTR -> R8
            assert_eq!(VariantChangeType(v_str.as_mut_ptr(), v_str.as_ptr(), 0, VT_R8), crate::types::S_OK);
            assert_eq!((v_str.as_ptr() as *const u16).read_unaligned(), VT_R8);
            assert_eq!((v_str.as_ptr().add(8) as *const f64).read_unaligned(), -42.0);

            // R8 -> BOOL (-1 = VARIANT_TRUE)
            let mut v_bool = [0u8; 24];
            VariantInit(v_bool.as_mut_ptr());
            assert_eq!(VariantChangeType(v_bool.as_mut_ptr(), v_str.as_ptr(), 0, VT_BOOL), crate::types::S_OK);
            assert_eq!((v_bool.as_ptr().add(8) as *const i16).read_unaligned(), -1);

            // Overflow check: -42 -> VT_UI4 returns DISP_E_OVERFLOW
            let mut v_u4 = [0u8; 24];
            VariantInit(v_u4.as_mut_ptr());
            assert_eq!(VariantChangeType(v_u4.as_mut_ptr(), v_i4.as_ptr(), 0, VT_UI4), DISP_E_OVERFLOW);

            // Halfway float rounding follows OLE Automation ties-to-even semantics.
            for (input, expected_i4) in [(0.5f64, 0i32), (-0.5, 0), (1.5, 2), (2.5, 2), (-2.5, -2)] {
                let mut vr = [0u8; 24];
                let mut vi = [0u8; 24];
                VariantInit(vr.as_mut_ptr());
                VariantInit(vi.as_mut_ptr());
                (vr.as_mut_ptr() as *mut u16).write_unaligned(VT_R8);
                (vr.as_mut_ptr().add(8) as *mut f64).write_unaligned(input);
                assert_eq!(VariantChangeType(vi.as_mut_ptr(), vr.as_ptr(), 0, VT_I4), crate::types::S_OK);
                assert_eq!((vi.as_ptr().add(8) as *const i32).read_unaligned(), expected_i4);
            }
            for (input, expected_u4) in [(0.5f64, 0u32), (1.5, 2), (2.5, 2)] {
                let mut vr = [0u8; 24];
                let mut vu = [0u8; 24];
                VariantInit(vr.as_mut_ptr());
                VariantInit(vu.as_mut_ptr());
                (vr.as_mut_ptr() as *mut u16).write_unaligned(VT_R8);
                (vr.as_mut_ptr().add(8) as *mut f64).write_unaligned(input);
                assert_eq!(VariantChangeType(vu.as_mut_ptr(), vr.as_ptr(), 0, VT_UI4), crate::types::S_OK);
                assert_eq!((vu.as_ptr().add(8) as *const u32).read_unaligned(), expected_u4);
            }
        }
    }

    #[test]
    fn variant_copy_copyind_and_clear_all_kinds_both_orders_no_double_free() {
        use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

        #[repr(C)]
        struct MockComObj {
            vtbl: *const usize,
            refs: AtomicU32,
        }
        unsafe extern "win64" fn mock_qi(
            _this: *mut MockComObj,
            _riid: *const c_void,
            _ppv: *mut *mut c_void,
        ) -> i32 {
            crate::types::E_NOINTERFACE
        }
        unsafe extern "win64" fn mock_add_ref(this: *mut MockComObj) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn mock_release(this: *mut MockComObj) -> u32 {
            let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
            assert!(prev > 0, "double Release detected on MockComObj");
            prev - 1
        }
        let com_vtbl: [usize; 3] = [
            mock_qi as *const () as usize,
            mock_add_ref as *const () as usize,
            mock_release as *const () as usize,
        ];

        // Mock IRecordInfo (19 vtable slots: 0..2 IUnknown, 5 RecordCopy, 16 RecordCreate, 18 RecordDestroy).
        #[repr(C)]
        struct MockRecInfo {
            vtbl: *const usize,
            refs: AtomicU32,
            live_records: AtomicI32,
        }
        unsafe extern "win64" fn ri_add_ref(this: *mut MockRecInfo) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn ri_release(this: *mut MockRecInfo) -> u32 {
            let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
            assert!(prev > 0, "double Release on MockRecInfo");
            prev - 1
        }
        unsafe extern "win64" fn ri_record_copy(
            _this: *mut MockRecInfo,
            src: *const u64,
            dst: *mut u64,
        ) -> i32 {
            if src.is_null() || dst.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::write_unaligned(dst, std::ptr::read_unaligned(src));
            crate::types::S_OK
        }
        unsafe extern "win64" fn ri_record_create(this: *mut MockRecInfo) -> *mut c_void {
            (*this).live_records.fetch_add(1, Ordering::AcqRel);
            crate::heap::alloc(8, true)
        }
        unsafe extern "win64" fn ri_record_destroy(
            this: *mut MockRecInfo,
            rec: *mut c_void,
        ) -> i32 {
            let prev = (*this).live_records.fetch_sub(1, Ordering::AcqRel);
            assert!(prev > 0, "double RecordDestroy detected");
            crate::heap::free(rec);
            crate::types::S_OK
        }
        let mut ri_vtbl = [0usize; 19];
        ri_vtbl[0] = mock_qi as *const () as usize;
        ri_vtbl[1] = ri_add_ref as *const () as usize;
        ri_vtbl[2] = ri_release as *const () as usize;
        ri_vtbl[IRECORDINFO_RECORD_COPY] = ri_record_copy as *const () as usize;
        ri_vtbl[IRECORDINFO_RECORD_CREATE] = ri_record_create as *const () as usize;
        ri_vtbl[IRECORDINFO_RECORD_DESTROY] = ri_record_destroy as *const () as usize;

        for clear_src_first in [true, false] {
            unsafe {
                // 1. VT_BSTR: deep copy & clear in both orders
                let w_hello = crate::strings::to_wide_z("HelloVariant");
                let mut src = [0u8; 24];
                let mut dst = [0u8; 24];
                VariantInit(src.as_mut_ptr());
                VariantInit(dst.as_mut_ptr());
                (src.as_mut_ptr() as *mut u16).write_unaligned(VT_BSTR);
                (src.as_mut_ptr().add(8) as *mut *mut u16)
                    .write_unaligned(SysAllocString(w_hello.as_ptr()));
                assert_eq!(VariantCopy(dst.as_mut_ptr(), src.as_ptr()), crate::types::S_OK);
                let src_p = (src.as_ptr().add(8) as *const *mut u16).read_unaligned();
                let dst_p = (dst.as_ptr().add(8) as *const *mut u16).read_unaligned();
                assert_ne!(src_p, dst_p);
                // Self-copy is a safe no-op.
                assert_eq!(VariantCopy(dst.as_mut_ptr(), dst.as_ptr()), crate::types::S_OK);
                assert_eq!((dst.as_ptr().add(8) as *const *mut u16).read_unaligned(), dst_p);

                if clear_src_first {
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                    assert_eq!(crate::strings::from_wide(dst_p), "HelloVariant");
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                } else {
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                    assert_eq!(crate::strings::from_wide(src_p), "HelloVariant");
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                }

                // 2. VT_ARRAY | VT_I4: deep copy via SafeArrayCopy & clear in both orders
                let psa = SafeArrayCreateVector(VT_I4, 0, 3);
                assert!(!psa.is_null());
                for (i, val) in [10i32, 20, 30].iter().enumerate() {
                    let idx = i as i32;
                    assert_eq!(
                        SafeArrayPutElement(psa, &idx, val as *const i32 as *const c_void),
                        crate::types::S_OK
                    );
                }
                VariantInit(src.as_mut_ptr());
                VariantInit(dst.as_mut_ptr());
                (src.as_mut_ptr() as *mut u16).write_unaligned(VT_ARRAY | VT_I4);
                (src.as_mut_ptr().add(8) as *mut *mut u8).write_unaligned(psa);
                assert_eq!(VariantCopy(dst.as_mut_ptr(), src.as_ptr()), crate::types::S_OK);
                let psa_dst = (dst.as_ptr().add(8) as *const *mut u8).read_unaligned();
                assert_ne!(psa, psa_dst);

                let check_i4_sa = |arr: *mut u8| {
                    for (i, expected) in [10i32, 20, 30].iter().enumerate() {
                        let idx = i as i32;
                        let mut got = 0i32;
                        assert_eq!(
                            SafeArrayGetElement(arr, &idx, &mut got as *mut i32 as *mut c_void),
                            crate::types::S_OK
                        );
                        assert_eq!(got, *expected);
                    }
                };
                if clear_src_first {
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                    check_i4_sa(psa_dst);
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                } else {
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                    check_i4_sa(psa);
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                }

                // 3. VT_ARRAY | VT_BSTR: deep-copies both SAFEARRAY and each BSTR element
                let psa_bstr = SafeArrayCreateVector(VT_BSTR, 0, 2);
                let mut raw_data: *mut c_void = std::ptr::null_mut();
                assert_eq!(SafeArrayAccessData(psa_bstr, &mut raw_data), crate::types::S_OK);
                let b0 = SysAllocString(crate::strings::to_wide_z("alpha").as_ptr());
                let b1 = SysAllocString(crate::strings::to_wide_z("beta").as_ptr());
                (raw_data as *mut *mut u16).write_unaligned(b0);
                (raw_data as *mut *mut u16).add(1).write_unaligned(b1);
                assert_eq!(SafeArrayUnaccessData(psa_bstr), crate::types::S_OK);

                VariantInit(src.as_mut_ptr());
                VariantInit(dst.as_mut_ptr());
                (src.as_mut_ptr() as *mut u16).write_unaligned(VT_ARRAY | VT_BSTR);
                (src.as_mut_ptr().add(8) as *mut *mut u8).write_unaligned(psa_bstr);
                assert_eq!(VariantCopy(dst.as_mut_ptr(), src.as_ptr()), crate::types::S_OK);
                let psa_bstr_dst = (dst.as_ptr().add(8) as *const *mut u8).read_unaligned();
                assert_ne!(psa_bstr, psa_bstr_dst);

                let check_bstr_sa = |arr: *mut u8| {
                    let mut p: *mut c_void = std::ptr::null_mut();
                    assert_eq!(SafeArrayAccessData(arr, &mut p), crate::types::S_OK);
                    let s0 = (p as *const *const u16).read_unaligned();
                    let s1 = (p as *const *const u16).add(1).read_unaligned();
                    assert_eq!(crate::strings::from_wide(s0), "alpha");
                    assert_eq!(crate::strings::from_wide(s1), "beta");
                    assert_eq!(SafeArrayUnaccessData(arr), crate::types::S_OK);
                };
                if clear_src_first {
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                    check_bstr_sa(psa_bstr_dst);
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                } else {
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                    check_bstr_sa(psa_bstr);
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                }

                // 4. VT_UNKNOWN and VT_DISPATCH: AddRef on copy, Release on clear in both orders
                for vt_com in [VT_UNKNOWN, VT_DISPATCH] {
                    let mut obj = MockComObj {
                        vtbl: com_vtbl.as_ptr(),
                        refs: AtomicU32::new(1),
                    };
                    let obj_ptr = &mut obj as *mut MockComObj as *mut c_void;
                    VariantInit(src.as_mut_ptr());
                    VariantInit(dst.as_mut_ptr());
                    (src.as_mut_ptr() as *mut u16).write_unaligned(vt_com);
                    (src.as_mut_ptr().add(8) as *mut *mut c_void).write_unaligned(obj_ptr);

                    assert_eq!(VariantCopy(dst.as_mut_ptr(), src.as_ptr()), crate::types::S_OK);
                    assert_eq!(obj.refs.load(Ordering::Acquire), 2);
                    if clear_src_first {
                        assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                        assert_eq!(obj.refs.load(Ordering::Acquire), 1);
                        assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                    } else {
                        assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                        assert_eq!(obj.refs.load(Ordering::Acquire), 1);
                        assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                    }
                    assert_eq!(obj.refs.load(Ordering::Acquire), 0);
                }

                // 5. VT_BYREF (scalar, BSTR, SAFEARRAY, IUnknown, VT_VARIANT):
                //    VariantCopy copies pointer without taking ownership;
                //    VariantCopyInd dereferences into an owned copy.
                let mut i4_target = 777i32;
                let mut byref_i4 = [0u8; 24];
                VariantInit(byref_i4.as_mut_ptr());
                (byref_i4.as_mut_ptr() as *mut u16).write_unaligned(VT_BYREF | VT_I4);
                (byref_i4.as_mut_ptr().add(8) as *mut *mut i32).write_unaligned(&mut i4_target);

                let mut byref_copy = [0u8; 24];
                VariantInit(byref_copy.as_mut_ptr());
                assert_eq!(VariantCopy(byref_copy.as_mut_ptr(), byref_i4.as_ptr()), crate::types::S_OK);
                assert_eq!((byref_copy.as_ptr() as *const u16).read_unaligned(), VT_BYREF | VT_I4);
                assert_eq!(
                    (byref_copy.as_ptr().add(8) as *const *mut i32).read_unaligned(),
                    &mut i4_target as *mut i32
                );

                // VariantCopyInd resolves VT_BYREF|VT_I4 -> owned VT_I4 (also in-place!).
                let mut ind_out = [0u8; 24];
                VariantInit(ind_out.as_mut_ptr());
                assert_eq!(VariantCopyInd(ind_out.as_mut_ptr(), byref_i4.as_ptr()), crate::types::S_OK);
                assert_eq!((ind_out.as_ptr() as *const u16).read_unaligned(), VT_I4);
                assert_eq!((ind_out.as_ptr().add(8) as *const i32).read_unaligned(), 777);
                assert_eq!(VariantCopyInd(byref_copy.as_mut_ptr(), byref_copy.as_ptr()), crate::types::S_OK);
                assert_eq!((byref_copy.as_ptr() as *const u16).read_unaligned(), VT_I4);
                assert_eq!((byref_copy.as_ptr().add(8) as *const i32).read_unaligned(), 777);
                assert_eq!(VariantClear(byref_i4.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(VariantClear(byref_copy.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(VariantClear(ind_out.as_mut_ptr()), crate::types::S_OK);

                // VT_BYREF | VT_ARRAY | VT_I4: VariantCopy does not free; VariantCopyInd deep-copies.
                let mut sa_owner = SafeArrayCreateVector(VT_I4, 0, 1);
                let idx0 = 0i32;
                let v99 = 99i32;
                assert_eq!(SafeArrayPutElement(sa_owner, &idx0, &v99 as *const i32 as *const c_void), crate::types::S_OK);
                let mut byref_sa = [0u8; 24];
                VariantInit(byref_sa.as_mut_ptr());
                (byref_sa.as_mut_ptr() as *mut u16).write_unaligned(VT_BYREF | VT_ARRAY | VT_I4);
                (byref_sa.as_mut_ptr().add(8) as *mut *mut *mut u8).write_unaligned(&mut sa_owner);

                let mut byref_sa_copy = [0u8; 24];
                VariantInit(byref_sa_copy.as_mut_ptr());
                assert_eq!(VariantCopy(byref_sa_copy.as_mut_ptr(), byref_sa.as_ptr()), crate::types::S_OK);
                assert_eq!(VariantCopyInd(ind_out.as_mut_ptr(), byref_sa.as_ptr()), crate::types::S_OK);
                assert_eq!((ind_out.as_ptr() as *const u16).read_unaligned(), VT_ARRAY | VT_I4);
                let ind_psa = (ind_out.as_ptr().add(8) as *const *mut u8).read_unaligned();
                assert_ne!(ind_psa, sa_owner);

                // Clearing both VT_BYREF variants must NOT destroy `sa_owner`.
                assert_eq!(VariantClear(byref_sa.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(VariantClear(byref_sa_copy.as_mut_ptr()), crate::types::S_OK);
                let mut check = 0i32;
                assert_eq!(SafeArrayGetElement(sa_owner, &idx0, &mut check as *mut i32 as *mut c_void), crate::types::S_OK);
                assert_eq!(check, 99);
                if clear_src_first {
                    assert_eq!(SafeArrayDestroy(sa_owner), crate::types::S_OK);
                    assert_eq!(SafeArrayGetElement(ind_psa, &idx0, &mut check as *mut i32 as *mut c_void), crate::types::S_OK);
                    assert_eq!(check, 99);
                    assert_eq!(VariantClear(ind_out.as_mut_ptr()), crate::types::S_OK);
                } else {
                    assert_eq!(VariantClear(ind_out.as_mut_ptr()), crate::types::S_OK);
                    assert_eq!(SafeArrayGetElement(sa_owner, &idx0, &mut check as *mut i32 as *mut c_void), crate::types::S_OK);
                    assert_eq!(check, 99);
                    assert_eq!(SafeArrayDestroy(sa_owner), crate::types::S_OK);
                }

                // VT_BYREF | VT_UNKNOWN: VariantCopy leaves refs=1; VariantCopyInd AddRefs to 2.
                let mut ref_obj = MockComObj { vtbl: com_vtbl.as_ptr(), refs: AtomicU32::new(1) };
                let mut ref_obj_ptr = &mut ref_obj as *mut MockComObj as *mut c_void;
                let mut byref_unk = [0u8; 24];
                VariantInit(byref_unk.as_mut_ptr());
                (byref_unk.as_mut_ptr() as *mut u16).write_unaligned(VT_BYREF | VT_UNKNOWN);
                (byref_unk.as_mut_ptr().add(8) as *mut *mut *mut c_void).write_unaligned(&mut ref_obj_ptr);
                assert_eq!(VariantCopy(dst.as_mut_ptr(), byref_unk.as_ptr()), crate::types::S_OK);
                assert_eq!(ref_obj.refs.load(Ordering::Acquire), 1);
                assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(ref_obj.refs.load(Ordering::Acquire), 1);
                assert_eq!(VariantCopyInd(dst.as_mut_ptr(), byref_unk.as_ptr()), crate::types::S_OK);
                assert_eq!((dst.as_ptr() as *const u16).read_unaligned(), VT_UNKNOWN);
                assert_eq!(ref_obj.refs.load(Ordering::Acquire), 2);
                assert_eq!(VariantClear(byref_unk.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(ref_obj.refs.load(Ordering::Acquire), 2);
                assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(ref_obj.refs.load(Ordering::Acquire), 1);

                // VT_BYREF | VT_VARIANT pointing to an owned VT_BSTR resolves cleanly.
                let mut inner_bstr_v = [0u8; 24];
                VariantInit(inner_bstr_v.as_mut_ptr());
                (inner_bstr_v.as_mut_ptr() as *mut u16).write_unaligned(VT_BSTR);
                (inner_bstr_v.as_mut_ptr().add(8) as *mut *mut u16)
                    .write_unaligned(SysAllocString(crate::strings::to_wide_z("Nested").as_ptr()));
                let mut byref_var = [0u8; 24];
                VariantInit(byref_var.as_mut_ptr());
                (byref_var.as_mut_ptr() as *mut u16).write_unaligned(VT_BYREF | VT_VARIANT);
                (byref_var.as_mut_ptr().add(8) as *mut *mut u8).write_unaligned(inner_bstr_v.as_mut_ptr());
                assert_eq!(VariantCopyInd(dst.as_mut_ptr(), byref_var.as_ptr()), crate::types::S_OK);
                assert_eq!((dst.as_ptr() as *const u16).read_unaligned(), VT_BSTR);
                let resolved_b = (dst.as_ptr().add(8) as *const *const u16).read_unaligned();
                assert_ne!(resolved_b, (inner_bstr_v.as_ptr().add(8) as *const *const u16).read_unaligned());
                assert_eq!(VariantClear(byref_var.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(VariantClear(inner_bstr_v.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(crate::strings::from_wide(resolved_b), "Nested");
                assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

                // 6. VT_RECORD: copies via IRecordInfo::RecordCreate + RecordCopy, clears via RecordDestroy + Release.
                let mut rec_info = MockRecInfo {
                    vtbl: ri_vtbl.as_ptr(),
                    refs: AtomicU32::new(1),
                    live_records: AtomicI32::new(0),
                };
                let rec_info_ptr = &mut rec_info as *mut MockRecInfo as *mut c_void;
                let rec0 = ri_record_create(&mut rec_info);
                (rec0 as *mut u64).write_unaligned(0xDEAD_BEEF_CAFE_BABE);
                VariantInit(src.as_mut_ptr());
                VariantInit(dst.as_mut_ptr());
                (src.as_mut_ptr() as *mut u16).write_unaligned(VT_RECORD);
                (src.as_mut_ptr().add(8) as *mut *mut c_void).write_unaligned(rec0);
                (src.as_mut_ptr().add(16) as *mut *mut c_void).write_unaligned(rec_info_ptr);

                assert_eq!(VariantCopy(dst.as_mut_ptr(), src.as_ptr()), crate::types::S_OK);
                let rec1 = (dst.as_ptr().add(8) as *const *mut c_void).read_unaligned();
                assert_ne!(rec0, rec1);
                assert_eq!(rec_info.refs.load(Ordering::Acquire), 2);
                assert_eq!(rec_info.live_records.load(Ordering::Acquire), 2);

                if clear_src_first {
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                    assert_eq!(rec_info.live_records.load(Ordering::Acquire), 1);
                    assert_eq!((rec1 as *const u64).read_unaligned(), 0xDEAD_BEEF_CAFE_BABE);
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                } else {
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                    assert_eq!(rec_info.live_records.load(Ordering::Acquire), 1);
                    assert_eq!((rec0 as *const u64).read_unaligned(), 0xDEAD_BEEF_CAFE_BABE);
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                }
                assert_eq!(rec_info.refs.load(Ordering::Acquire), 0);
                assert_eq!(rec_info.live_records.load(Ordering::Acquire), 0);

                // Invalid VT_RECORD (non-null pvRecord with null pRecInfo) fails loudly with DISP_E_BADVARTYPE.
                let mut bad_rec = [0u8; 24];
                VariantInit(bad_rec.as_mut_ptr());
                (bad_rec.as_mut_ptr() as *mut u16).write_unaligned(VT_RECORD);
                (bad_rec.as_mut_ptr().add(8) as *mut usize).write_unaligned(0x1234);
                assert_eq!(VariantCopy(dst.as_mut_ptr(), bad_rec.as_ptr()), DISP_E_BADVARTYPE);

                // 7. SafeArrayPutElement / SafeArrayGetElement deep-copy BSTRs, AddRef COM, and copy VARIANTs.
                let sa_b = SafeArrayCreateVector(VT_BSTR, 0, 1);
                let idx0 = 0i32;
                let src_b0 = SysAllocString(crate::strings::to_wide_z("first").as_ptr());
                let src_b1 = SysAllocString(crate::strings::to_wide_z("second").as_ptr());
                assert_eq!(SafeArrayPutElement(sa_b, &idx0, src_b0 as *const c_void), crate::types::S_OK);
                // Overwriting replaces and frees the first internal copy.
                assert_eq!(SafeArrayPutElement(sa_b, &idx0, src_b1 as *const c_void), crate::types::S_OK);
                SysFreeString(src_b0);
                SysFreeString(src_b1);
                let mut got_b: *mut u16 = std::ptr::null_mut();
                assert_eq!(
                    SafeArrayGetElement(sa_b, &idx0, &mut got_b as *mut *mut u16 as *mut c_void),
                    crate::types::S_OK
                );
                assert!(!got_b.is_null());
                if clear_src_first {
                    assert_eq!(SafeArrayDestroy(sa_b), crate::types::S_OK);
                    assert_eq!(crate::strings::from_wide(got_b), "second");
                    SysFreeString(got_b);
                } else {
                    assert_eq!(crate::strings::from_wide(got_b), "second");
                    SysFreeString(got_b);
                    assert_eq!(SafeArrayDestroy(sa_b), crate::types::S_OK);
                }

                // SafeArrayPutElement / SafeArrayGetElement on VT_UNKNOWN: AddRef on put & get, Release on overwrite/destroy.
                let sa_u = SafeArrayCreateVector(VT_UNKNOWN, 0, 1);
                let mut com_elem = MockComObj { vtbl: com_vtbl.as_ptr(), refs: AtomicU32::new(1) };
                let com_ptr = &mut com_elem as *mut MockComObj as *mut c_void;
                assert_eq!(SafeArrayPutElement(sa_u, &idx0, com_ptr), crate::types::S_OK);
                assert_eq!(com_elem.refs.load(Ordering::Acquire), 2);
                // Self-overwrite preserves refcount cleanly.
                assert_eq!(SafeArrayPutElement(sa_u, &idx0, com_ptr), crate::types::S_OK);
                assert_eq!(com_elem.refs.load(Ordering::Acquire), 2);
                let mut got_u: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    SafeArrayGetElement(sa_u, &idx0, &mut got_u as *mut *mut c_void as *mut c_void),
                    crate::types::S_OK
                );
                assert_eq!(got_u, com_ptr);
                assert_eq!(com_elem.refs.load(Ordering::Acquire), 3);
                assert_eq!(SafeArrayDestroy(sa_u), crate::types::S_OK);
                assert_eq!(com_elem.refs.load(Ordering::Acquire), 2);
                crate::com::com_call_release(got_u);
                assert_eq!(com_elem.refs.load(Ordering::Acquire), 1);

                // SafeArrayPutElement / SafeArrayGetElement on VT_VARIANT with owned BSTR.
                let sa_v = SafeArrayCreateVector(VT_VARIANT, 0, 1);
                let mut elem_v = [0u8; 24];
                VariantInit(elem_v.as_mut_ptr());
                (elem_v.as_mut_ptr() as *mut u16).write_unaligned(VT_BSTR);
                (elem_v.as_mut_ptr().add(8) as *mut *mut u16)
                    .write_unaligned(SysAllocString(crate::strings::to_wide_z("var-in-sa").as_ptr()));
                assert_eq!(SafeArrayPutElement(sa_v, &idx0, elem_v.as_ptr() as *const c_void), crate::types::S_OK);
                assert_eq!(VariantClear(elem_v.as_mut_ptr()), crate::types::S_OK);
                let mut got_v = [0u8; 24];
                assert_eq!(SafeArrayGetElement(sa_v, &idx0, got_v.as_mut_ptr() as *mut c_void), crate::types::S_OK);
                assert_eq!(SafeArrayDestroy(sa_v), crate::types::S_OK);
                assert_eq!((got_v.as_ptr() as *const u16).read_unaligned(), VT_BSTR);
                let got_vb = (got_v.as_ptr().add(8) as *const *const u16).read_unaligned();
                assert_eq!(crate::strings::from_wide(got_vb), "var-in-sa");
                assert_eq!(VariantClear(got_v.as_mut_ptr()), crate::types::S_OK);

                // 8. VariantChangeType propagates DISP_E_ARRAYISLOCKED without clobbering locked dst.
                let locked_sa = SafeArrayCreateVector(VT_I4, 0, 1);
                assert_eq!(SafeArrayLock(locked_sa), crate::types::S_OK);
                let mut locked_dst = [0u8; 24];
                VariantInit(locked_dst.as_mut_ptr());
                (locked_dst.as_mut_ptr() as *mut u16).write_unaligned(VT_ARRAY | VT_I4);
                (locked_dst.as_mut_ptr().add(8) as *mut *mut u8).write_unaligned(locked_sa);
                let mut src_num = [0u8; 24];
                VariantInit(src_num.as_mut_ptr());
                (src_num.as_mut_ptr() as *mut u16).write_unaligned(VT_I4);
                (src_num.as_mut_ptr().add(8) as *mut i32).write_unaligned(123);
                assert_eq!(
                    VariantChangeType(locked_dst.as_mut_ptr(), src_num.as_ptr(), 0, VT_BSTR),
                    DISP_E_ARRAYISLOCKED
                );
                assert_eq!((locked_dst.as_ptr() as *const u16).read_unaligned(), VT_ARRAY | VT_I4);
                assert_eq!((locked_dst.as_ptr().add(8) as *const *mut u8).read_unaligned(), locked_sa);
                assert_eq!(SafeArrayUnlock(locked_sa), crate::types::S_OK);
                assert_eq!(VariantClear(locked_dst.as_mut_ptr()), crate::types::S_OK);
            }
        }
    }

    #[test]
    fn error_info_thread_local_refcount_and_ordinals() {
        use std::sync::atomic::{AtomicU32, Ordering};

        #[repr(C)]
        struct MockErrInfo {
            vtbl: *const usize,
            refs: AtomicU32,
        }
        unsafe extern "win64" fn mock_qi(_this: *mut MockErrInfo, _iid: *const u8, _out: *mut *mut c_void) -> i32 {
            crate::types::E_NOINTERFACE
        }
        unsafe extern "win64" fn mock_addref(this: *mut MockErrInfo) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn mock_release(this: *mut MockErrInfo) -> u32 {
            (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
        }

        let vtbl = [
            mock_qi as *const () as usize,
            mock_addref as *const () as usize,
            mock_release as *const () as usize,
        ];

        unsafe {
            // Ordinal #200 and #201 resolve to GetErrorInfo / SetErrorInfo.
            assert_eq!(
                crate::lookup_ordinal("oleaut32.dll", 200),
                crate::lookup("oleaut32.dll", "GetErrorInfo")
            );
            assert_eq!(
                crate::lookup_ordinal("oleaut32.dll", 201),
                crate::lookup("oleaut32.dll", "SetErrorInfo")
            );
            assert!(crate::lookup_ordinal("oleaut32.dll", 200).is_some());
            assert!(crate::lookup_ordinal("oleaut32.dll", 201).is_some());

            // Clear any prior state, verify empty -> S_FALSE + NULL (including unaligned output).
            assert_eq!(SetErrorInfo(0, std::ptr::null_mut()), crate::types::S_OK);
            let mut raw_out = [0xFFu8; std::mem::size_of::<*mut c_void>() + 1];
            let odd_out = raw_out.as_mut_ptr().add(1) as *mut *mut c_void;
            assert_eq!(GetErrorInfo(0, odd_out), crate::types::S_FALSE);
            assert!(std::ptr::read_unaligned(odd_out).is_null());

            // Invalid reserved arg or null out-pointer fails with E_INVALIDARG.
            assert_eq!(SetErrorInfo(1, std::ptr::null_mut()), crate::types::E_INVALIDARG);
            assert_eq!(GetErrorInfo(1, odd_out), crate::types::E_INVALIDARG);
            assert_eq!(GetErrorInfo(0, std::ptr::null_mut()), crate::types::E_INVALIDARG);

            // SetErrorInfo AddRefs; self-assignment preserves refcount; GetErrorInfo transfers ownership and clears slot.
            let mut obj1 = MockErrInfo { vtbl: vtbl.as_ptr(), refs: AtomicU32::new(1) };
            let mut obj2 = MockErrInfo { vtbl: vtbl.as_ptr(), refs: AtomicU32::new(1) };
            let p1 = &mut obj1 as *mut MockErrInfo as *mut c_void;
            let p2 = &mut obj2 as *mut MockErrInfo as *mut c_void;

            assert_eq!(SetErrorInfo(0, p1), crate::types::S_OK);
            assert_eq!(obj1.refs.load(Ordering::Acquire), 2);
            assert_eq!(SetErrorInfo(0, p1), crate::types::S_OK);
            assert_eq!(obj1.refs.load(Ordering::Acquire), 2);
            // Replacing with obj2 AddRefs obj2 and Releases obj1.
            assert_eq!(SetErrorInfo(0, p2), crate::types::S_OK);
            assert_eq!(obj1.refs.load(Ordering::Acquire), 1);
            assert_eq!(obj2.refs.load(Ordering::Acquire), 2);

            // Another thread sees an empty slot (thread-local isolation).
            let other_res = std::thread::spawn(|| {
                let mut out: *mut c_void = 0x1234usize as *mut c_void;
                let hr = GetErrorInfo(0, &mut out);
                (hr, out as usize)
            })
            .join()
            .unwrap();
            assert_eq!(other_res, (crate::types::S_FALSE, 0));

            // Original thread retrieves obj2 with ownership transferred (no extra AddRef), leaving slot empty.
            assert_eq!(GetErrorInfo(0, odd_out), crate::types::S_OK);
            assert_eq!(std::ptr::read_unaligned(odd_out), p2);
            assert_eq!(obj2.refs.load(Ordering::Acquire), 2);
            assert_eq!(GetErrorInfo(0, odd_out), crate::types::S_FALSE);
            assert!(std::ptr::read_unaligned(odd_out).is_null());
            crate::com::com_call_release(p2);
            assert_eq!(obj2.refs.load(Ordering::Acquire), 1);

            // Worker thread exiting with an unretrieved IErrorInfo automatically releases it on teardown.
            let p1_addr = p1 as usize;
            std::thread::spawn(move || {
                assert_eq!(SetErrorInfo(0, p1_addr as *mut c_void), crate::types::S_OK);
            })
            .join()
            .unwrap();
            assert_eq!(obj1.refs.load(Ordering::Acquire), 1);

            // CoUninitialize reaching zero clears and releases the thread's IErrorInfo.
            assert_eq!(crate::misc::ole32::CoInitializeEx(std::ptr::null_mut(), 0), crate::types::S_OK);
            assert_eq!(SetErrorInfo(0, p1), crate::types::S_OK);
            assert_eq!(obj1.refs.load(Ordering::Acquire), 2);
            crate::misc::ole32::CoUninitialize();
            assert_eq!(obj1.refs.load(Ordering::Acquire), 1);
            assert_eq!(GetErrorInfo(0, odd_out), crate::types::S_FALSE);
        }
    }

    #[test]
    fn indirect_scalar_conversion_checks_references_before_mutating_the_destination() {
        unsafe {
            let mut dst = [0u8; 24];
            dst[..2].copy_from_slice(&VT_I4.to_le_bytes());
            dst[8] = 42;
            let original = dst;
            let mut src = [0u8; 24];
            let cycle = src.as_ptr() as usize;
            let invalid_bstr = 1usize;
            for (vt, address) in [
                (VT_BYREF | VT_I4, 1usize),
                (VT_BYREF | VT_VARIANT, cycle),
                (VT_BSTR, invalid_bstr),
                (VT_BYREF | VT_BSTR, std::ptr::addr_of!(invalid_bstr) as usize),
            ] {
                src[..2].copy_from_slice(&vt.to_le_bytes());
                src[8..16].copy_from_slice(&address.to_le_bytes());
                assert_eq!(VariantCopyInd(dst.as_mut_ptr(), src.as_ptr()), crate::types::E_INVALIDARG);
                assert_eq!(dst, original);
                assert_eq!(
                    VariantChangeTypeEx(dst.as_mut_ptr(), src.as_ptr(), 0, 0, VT_I4),
                    crate::types::E_INVALIDARG
                );
                assert_eq!(dst, original);
            }
            assert_eq!(VariantCopyInd(1usize as *mut u8, dst.as_ptr()), crate::types::E_INVALIDARG);
            assert_eq!(
                VariantChangeTypeEx(1usize as *mut u8, dst.as_ptr(), 0, 0, VT_I4),
                crate::types::E_INVALIDARG
            );
        }
    }

    #[test]
    fn no_cache_policy_returns_every_bstr_to_the_heap_immediately() {
        use crate::kernel32::memory::{GetProcessHeap, HeapSize, HeapValidate};

        type Disable = unsafe extern "win64" fn();
        let _: Disable = SetOaNoCache;
        let by_name = crate::lookup("oleaut32.dll", "SetOaNoCache").unwrap();
        let by_ordinal = crate::lookup_ordinal("oleaut32.dll", 327).unwrap();
        unsafe fn check() {
            let heap = GetProcessHeap();
            for (bstr, length) in [
                (SysAllocStringLen(std::ptr::null(), 0), 0),
                (SysAllocStringByteLen(b"odd".as_ptr(), 3), 3),
                (SysAllocStringLen(std::ptr::null(), 31), 62),
            ] {
                assert!(!bstr.is_null());
                let block = bstr.cast::<u8>().sub(4).cast::<c_void>();
                assert_ne!(HeapValidate(heap, 0, block), 0);
                assert_eq!(HeapSize(heap, 0, block), 6 + length + (length & 1));
                SysFreeString(bstr);
                // Probe heap ownership, never read a released BSTR or infer
                // caching from the system allocator reusing its address.
                assert_eq!(HeapValidate(heap, 0, block), 0);
            }
        }
        unsafe {
            check();
            let existing = SysAllocStringByteLen(b"hold".as_ptr(), 4);
            assert!(!existing.is_null());
            let block = existing.cast::<u8>().sub(4).cast::<c_void>();
            // Rust may emit duplicate copies of a function across codegen units.
            // Validate both resolved entry points with a live allocation.
            std::mem::transmute::<*const (), Disable>(by_name)();
            std::mem::transmute::<*const (), Disable>(by_ordinal)();
            assert_eq!(SysStringByteLen(existing), 4);
            assert_ne!(HeapValidate(GetProcessHeap(), 0, block), 0);
            SysFreeString(existing);
            assert_eq!(HeapValidate(GetProcessHeap(), 0, block), 0);
            check();
            std::thread::spawn(|| check()).join().unwrap();
        }
    }

    #[test]
    fn bstr_odd_byte_len_safearray_validation_and_variant_time() {
        unsafe {
            // 1. Odd-byte-length BSTR must not trigger unaligned write UB and reports exact byte/char lens.
            let b = SysAllocStringByteLen(b"abc".as_ptr(), 3);
            assert!(!b.is_null());
            assert_eq!(SysStringByteLen(b), 3);
            assert_eq!(SysStringLen(b), 1);
            assert_eq!(std::slice::from_raw_parts(b as *const u8, 5), &[b'a', b'b', b'c', 0, 0]);
            SysFreeString(b);

            // 2. SafeArrayCreate rejects invalid VARTYPEs, sizes VT_DECIMAL as 16 bytes,
            //    and SafeArrayUnlock on unlocked array returns E_UNEXPECTED.
            let mut bound = [0u8; 8];
            (bound.as_mut_ptr() as *mut u32).write_unaligned(2);
            (bound.as_mut_ptr().add(4) as *mut i32).write_unaligned(0);
            assert!(SafeArrayCreate(u16::MAX, 1, bound.as_ptr()).is_null());
            assert!(SafeArrayCreate(VT_EMPTY, 1, bound.as_ptr()).is_null());
            assert!(SafeArrayCreate(VT_NULL, 1, bound.as_ptr()).is_null());

            let dec_sa = SafeArrayCreate(VT_DECIMAL, 1, bound.as_ptr());
            assert!(!dec_sa.is_null());
            assert_eq!(SafeArrayGetElemsize(dec_sa), 16);
            assert_eq!(SafeArrayUnlock(dec_sa), E_UNEXPECTED);
            assert_eq!(SafeArrayLock(dec_sa), crate::types::S_OK);
            assert_eq!(SafeArrayDestroy(dec_sa), DISP_E_ARRAYISLOCKED);
            assert_eq!(SafeArrayUnlock(dec_sa), crate::types::S_OK);
            assert_eq!(SafeArrayUnlock(dec_sa), E_UNEXPECTED);
            assert_eq!(SafeArrayDestroy(dec_sa), crate::types::S_OK);

            // 3. SystemTimeToVariantTime & VariantTimeToSystemTime (positive, negative, Y2K, bounds).
            let mut dt = 0.0f64;
            // 1980-01-01 00:00:00 -> 29221.0
            let st_1980: [u16; 8] = [1980, 1, 0, 1, 0, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(st_1980.as_ptr(), &mut dt), 1);
            assert_eq!(dt, 29_221.0);

            // 1899-12-29 06:00:00 -> -1.25 (negative OLE DATE fractional sign convention)
            let st_neg: [u16; 8] = [1899, 12, 0, 29, 6, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(st_neg.as_ptr(), &mut dt), 1);
            assert!((dt - (-1.25)).abs() < 1e-12);

            let mut out_st = [0u16; 8];
            assert_eq!(variant_time_to_system_time_impl(-1.25, out_st.as_mut_ptr()), 1);
            assert_eq!(out_st, [1899, 12, 5, 29, 6, 0, 0, 0]); // Friday

            // 9999-12-31 23:59:59 from 2958465.999999
            assert_eq!(variant_time_to_system_time_impl(2_958_465.999_999, out_st.as_mut_ptr()), 1);
            assert_eq!(out_st, [9999, 12, 5, 31, 23, 59, 59, 0]);

            // Two-digit Y2K window (1903+): 0 -> 2000-01-01 (36526.0), 50 -> 1950-01-01 (18264.0)
            let st_y0: [u16; 8] = [0, 1, 0, 1, 0, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(st_y0.as_ptr(), &mut dt), 1);
            assert_eq!(dt, 36_526.0);
            let st_y50: [u16; 8] = [50, 1, 0, 1, 0, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(st_y50.as_ptr(), &mut dt), 1);
            assert_eq!(dt, 18_264.0);

            // Invalid month/day/year and out-of-range dates fail cleanly.
            let bad_month: [u16; 8] = [2024, 13, 0, 1, 0, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(bad_month.as_ptr(), &mut dt), 0);
            let bad_leap: [u16; 8] = [1900, 2, 0, 29, 0, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(bad_leap.as_ptr(), &mut dt), 0);
            assert_eq!(variant_time_to_system_time_impl(f64::NAN, out_st.as_mut_ptr()), 0);
            assert_eq!(variant_time_to_system_time_impl(3_000_000.0, out_st.as_mut_ptr()), 0);

            // Export lookup + ordinal #185 resolve to the bridged entry.
            assert_eq!(
                crate::lookup("oleaut32.dll", "VariantTimeToSystemTime"),
                Some(crate::bridge_entry!(variant_time_to_system_time_impl))
            );
            assert_eq!(
                crate::lookup_ordinal("oleaut32.dll", 185),
                Some(crate::bridge_entry!(variant_time_to_system_time_impl))
            );
        }
    }

    #[test]
    fn wine_11_23_variant_change_type_ex_deep_coercions() {
        use std::sync::atomic::{AtomicU32, Ordering};

        #[repr(C)]
        struct MockDispObj {
            vtbl: *const usize,
            refs: AtomicU32,
            supports_disp: bool,
        }
        unsafe extern "win64" fn m_qi(this: *mut MockDispObj, riid: *const u8, ppv: *mut *mut c_void) -> i32 {
            let Some(g) = crate::com::read_guid_from_bytes(riid) else {
                return crate::types::E_POINTER;
            };
            if g == crate::com::IID_IUnknown || (g == crate::com::IID_IDispatch && (*this).supports_disp) {
                (*this).refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                crate::types::S_OK
            } else {
                std::ptr::write_unaligned(ppv, std::ptr::null_mut());
                crate::types::E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn m_add_ref(this: *mut MockDispObj) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn m_release(this: *mut MockDispObj) -> u32 {
            (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
        }
        let vtbl = [m_qi as *const () as usize, m_add_ref as *const () as usize, m_release as *const () as usize];

        unsafe {
            // 1. VT_EMPTY -> VT_BSTR yields empty string "" (not "0").
            let mut empty = [0u8; 24];
            let mut dst = [0u8; 24];
            VariantInit(empty.as_mut_ptr());
            VariantInit(dst.as_mut_ptr());
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), empty.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            let b = std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16);
            assert_eq!(crate::strings::from_wide(b), "");
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

            // 2. VT_BYREF | VT_I4 -> VT_BSTR & VT_BYREF | VT_VARIANT -> VT_R8.
            let mut num_i4 = -1234i32;
            let mut byref = [0u8; 24];
            VariantInit(byref.as_mut_ptr());
            std::ptr::write_unaligned(byref.as_mut_ptr() as *mut u16, VT_BYREF | VT_I4);
            std::ptr::write_unaligned(byref.as_mut_ptr().add(8) as *mut *mut i32, &mut num_i4);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), byref.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            assert_eq!(
                crate::strings::from_wide(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16)),
                "-1234"
            );
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

            // 3. VT_BOOL -> VT_BSTR respects VARIANT_ALPHABOOL vs default numeric "-1"/"0".
            let mut vbool = [0u8; 24];
            VariantInit(vbool.as_mut_ptr());
            std::ptr::write_unaligned(vbool.as_mut_ptr() as *mut u16, VT_BOOL);
            std::ptr::write_unaligned(vbool.as_mut_ptr().add(8) as *mut i16, -1);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vbool.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            assert_eq!(
                crate::strings::from_wide(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16)),
                "-1"
            );
            assert_eq!(
                VariantChangeTypeEx(dst.as_mut_ptr(), vbool.as_ptr(), 0, VARIANT_ALPHABOOL, VT_BSTR),
                crate::types::S_OK
            );
            assert_eq!(
                crate::strings::from_wide(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16)),
                "True"
            );
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

            // 4. VT_CY <-> VT_BSTR <-> VT_DECIMAL <-> VT_I4.
            let mut vcy = [0u8; 24];
            VariantInit(vcy.as_mut_ptr());
            std::ptr::write_unaligned(vcy.as_mut_ptr() as *mut u16, VT_CY);
            std::ptr::write_unaligned(vcy.as_mut_ptr().add(8) as *mut i64, -123_4500); // -123.45
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vcy.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            assert_eq!(
                crate::strings::from_wide(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16)),
                "-123.45"
            );
            let mut vdec = [0u8; 24];
            VariantInit(vdec.as_mut_ptr());
            assert_eq!(VariantChangeTypeEx(vdec.as_mut_ptr(), dst.as_ptr(), 0, 0, VT_DECIMAL), crate::types::S_OK);
            assert_eq!(std::ptr::read_unaligned(vdec.as_ptr() as *const u16), VT_DECIMAL);
            assert_eq!(vdec[2], 2); // scale = 2
            assert_eq!(vdec[3], 0x80); // negative
            assert_eq!(std::ptr::read_unaligned(vdec.as_ptr().add(8) as *const u64), 12345);
            let mut vcy2 = [0u8; 24];
            VariantInit(vcy2.as_mut_ptr());
            assert_eq!(VariantChangeTypeEx(vcy2.as_mut_ptr(), vdec.as_ptr(), 0, 0, VT_CY), crate::types::S_OK);
            assert_eq!(std::ptr::read_unaligned(vcy2.as_ptr().add(8) as *const i64), -123_4500);
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

            // 5. VT_DATE <-> VT_BSTR round-trip & overflow check.
            let mut vdate = [0u8; 24];
            VariantInit(vdate.as_mut_ptr());
            let mut dt_val = 0.0f64;
            let st: [u16; 8] = [2024, 3, 0, 15, 14, 30, 0, 0];
            assert_eq!(SystemTimeToVariantTime(st.as_ptr(), &mut dt_val), 1);
            std::ptr::write_unaligned(vdate.as_mut_ptr() as *mut u16, VT_DATE);
            std::ptr::write_unaligned(vdate.as_mut_ptr().add(8) as *mut f64, dt_val);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vdate.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            assert_eq!(
                crate::strings::from_wide(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16)),
                "3/15/2024 2:30:00 PM"
            );
            let mut vdate2 = [0u8; 24];
            VariantInit(vdate2.as_mut_ptr());
            assert_eq!(VariantChangeTypeEx(vdate2.as_mut_ptr(), dst.as_ptr(), 0, 0, VT_DATE), crate::types::S_OK);
            assert!((std::ptr::read_unaligned(vdate2.as_ptr().add(8) as *const f64) - dt_val).abs() < 1e-9);
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

            // 6. VT_BSTR hex/octal parsing & VT_R4 overflow & invalid VARTYPE.
            let mut vhex = [0u8; 24];
            VariantInit(vhex.as_mut_ptr());
            std::ptr::write_unaligned(vhex.as_mut_ptr() as *mut u16, VT_BSTR);
            std::ptr::write_unaligned(
                vhex.as_mut_ptr().add(8) as *mut *mut u16,
                SysAllocString(crate::strings::to_wide_z("  &HFF ").as_ptr()),
            );
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vhex.as_ptr(), 0, 0, VT_I4), crate::types::S_OK);
            assert_eq!(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const i32), 255);
            assert_eq!(VariantClear(vhex.as_mut_ptr()), crate::types::S_OK);

            let mut vhuge = [0u8; 24];
            VariantInit(vhuge.as_mut_ptr());
            std::ptr::write_unaligned(vhuge.as_mut_ptr() as *mut u16, VT_R8);
            std::ptr::write_unaligned(vhuge.as_mut_ptr().add(8) as *mut f64, 1e40);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vhuge.as_ptr(), 0, 0, VT_R4), DISP_E_OVERFLOW);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vhuge.as_ptr(), 0, 0, VT_BYREF | VT_I4), DISP_E_BADVARTYPE);

            // 7. VT_UNKNOWN <-> VT_DISPATCH via QueryInterface.
            let mut obj_ok = MockDispObj { vtbl: vtbl.as_ptr(), refs: AtomicU32::new(1), supports_disp: true };
            let mut obj_no = MockDispObj { vtbl: vtbl.as_ptr(), refs: AtomicU32::new(1), supports_disp: false };
            let mut vunk = [0u8; 24];
            VariantInit(vunk.as_mut_ptr());
            std::ptr::write_unaligned(vunk.as_mut_ptr() as *mut u16, VT_UNKNOWN);
            std::ptr::write_unaligned(vunk.as_mut_ptr().add(8) as *mut *mut c_void, &mut obj_ok as *mut _ as *mut c_void);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vunk.as_ptr(), 0, 0, VT_DISPATCH), crate::types::S_OK);
            assert_eq!(obj_ok.refs.load(Ordering::Acquire), 2);
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
            assert_eq!(obj_ok.refs.load(Ordering::Acquire), 1);

            std::ptr::write_unaligned(vunk.as_mut_ptr().add(8) as *mut *mut c_void, &mut obj_no as *mut _ as *mut c_void);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vunk.as_ptr(), 0, 0, VT_DISPATCH), DISP_E_TYPEMISMATCH);

            // 8. (VT_ARRAY | VT_UI1) <-> VT_BSTR via VariantChangeTypeEx, VectorFromBstr, BstrFromVector.
            let mut vb = [0u8; 24];
            VariantInit(vb.as_mut_ptr());
            std::ptr::write_unaligned(vb.as_mut_ptr() as *mut u16, VT_BSTR);
            std::ptr::write_unaligned(
                vb.as_mut_ptr().add(8) as *mut *mut u16,
                SysAllocStringByteLen(b"ABCD".as_ptr(), 4),
            );
            assert_eq!(
                VariantChangeTypeEx(dst.as_mut_ptr(), vb.as_ptr(), 0, 0, VT_ARRAY | VT_UI1),
                crate::types::S_OK
            );
            assert_eq!(std::ptr::read_unaligned(dst.as_ptr() as *const u16), VT_ARRAY | VT_UI1);
            let mut round = [0u8; 24];
            VariantInit(round.as_mut_ptr());
            assert_eq!(VariantChangeTypeEx(round.as_mut_ptr(), dst.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            let rb = std::ptr::read_unaligned(round.as_ptr().add(8) as *const *mut u16);
            assert_eq!(SysStringByteLen(rb), 4);
            assert_eq!(std::slice::from_raw_parts(rb as *const u8, 4), b"ABCD");
            assert_eq!(VariantClear(vb.as_mut_ptr()), crate::types::S_OK);
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
            assert_eq!(VariantClear(round.as_mut_ptr()), crate::types::S_OK);
        }
    }

    #[test]
    fn wine_11_23_safearray_redim_vartype_iid_record_and_multidim() {
        unsafe {
            // 1. SafeArrayGetVartype & SafeArraySetIID / GetIID
            let sa_i4 = SafeArrayCreateVector(VT_I4, -5, 3);
            let mut vt_out: u16 = 0;
            assert_eq!(SafeArrayGetVartype(sa_i4, &mut vt_out), crate::types::S_OK);
            assert_eq!(vt_out, VT_I4);

            let custom_iid = crate::com::IID_IShellItem2.to_bytes();
            let sa_unk = SafeArrayCreateVectorEx(VT_UNKNOWN, 0, 2, custom_iid.as_ptr() as *mut c_void);
            assert!(!sa_unk.is_null());
            assert_eq!(SafeArrayGetVartype(sa_unk, &mut vt_out), crate::types::S_OK);
            assert_eq!(vt_out, VT_UNKNOWN);
            let mut got_iid = [0u8; 16];
            assert_eq!(SafeArrayGetIID(sa_unk, got_iid.as_mut_ptr()), crate::types::S_OK);
            assert_eq!(got_iid, custom_iid);
            assert_eq!(SafeArrayDestroy(sa_unk), crate::types::S_OK);

            // 2. SafeArrayRedim grow & shrink + lock/fixedsize guards.
            for i in 0..3i32 {
                let idx = -5 + i;
                let val = (i + 1) * 100;
                assert_eq!(SafeArrayPutElement(sa_i4, &idx, &val as *const i32 as *const c_void), crate::types::S_OK);
            }
            // Grow to 5 elements with new lLbound = 10.
            let mut new_b = [0u8; 8];
            new_b[0..4].copy_from_slice(&5u32.to_le_bytes());
            new_b[4..8].copy_from_slice(&10i32.to_le_bytes());
            assert_eq!(SafeArrayLock(sa_i4), crate::types::S_OK);
            assert_eq!(SafeArrayRedim(sa_i4, new_b.as_ptr()), DISP_E_ARRAYISLOCKED);
            assert_eq!(SafeArrayUnlock(sa_i4), crate::types::S_OK);
            assert_eq!(SafeArrayRedim(sa_i4, new_b.as_ptr()), crate::types::S_OK);
            let mut lb = 0i32;
            let mut ub = 0i32;
            assert_eq!(SafeArrayGetLBound(sa_i4, 1, &mut lb), crate::types::S_OK);
            assert_eq!(SafeArrayGetUBound(sa_i4, 1, &mut ub), crate::types::S_OK);
            assert_eq!((lb, ub), (10, 14));
            for (k, expected) in [(10, 100), (11, 200), (12, 300), (13, 0), (14, 0)] {
                let mut got = -1i32;
                assert_eq!(SafeArrayGetElement(sa_i4, &k, &mut got as *mut i32 as *mut c_void), crate::types::S_OK);
                assert_eq!(got, expected);
            }
            // Shrink to 2 elements.
            new_b[0..4].copy_from_slice(&2u32.to_le_bytes());
            assert_eq!(SafeArrayRedim(sa_i4, new_b.as_ptr()), crate::types::S_OK);
            assert_eq!(SafeArrayGetUBound(sa_i4, 1, &mut ub), crate::types::S_OK);
            assert_eq!(ub, 11);
            assert_eq!(SafeArrayDestroy(sa_i4), crate::types::S_OK);

            // 3. Multi-dimensional negative bounds & SafeArrayCopyData.
            let mut b2d = [0u8; 16];
            // Dim 1: 2 elems, lLbound = -3 (-3, -2); Dim 2: 3 elems, lLbound = -1 (-1, 0, 1)
            b2d[0..4].copy_from_slice(&2u32.to_le_bytes());
            b2d[4..8].copy_from_slice(&(-3i32).to_le_bytes());
            b2d[8..12].copy_from_slice(&3u32.to_le_bytes());
            b2d[12..16].copy_from_slice(&(-1i32).to_le_bytes());
            let sa2 = SafeArrayCreate(VT_I4, 2, b2d.as_ptr());
            let sa2_dst = SafeArrayCreate(VT_I4, 2, b2d.as_ptr());
            assert!(!sa2.is_null() && !sa2_dst.is_null());
            let idx = [-2i32, 1i32];
            let v = 4242i32;
            assert_eq!(SafeArrayPutElement(sa2, idx.as_ptr(), &v as *const i32 as *const c_void), crate::types::S_OK);
            let bad_idx = [-4i32, 0i32];
            let mut got = 0i32;
            assert_eq!(SafeArrayGetElement(sa2, bad_idx.as_ptr(), &mut got as *mut i32 as *mut c_void), DISP_E_BADINDEX);
            assert_eq!(SafeArrayCopyData(sa2, sa2_dst), crate::types::S_OK);
            assert_eq!(SafeArrayGetElement(sa2_dst, idx.as_ptr(), &mut got as *mut i32 as *mut c_void), crate::types::S_OK);
            assert_eq!(got, 4242);
            assert_eq!(SafeArrayDestroy(sa2), crate::types::S_OK);
            assert_eq!(SafeArrayDestroy(sa2_dst), crate::types::S_OK);

            // 4. Verify newly added ordinals resolve cleanly.
            for (ord, name) in [
                (36, "SafeArrayAllocDescriptor"),
                (40, "SafeArrayRedim"),
                (41, "SafeArrayAllocDescriptorEx"),
                (77, "SafeArrayGetVartype"),
                (144, "OACreateTypeLib2"),
                (412, "SafeArrayCopyData"),
                (413, "VectorFromBstr"),
                (414, "BstrFromVector"),
            ] {
                assert_eq!(crate::lookup_ordinal("oleaut32.dll", ord), crate::lookup("oleaut32.dll", name));
                assert!(crate::lookup("oleaut32.dll", name).is_some());
            }
        }
    }
}
