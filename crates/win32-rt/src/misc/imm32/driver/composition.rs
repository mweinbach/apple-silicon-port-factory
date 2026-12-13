//! ImeSetCompositionString takes byte lengths, including for Unicode.
//! Input is staged before the guest changes an INPUTCONTEXT or one of
//! the HIMCCs originally used to populate the request.

use super::*;

unsafe fn input_bytes(p: *const u8, bytes: u32, from_wide: bool, to_wide: bool) -> Option<Vec<u8>> {
    if bytes == 0 {
        return Some(Vec::new());
    }
    let count = bytes as usize;
    if count > MAX_OUTPUT || !guest::valid(p as usize, count, false) {
        return None;
    }
    let source = std::slice::from_raw_parts(p, count);
    if from_wide == to_wide {
        return Some(source.to_vec());
    }
    if from_wide {
        if count % 2 != 0 {
            return None;
        }
        let units = blocks::wide_units(source).collect::<Vec<_>>();
        Some(String::from_utf16(&units).ok()?.into_bytes())
    } else {
        Some(
            std::str::from_utf8(source)
                .ok()?
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
        )
    }
}

pub(in crate::misc::imm32) unsafe fn set(
    himc: usize,
    index: u32,
    comp: *const u8,
    comp_len: u32,
    read: *const u8,
    read_len: u32,
    wide: bool,
) -> BOOL {
    let Some(ime) = selection::selected(himc) else {
        return FALSE;
    };
    if index == SCS_SETSTR && wide && (comp_len | read_len) & 1 != 0 {
        return FALSE;
    }
    if ime.wide() != wide && index != SCS_SETSTR {
        log::warn!("ImmSetCompositionString: unsupported cross-encoding IME payload {index:#x}");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let Some(c) = input_bytes(comp, comp_len, wide, ime.wide()) else {
        return FALSE;
    };
    let Some(r) = input_bytes(read, read_len, wide, ime.wide()) else {
        return FALSE;
    };
    let address = |p: *const u8, bytes: &[u8]| {
        if p.is_null() {
            0
        } else if bytes.is_empty() {
            p as usize
        } else {
            bytes.as_ptr() as usize
        }
    };
    ime.call(
        Api::Composition,
        [
            himc,
            index as usize,
            address(comp, &c),
            c.len(),
            address(read, &r),
            r.len(),
        ],
    ) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counted_text_keeps_embedded_nuls_and_excludes_the_terminator() {
        unsafe {
            let source = "a\0語".as_bytes();
            let bytes = input_bytes(source.as_ptr(), source.len() as u32, false, true).unwrap();
            assert_eq!(bytes.len(), 6);
            assert_eq!(input_bytes(bytes.as_ptr(), 6, true, false).unwrap(), source);
            assert!(input_bytes(bytes.as_ptr(), 5, true, false).is_none());
            assert!(input_bytes(std::ptr::null(), 1, false, false).is_none());
            assert!(input_bytes(std::ptr::null(), 0, false, true)
                .unwrap()
                .is_empty());
        }
    }
}
