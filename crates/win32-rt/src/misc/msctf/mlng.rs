//! MSCTF's multilingual layout snapshot and indicator icon list.
//! `TF_InitMlngInfo` uses the HRESULT ABI from Wine 12 `dlls/msctf/msctf.c`.
//! `TF_MlngInfoCount`, `TF_GetMlngHKL`, `TF_GetMlngIconIndex`, and
//! `TF_InatExtractIcon` follow `base/ctf/msctf/mlng.cpp` and
//! `sdk/include/reactos/msctf_undoc.idl` in the ReactOS API reference.

use crate::types::*;
use crate::user32::{cursor, guest, input};
use std::sync::Mutex;

struct Layout {
    handle: usize,
    label: Vec<u16>,
    icon_index: Option<i32>,
}

struct MlngState {
    generation: u64,
    initialized: bool,
    layouts: Vec<Layout>,
    icons: Vec<usize>,
}

static STATE: Mutex<MlngState> = Mutex::new(MlngState {
    generation: 0,
    initialized: false,
    layouts: Vec::new(),
    icons: Vec::new(),
});

unsafe fn destroy_icons(icons: Vec<usize>) {
    for hicon in icons {
        if hicon != 0 {
            let _ = cursor::DestroyIcon(hicon);
        }
    }
}

unsafe fn create_lang_icon(lang_id: u16) -> usize {
    // 16x16 32-bpp BGRA indicator icon (opaque AND mask = 0x00), encoding the
    // locale ID into the indicator badge so distinct languages produce distinct
    // real HICON objects owned by the guest icon table.
    const W: usize = 16;
    const H: usize = 16;
    let and_mask = [0u8; (W / 8) * H];
    let mut xor_bgra = [0u8; W * H * 4];
    let r = ((lang_id & 0xFF) as u8).wrapping_mul(37).wrapping_add(48);
    let g = (((lang_id >> 8) & 0xFF) as u8)
        .wrapping_mul(53)
        .wrapping_add(96);
    let b = 0xCCu8;
    for y in 0..H {
        for x in 0..W {
            let off = (y * W + x) * 4;
            let border = x == 0 || y == 0 || x == W - 1 || y == H - 1;
            let glyph = (4..=11).contains(&x)
                && (4..=11).contains(&y)
                && (((lang_id as usize >> ((x + y) & 15)) & 1) != 0);
            if border {
                xor_bgra[off..off + 4].copy_from_slice(&[0x40, 0x20, 0x10, 0xFF]);
            } else if glyph {
                xor_bgra[off..off + 4].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
            } else {
                xor_bgra[off..off + 4].copy_from_slice(&[b, g, r, 0xFF]);
            }
        }
    }
    let saved = crate::teb::last_error();
    let hicon = cursor::CreateIcon(
        std::ptr::null_mut(),
        W as i32,
        H as i32,
        1,
        32,
        and_mask.as_ptr(),
        xor_bgra.as_ptr(),
    );
    crate::teb::set_last_error(saved);
    hicon
}

unsafe fn capture() -> Result<Vec<Layout>, HRESULT> {
    let mut handles = Vec::new();
    // Reserve one extra entry so a layout inserted between the size and
    // read calls can be detected. A caller sees a whole snapshot or none.
    for _ in 0..8 {
        let count = input::GetKeyboardLayoutList(0, std::ptr::null_mut());
        if count <= 0 {
            return Err(E_FAIL);
        }
        let capacity = count.checked_add(1).ok_or(E_OUTOFMEMORY)?;
        handles.clear();
        handles
            .try_reserve_exact(capacity as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        handles.resize(capacity as usize, 0);
        let n = input::GetKeyboardLayoutList(capacity, handles.as_mut_ptr());
        if n <= 0 {
            return Err(E_FAIL);
        }
        if n >= capacity {
            continue;
        }
        handles.truncate(n as usize);
        let mut items = Vec::with_capacity(n as usize);
        for handle in handles {
            let mut label = vec![0u16; 260];
            let size = crate::misc::imm32::ImmGetDescriptionW(handle, label.as_mut_ptr(), 260);
            if size == 0 {
                // A TSF-registered layout can have a description even when
                // there is no external IME module in the guest registry.
                label = super::profiles::layout_label(handle)
                    .unwrap_or_default()
                    .encode_utf16()
                    .collect();
            } else {
                label.truncate(size as usize);
            }
            items.push(Layout {
                handle,
                label,
                icon_index: None,
            });
        }
        return Ok(items);
    }
    Err(E_FAIL)
}

pub(super) fn invalidate_cache() {
    let old_icons = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.generation = st.generation.wrapping_add(1);
        st.initialized = false;
        st.layouts.clear();
        std::mem::take(&mut st.icons)
    };
    unsafe { destroy_icons(old_icons) };
}

pub unsafe extern "win64" fn TF_InitMlngInfo() -> HRESULT {
    let saved = crate::teb::last_error();
    let result = capture();
    crate::teb::set_last_error(saved);
    match result {
        Ok(list) => {
            let old_icons = {
                let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
                st.generation = st.generation.wrapping_add(1);
                st.initialized = true;
                st.layouts = list;
                std::mem::take(&mut st.icons)
            };
            destroy_icons(old_icons);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn TF_MlngInfoCount() -> i32 {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    if st.initialized {
        st.layouts.len() as i32
    } else {
        0
    }
}

pub unsafe extern "win64" fn TF_GetMlngHKL(
    index: i32,
    hkl: *mut usize,
    label: LPWSTR,
    capacity: i32,
) -> BOOL {
    if index < 0 {
        return FALSE;
    }
    let Some((handle, text)) = ({
        let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.initialized
            .then(|| st.layouts.get(index as usize))
            .flatten()
            .map(|l| (l.handle, l.label.clone()))
    }) else {
        return FALSE;
    };
    if !hkl.is_null() && !guest::valid(hkl as usize, 8, true) {
        return FALSE;
    }
    let mut count = 0;
    if !label.is_null() {
        if capacity <= 0 {
            return FALSE;
        }
        count = text.len().min(capacity as usize - 1);
        if count != 0
            && count < text.len()
            && (0xd800..=0xdbff).contains(&text[count - 1])
        {
            count -= 1;
        }
        if !guest::valid(label as usize, 2 * (count + 1), true) {
            return FALSE;
        }
    }
    if !hkl.is_null() {
        hkl.write_unaligned(handle);
    }
    if !label.is_null() {
        for (i, &ch) in text.iter().take(count).enumerate() {
            label.add(i).write_unaligned(ch);
        }
        label.add(count).write_unaligned(0);
    }
    TRUE
}

pub unsafe extern "win64" fn TF_GetMlngIconIndex(index: i32) -> i32 {
    if index < 0 {
        return -1;
    }
    let (lang_id, gen_id) = {
        let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        if !st.initialized {
            return -1;
        }
        let Some(layout) = st.layouts.get(index as usize) else {
            return -1;
        };
        if let Some(existing) = layout.icon_index {
            return existing;
        }
        ((layout.handle & 0xFFFF) as u16, st.generation)
    };

    let hicon = create_lang_icon(lang_id);
    if hicon == 0 {
        return -1;
    }

    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    if st.generation != gen_id || !st.initialized || index as usize >= st.layouts.len() {
        drop(st);
        let _ = cursor::DestroyIcon(hicon);
        return -1;
    }
    if let Some(existing) = st.layouts[index as usize].icon_index {
        drop(st);
        let _ = cursor::DestroyIcon(hicon);
        return existing;
    }
    let icon_idx = st.icons.len() as i32;
    st.icons.push(hicon);
    st.layouts[index as usize].icon_index = Some(icon_idx);
    icon_idx
}

pub unsafe extern "win64" fn TF_InatExtractIcon(index: i32) -> usize {
    if index < 0 {
        return 0;
    }
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(&hicon) = st.icons.get(index as usize) else {
        return 0;
    };
    if hicon == 0 {
        return 0;
    }
    cursor::CopyIcon(hicon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_and_layout_are_consistent_at_unaligned_boundaries() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            assert_eq!(TF_InitMlngInfo(), S_OK);
            let count = TF_MlngInfoCount();
            assert!(count > 0);
            let mut handles = vec![0usize; count as usize];
            assert_eq!(
                input::GetKeyboardLayoutList(count, handles.as_mut_ptr()),
                count
            );
            let mut raw = [0xa5u8; 14];
            let dst = raw.as_mut_ptr().add(1).cast::<usize>();
            let title = raw.as_mut_ptr().add(10).cast::<u16>();
            assert_eq!(TF_GetMlngHKL(-1, dst, title, 1), FALSE);
            assert_eq!(TF_GetMlngHKL(count, dst, title, 1), FALSE);
            assert_eq!(TF_GetMlngHKL(0, dst, title, 0), FALSE);
            assert_eq!(raw, [0xa5; 14]);
            assert_eq!(TF_GetMlngHKL(0, dst, title, 1), TRUE);
            assert_eq!(dst.read_unaligned(), handles[0]);
            assert_eq!(title.read_unaligned(), 0);
            assert_eq!((raw[0], raw[9], raw[12]), (0xa5, 0xa5, 0xa5));
        }
    }

    #[test]
    fn mlng_icon_index_and_inat_extract_icon_manage_icon_lifecycle() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            invalidate_cache();
            assert_eq!(TF_GetMlngIconIndex(0), -1);
            assert_eq!(TF_GetMlngIconIndex(-1), -1);
            assert_eq!(TF_InatExtractIcon(0), 0);
            assert_eq!(TF_InatExtractIcon(-1), 0);

            assert_eq!(TF_InitMlngInfo(), S_OK);
            let count = TF_MlngInfoCount();
            assert!(count > 0);
            assert_eq!(TF_GetMlngIconIndex(-1), -1);
            assert_eq!(TF_GetMlngIconIndex(count), -1);

            let idx = TF_GetMlngIconIndex(0);
            assert!(idx >= 0);
            assert_eq!(TF_GetMlngIconIndex(0), idx);

            let ic1 = TF_InatExtractIcon(idx);
            let ic2 = TF_InatExtractIcon(idx);
            assert_ne!(ic1, 0);
            assert_ne!(ic2, 0);
            assert_ne!(ic1, ic2);

            let mut info = cursor::ICONINFO {
                f_icon: FALSE,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask: 0,
                hbm_color: 0,
            };
            assert_eq!(cursor::GetIconInfo(ic1, &mut info), TRUE);
            assert_eq!(info.f_icon, TRUE);
            if info.hbm_mask != 0 {
                assert_eq!(crate::misc::gdi32::DeleteObject(info.hbm_mask), TRUE);
            }
            if info.hbm_color != 0 {
                assert_eq!(crate::misc::gdi32::DeleteObject(info.hbm_color), TRUE);
            }
            assert_eq!(cursor::DestroyIcon(ic1), TRUE);
            assert_eq!(cursor::DestroyIcon(ic2), TRUE);
            assert_eq!(TF_InatExtractIcon(idx + 100), 0);

            invalidate_cache();
            assert_eq!(TF_InatExtractIcon(idx), 0);
            assert_eq!(TF_GetMlngIconIndex(0), -1);
        }
    }
}
