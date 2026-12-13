//! Compatibility exports for msvcp70.dll.
//!
//! Wine 12.0-rc2 dlls/msvcp70/Makefile.in selects only i386. The
//! scalar cdecl functions and fixed-width constants below use the common
//! dlls/msvcp90 sources. Never assume the old x86 class layouts match a
//! Win64 standard library.

use super::msvcp140::{self, fexp_impl};
use super::msvcp_win::{
    mpw_cosh, mpw_exp, mpw_fcosh, mpw_fsinh, mpw_sinh, mpw_stod, mpw_stof,
};
use crate::{Export, Ptr};

pub static ORDINALS: &[(u16, &str)] = &[];

pub static EXTRA_EXPORTS: &[Export] = &[
    // Numeric constants and conversion routines
    Export { name: "_Denorm", ptr: Ptr(&super::msvcp_win::CONST_DENORM as *const _ as *const ()) },
    Export { name: "_Hugeval", ptr: Ptr(&super::msvcp_win::CONST_HUGEVAL as *const _ as *const ()) },
    Export { name: "_Inf", ptr: Ptr(&super::msvcp_win::CONST_INF as *const _ as *const ()) },
    Export { name: "_Nan", ptr: Ptr(&super::msvcp_win::CONST_NAN as *const _ as *const ()) },
    Export { name: "_Snan", ptr: Ptr(&super::msvcp_win::CONST_SNAN as *const _ as *const ()) },
    Export { name: "_FDenorm", ptr: Ptr(&super::msvcp_win::CONST_FDENORM as *const _ as *const ()) },
    Export { name: "_FInf", ptr: Ptr(&super::msvcp_win::CONST_FINF as *const _ as *const ()) },
    Export { name: "_FNan", ptr: Ptr(&super::msvcp_win::CONST_FNAN as *const _ as *const ()) },
    Export { name: "_FSnan", ptr: Ptr(&super::msvcp_win::CONST_FSNAN as *const _ as *const ()) },
    Export { name: "_LDenorm", ptr: Ptr(&super::msvcp_win::CONST_DENORM as *const _ as *const ()) },
    Export { name: "_LInf", ptr: Ptr(&super::msvcp_win::CONST_INF as *const _ as *const ()) },
    Export { name: "_LNan", ptr: Ptr(&super::msvcp_win::CONST_NAN as *const _ as *const ()) },
    Export { name: "_LSnan", ptr: Ptr(&super::msvcp_win::CONST_SNAN as *const _ as *const ()) },
    Export { name: "_Exp", ptr: Ptr(crate::bridge_entry!(mpw_exp)) },
    Export { name: "_Cosh", ptr: Ptr(crate::bridge_entry!(mpw_cosh)) },
    Export { name: "_Sinh", ptr: Ptr(crate::bridge_entry!(mpw_sinh)) },
    Export { name: "_FCosh", ptr: Ptr(crate::bridge_entry!(mpw_fcosh)) },
    Export { name: "_FSinh", ptr: Ptr(crate::bridge_entry!(mpw_fsinh)) },
    Export { name: "_LCosh", ptr: Ptr(crate::bridge_entry!(mpw_cosh)) },
    Export { name: "_LSinh", ptr: Ptr(crate::bridge_entry!(mpw_sinh)) },
    Export { name: "_Dtest", ptr: Ptr(super::msvcp_win::mpw_dtest as *const ()) },
    Export { name: "_FDtest", ptr: Ptr(super::msvcp_win::mpw_fdtest as *const ()) },
    Export { name: "_LDtest", ptr: Ptr(super::msvcp_win::mpw_dtest as *const ()) },
    Export { name: "_Stod", ptr: Ptr(crate::bridge_entry!(mpw_stod)) },
    Export { name: "_Stof", ptr: Ptr(crate::bridge_entry!(mpw_stof)) },
    Export { name: "_Stold", ptr: Ptr(crate::bridge_entry!(mpw_stod)) },
    Export { name: "_FExp", ptr: Ptr(crate::bridge_entry!(fexp_impl)) },
    Export { name: "_Dscale", ptr: Ptr(msvcp140::legacy::dscale as *const ()) },
    Export { name: "_FDscale", ptr: Ptr(msvcp140::legacy::fdscale as *const ()) },
    Export { name: "_LDscale", ptr: Ptr(msvcp140::legacy::dscale as *const ()) },
    Export { name: "_Eps", ptr: Ptr(&msvcp140::legacy::EPSILON as *const _ as *const ()) },
    Export { name: "_LEps", ptr: Ptr(&msvcp140::legacy::EPSILON as *const _ as *const ()) },
    Export { name: "_FEps", ptr: Ptr(&msvcp140::legacy::F_EPSILON as *const _ as *const ()) },
    Export { name: "_LZero", ptr: Ptr(&msvcp140::legacy::L_ZERO as *const _ as *const ()) },

    // Wide character and date helpers
    Export { name: "wctrans", ptr: Ptr(crate::ucrt::locale::wctrans as *const ()) },
    Export { name: "towctrans", ptr: Ptr(crate::ucrt::locale::towctrans as *const ()) },
    Export { name: "wctype", ptr: Ptr(crate::ucrt::locale::wctype as *const ()) },
    Export { name: "_Getwctype", ptr: Ptr(super::msvcp_win::mpw_getwctype as *const ()) },
    Export { name: "_Getwctypes", ptr: Ptr(super::msvcp_win::mpw_getwctypes as *const ()) },

    // Multibyte conversion and codecvt
    Export { name: "btowc", ptr: Ptr(crate::ucrt::convert::btowc as *const ()) },
    Export { name: "mbrlen", ptr: Ptr(msvcp140::codecvt::legacy::mbrlen_for::<70> as *const ()) },
    Export { name: "mbrtowc", ptr: Ptr(msvcp140::codecvt::legacy::mbrtowc_for::<70> as *const ()) },
    Export { name: "mbsrtowcs", ptr: Ptr(crate::ucrt::convert::mbsrtowcs as *const ()) },
    Export { name: "wcrtomb", ptr: Ptr(crate::ucrt::convert::wcrtomb as *const ()) },
    Export { name: "wcsrtombs", ptr: Ptr(msvcp140::codecvt::legacy::wcsrtombs as *const ()) },
    Export { name: "wctob", ptr: Ptr(crate::ucrt::convert::wctob as *const ()) },
];

#[cfg(test)]
mod tests {
    #[test]
    fn numeric_exports_match_the_versioned_abi() {
        super::msvcp140::legacy::check_legacy_numeric(super::EXTRA_EXPORTS, 70);
    }
}
