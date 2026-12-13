//! Wine 12.0-rc2 dlls/kernelbase/sync.c, Alexandre Julliard 1998.
//! LGPL-2.1-or-later. Preserve HRESULT_FROM_NT except for an absent
//! auxiliary counter, which has the specific HRESULT E_NOTIMPL.
use crate::ntdll;
use crate::types::{E_NOTIMPL, HRESULT};

unsafe fn convert(direction: u32, from: u64, to: *mut u64, error: *mut u64) -> HRESULT {
    match ntdll::NtConvertBetweenAuxiliaryCounterAndPerformanceCounter(direction, &from, to, error)
    {
        ntdll::STATUS_NOT_SUPPORTED => E_NOTIMPL,
        status => status | 0x1000_0000,
    }
}

pub unsafe extern "win64" fn ConvertAuxiliaryCounterToPerformanceCounter(
    from: u64,
    to: *mut u64,
    error: *mut u64,
) -> HRESULT {
    convert(0, from, to, error)
}

pub unsafe extern "win64" fn ConvertPerformanceCounterToAuxiliaryCounter(
    from: u64,
    to: *mut u64,
    error: *mut u64,
) -> HRESULT {
    convert(1, from, to, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absent_counter_preserves_both_outputs() {
        let (mut to, mut error) = (7, 11);
        unsafe {
            assert_eq!(
                ConvertAuxiliaryCounterToPerformanceCounter(123, &mut to, &mut error),
                E_NOTIMPL
            );
            assert_eq!(
                ConvertPerformanceCounterToAuxiliaryCounter(u64::MAX, &mut to, &mut error),
                E_NOTIMPL
            );
        }
        assert_eq!((to, error), (7, 11));
    }
}
