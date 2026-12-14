//! MSCTF's multilingual layout snapshot. TF_InitMlngInfo uses the
//! HRESULT ABI from Wine 12 dlls/msctf/msctf.c. Private lookup signatures
//! follow base/ctf/msctf/mlng.cpp in the ReactOS API reference.

use crate::types::*;
use crate::user32::{guest, input};
use std::sync::{Arc, RwLock};

struct Layout {
    handle: usize,
    label: Vec<u16>,
}

static LAYOUTS: RwLock<Option<Arc<[Layout]>>> = RwLock::new(None);

unsafe fn capture() -> Result<Arc<[Layout]>, HRESULT> {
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
            items.push(Layout { handle, label });
        }
        return Ok(items.into());
    }
    Err(E_FAIL)
}

pub(super) fn invalidate_cache() {
    *LAYOUTS.write().unwrap_or_else(|p| p.into_inner()) = None;
}

pub unsafe extern "win64" fn TF_InitMlngInfo() -> HRESULT {
    let saved = crate::teb::last_error();
    let result = capture();
    crate::teb::set_last_error(saved);
    match result {
        Ok(list) => {
            *LAYOUTS.write().unwrap_or_else(|p| p.into_inner()) = Some(list);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn TF_MlngInfoCount() -> i32 {
    LAYOUTS
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map_or(0, |v| v.len() as i32)
}

pub unsafe extern "win64" fn TF_GetMlngHKL(
    index: i32,
    hkl: *mut usize,
    label: LPWSTR,
    capacity: i32,
) -> BOOL {
    let snapshot = LAYOUTS.read().unwrap_or_else(|p| p.into_inner()).clone();
    let Some(layout) = snapshot.as_deref().and_then(|l| l.get(index as usize)) else {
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
        count = layout.label.len().min(capacity as usize - 1);
        if count != 0
            && count < layout.label.len()
            && (0xd800..=0xdbff).contains(&layout.label[count - 1])
        {
            count -= 1;
        }
        if !guest::valid(label as usize, 2 * (count + 1), true) {
            return FALSE;
        }
    }
    if !hkl.is_null() {
        hkl.write_unaligned(layout.handle);
    }
    if !label.is_null() {
        for (i, &ch) in layout.label.iter().take(count).enumerate() {
            label.add(i).write_unaligned(ch);
        }
        label.add(count).write_unaligned(0);
    }
    TRUE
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
}
