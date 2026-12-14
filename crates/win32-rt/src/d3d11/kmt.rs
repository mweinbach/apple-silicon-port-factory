//! WDK `d3dkmthk.h` `D3DKMTSetDisplayPrivateDriverFormat` export for `d3d11.dll`.
//! <https://learn.microsoft.com/windows-hardware/drivers/ddi/d3dkmthk/nf-d3dkmthk-d3dkmtsetdisplayprivatedriverformat>
//!
//! Validates the 12-byte `D3DKMT_SETDISPLAYPRIVATEDRIVERFORMAT` packet against
//! the live guest-local KMT device registry, host virtual display outputs, and
//! exclusive VidPN source ownership. Standard display format attribute `0`
//! succeeds when the caller owns exclusive mode; non-zero vendor-private
//! miniport format attributes return `STATUS_NOT_SUPPORTED`.

use crate::dxgi::adapter as dxgi;
use crate::macos::display::monitors;
use crate::misc::win32u::NtGdiDdDDIGetDeviceState;
use crate::types::NTSTATUS;
use crate::user32::guest;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as i32;
const STATUS_NOT_SUPPORTED: NTSTATUS = 0xc000_00bbu32 as i32;
const STATUS_DEVICE_REMOVED: NTSTATUS = 0xc000_02b6u32 as i32;
const STATUS_GRAPHICS_NOT_EXCLUSIVE_MODE_OWNER: NTSTATUS = 0xc01e_0000u32 as i32;
const STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_SOURCE: NTSTATUS = 0xc01e_0304u32 as i32;

const D3DKMT_DEVICESTATE_EXECUTION: u32 = 1;
const D3DKMT_DEVICEEXECUTION_ACTIVE: u32 = 1;

/// Win64 `D3DKMT_SETDISPLAYPRIVATEDRIVERFORMAT` (12 bytes, WDK `d3dkmthk.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3dkmtSetDisplayPrivateDriverFormat {
    pub h_device: u32,
    pub vid_pn_source_id: u32,
    pub private_driver_format_attribute: u32,
}
const _: () = assert!(std::mem::size_of::<D3dkmtSetDisplayPrivateDriverFormat>() == 12);

pub unsafe extern "win64" fn D3DKMTSetDisplayPrivateDriverFormat(p: *const u8) -> NTSTATUS {
    if p.is_null() || !guest::valid(p as usize, 12, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let packet = p.cast::<D3dkmtSetDisplayPrivateDriverFormat>().read_unaligned();

    // Verify `hDevice` exists and is active in the shared KMT device table.
    let mut state = [packet.h_device, D3DKMT_DEVICESTATE_EXECUTION, 0u32];
    let st = NtGdiDdDDIGetDeviceState(state.as_mut_ptr().cast());
    if st != STATUS_SUCCESS {
        return STATUS_INVALID_PARAMETER;
    }
    if state[2] != D3DKMT_DEVICEEXECUTION_ACTIVE {
        return STATUS_DEVICE_REMOVED;
    }

    let outputs = monitors();
    let Some(monitor) = outputs.get(packet.vid_pn_source_id as usize) else {
        return STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_SOURCE;
    };
    if !dxgi::kmt_exclusive_owner(monitor.id, packet.h_device) {
        return STATUS_GRAPHICS_NOT_EXCLUSIVE_MODE_OWNER;
    }

    // The virtual display mode list exposes only standard public formats
    // (`PrivateDriverFormatAttribute == 0`). Non-zero vendor miniport private
    // display formats are unsupported without a hardware WDDM miniport.
    if packet.private_driver_format_attribute != 0 {
        log::warn!(
            target: "d3d",
            "d3d11!D3DKMTSetDisplayPrivateDriverFormat: unsupported non-zero private driver format attribute {:#x}",
            packet.private_driver_format_attribute
        );
        return STATUS_NOT_SUPPORTED;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::d3d11::{
        D3DKMTCloseAdapter, D3DKMTCreateDevice, D3DKMTDestroyDevice,
        D3DKMTOpenAdapterFromGdiDisplayName, D3DKMTSetVidPnSourceOwner,
    };
    use crate::misc::win32u::NtGdiDdDDIMarkDeviceAsError;
    use std::ptr::null;

    unsafe fn open_primary_adapter() -> Option<u32> {
        if dxgi::adapter_luid() == 0 {
            return None;
        }
        // D3DKMT_OPENADAPTERFROMGDIDISPLAYNAME: DeviceName[32] (64 bytes), hAdapter (4), Luid (8), VidPnSourceId (4) = 80 bytes.
        let mut pkt = [0u8; 80];
        for (i, ch) in "\\\\.\\DISPLAY1\0".encode_utf16().enumerate() {
            pkt.as_mut_ptr().add(i * 2).cast::<u16>().write_unaligned(ch);
        }
        if D3DKMTOpenAdapterFromGdiDisplayName(pkt.as_mut_ptr()) != STATUS_SUCCESS {
            return None;
        }
        Some(pkt.as_ptr().add(64).cast::<u32>().read_unaligned())
    }

    #[test]
    fn set_display_private_driver_format_validates_device_source_owner_and_attribute() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(
                D3DKMTSetDisplayPrivateDriverFormat(null()),
                STATUS_INVALID_PARAMETER
            );
            let bogus = D3dkmtSetDisplayPrivateDriverFormat {
                h_device: 0x1234_5678,
                vid_pn_source_id: 0,
                private_driver_format_attribute: 0,
            };
            assert_eq!(
                D3DKMTSetDisplayPrivateDriverFormat(
                    (&bogus as *const D3dkmtSetDisplayPrivateDriverFormat).cast()
                ),
                STATUS_INVALID_PARAMETER
            );

            let Some(adapter) = open_primary_adapter() else {
                return;
            };
            let mut dev_pkt = [0u8; 64];
            dev_pkt.as_mut_ptr().cast::<u32>().write_unaligned(adapter);
            assert_eq!(D3DKMTCreateDevice(dev_pkt.as_mut_ptr()), STATUS_SUCCESS);
            let device = dev_pkt.as_ptr().add(12).cast::<u32>().read_unaligned();

            // Unaligned 12-byte packet buffer.
            let mut raw = [0xaau8; 16];
            let unaligned = raw.as_mut_ptr().add(1);
            let write_pkt = |p: *mut u8, h_device: u32, src: u32, attr: u32| {
                p.cast::<D3dkmtSetDisplayPrivateDriverFormat>()
                    .write_unaligned(D3dkmtSetDisplayPrivateDriverFormat {
                        h_device,
                        vid_pn_source_id: src,
                        private_driver_format_attribute: attr,
                    });
            };

            // Out-of-range VidPN source.
            write_pkt(unaligned, device, u32::MAX, 0);
            assert_eq!(
                D3DKMTSetDisplayPrivateDriverFormat(unaligned),
                STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_SOURCE
            );

            // Valid source without exclusive ownership.
            write_pkt(unaligned, device, 0, 0);
            assert_eq!(
                D3DKMTSetDisplayPrivateDriverFormat(unaligned),
                STATUS_GRAPHICS_NOT_EXCLUSIVE_MODE_OWNER
            );

            // Acquire exclusive ownership on source 0 (D3DKMT_VIDPNSOURCEOWNER_EXCLUSIVE = 2).
            let mode = [2u32];
            let src = [0u32];
            let owner = [
                device as u64,
                mode.as_ptr() as u64,
                src.as_ptr() as u64,
                1u64,
            ];
            assert_eq!(
                D3DKMTSetVidPnSourceOwner(owner.as_ptr().cast()),
                STATUS_SUCCESS
            );

            // Standard public format attribute 0 succeeds via unaligned packet.
            write_pkt(unaligned, device, 0, 0);
            assert_eq!(D3DKMTSetDisplayPrivateDriverFormat(unaligned), STATUS_SUCCESS);

            // Non-zero vendor private format attribute returns STATUS_NOT_SUPPORTED.
            write_pkt(unaligned, device, 0, 1);
            assert_eq!(
                D3DKMTSetDisplayPrivateDriverFormat(unaligned),
                STATUS_NOT_SUPPORTED
            );

            // Stopped/error device returns STATUS_DEVICE_REMOVED.
            let err_pkt = [device, 0x8000_0006u32];
            assert_eq!(
                NtGdiDdDDIMarkDeviceAsError(err_pkt.as_ptr().cast()),
                STATUS_SUCCESS
            );
            write_pkt(unaligned, device, 0, 0);
            assert_eq!(
                D3DKMTSetDisplayPrivateDriverFormat(unaligned),
                STATUS_DEVICE_REMOVED
            );

            assert_eq!(D3DKMTDestroyDevice((&device as *const u32).cast()), STATUS_SUCCESS);
            assert_eq!(D3DKMTCloseAdapter((&adapter as *const u32).cast()), STATUS_SUCCESS);
        }
    }

    #[test]
    fn d3d11_exports_set_display_private_driver_format_without_wine_stub() {
        let ptr = crate::lookup("d3d11.dll", "D3DKMTSetDisplayPrivateDriverFormat");
        assert!(ptr.is_some());
        assert!(!crate::is_wine_stub(ptr.unwrap()));
    }
}
