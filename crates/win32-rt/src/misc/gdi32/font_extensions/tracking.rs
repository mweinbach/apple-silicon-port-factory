//! Legacy ANSI font registration and network cleanup. The Win32 ABI
//! (LPCSTR, int) and (DWORD) is corroborated by the ReactOS GDI32 public
//! declarations. No contract is available for nonzero tracking parameters.
//! Ordinary registrations are already reference-counted in this guest.

use super::*;

unsafe fn track(path: LPCSTR, option: i32, add: bool) -> i32 {
    if option != 0 {
        log::warn!("GDI font tracking option {option} is unsupported");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    font_resource_a(path, 0, null(), add)
}

pub unsafe extern "win64" fn AddFontResourceTracking(path: LPCSTR, option: i32) -> i32 {
    track(path, option, true)
}

pub unsafe extern "win64" fn RemoveFontResourceTracking(path: LPCSTR, option: i32) -> i32 {
    track(path, option, false)
}

pub unsafe extern "win64" fn UnloadNetworkFonts(option: u32) {
    if option != 0 {
        log::warn!("UnloadNetworkFonts: unsupported option {option}");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return;
    }
    // Remove only registrations that were opened with UNC paths. A selected
    // face keeps its Arc until the last HFONT is deleted. Drop released
    // CoreText objects after leaving the registry lock.
    let mut registry = registrations().lock().unwrap();
    let tokens: Vec<_> = registry
        .iter()
        .filter(|(_, resource)| crate::path::is_unc_path(&resource.path))
        .map(|(&token, _)| token)
        .collect();
    let released: Vec<_> = tokens
        .into_iter()
        .filter_map(|key| registry.remove(&key))
        .collect();
    drop(registry);
    drop(released);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_modes_and_unloads_only_registered_unc_faces() {
        unsafe {
            assert_eq!(AddFontResourceTracking(null(), 0), 0);
            assert_eq!(RemoveFontResourceTracking(null(), 1), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let dc = CreateCompatibleDC(0);
            let mut info = [24u32, 0, 0, 0, 0, 0];
            assert_eq!(GetFontRealizationInfo(dc, info.as_mut_ptr()), TRUE);
            let mut header = [0u64; 128];
            assert_eq!(
                GetFontFileInfo(info[3], 0, header.as_mut_ptr().cast(), 1024, null_mut()),
                TRUE
            );
            let mut data = vec![0; header[1] as usize];
            assert_eq!(
                GetFontFileData(info[3], 0, 0, data.as_mut_ptr(), data.len()),
                TRUE
            );
            assert_eq!(DeleteDC(dc), TRUE);
            let path = r"C:\Fonts\local_tracking_test.ttc";
            let (local, _) = add_resource(&data, 0, crate::path::absolute(path), 0).unwrap();
            let (remote, _) =
                add_resource(&data, 0, r"\\guest\fontshare\remote.ttc".into(), 0).unwrap();
            UnloadNetworkFonts(1);
            assert!(registrations().lock().unwrap().contains_key(&remote));
            UnloadNetworkFonts(0);
            let registry = registrations().lock().unwrap();
            assert!(registry.contains_key(&local));
            assert!(!registry.contains_key(&remote));
            drop(registry);
            let name = b"C:\\Fonts\\local_tracking_test.ttc\0";
            assert_eq!(RemoveFontResourceTracking(name.as_ptr(), 0), TRUE);
            assert!(!registrations().lock().unwrap().contains_key(&local));
        }
    }
}
