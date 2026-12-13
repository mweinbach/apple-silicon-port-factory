//! Visual C++ 2012 CRT. Win64 entries specific to msvcr110.dll.
//!
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/lock.c.
//! Copyright 2002 TransGaming Technologies Inc., LGPL-2.1-or-later.
//! Only reviewed ABI-compatible names inherit their MSVCR120 implementations.
//! The pinned msvcr110.spec assigns no fixed ordinals.

use crate::Export;
use std::sync::atomic::{AtomicBool, Ordering};

pub static ORDINALS: &[(u16, &str)] = &[];

// @exports __create_locale __get_current_locale _create_locale _get_current_locale _wcreate_locale
pub(crate) use crate::ucrt::locale::legacy_layout::msvcr110::{
    _create_locale as __create_locale, _get_current_locale as __get_current_locale, _create_locale,
    _get_current_locale, _wcreate_locale,
};

pub static EXTRA_EXPORTS: &[Export] = &[];

// The VC11 runtime has a private nonrecursive shared_ptr lock. In particular,
// callers can hold it while crossing into another C++ runtime.
static SHARED_PTR_LOCK: AtomicBool = AtomicBool::new(false);

pub unsafe extern "win64" fn _Lock_shared_ptr_spin_lock() {
    let mut attempts = 0;
    while SHARED_PTR_LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        attempts += 1;
        if attempts > 1000 {
            std::thread::yield_now();
            attempts = 0;
        } else {
            std::hint::spin_loop();
        }
    }
}

pub unsafe extern "win64" fn _Unlock_shared_ptr_spin_lock() {
    SHARED_PTR_LOCK.store(false, Ordering::Release);
}

// @exports _assert _wassert abort _set_abort_behavior
pub(crate) use crate::msvcrt::startup::vc110::{_assert, _wassert, abort, _set_abort_behavior};
// @exports __setusermatherr _j0 _j1 _jn _logb _scalb _scalbf _y0 _y1 _yn exp expf tanh tanhf
pub(crate) use crate::msvcrt::math::vc110::{
    __setusermatherr, _j0, _j1, _jn, _logb, _scalb, _scalbf, _y0, _y1, _yn, exp, expf, tanh, tanhf,
};
// @exports __iswcsym __iswcsymf __p__pwctype __pwctype_func _iswalnum_l _iswalpha_l _iswcntrl_l _iswcsym_l
// @exports _iswcsymf_l _iswctype_l _iswdigit_l _iswgraph_l _iswlower_l _iswprint_l _iswpunct_l _iswspace_l
// @exports _iswupper_l _iswxdigit_l _pwctype _wctype is_wctype iswalnum iswalpha iswcntrl iswctype iswdigit
// @exports iswgraph iswlower iswprint iswpunct iswspace iswupper iswxdigit
pub(crate) use crate::msvcrt::legacy_wctype::msvcr110::{
    __iswcsym, __iswcsymf, __p__pwctype, __pwctype_func, _iswalnum_l, _iswalpha_l, _iswcntrl_l,
    _iswcsym_l, _iswcsymf_l, _iswctype_l, _iswdigit_l, _iswgraph_l, _iswlower_l, _iswprint_l,
    _iswpunct_l, _iswspace_l, _iswupper_l, _iswxdigit_l, _pwctype, _wctype, is_wctype, iswalnum,
    iswalpha, iswcntrl, iswctype, iswdigit, iswgraph, iswlower, iswprint, iswpunct, iswspace, iswupper,
    iswxdigit,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vc11_lock_is_distinct_and_serializes_writers() {
        type Operation = unsafe extern "win64" fn();
        let acquire: Operation = unsafe {
            std::mem::transmute(
                crate::lookup("msvcr110.dll", "_Lock_shared_ptr_spin_lock").unwrap(),
            )
        };
        let release: Operation = unsafe {
            std::mem::transmute(
                crate::lookup("msvcr110.dll", "_Unlock_shared_ptr_spin_lock").unwrap(),
            )
        };
        assert_ne!(
            acquire as *const (),
            super::super::msvcp140::_Lock_shared_ptr_spin_lock as *const ()
        );
        let count = std::sync::atomic::AtomicU32::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..200 {
                        unsafe { acquire() };
                        let old = count.load(Ordering::Relaxed);
                        std::hint::spin_loop();
                        count.store(old + 1, Ordering::Relaxed);
                        unsafe { release() };
                    }
                });
            }
        });
        assert_eq!(count.load(Ordering::Relaxed), 800);
    }
}
