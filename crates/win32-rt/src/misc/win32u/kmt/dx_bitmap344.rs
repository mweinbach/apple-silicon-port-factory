//! Guest-local DirectX / GDI interop surface bitmap syscalls for `win32u.dll`.
//!
//! # Exports (4)
//! - `NtGdiCreateBitmapFromDxSurface` (`win32kfull.sys` 26100 x64 RVA `0x3271b0`)
//! - `NtGdiCreateBitmapFromDxSurface2` (`win32kfull.sys` 26100 x64 RVA `0x212490`)
//! - `NtGdiBeginGdiRendering` (`win32kfull.sys` 26100 x64 RVA `0xa8490`)
//! - `NtGdiEndGdiRendering` (`win32kfull.sys` 26100 x64 RVA `0xa8610`)
//!
//! # Contract & verified retail ABI
//! - `NtGdiCreateBitmapFromDxSurface(hdc, width, height, format, hDxSharedSurface) -> HBITMAP`
//!   forwards directly to the shared core helper with `uiSubresourceIndex = 0` and
//!   `bSharedSurfaceNtHandle = FALSE`.
//! - `NtGdiCreateBitmapFromDxSurface2(hdc, width, height, format, uiSubresourceIndex,
//!   bSharedSurfaceNtHandle, hDxSharedSurface) -> HBITMAP` rejects null/invalid/info DCs,
//!   zero dimensions, or `width * height > u32::MAX` with `ERROR_INVALID_PARAMETER`.
//! - `NtGdiBeginGdiRendering(hbm, bDiscard, hDevice) -> BOOL` requires a DX bitmap
//!   currently selected into a DC with live backing and opens GDI write access.
//! - `NtGdiEndGdiRendering(hbm, bDiscard, reset, hDevice) -> BOOL` closes GDI write
//!   access and, when `reset` is non-null, writes `FALSE` (no device reset) to the
//!   validated writable `BOOL` output pointer.
//!
//! # Documented limits
//! - Only live local legacy KMT global shared primary allocations (`hGlobalShare`,
//!   `nt == false`, `primary == Some(layout)`, empty private driver data, writable
//!   `VirtualAlloc` backing with exact page-rounded `width * height * 4` byte length)
//!   and concrete 32-bpp BGRA/BGRX DXGI formats (`87`, `88`, `91`, `93`) are admitted.
//! - Rejects NT-sharing handles (`bSharedSurfaceNtHandle != FALSE`), non-primary or
//!   unknown-pitch allocations, nonzero subresource indices, nonnull `hDevice`, and
//!   `bDiscard != FALSE`.
//! - No host scanout or external GPU surface import; `DxBacking::valid()` revalidates
//!   the original `GuestReservation` VM generation on every check so freed or reused
//!   virtual memory ranges are never accessed through a stale `HBITMAP`.

use super::{allocation::DxBacking, guest};
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};

// Concrete 32-bpp BGRA/BGRX DXGI formats matching the guest primary memory layout.
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const DXGI_FORMAT_B8G8R8X8_UNORM: u32 = 88;
const DXGI_FORMAT_B8G8R8A8_UNORM_SRGB: u32 = 91;
const DXGI_FORMAT_B8G8R8X8_UNORM_SRGB: u32 = 93;

fn is_supported_dxgi_format(format: u32) -> bool {
    matches!(
        format,
        DXGI_FORMAT_B8G8R8A8_UNORM
            | DXGI_FORMAT_B8G8R8X8_UNORM
            | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
            | DXGI_FORMAT_B8G8R8X8_UNORM_SRGB
    )
}

fn resolve_primary_backing(width: u32, height: u32, shared_surface: HANDLE) -> Option<DxBacking> {
    DxBacking::open(u32::try_from(shared_surface as usize).ok()?, width, height)
}

fn create_bitmap_from_dx_surface(
    hdc: usize,
    width: u32,
    height: u32,
    format: u32,
    subresource_index: u32,
    shared_surface_nt_handle: BOOL,
    shared_surface: HANDLE,
) -> usize {
    if hdc == 0
        || width == 0
        || height == 0
        || (width as u64).saturating_mul(height as u64) > u32::MAX as u64
        || subresource_index != 0
        || !is_supported_dxgi_format(format)
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if shared_surface_nt_handle != FALSE {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let Some(backing) = resolve_primary_backing(width, height, shared_surface) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let hbm = crate::misc::gdi32::create_dx_bitmap(hdc, width, height, backing);
    if hbm == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
    }
    hbm
}

pub unsafe extern "win64" fn NtGdiCreateBitmapFromDxSurface(
    hdc: usize,
    width: u32,
    height: u32,
    format: u32,
    shared_surface: HANDLE,
) -> usize {
    create_bitmap_from_dx_surface(hdc, width, height, format, 0, FALSE, shared_surface)
}

pub unsafe extern "win64" fn NtGdiCreateBitmapFromDxSurface2(
    hdc: usize,
    width: u32,
    height: u32,
    format: u32,
    subresource_index: u32,
    shared_surface_nt_handle: BOOL,
    shared_surface: HANDLE,
) -> usize {
    create_bitmap_from_dx_surface(
        hdc,
        width,
        height,
        format,
        subresource_index,
        shared_surface_nt_handle,
        shared_surface,
    )
}

pub unsafe extern "win64" fn NtGdiBeginGdiRendering(
    hbm: usize,
    discard: BOOL,
    device: HANDLE,
) -> BOOL {
    if hbm == 0 || discard != FALSE || !device.is_null() {
        return FALSE;
    }
    if crate::misc::gdi32::begin_dx_rendering(hbm) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn NtGdiEndGdiRendering(
    hbm: usize,
    discard: BOOL,
    reset: *mut BOOL,
    device: HANDLE,
) -> BOOL {
    if !reset.is_null() && !guest::valid(reset as usize, std::mem::size_of::<BOOL>(), true) {
        return FALSE;
    }
    let ok = hbm != 0
        && discard == FALSE
        && device.is_null()
        && crate::misc::gdi32::end_dx_rendering(hbm);
    if !reset.is_null() {
        if !guest::valid(reset as usize, std::mem::size_of::<BOOL>(), true) {
            return FALSE;
        }
        if crate::kernel32::memory::write_guest_io_bytes(reset.cast(), &FALSE.to_ne_bytes()).is_err() {
            return FALSE;
        }
    }
    i32::from(ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxgi::adapter as dxgi;
    use crate::kernel32::memory::{
        self, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::gdi32;
    use crate::misc::win32u::{adapter, STATUS_SUCCESS};
    use crate::teb;
    use std::ptr::null_mut;

    const CLR_INVALID: u32 = 0xffff_ffff;

    unsafe fn open_adapter() -> Option<u32> {
        let luid = dxgi::adapter_luid();
        if luid == 0 {
            return None;
        }
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        assert_eq!(
            adapter::open_from_luid(pkt.as_mut_ptr().cast()),
            STATUS_SUCCESS
        );
        Some(pkt[2])
    }

    unsafe fn make_device(adapter_handle: u32) -> u32 {
        let mut pkt = [0u8; 64];
        super::super::write(pkt.as_mut_ptr(), 0, adapter_handle);
        assert_eq!(
            super::super::NtGdiDdDDICreateDevice(pkt.as_mut_ptr()),
            STATUS_SUCCESS
        );
        super::super::read::<u32>(pkt.as_ptr(), 12)
    }

    unsafe fn create_alloc(
        device: u32,
        address: *mut u8,
        len: usize,
        nt: bool,
        primary: bool,
    ) -> (u32, u32, u32) {
        let standard = [1u64, len as u64, 0];
        let mut info = [0u8; 96];
        super::super::write(info.as_mut_ptr(), 8, address);
        super::super::write(info.as_mut_ptr(), 32, primary as u32);
        let mut pkt = [0u8; 72];
        super::super::write(pkt.as_mut_ptr(), 0, device);
        super::super::write(pkt.as_mut_ptr(), 32, standard.as_ptr());
        super::super::write(pkt.as_mut_ptr(), 44, 1u32);
        super::super::write(pkt.as_mut_ptr(), 48, info.as_mut_ptr());
        super::super::write(pkt.as_mut_ptr(), 56, 0x10023u32 | if nt { 0x40 } else { 0 });
        assert_eq!(
            super::super::NtGdiDdDDICreateAllocation2(pkt.as_mut_ptr()),
            STATUS_SUCCESS
        );
        (
            super::super::read::<u32>(pkt.as_ptr(), 4),
            super::super::read::<u32>(pkt.as_ptr(), 8),
            super::super::read::<u32>(info.as_ptr(), 0),
        )
    }

    unsafe fn destroy_resource(device: u32, resource: u32) {
        let mut pkt = [0u8; 24];
        super::super::write(pkt.as_mut_ptr(), 0, [device, resource]);
        assert_eq!(
            super::super::NtGdiDdDDIDestroyAllocation2(pkt.as_ptr()),
            STATUS_SUCCESS
        );
    }

    #[test]
    fn dx_bitmap_roundtrip_write_gating_and_vm_identity() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let Some(adapter_handle) = open_adapter() else {
                return;
            };
            let device = make_device(adapter_handle);
            let rect = crate::macos::display::monitors()[0].rect;
            let width = rect.width() as u32;
            let height = rect.height() as u32;
            let bytes = (width as usize * height as usize * 4).next_multiple_of(4096);

            let pixels =
                memory::VirtualAlloc(null_mut(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
                    as *mut u8;
            assert!(!pixels.is_null());

            let (prim_res, prim_global, _prim_alloc) =
                create_alloc(device, pixels, bytes, false, true);
            let (nonprim_res, nonprim_global, _) =
                create_alloc(device, pixels, bytes, false, false);
            let (nt_res, nt_global, _) = create_alloc(device, pixels, bytes, true, false);
            assert_eq!(nt_global, 0);

            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);

            // Reject invalid parameters, NT-sharing, non-primary, bad format, nonzero subresource.
            assert_eq!(
                NtGdiCreateBitmapFromDxSurface(
                    0,
                    width,
                    height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    prim_global as usize as HANDLE,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtGdiCreateBitmapFromDxSurface2(
                    dc,
                    width,
                    height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    1,
                    FALSE,
                    prim_global as usize as HANDLE,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                NtGdiCreateBitmapFromDxSurface2(
                    dc,
                    width,
                    height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    0,
                    TRUE,
                    prim_global as usize as HANDLE,
                ),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                NtGdiCreateBitmapFromDxSurface(
                    dc,
                    width,
                    height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    nonprim_global as usize as HANDLE,
                ),
                0
            );
            assert_eq!(
                NtGdiCreateBitmapFromDxSurface(
                    dc,
                    width,
                    height,
                    28, // DXGI_FORMAT_R8G8B8A8_UNORM
                    prim_global as usize as HANDLE,
                ),
                0
            );
            assert_eq!(
                NtGdiCreateBitmapFromDxSurface(
                    dc,
                    width - 1,
                    height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    prim_global as usize as HANDLE,
                ),
                0
            );

            // Create DX bitmap from live legacy global shared primary.
            let hbm = NtGdiCreateBitmapFromDxSurface2(
                dc,
                width,
                height,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                0,
                FALSE,
                prim_global as usize as HANDLE,
            );
            assert_ne!(hbm, 0);

            // Unselected bitmap cannot begin GDI rendering.
            assert_eq!(NtGdiBeginGdiRendering(hbm, FALSE, null_mut()), FALSE);

            let prev = gdi32::SelectObject(dc, hbm);
            assert_ne!(prev, 0);

            // Write-gated before BeginGdiRendering.
            assert_eq!(gdi32::SetPixel(dc, 1, 1, 0x0056_3412), CLR_INVALID);

            // Reject discard and non-null device.
            assert_eq!(NtGdiBeginGdiRendering(hbm, TRUE, null_mut()), FALSE);
            assert_eq!(
                NtGdiBeginGdiRendering(hbm, FALSE, device as usize as HANDLE),
                FALSE
            );

            let clip = gdi32::CreateRectRgn(2, 2, 4, 4);
            assert_ne!(gdi32::SelectClipRgn(dc, clip), 0);
            assert!(gdi32::with_bitmap_bits(hbm, |_, _, _| ()).is_none());
            assert_eq!(NtGdiBeginGdiRendering(hbm, FALSE, null_mut()), TRUE);
            assert_eq!(gdi32::GetClipRgn(dc, clip), 0);
            assert_eq!(gdi32::DeleteObject(clip), TRUE);
            assert!(gdi32::with_bitmap_bits(hbm, |_, _, _| ()).is_some());
            assert_eq!(gdi32::SetPixel(dc, 1, 1, 0x0056_3412), 0x0056_3412);
            assert_eq!(gdi32::GetPixel(dc, 1, 1), 0x0056_3412);
            let off = (width as usize + 1) * 4;

            // EndGdiRendering rejects unwritable reset, discard=TRUE, and non-null device.
            let ro =
                memory::VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
                    as *mut u8;
            let mut old = 0u32;
            assert_ne!(
                memory::VirtualProtect(ro.cast(), 0x4000, PAGE_READONLY, &mut old),
                0
            );
            assert_eq!(
                NtGdiEndGdiRendering(hbm, FALSE, ro.cast(), null_mut()),
                FALSE
            );
            assert_eq!(
                NtGdiEndGdiRendering(hbm, TRUE, null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(
                NtGdiEndGdiRendering(hbm, FALSE, null_mut(), device as usize as HANDLE),
                FALSE
            );

            let mut out_raw = [0x5au8; 8];
            let unaligned_out = out_raw.as_mut_ptr().add(1).cast::<BOOL>();
            unaligned_out.write_unaligned(TRUE);
            assert_eq!(
                NtGdiEndGdiRendering(hbm, FALSE, unaligned_out, null_mut()),
                TRUE
            );
            assert_eq!(unaligned_out.read_unaligned(), FALSE);
            assert_eq!(out_raw[0], 0x5a);
            assert_eq!(out_raw[5], 0x5a);
            assert_eq!(
                pixels.add(off).cast::<[u8; 4]>().read_unaligned(),
                [0x56, 0x34, 0x12, 0xff]
            );
            assert!(gdi32::with_bitmap_bits(hbm, |_, _, _| ()).is_none());

            // Write-gated again after EndGdiRendering.
            assert_eq!(gdi32::SetPixel(dc, 1, 1, 0x0011_2233), CLR_INVALID);
            assert_eq!(NtGdiBeginGdiRendering(hbm, FALSE, null_mut()), TRUE);

            // Freed VM invalidates backing and prevents stale address reuse.
            assert_ne!(memory::VirtualFree(pixels.cast(), 0, MEM_RELEASE), 0);
            assert_eq!(gdi32::SetPixel(dc, 1, 1, 0x0011_2233), CLR_INVALID);
            assert_eq!(NtGdiBeginGdiRendering(hbm, FALSE, null_mut()), FALSE);
            let reused = memory::VirtualAlloc(
                pixels.cast(),
                bytes,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            if reused == pixels {
                std::ptr::write_bytes(reused, 0xa5, 16);
                assert_eq!(NtGdiEndGdiRendering(hbm, FALSE, null_mut(), null_mut()), FALSE);
                assert_eq!(NtGdiCreateBitmapFromDxSurface(dc, width, height, 87, prim_global as usize as HANDLE), 0);
                assert_eq!(NtGdiBeginGdiRendering(hbm, FALSE, null_mut()), FALSE);
                assert_eq!(gdi32::SetPixel(dc, 0, 0, 0x0011_2233), CLR_INVALID);
                assert_eq!(*reused, 0xa5);
            }
            assert_eq!(NtGdiEndGdiRendering(hbm, FALSE, null_mut(), null_mut()), FALSE);
            if !reused.is_null() {
                assert_ne!(memory::VirtualFree(reused.cast(), 0, MEM_RELEASE), 0);
            }

            // Cleanup.
            assert_ne!(
                memory::VirtualProtect(ro.cast(), 0x4000, PAGE_NOACCESS, &mut old),
                0
            );
            assert_ne!(memory::VirtualFree(ro.cast(), 0, MEM_RELEASE), 0);
            gdi32::SelectObject(dc, prev);
            gdi32::DeleteObject(hbm);
            gdi32::DeleteDC(dc);
            destroy_resource(device, nt_res);
            destroy_resource(device, nonprim_res);
            destroy_resource(device, prim_res);
            assert_eq!(
                super::super::NtGdiDdDDIDestroyDevice((&device as *const u32).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                adapter::NtGdiDdDDICloseAdapter((&adapter_handle as *const u32).cast()),
                STATUS_SUCCESS
            );
        }
    }
}
