//! IMEMENUITEMINFO cross-encoding marshaling. See ../driver.rs for source
//! references. Bitmap handles and dwItemData are copied at Win64 widths.

use super::*;

const TEXT: usize = 36;
fn stride(wide: bool) -> usize {
    if wide {
        208
    } else {
        128
    }
}

fn convert(input: &[u8], from_wide: bool, output: &mut [u8], to_wide: bool) -> bool {
    let (source_len, target_len) = (stride(from_wide), stride(to_wide));
    if input.len() != source_len
        || output.len() != target_len
        || crate::strings::le_u32(input, 0) != Some(source_len as u32)
    {
        return false;
    }
    let source_text = if from_wide { 160 } else { 80 };
    let target_text = if to_wide { 160 } else { 80 };
    let Some(caption) = decode_fixed(&input[TEXT..TEXT + source_text], from_wide) else {
        return false;
    };
    output.fill(0);
    output[..4].copy_from_slice(&(target_len as u32).to_le_bytes());
    output[4..TEXT].copy_from_slice(&input[4..TEXT]);
    encode_fixed(&mut output[TEXT..TEXT + target_text], to_wide, &caption);
    output[target_len - 8..].copy_from_slice(&input[source_len - 8..]);
    true
}

unsafe fn items(
    himc: usize,
    flags: u32,
    types: u32,
    parent: *mut u8,
    menu: *mut u8,
    bytes: u32,
    wide: bool,
) -> u32 {
    if context_owner(himc) != Some(crate::teb::thread_id()) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    let Some(ime) = selection::selected(himc) else {
        return 0;
    };
    let item_size = stride(wide);
    let raw_size = stride(ime.wide());
    let requested = if menu.is_null() {
        0
    } else {
        bytes as usize / item_size
    };
    if requested > MAX_OUTPUT / 208
        || (!menu.is_null()
            && (requested == 0 || !guest::valid(menu as usize, requested * item_size, true)))
    {
        return 0;
    }
    let mut raw_parent = [0u64; 26];
    let parent_ptr = if parent.is_null() {
        0
    } else {
        if !guest::valid(parent as usize, item_size, true)
            || !guest::valid(parent as usize, item_size, false)
        {
            return 0;
        }
        let source = std::slice::from_raw_parts(parent, item_size);
        let target = std::slice::from_raw_parts_mut(raw_parent.as_mut_ptr().cast::<u8>(), raw_size);
        if !convert(source, wide, target, ime.wide()) {
            return 0;
        }
        raw_parent.as_mut_ptr() as usize
    };
    let raw_bytes = raw_size * requested;
    let mut raw = vec![0u64; raw_bytes / 8];
    for i in 0..requested {
        raw[i * raw_size / 8] = raw_size as u64;
    }
    let menu_ptr = if requested == 0 {
        0
    } else {
        raw.as_mut_ptr() as usize
    };
    let result = ime.call(
        Api::Menu,
        [
            himc,
            flags as usize,
            types as usize,
            parent_ptr,
            menu_ptr,
            raw_bytes,
        ],
    ) as u32;
    if result == 0 || (!menu.is_null() && result as usize > requested) {
        return 0;
    }
    let mut converted_parent = [0u8; 208];
    if !parent.is_null() {
        let source = std::slice::from_raw_parts(raw_parent.as_ptr().cast::<u8>(), raw_size);
        if !convert(source, ime.wide(), &mut converted_parent[..item_size], wide)
            || !guest::valid(parent as usize, item_size, true)
        {
            return 0;
        }
    }
    let copied = if menu.is_null() { 0 } else { result as usize };
    let mut output = vec![0u8; copied * item_size];
    if copied != 0 {
        let source = std::slice::from_raw_parts(raw.as_ptr().cast::<u8>(), copied * raw_size);
        for (src, dst) in source
            .chunks_exact(raw_size)
            .zip(output.chunks_exact_mut(item_size))
        {
            if !convert(src, ime.wide(), dst, wide) {
                return 0;
            }
        }
        if !guest::valid(menu as usize, output.len(), true) {
            return 0;
        }
        ptr::copy_nonoverlapping(output.as_ptr(), menu, output.len());
    }
    if !parent.is_null() {
        ptr::copy_nonoverlapping(converted_parent.as_ptr(), parent, item_size);
    }
    result
}

pub unsafe extern "win64" fn ImmGetImeMenuItemsA(
    himc: usize,
    flags: u32,
    types: u32,
    parent: *mut u8,
    menu: *mut u8,
    bytes: u32,
) -> u32 {
    items(himc, flags, types, parent, menu, bytes, false)
}

pub unsafe extern "win64" fn ImmGetImeMenuItemsW(
    himc: usize,
    flags: u32,
    types: u32,
    parent: *mut u8,
    menu: *mut u8,
    bytes: u32,
) -> u32 {
    items(himc, flags, types, parent, menu, bytes, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_menu_layout_preserves_full_handles_and_item_data() {
        let mut item = [0u8; 128];
        item[0] = 128;
        item[8] = 3;
        item[16..24].copy_from_slice(&0xffaa_33cc_7766_9b11u64.to_le_bytes());
        item[24..32].copy_from_slice(&0xffff_abcd_0000_0001u64.to_le_bytes());
        item[32..36].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        item[120..128].copy_from_slice(&0x1111_2222_dddd_eeeeu64.to_le_bytes());
        encode_fixed(&mut item[36..116], false, "日本語");
        let mut wide = [0u8; 208];
        assert!(convert(&item, false, &mut wide, true));
        assert_eq!(wide[0], 208);
        assert_eq!(decode_fixed(&wide[36..196], true).unwrap(), "日本語");
        assert_eq!(&wide[200..], &item[120..]);
        let mut restored = [0x88; 128];
        assert!(convert(&wide, true, &mut restored, false));
        assert_eq!(restored, item);
        wide[0] = 0;
        assert!(!convert(&wide, true, &mut restored, false));
        assert_eq!(restored, item);
        unsafe {
            assert_eq!(
                ImmGetImeMenuItemsA(0, 0, 1, ptr::null_mut(), restored.as_mut_ptr(), 128),
                0
            );
            assert_eq!(restored, item);
        }
    }
}
