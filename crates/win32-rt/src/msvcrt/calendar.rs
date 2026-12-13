//! Secure time entry points for legacy Win64 CRTs. The process invalid
//! parameter handler applies to VC8–12. The older errno-only branches in
//! Wine 12.0-rc2 dlls/msvcrt/time.c are applied by the shared time helpers.
//! Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen, 1997, 2000
//! Uwe Bonnes, 2000 Jon Griffiths, 2004 Hans Leidekker. LGPL-2.1-or-later.

use crate::ucrt::time::{self, TimeCrt, Timeb32, Timeb64, Tm};

// Wine 12.0-rc2 dlls/msvcrt/time.c subtracts in the corresponding
// signed time_t width before converting the difference to double. Negative
// timestamps do not trigger the UCRT range error on these DLLs.
pub extern "win64" fn _difftime32(later: i32, earlier: i32) -> f64 {
    later.wrapping_sub(earlier) as f64
}
pub extern "win64" fn _difftime64(later: i64, earlier: i64) -> f64 {
    later.wrapping_sub(earlier) as f64
}

macro_rules! calendar {
    ($crt:path) => {
        pub unsafe extern "win64" fn _mktime32(tm: *mut Tm) -> i32 {
            time::make_time(tm, false, true, $crt) as i32
        }
        pub unsafe extern "win64" fn _mktime64(tm: *mut Tm) -> i64 {
            time::make_time(tm, false, false, $crt)
        }
        pub unsafe extern "win64" fn _mkgmtime32(tm: *mut Tm) -> i32 {
            time::make_time(tm, true, true, $crt) as i32
        }
        pub unsafe extern "win64" fn _mkgmtime64(tm: *mut Tm) -> i64 {
            time::make_time(tm, true, false, $crt)
        }
        pub unsafe extern "win64" fn _gmtime32_s(out: *mut Tm, t: *const i32) -> i32 {
            time::calendar_time(out, t, false, $crt)
        }
        pub unsafe extern "win64" fn _gmtime64_s(out: *mut Tm, t: *const i64) -> i32 {
            time::calendar_time(out, t, false, $crt)
        }
        pub unsafe extern "win64" fn _localtime32_s(out: *mut Tm, t: *const i32) -> i32 {
            time::calendar_time(out, t, true, $crt)
        }
        pub unsafe extern "win64" fn _localtime64_s(out: *mut Tm, t: *const i64) -> i32 {
            time::calendar_time(out, t, true, $crt)
        }
        pub unsafe extern "win64" fn _gmtime32(t: *const i32) -> *mut Tm {
            time::calendar_tls(t, false, $crt)
        }
        pub unsafe extern "win64" fn _gmtime64(t: *const i64) -> *mut Tm {
            time::calendar_tls(t, false, $crt)
        }
        pub unsafe extern "win64" fn _localtime32(t: *const i32) -> *mut Tm {
            time::calendar_tls(t, true, $crt)
        }
        pub unsafe extern "win64" fn _localtime64(t: *const i64) -> *mut Tm {
            time::calendar_tls(t, true, $crt)
        }
        pub unsafe extern "win64" fn _ftime32_s(out: *mut Timeb32) -> i32 {
            time::ftime32(out, $crt)
        }
        pub unsafe extern "win64" fn _ftime64_s(out: *mut Timeb64) -> i32 {
            time::ftime64(out, $crt)
        }
        pub unsafe extern "win64" fn _ftime32(out: *mut Timeb32) {
            _ftime32_s(out);
        }
        pub unsafe extern "win64" fn _ftime64(out: *mut Timeb64) {
            _ftime64_s(out);
        }
        pub unsafe extern "win64" fn _get_tzname(
            len: *mut usize,
            out: *mut u8,
            size: usize,
            index: i32,
        ) -> i32 {
            time::tzname_into(len, out, size, index, $crt)
        }

        time::fixed_time!(_strdate, _strdate_s, u8, true, $crt);
        time::fixed_time!(_strtime, _strtime_s, u8, false, $crt);
        time::fixed_time!(_wstrdate, _wstrdate_s, u16, true, $crt);
        time::fixed_time!(_wstrtime, _wstrtime_s, u16, false, $crt);
    };
}

calendar!(TimeCrt::Legacy);

pub(crate) mod vc120 {
    use super::*;
    use crate::msvcrt::{_wasctime, asctime};

    calendar!(TimeCrt::Vc);

    pub(crate) unsafe extern "win64" fn _get_timezone(out: *mut i32) -> i32 {
        time::timezone_value(out, &time::TIMEZONE, "_get_timezone", TimeCrt::Vc)
    }
    pub(crate) unsafe extern "win64" fn _get_daylight(out: *mut i32) -> i32 {
        time::timezone_value(out, &time::DAYLIGHT, "_get_daylight", TimeCrt::Vc)
    }
    pub(crate) unsafe extern "win64" fn _get_dstbias(out: *mut i32) -> i32 {
        time::timezone_value(out, &time::DSTBIAS, "_get_dstbias", TimeCrt::Vc)
    }
    pub(crate) unsafe extern "win64" fn asctime_s(out: *mut u8, size: usize, tm: *const Tm) -> i32 {
        time::asctime_into(out, size, tm, TimeCrt::Vc, true)
    }
    pub(crate) unsafe extern "win64" fn _wasctime_s(
        out: *mut u16,
        size: usize,
        tm: *const Tm,
    ) -> i32 {
        time::asctime_into(out, size, tm, TimeCrt::Vc, true)
    }

    time::calendar_exports!(
        _ctime32,
        _ctime32_s,
        i32,
        u8,
        _localtime32,
        asctime,
        TimeCrt::Vc
    );
    time::calendar_exports!(
        _ctime64,
        _ctime64_s,
        i64,
        u8,
        _localtime64,
        asctime,
        TimeCrt::Vc
    );
    time::calendar_exports!(
        _wctime32,
        _wctime32_s,
        i32,
        u16,
        _localtime32,
        _wasctime,
        TimeCrt::Vc
    );
    time::calendar_exports!(
        _wctime64,
        _wctime64_s,
        i64,
        u16,
        _localtime64,
        _wasctime,
        TimeCrt::Vc
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::{errno, runtime};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};

    static GLOBAL: AtomicU32 = AtomicU32::new(0);
    static LOCAL: AtomicU32 = AtomicU32::new(0);
    unsafe extern "win64" fn process(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        GLOBAL.fetch_add(1, Ordering::Relaxed);
        0
    }
    unsafe extern "win64" fn thread(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        LOCAL.fetch_add(1, Ordering::Relaxed);
        0
    }

    struct Restore(usize, usize, i32);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                runtime::_set_thread_local_invalid_parameter_handler(self.1);
                runtime::_set_invalid_parameter_handler(self.0);
                errno::set(self.2);
            }
        }
    }

    #[test]
    fn signed_differences_and_pre_ucrt_utc_normalization_keep_win64_widths() {
        let prior = errno::get();
        assert_eq!(_difftime32(-20, 5), -25.0);
        assert_eq!(_difftime64(5, -20), 25.0);
        assert_eq!(_difftime32(i32::MIN, 1), i32::MAX as f64);
        assert_eq!(_difftime64(i64::MAX, i64::MAX - 7), 7.0);
        assert_eq!(errno::get(), prior);
        for (dll, expected) in [
            ("msvcrt.dll", _mkgmtime32 as *const ()),
            ("msvcr80.dll", vc120::_mkgmtime32 as *const ()),
            ("msvcr120.dll", vc120::_mkgmtime32 as *const ()),
        ] {
            assert_eq!(crate::lookup(dll, "_mkgmtime32"), Some(expected));
            assert_eq!(
                crate::lookup(dll, "_difftime64"),
                Some(_difftime64 as *const ())
            );
        }
        unsafe {
            let mut bytes = [0xadu8; 38];
            let ptr = bytes.as_mut_ptr().add(1).cast::<Tm>();
            for utc in [_mkgmtime64, vc120::_mkgmtime64] {
                let mut tm = Tm::default();
                tm.tm_year = 100;
                tm.tm_mon = 1;
                tm.tm_mday = 28;
                tm.tm_hour = 24;
                ptr.write_unaligned(tm);
                assert_eq!(utc(ptr), 951_782_400);
                let normalized = ptr.read_unaligned();
                assert_eq!(
                    (normalized.tm_mon, normalized.tm_mday, normalized.tm_hour),
                    (1, 29, 0)
                );
                assert_eq!((bytes[0], bytes[37]), (0xad, 0xad));
            }
            errno::set(prior);
        }
    }

    fn calls() -> (u32, u32) {
        (
            GLOBAL.load(Ordering::Relaxed),
            LOCAL.load(Ordering::Relaxed),
        )
    }

    #[test]
    fn conversion_reports_null_parameters_separately_from_invalid_clock_values() {
        unsafe {
            let _restore = Restore(
                runtime::_set_invalid_parameter_handler(process as *const () as usize),
                runtime::_set_thread_local_invalid_parameter_handler(thread as *const () as usize),
                errno::get(),
            );
            for version in 0..3 {
                let gm = [_gmtime64_s, vc120::_gmtime64_s, time::_gmtime64_s][version];
                let local = [_localtime32_s, vc120::_localtime32_s, time::_localtime32_s][version];
                let date = [_strdate_s, vc120::_strdate_s, time::_strdate_s][version];
                let zone = [_get_tzname, vc120::_get_tzname, time::_get_tzname][version];
                let ftime = [_ftime64_s, vc120::_ftime64_s, time::_ftime64_s][version];
                let ctime = [
                    crate::msvcrt::_ctime64_s,
                    vc120::_ctime64_s,
                    time::_ctime64_s,
                ][version];
                let wide = [
                    crate::msvcrt::_wctime32_s,
                    vc120::_wctime32_s,
                    time::_wctime32_s,
                ][version];
                GLOBAL.store(0, Ordering::Relaxed);
                LOCAL.store(0, Ordering::Relaxed);
                let mut bytes = [0xabu8; 38];
                let out = bytes.as_mut_ptr().add(1).cast::<Tm>();
                let stamp = [0u8; 10];
                assert_eq!(gm(out, stamp.as_ptr().add(1).cast()), 0);
                assert_eq!(out.read_unaligned().tm_year, 70);
                assert_eq!(local(out, &-1), errno::EINVAL);
                assert_eq!(&bytes[1..37], &[0xff; 36]);
                assert_eq!(calls(), (0, 0));
                bytes[1..37].fill(0);
                assert_eq!(gm(out, null()), errno::EINVAL);
                assert_eq!(&bytes[1..37], &[0xff; 36]);
                assert_eq!((bytes[0], bytes[37]), (0xab, 0xab));
                assert_eq!(local(null_mut(), null()), errno::EINVAL);
                let mut text = [0x55u8; 28];
                assert_eq!(date(text.as_mut_ptr(), 8), errno::ERANGE);
                assert_eq!(text[0], 0);
                let mut length = usize::MAX;
                text[0] = 0x55;
                assert_eq!(zone(&mut length, text.as_mut_ptr(), 8, 2), errno::EINVAL);
                assert_eq!(length, usize::MAX);
                assert_eq!(text[0], if version == 0 { 0x55 } else { 0 });
                assert_eq!(calls(), [(0, 0), (4, 0), (0, 4)][version]);
                text[0] = 0x55;
                assert_eq!(ctime(text.as_mut_ptr(), 25, &0), errno::EINVAL);
                assert_eq!(text[0], if version == 2 { 0 } else { 0x55 });
                assert_eq!(ftime(null_mut()), errno::EINVAL);
                let mut wtext = [0xabu8; 54];
                assert_eq!(
                    wide(wtext.as_mut_ptr().add(1).cast(), 26, &-1),
                    errno::EINVAL
                );
                assert_eq!(&wtext[..4], &[0xab, 0, 0, 0xab]);
                assert_eq!(calls(), [(3, 0), (7, 0), (0, 6)][version]);
            }
        }
    }
}
