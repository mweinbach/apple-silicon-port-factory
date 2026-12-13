//! Checked IME conversion-list translation. Source references in ../driver.rs.

use super::*;

unsafe fn conversion(
    hkl: usize,
    himc: usize,
    src: usize,
    out: *mut u8,
    len: u32,
    flags: u32,
    wide: bool,
) -> u32 {
    if src == 0
        || !(1..=3).contains(&flags)
        || (himc != 0 && super::super::read_input(himc, |_| ()).is_none())
        || (len != 0 && out.is_null())
    {
        return 0;
    }
    with_ime(hkl, |ime| {
        let Some(text) = Text::read(src, wide, ime.wide(), false) else {
            return 0;
        };
        let convert = |dst: usize, size: usize| {
            ime.call(
                Api::Conversion,
                [himc, text.address(), dst, size, flags as usize, 0],
            ) as u32 as usize
        };
        let required = convert(0, 0);
        if required == 0 || required > MAX_OUTPUT {
            return 0;
        }
        if flags == 3 {
            // GCL_REVERSE_LENGTH reports a size in the provider's encoding.
            // There is no conversion list from which to measure other units.
            if ime.wide() != wide {
                log::warn!(
                    "ImmGetConversionList: reverse length for a different character encoding"
                );
                crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
                return 0;
            }
            return required as u32;
        }
        if required < 28 {
            return 0;
        }
        if len == 0 && ime.wide() == wide {
            return required as u32;
        }
        let mut words = vec![0u32; required.div_ceil(4)];
        let used = convert(words.as_mut_ptr() as usize, required);
        if used < 28 || used > required || words[0] as usize != used {
            return 0;
        }
        let source = std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), used);
        let Some((size, result)) = blocks::convert_provider_list(source, ime.wide(), wide, len)
        else {
            return 0;
        };
        if len != 0 {
            if !guest::valid(out as usize, result.len(), true) {
                return 0;
            }
            ptr::copy_nonoverlapping(result.as_ptr(), out, result.len());
        }
        size
    })
}

pub unsafe extern "win64" fn ImmGetConversionListW(
    hkl: usize,
    himc: usize,
    src: LPCWSTR,
    out: *mut u8,
    len: u32,
    flags: u32,
) -> u32 {
    conversion(hkl, himc, src as usize, out, len, flags, true)
}

pub unsafe extern "win64" fn ImmGetConversionListA(
    hkl: usize,
    himc: usize,
    src: LPCSTR,
    out: *mut u8,
    len: u32,
    flags: u32,
) -> u32 {
    conversion(hkl, himc, src as usize, out, len, flags, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_provider_preserves_candidate_aliases_and_checks_string_extents() {
        let mut input = vec![0u8; 36];
        input[0] = 42;
        input[8] = 3;
        input[24] = 36;
        input[28] = 36;
        input[32] = 40;
        input.extend_from_slice("語\0A\0".as_bytes());
        let convert = |source: &[u8], len| blocks::convert_provider_list(source, false, true, len);
        assert_eq!(convert(&input, 0).unwrap().0, 44);
        assert!(convert(&input, 43).is_none());
        let (size, wide) = convert(&input, 44).unwrap();
        assert_eq!(size, 44);
        assert_eq!((wide[24], wide[28], wide[32]), (36, 36, 40));
        assert_eq!(
            blocks::convert_provider_list(&wide, true, false, 42)
                .unwrap()
                .1,
            input
        );
        input[32] = 3;
        assert!(convert(&input, 0).is_none());
        input[32] = 40;
        input[41] = 1;
        assert!(convert(&input, 0).is_none());
    }
}
