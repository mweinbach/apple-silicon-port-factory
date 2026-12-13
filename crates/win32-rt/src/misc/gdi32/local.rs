//! Historical client/server GDI compatibility. The native NT behavior is
//! observable even with null, stale and sentinel handles. ABI cross-checks:
//! ReactOS modules/rostests/apitests/gdi32/GdiConvert*.c, GdiGetLocal*.c,
//! GdiDeleteLocalDC.c, GdiReleaseLocalDC.c and GdiSetAttrs.c. This runtime
//! already stores a single shared handle, with no client shadow allocation.

use super::*;

// Typed variants have identical pointer-width ABI and forward the raw value.
// In particular they MUST NOT call GetObjectType or set LastError on a
// sentinel. Only the separate ConvertAndCheck entry validates the DC.
pub unsafe extern "win64" fn GdiConvertDC(handle: usize) -> usize {
    handle
}

pub use self::GdiConvertDC as GdiConvertBitmap;
pub use self::GdiConvertDC as GdiConvertBrush;
pub use self::GdiConvertDC as GdiConvertFont;
pub use self::GdiConvertDC as GdiConvertPalette;
pub use self::GdiConvertDC as GdiConvertRegion;
pub use self::GdiConvertDC as GdiGetLocalBrush;
pub use self::GdiConvertDC as GdiGetLocalDC;
pub use self::GdiConvertDC as GdiGetLocalFont;

// These are local-handle replacements, not SelectObject. Neither argument
// is an HDC; the return value is the *new* handle.
pub unsafe extern "win64" fn SelectBrushLocal(_old: usize, new: usize) -> usize {
    new
}

pub use self::SelectBrushLocal as SelectFontLocal;

pub unsafe extern "win64" fn GdiCleanCacheDC(hdc: usize) -> BOOL {
    // Acquiring the object table synchronizes any pending drawing before
    // exposing the shared DC to another thread or its cache owner.
    let m = objs().lock().unwrap();
    if matches!(m.get(&hdc), Some(Obj::Dc(dc)) if dc.meta.is_none()) {
        TRUE
    } else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn GdiConvertAndCheckDC(hdc: usize) -> usize {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    if let Some(job) = dc.meta.as_ref().and_then(|rec| rec.job.as_ref()) {
        if !job.start_page(false) {
            return 0;
        }
    }
    hdc
}

// Local-DC release does not delete the actual DC. NT accepts even a
// nonexistent local handle because there is no separate object to free.
// Publish any pending batch before relinquishing a caller's local view.
pub unsafe extern "win64" fn GdiReleaseLocalDC(_hdc: usize) -> BOOL {
    batch::barrier();
    TRUE
}

pub use self::GdiReleaseLocalDC as GdiDeleteLocalDC;

// Attributes live on the shared DC. The only synchronization required is
// the batch boundary, with no mirrored server attribute block to allocate.
pub unsafe extern "win64" fn GdiSetAttrs(_hdc: usize) -> BOOL {
    batch::barrier();
    TRUE
}

pub unsafe extern "win64" fn GdiSetServerAttr(_hdc: usize, _attr: u32) {
    batch::barrier();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_conversions_preserve_raw_handles_and_release_keeps_dc_alive() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let saved = GetCurrentObject(dc, OBJ_FONT);
            let value = 0xabcd_0000_1234_5678usize;
            crate::teb::set_last_error(7331);
            for input in [0, 1, dc, value, usize::MAX] {
                assert_eq!(GdiConvertBitmap(input), input);
                assert_eq!(GdiConvertBrush(input), input);
                assert_eq!(GdiConvertDC(input), input);
                assert_eq!(GdiConvertFont(input), input);
                assert_eq!(GdiConvertPalette(input), input);
                assert_eq!(GdiConvertRegion(input), input);
                assert_eq!(GdiGetLocalBrush(input), input);
                assert_eq!(GdiGetLocalDC(input), input);
                assert_eq!(GdiGetLocalFont(input), input);
                assert_eq!(SelectFontLocal(saved, input), input);
                assert_eq!(SelectBrushLocal(saved, input), input);
                assert_eq!(GdiSetAttrs(input), TRUE);
                GdiSetServerAttr(input, 7);
                assert_eq!(GdiReleaseLocalDC(input), TRUE);
                assert_eq!(GdiDeleteLocalDC(input), TRUE);
            }
            assert_eq!(crate::teb::last_error(), 7331);
            assert_eq!(GdiCleanCacheDC(dc), TRUE);
            assert_eq!(GdiConvertAndCheckDC(dc), dc);
            assert_eq!(GetCurrentObject(dc, OBJ_FONT), saved);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(GdiConvertAndCheckDC(dc), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(GdiCleanCacheDC(saved), FALSE);
        }
    }
}
