//! Guest-local WDDM process device-removal support opt-in syscall for `win32u.dll`.
//!
//! # Exports (1)
//! - `NtGdiDdDDISetProcessDeviceRemovalSupport` (`const BOOLEAN *`, 1 B read-only)
//!
//! # Primary references
//! - Windows 11 `10.0.26100.863` retail `dxgkrnl.sys` + `dxgkrnl.pdb` read-only
//!   static disassembly:
//!   - `DxgkSetProcessDeviceRemovalSupport` / `NtGdiDdDDISetProcessDeviceRemovalSupport`
//!     (RVA `0x3f37a0..0x3f3a72`):
//!     1. Checks `DXGPROCESS+0x150` (`created_device`, zero-initialized in
//!        `DXGPROCESS::DXGPROCESS` at RVA `0x368086`, permanently set to `1` in
//!        `DXGPROCESS::AddDevice` at RVA `0x3666cf`) before capturing the user
//!        pointer or inspecting `DXGPROCESS+0x230`; returns `STATUS_UNSUCCESSFUL`
//!        (`0xc000_0001`) if any device has been created in the process.
//!     2. Captures 1 byte (`RtlCopyVolatileMemory(..., p, 1)`) inside an SEH
//!        `__try` block (`0x3f38e3..0x3f390b`, handler `0x3f39b8`), returning
//!        `STATUS_INVALID_PARAMETER` (`0xc000_000d`) on invalid or inaccessible
//!        memory.
//!     3. Maps non-zero byte -> `1` (`Enabled`) and `0` -> `2` (`Disabled`), then
//!        atomically transitions `DXGPROCESS+0x230` (`u16`, initialized to `0` at
//!        RVA `0x368134`) from `0` (`Unset`) via `lock cmpxchg word ptr [rbx+0x230], cx`;
//!        if already non-zero, leaves state unchanged and returns
//!        `STATUS_ALREADY_INITIALIZED` (`0xc000_0510`).
//!   - `DxgkGetProcessDeviceRemovalSupport` (RVA `0x1da6f0..0x1da95a`) and
//!     `DXGPROCESS::GetDeviceRemovalSupport` (RVA `0x1d8ca0..0x1d8e65`):
//!     reads 24-byte `D3DKMT_GETPROCESSDEVICEREMOVALSUPPORT` (`hProcess` at `+0x00`,
//!     `AdapterLuid` at `+0x08`) and writes 1-byte `Support` at `+0x10`. Returns
//!     `1` unconditionally when `DXGPROCESS+0x230 == 1` (`Enabled`); when `0`
//!     (`Unset`) or `2` (`Disabled`), scans live user-mode devices on the process
//!     and returns `0` iff any live device belongs to `AdapterLuid`, else `1`.
//! - Windows 11 `10.0.26100.863` retail `win32u.dll` RVA `0x5b90`
//!   (`NtGdiDdDDISetProcessDeviceRemovalSupport` syscall stub `0x1249`).
//! - Windows 11 `10.0.26100.712` retail `dxgi.dll` + `dxgi.pdb`
//!   `DXGIDeclareAdapterRemovalSupport` (RVA `0x3be40..0x3beae`): passes a 1-byte
//!   stack `BOOLEAN = 1` to `D3DKMTSetProcessDeviceRemovalSupport` and maps
//!   `STATUS_ALREADY_INITIALIZED` -> `DXGI_ERROR_ALREADY_EXISTS` (`0x887a_0036`),
//!   `STATUS_UNSUCCESSFUL` -> `DXGI_ERROR_INVALID_CALL` (`0x887a_0001`), and
//!   `STATUS_SUCCESS` -> `S_OK`.
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for syscall export name.
//!
//! # Real consumers
//! - `NtGdiDdDDIGetProcessDeviceRemovalSupport` (`super::NtGdiDdDDIGetProcessDeviceRemovalSupport`)
//!   queries `supports_device_removal(&table, luid)` against live guest devices and
//!   the 3-state `DeviceRemovalSupport` value.
//! - `dxgi.dll!DXGIDeclareAdapterRemovalSupport` (`crate::dxgi::DXGIDeclareAdapterRemovalSupport`
//!   -> `super::declare_removal_support`) shares the exact same one-shot state
//!   machine and `created_device` boundary via `declare_removal_support()`.
//! - `NtGdiDdDDICreateDevice` and `NtGdiDdDDIDestroyDevice` maintain `Registry::created_device`
//!   and `Registry::devices`.
//!
//! # Documented limits
//! - Process-local guest KMT state only; performs no host GPU/PnP mutations and
//!   no external network operations.
//! - `NtGdiDdDDIGetProcessDeviceRemovalSupport` retains `kmt.rs`'s current-process
//!   handle and active-adapter LUID checks.

use super::*;
use crate::types::{HRESULT, S_OK};

const UNSUCCESSFUL: NTSTATUS = 0xc000_0001u32 as i32; // STATUS_UNSUCCESSFUL
const ALREADY_INITIALIZED: NTSTATUS = 0xc000_0510u32 as i32; // STATUS_ALREADY_INITIALIZED
const DXGI_ERROR_INVALID_CALL: HRESULT = 0x887a_0001u32 as i32;
const DXGI_ERROR_ALREADY_EXISTS: HRESULT = 0x887a_0036u32 as i32;

/// Process-wide WDDM device-removal opt-in state (`DXGPROCESS+0x230`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum DeviceRemovalSupport {
    #[default]
    Unset,
    Enabled,
    Disabled,
}

fn commit_removal_support(desired: DeviceRemovalSupport) -> Result {
    let mut table = registry();
    if table.created_device {
        return Err(UNSUCCESSFUL);
    }
    if table.removal_support != DeviceRemovalSupport::Unset {
        return Err(ALREADY_INITIALIZED);
    }
    table.removal_support = desired;
    Ok(())
}

/// Shared one-shot opt-in backing `dxgi!DXGIDeclareAdapterRemovalSupport`.
pub(super) fn declare_removal_support() -> HRESULT {
    match commit_removal_support(DeviceRemovalSupport::Enabled) {
        Ok(()) => S_OK,
        Err(ALREADY_INITIALIZED) => DXGI_ERROR_ALREADY_EXISTS,
        Err(UNSUCCESSFUL) => DXGI_ERROR_INVALID_CALL,
        Err(other) => other,
    }
}

/// Evaluates `DXGPROCESS::GetDeviceRemovalSupport(const LUID*, BOOLEAN*)`.
///
/// Explicitly `Enabled` processes always report removal support (`true`), even
/// while holding live user-mode devices on `luid`. `Unset` and `Disabled`
/// processes report `true` iff no live user-mode device belongs to `luid`.
pub(super) fn supports_device_removal(table: &Registry, luid: u64) -> bool {
    match table.removal_support {
        DeviceRemovalSupport::Enabled => true,
        DeviceRemovalSupport::Unset | DeviceRemovalSupport::Disabled => {
            !table.devices.values().any(|device| device.luid == luid)
        }
    }
}

unsafe fn set_process_device_removal_support(p: *const u8) -> Result {
    // Match dxgkrnl.sys!DxgkSetProcessDeviceRemovalSupport (Win11 26100.863 RVA 0x3f37a0):
    // 1. Check `created_device` before probing/reading the user-mode BOOLEAN.
    // 2. Capture 1 read-only guest byte (failing with STATUS_INVALID_PARAMETER on fault)
    //    before checking whether removal support was already initialized.
    // 3. Commit the one-shot Unset -> Enabled|Disabled transition under the KMT lock.
    if registry().created_device {
        return Err(UNSUCCESSFUL);
    }
    packet(p, 1, false)?;
    let desired = if read::<u8>(p, 0) != 0 {
        DeviceRemovalSupport::Enabled
    } else {
        DeviceRemovalSupport::Disabled
    };
    commit_removal_support(desired)
}

pub unsafe extern "win64" fn NtGdiDdDDISetProcessDeviceRemovalSupport(p: *const u8) -> NTSTATUS {
    status(set_process_device_removal_support(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxgi::DXGIDeclareAdapterRemovalSupport;
    use crate::handles::CURRENT_PROCESS;
    use crate::kernel32::memory;
    use std::ptr::{null, null_mut};
    use std::sync::MutexGuard;

    struct RemovalStateGuard {
        _serial: MutexGuard<'static, ()>,
        saved_support: DeviceRemovalSupport,
        saved_created: bool,
    }

    impl RemovalStateGuard {
        fn new() -> Self {
            let serial = crate::user32::TEST_SERIAL
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut table = registry();
            let saved_support = table.removal_support;
            let saved_created = table.created_device;
            table.removal_support = DeviceRemovalSupport::Unset;
            table.created_device = false;
            drop(table);
            Self {
                _serial: serial,
                saved_support,
                saved_created,
            }
        }

        fn reset(&self) {
            let mut table = registry();
            table.removal_support = DeviceRemovalSupport::Unset;
            table.created_device = false;
        }
    }

    impl Drop for RemovalStateGuard {
        fn drop(&mut self) {
            let mut table = registry();
            table.removal_support = self.saved_support;
            table.created_device = self.saved_created;
        }
    }

    unsafe fn open_adapter() -> Option<(u32, u64)> {
        let luid = dxgi::adapter_luid();
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        let st = adapter::open_from_luid(pkt.as_mut_ptr().cast());
        if luid == 0 {
            assert_eq!(st, INVALID);
            return None;
        }
        assert_eq!(st, STATUS_SUCCESS);
        Some((pkt[2], luid))
    }

    unsafe fn make_device(adapter: u32) -> u32 {
        let mut pkt = [0u8; 64];
        write(pkt.as_mut_ptr(), 0, adapter);
        assert_eq!(NtGdiDdDDICreateDevice(pkt.as_mut_ptr()), STATUS_SUCCESS);
        read::<u32>(pkt.as_ptr(), 12)
    }

    unsafe fn destroy_device(device: u32) {
        assert_eq!(
            NtGdiDdDDIDestroyDevice((&device as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn close_adapter(adapter: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter((&adapter as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn query_removal_support(process: HANDLE, luid: u64) -> (NTSTATUS, u8) {
        let mut raw = [0x5au8; 26];
        let p = raw.as_mut_ptr().add(1);
        write(p, 0, process);
        write(p, 8, luid);
        write(p, 16, 0xa5u8);
        write(p, 17, [0xc3u8; 7]);
        let st = NtGdiDdDDIGetProcessDeviceRemovalSupport(p);
        assert_eq!((raw[0], raw[25]), (0x5a, 0x5a));
        assert_eq!(read::<[u8; 7]>(p, 17), [0xc3u8; 7]);
        (st, read::<u8>(p, 16))
    }

    #[test]
    fn process_device_removal_support_state_machine_and_consumers() {
        let guard = RemovalStateGuard::new();
        unsafe {
            // Allocate two pages: page 0 becomes PAGE_READONLY, page 1 becomes PAGE_NOACCESS.
            // Placing the 1-byte BOOLEAN at page0_end - 1 proves exact 1-byte read-only capture.
            let pages = memory::VirtualAlloc(
                null_mut(),
                0x8000,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let boundary_byte = pages.add(0x3fff);
            let guard_page = pages.add(0x4000);
            *boundary_byte = 0x42; // non-zero BOOLEAN -> Enabled
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(pages.cast(), 0x4000, memory::PAGE_READONLY, &mut old_prot),
                0
            );
            assert_ne!(
                memory::VirtualProtect(
                    guard_page.cast(),
                    0x4000,
                    memory::PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );

            // 1. Invalid pointers fail with STATUS_INVALID_PARAMETER without mutating state.
            assert_eq!(NtGdiDdDDISetProcessDeviceRemovalSupport(null()), INVALID);
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(0x1000usize as *const u8),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(guard_page),
                INVALID
            );
            assert_eq!(registry().removal_support, DeviceRemovalSupport::Unset);

            // 2. Unset -> Enabled from PAGE_READONLY last byte before PAGE_NOACCESS.
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(boundary_byte),
                STATUS_SUCCESS
            );
            assert_eq!(registry().removal_support, DeviceRemovalSupport::Enabled);

            // Pointer capture precedes ALREADY_INITIALIZED while no device has been created.
            assert_eq!(NtGdiDdDDISetProcessDeviceRemovalSupport(null()), INVALID);
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(guard_page),
                INVALID
            );
            let zero_val = 0u8;
            let one_val = 1u8;
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(&zero_val),
                ALREADY_INITIALIZED
            );
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(&one_val),
                ALREADY_INITIALIZED
            );
            assert_eq!(registry().removal_support, DeviceRemovalSupport::Enabled);
            assert_eq!(
                DXGIDeclareAdapterRemovalSupport(),
                DXGI_ERROR_ALREADY_EXISTS
            );

            // 3. Unset -> Disabled (0x00) at PAGE_READONLY boundary blocks later opt-in and DXGI.
            guard.reset();
            assert_ne!(
                memory::VirtualProtect(pages.cast(), 0x4000, memory::PAGE_READWRITE, &mut old_prot),
                0
            );
            *boundary_byte = 0x00;
            assert_ne!(
                memory::VirtualProtect(pages.cast(), 0x4000, memory::PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(boundary_byte),
                STATUS_SUCCESS
            );
            assert_eq!(registry().removal_support, DeviceRemovalSupport::Disabled);
            assert_eq!(NtGdiDdDDISetProcessDeviceRemovalSupport(null()), INVALID);
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(&one_val),
                ALREADY_INITIALIZED
            );
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(&zero_val),
                ALREADY_INITIALIZED
            );
            assert_eq!(
                DXGIDeclareAdapterRemovalSupport(),
                DXGI_ERROR_ALREADY_EXISTS
            );
            assert_eq!(registry().removal_support, DeviceRemovalSupport::Disabled);

            // 4. DXGIDeclareAdapterRemovalSupport transitions Unset -> Enabled and blocks KMT.
            guard.reset();
            assert_eq!(DXGIDeclareAdapterRemovalSupport(), S_OK);
            assert_eq!(registry().removal_support, DeviceRemovalSupport::Enabled);
            assert_eq!(
                DXGIDeclareAdapterRemovalSupport(),
                DXGI_ERROR_ALREADY_EXISTS
            );
            assert_eq!(NtGdiDdDDISetProcessDeviceRemovalSupport(null()), INVALID);
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(&zero_val),
                ALREADY_INITIALIZED
            );
            assert_eq!(
                NtGdiDdDDISetProcessDeviceRemovalSupport(&one_val),
                ALREADY_INITIALIZED
            );

            // 5. created_device precedence (even before pointer capture and even if already set).
            for initial in [
                DeviceRemovalSupport::Unset,
                DeviceRemovalSupport::Enabled,
                DeviceRemovalSupport::Disabled,
            ] {
                guard.reset();
                {
                    let mut table = registry();
                    table.removal_support = initial;
                    table.created_device = true;
                }
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(null()),
                    UNSUCCESSFUL
                );
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(guard_page),
                    UNSUCCESSFUL
                );
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(&one_val),
                    UNSUCCESSFUL
                );
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(&zero_val),
                    UNSUCCESSFUL
                );
                assert_eq!(
                    DXGIDeclareAdapterRemovalSupport(),
                    DXGI_ERROR_INVALID_CALL
                );
                assert_eq!(registry().removal_support, initial);
            }

            // 6. Live adapter + KMT device + GetProcessDeviceRemovalSupport integration.
            if let Some((adapter, luid)) = open_adapter() {
                // 6a. Unset: Get reports 1 with no device, 0 with live device, 1 after destroy.
                guard.reset();
                assert_eq!(
                    NtGdiDdDDIGetProcessDeviceRemovalSupport(null_mut()),
                    INVALID
                );
                assert_eq!(query_removal_support(CURRENT_PROCESS, luid), (STATUS_SUCCESS, 1));
                assert_eq!(query_removal_support(null_mut(), luid), (STATUS_SUCCESS, 1));
                assert_eq!(
                    query_removal_support(0xdead_beefusize as HANDLE, luid),
                    (INVALID_HANDLE, 0xa5)
                );

                let dev1 = make_device(adapter);
                assert_eq!(query_removal_support(CURRENT_PROCESS, luid), (STATUS_SUCCESS, 0));
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(&one_val),
                    UNSUCCESSFUL
                );
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(null()),
                    UNSUCCESSFUL
                );
                assert_eq!(
                    DXGIDeclareAdapterRemovalSupport(),
                    DXGI_ERROR_INVALID_CALL
                );
                destroy_device(dev1);
                assert_eq!(query_removal_support(CURRENT_PROCESS, luid), (STATUS_SUCCESS, 1));
                // created_device remains true permanently after device destruction.
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(&one_val),
                    UNSUCCESSFUL
                );
                assert_eq!(
                    DXGIDeclareAdapterRemovalSupport(),
                    DXGI_ERROR_INVALID_CALL
                );

                // 6b. Enabled: Get reports 1 even while a live device exists on the adapter.
                guard.reset();
                let enabled_val = 0x7fu8;
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(&enabled_val),
                    STATUS_SUCCESS
                );
                let dev2 = make_device(adapter);
                assert_eq!(query_removal_support(CURRENT_PROCESS, luid), (STATUS_SUCCESS, 1));
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(&zero_val),
                    UNSUCCESSFUL
                );
                assert_eq!(
                    DXGIDeclareAdapterRemovalSupport(),
                    DXGI_ERROR_INVALID_CALL
                );
                destroy_device(dev2);

                // 6c. Disabled: Get reports 1 before device, 0 with live device, 1 after destroy.
                guard.reset();
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(&zero_val),
                    STATUS_SUCCESS
                );
                assert_eq!(
                    DXGIDeclareAdapterRemovalSupport(),
                    DXGI_ERROR_ALREADY_EXISTS
                );
                assert_eq!(query_removal_support(CURRENT_PROCESS, luid), (STATUS_SUCCESS, 1));
                let dev3 = make_device(adapter);
                assert_eq!(query_removal_support(CURRENT_PROCESS, luid), (STATUS_SUCCESS, 0));
                assert_eq!(
                    NtGdiDdDDISetProcessDeviceRemovalSupport(&one_val),
                    UNSUCCESSFUL
                );
                assert_eq!(
                    DXGIDeclareAdapterRemovalSupport(),
                    DXGI_ERROR_INVALID_CALL
                );
                destroy_device(dev3);
                assert_eq!(query_removal_support(CURRENT_PROCESS, luid), (STATUS_SUCCESS, 1));

                close_adapter(adapter);
            }

            assert_ne!(memory::VirtualFree(pages.cast(), 0, memory::MEM_RELEASE), 0);
        }
    }
}
