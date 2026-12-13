//! IME dictionary calls, STYLEBUF conversion, configuration and escapes.
//! Source references and license are listed in ../driver.rs.

use super::*;

unsafe fn word(
    hkl: usize,
    reading: usize,
    style: u32,
    word: usize,
    wide: bool,
    method: Api,
) -> BOOL {
    with_ime(hkl, |ime| {
        let Some(reading) = Text::read(reading, wide, ime.wide(), false) else {
            return FALSE;
        };
        let Some(word) = Text::read(word, wide, ime.wide(), false) else {
            return FALSE;
        };
        ime.call(
            method,
            [reading.address(), style as usize, word.address(), 0, 0, 0],
        ) as BOOL
    })
}

pub unsafe extern "win64" fn ImmRegisterWordA(
    hkl: usize,
    reading: LPCSTR,
    style: u32,
    text: LPCSTR,
) -> BOOL {
    word(
        hkl,
        reading as usize,
        style,
        text as usize,
        false,
        Api::Register,
    )
}

pub unsafe extern "win64" fn ImmRegisterWordW(
    hkl: usize,
    reading: LPCWSTR,
    style: u32,
    text: LPCWSTR,
) -> BOOL {
    word(
        hkl,
        reading as usize,
        style,
        text as usize,
        true,
        Api::Register,
    )
}

pub unsafe extern "win64" fn ImmUnregisterWordA(
    hkl: usize,
    reading: LPCSTR,
    style: u32,
    text: LPCSTR,
) -> BOOL {
    word(
        hkl,
        reading as usize,
        style,
        text as usize,
        false,
        Api::Unregister,
    )
}

pub unsafe extern "win64" fn ImmUnregisterWordW(
    hkl: usize,
    reading: LPCWSTR,
    style: u32,
    text: LPCWSTR,
) -> BOOL {
    word(
        hkl,
        reading as usize,
        style,
        text as usize,
        true,
        Api::Unregister,
    )
}

unsafe fn enumerate(
    hkl: usize,
    proc: usize,
    reading: usize,
    style: u32,
    word: usize,
    param: usize,
    wide: bool,
) -> u32 {
    if !crate::user32::is_validated_guest_wndproc_target(proc) {
        return 0;
    }
    with_ime(hkl, |ime| {
        // The callback is passed to a guest PE. An opposite-encoding
        // adapter must itself be a guest-callable function pointer.
        if ime.wide() != wide {
            log::warn!(
                "ImmEnumRegisterWord: cross-encoding enumeration needs a guest callback thunk"
            );
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return 0;
        }
        let Some(reading) = Text::read(reading, wide, wide, true) else {
            return 0;
        };
        let Some(word) = Text::read(word, wide, wide, true) else {
            return 0;
        };
        ime.call(
            Api::Enum,
            [
                proc,
                reading.address(),
                style as usize,
                word.address(),
                param,
                0,
            ],
        ) as u32
    })
}

pub unsafe extern "win64" fn ImmEnumRegisterWordW(
    hkl: usize,
    callback: usize,
    reading: LPCWSTR,
    style: u32,
    text: LPCWSTR,
    param: usize,
) -> u32 {
    enumerate(
        hkl,
        callback,
        reading as usize,
        style,
        text as usize,
        param,
        true,
    )
}

pub unsafe extern "win64" fn ImmEnumRegisterWordA(
    hkl: usize,
    callback: usize,
    reading: LPCSTR,
    style: u32,
    text: LPCSTR,
    param: usize,
) -> u32 {
    enumerate(
        hkl,
        callback,
        reading as usize,
        style,
        text as usize,
        param,
        false,
    )
}

fn style_size(wide: bool) -> usize {
    if wide {
        68
    } else {
        36
    }
}

fn styles_from(source: &[u8], source_wide: bool, wide: bool) -> Option<Vec<u8>> {
    let stride = style_size(source_wide);
    if source.len() % stride != 0 {
        return None;
    }
    let count = source.len() / stride;
    let out_stride = style_size(wide);
    let len = count.checked_mul(out_stride).filter(|&n| n <= MAX_OUTPUT)?;
    let mut out = vec![0; len];
    for (style, output) in source
        .chunks_exact(stride)
        .zip(out.chunks_exact_mut(out_stride))
    {
        output[..4].copy_from_slice(&style[..4]);
        let text = decode_fixed(&style[4..], source_wide)?;
        encode_fixed(&mut output[4..], wide, &text);
    }
    Some(out)
}

unsafe fn styles(hkl: usize, count: u32, out: *mut u8, wide: bool) -> u32 {
    let count = count as usize;
    if count > MAX_OUTPUT / 68
        || (count != 0 && !guest::valid(out as usize, count * style_size(wide), true))
    {
        return 0;
    }
    with_ime(hkl, |ime| {
        if count == 0 {
            return ime.call(Api::Styles, [0; 6]) as u32;
        }
        // DWORD alignment and capacity for the full array, including
        // multi-style queries across encodings. Only commit complete results.
        let stride = style_size(ime.wide());
        let mut staging = vec![0u32; count * stride / 4];
        let n = ime.call(
            Api::Styles,
            [count, staging.as_mut_ptr() as usize, 0, 0, 0, 0],
        ) as u32 as usize;
        if n > count || n == 0 {
            return 0;
        }
        let source = std::slice::from_raw_parts(staging.as_ptr().cast::<u8>(), n * stride);
        let Some(result) = styles_from(source, ime.wide(), wide) else {
            return 0;
        };
        if !guest::valid(out as usize, result.len(), true) {
            return 0;
        }
        ptr::copy_nonoverlapping(result.as_ptr(), out, result.len());
        n as u32
    })
}

pub unsafe extern "win64" fn ImmGetRegisterWordStyleA(hkl: usize, count: u32, out: *mut u8) -> u32 {
    styles(hkl, count, out, false)
}

pub unsafe extern "win64" fn ImmGetRegisterWordStyleW(hkl: usize, count: u32, out: *mut u8) -> u32 {
    styles(hkl, count, out, true)
}

unsafe fn configure(hkl: usize, hwnd: HWND, mode: u32, data: *mut u8, wide: bool) -> BOOL {
    if !hwnd.is_null() && !window::exists(hwnd as usize) {
        return FALSE;
    }
    with_ime(hkl, |ime| {
        if mode != 2 {
            // modes other than IME_CONFIG_REGISTERWORD have no REGISTERWORD
            return ime.call(
                Api::Configure,
                [hkl, hwnd as usize, mode as usize, data as usize, 0, 0],
            ) as BOOL;
        }
        if !guest::valid(data as usize, 16, false) {
            return FALSE;
        }
        let [r, w] = data.cast::<[usize; 2]>().read_unaligned();
        let Some(reading) = Text::read(r, wide, ime.wide(), true) else {
            return FALSE;
        };
        let Some(word) = Text::read(w, wide, ime.wide(), true) else {
            return FALSE;
        };
        let pair = [reading.address(), word.address()];
        ime.call(
            Api::Configure,
            [
                hkl,
                hwnd as usize,
                mode as usize,
                pair.as_ptr() as usize,
                0,
                0,
            ],
        ) as BOOL
    })
}

pub unsafe extern "win64" fn ImmConfigureIMEW(
    hkl: usize,
    hwnd: HWND,
    mode: u32,
    data: *mut u8,
) -> BOOL {
    configure(hkl, hwnd, mode, data, true)
}
pub unsafe extern "win64" fn ImmConfigureIMEA(
    hkl: usize,
    hwnd: HWND,
    mode: u32,
    data: *mut u8,
) -> BOOL {
    configure(hkl, hwnd, mode, data, false)
}

unsafe fn escape(hkl: usize, himc: usize, code: u32, data: *mut u8, wide: bool) -> isize {
    if himc != 0 && super::super::read_input(himc, |_| ()).is_none() {
        return 0;
    }
    with_ime(hkl, |ime| {
        let send = |address: usize| {
            ime.call(Api::Escape, [himc, code as usize, address, 0, 0, 0]) as isize
        };
        if data.is_null() {
            return send(0);
        }
        match code {
            3 => {
                // IME_ESC_QUERY_SUPPORT takes a UINT
                if !guest::valid(data as usize, 4, false) {
                    return 0;
                }
                let query = data.cast::<u32>().read_unaligned();
                send(&query as *const u32 as usize)
            }
            0x1004 => {
                // IME_ESC_SET_EUDC_DICTIONARY
                let Some(word) = Text::read(data as usize, wide, ime.wide(), false) else {
                    return 0;
                };
                send(word.address())
            }
            0x1003 | 0x1006 | 0x100b => {
                // EUDC dictionary, IME name, help filename
                let mut staging = [0u16; 81];
                let result = send(staging.as_mut_ptr() as usize);
                if result == 0 {
                    return 0;
                }
                let source = std::slice::from_raw_parts(
                    staging.as_ptr().cast::<u8>(),
                    if ime.wide() { 160 } else { 80 },
                );
                let Some(text) = decode_fixed(source, ime.wide()) else {
                    return 0;
                };
                let mut encoded = [0u8; 160];
                let size = encode_fixed(&mut encoded[..if wide { 160 } else { 80 }], wide, &text);
                if !guest::valid(data as usize, size, true) {
                    return 0;
                }
                ptr::copy_nonoverlapping(encoded.as_ptr(), data, size);
                result
            }
            // Escape payloads not interpreted by IMM32 are opaque to the
            // runtime and passed directly from guest application to guest IME.
            _ => send(data as usize),
        }
    })
}

pub unsafe extern "win64" fn ImmEscapeA(
    hkl: usize,
    himc: usize,
    code: u32,
    data: *mut u8,
) -> isize {
    escape(hkl, himc, code, data, false)
}
pub unsafe extern "win64" fn ImmEscapeW(
    hkl: usize,
    himc: usize,
    code: u32,
    data: *mut u8,
) -> isize {
    escape(hkl, himc, code, data, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_arrays_keep_independent_tags_and_complete_codepoints() {
        let mut source = vec![0u8; 136];
        source[0..4].copy_from_slice(&101u32.to_le_bytes());
        encode_fixed(&mut source[4..68], true, "語彙");
        source[68..72].copy_from_slice(&222u32.to_le_bytes());
        encode_fixed(
            &mut source[72..136],
            true,
            "abcdefghijklmnopqrstuvwxyzzzzéé",
        );
        let a = styles_from(&source, true, false).unwrap();
        assert_eq!(a.len(), 72);
        assert_eq!(decode_fixed(&a[4..36], false).unwrap(), "語彙");
        assert_eq!(&a[36..40], &222u32.to_le_bytes());
        assert_eq!(
            decode_fixed(&a[40..], false).unwrap(),
            "abcdefghijklmnopqrstuvwxyzzzzé"
        );
        assert_eq!(a[71], 0);
        let w = styles_from(&a, false, true).unwrap();
        assert_eq!(decode_fixed(&w[4..68], true).unwrap(), "語彙");
        assert!(styles_from(&source[1..], true, false).is_none());
    }
}
