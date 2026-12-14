//! Retail-verified guest-local `setupapi.dll` RunOnce node list exports
//! replacing their Wine 12 `db/wine12_exports.tsv` stub rows:
//! - `pSetupAccessRunOnceNodeList`
//! - `pSetupDestroyRunOnceNodeList`
//!
//! # Static retail ABI evidence
//! Verified via read-only PE/CodeView header parsing, PDB `S_PUB32` symbol
//! resolution, and `llvm-objdump -d --no-show-raw-insn` against the pinned
//! Microsoft Symbol Server (MSDL) retail binary and PDB (never executed):
//! - **Windows 11 x64 `setupapi.dll`** (MSDL key `FE97FF8D47c000`,
//!   `ImageBase 0x180000000`, SHA-256
//!   `388c52e742cab788258e7d388688b04a9ecea2436309b91842f98d2292d8991a`;
//!   matching `setupapi.pdb` key `878AB9B7E0A11794767C2D57630149541`, SHA-256
//!   `d4485f4dd9e2b1796e1a3f8a72b1ad002a43849f96781d1109361211e3e3842a`):
//!   - `pSetupAccessRunOnceNodeList` (ord `#601`, RVA `0xb7e50`, VA
//!     `0x1800b7e50..0x1800b7e58`):
//!     `movq 0x69fb1(%rip), %rax` (`RunOnceListHead` at RVA `0x121e08`, VA
//!     `0x180121e08`); `retq`. Takes 0 arguments, returns current
//!     `PRUNONCE_NODE` head (or `NULL` if empty), does not touch `LastError`.
//!   - `pSetupDestroyRunOnceNodeList` (ord `#611`, RVA `0xb7e60`, VA
//!     `0x1800b7e60..0x1800b7f49`):
//!     Takes 0 arguments, returns `void`. Loops while `RunOnceListHead != NULL`,
//!     reads `next = *(node + 0x00)`, calls `HeapFree(hHeap, 0, *(node + 0x08))`
//!     (`Name`), `HeapFree(hHeap, 0, *(node + 0x10))` (`Value`), and
//!     `HeapFree(hHeap, 0, node)`, then sets `RunOnceListHead = next` until
//!     `NULL`.
//!   - Internal producer `pSetupHandleRunOnceForDeviceInstalls` (RVA `0xb7f54`,
//!     VA `0x1800b7f54..0x1800b8100`):
//!     Called from `pSetupProcessAddRegLine` (`0x18004b56a..0x18004b5b7`) when
//!     `REGMOD_CONTEXT.DeviceInstall` (`+0x30`, set from bit 20 `0x100000`
//!     `SPINST_DEVICEINSTALL` in `_SetupInstallFromInfSection` `0x18004a6d9`,
//!     passed by `InstallDevice` `0x18005e43a` with `0x1005ee` and `InstallHW`
//!     `0x180017c79` with `0x100004`) is non-zero, root is `HKEY_LOCAL_MACHINE`
//!     (`0x80000002`), subkey matches `pszPathRunOnce`
//!     (`L"Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce"`, RVA
//!     `0xf3a40`) case-insensitively via `lstrcmpiW`, and value type is
//!     `REG_SZ` (`1`) or `REG_EXPAND_SZ` (`2`).
//!   - `pSetupHandleRunOnceForDeviceInstalls` rejects `NULL` name or value with
//!     `ERROR_INVALID_DATA` (`13`), walks `RunOnceListHead` comparing `Name`
//!     case-insensitively via `lstrcmpiW` (returning `ERROR_SUCCESS` without
//!     appending on duplicate), allocates a `0x20`-byte `RUNONCE_NODE` on the
//!     process heap (`HeapAlloc(hHeap, 0, 0x20)`), duplicates `Name` and
//!     `Value` via `pSetupDuplicateString` on the process heap, sets
//!     `Next = NULL` (`+0x00`) and `Flags = 0` (`+0x18`), and appends at the
//!     tail (FIFO order).
//! - Exact Win64 ABIs:
//!   - `PRUNONCE_NODE WINAPI pSetupAccessRunOnceNodeList(void)`
//!   - `VOID WINAPI pSetupDestroyRunOnceNodeList(void)`
//! - Exact Win64 `RUNONCE_NODE` wire layout (`0x20` bytes, 8-byte aligned):
//!   - `+0x00`: `Next: *mut RunOnceNode`
//!   - `+0x08`: `Name: *mut u16` (process-heap NUL-terminated UTF-16LE)
//!   - `+0x10`: `Value: *mut u16` (process-heap NUL-terminated UTF-16LE)
//!   - `+0x18`: `Flags: u32` (initialized to `0`, plus 4-byte trailing pad)
//! - Lifetimes & safety:
//!   Nodes and their UTF-16LE string buffers are allocated on the guest process
//!   heap (`crate::heap`, backing `GetProcessHeap()` / `HeapAlloc` / `HeapFree`
//!   / `pSetupMalloc` / `pSetupFree`) and remain at stable guest addresses
//!   until `pSetupDestroyRunOnceNodeList()` clears `RunOnceListHead` and frees
//!   every tracked allocation. Appending at the tail never relocates existing
//!   nodes. No host or external process (`runonce.exe`, `grpconv.exe`) is ever
//!   spawned.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::{align_of, offset_of, size_of};
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

use crate::heap;
use crate::kernel32::string::lstrcmpiW;
use crate::strings::to_wide_z;
use crate::types::err::{ERROR_INVALID_DATA, ERROR_NOT_ENOUGH_MEMORY};

/// Win64 `RUNONCE_NODE` exposed by `pSetupAccessRunOnceNodeList`.
#[repr(C)]
pub struct RunOnceNode {
    pub next: *mut RunOnceNode,
    pub name: *mut u16,
    pub value: *mut u16,
    pub flags: u32,
    pub reserved: u32,
}

const _: () = {
    assert!(size_of::<RunOnceNode>() == 0x20);
    assert!(align_of::<RunOnceNode>() == 8);
    assert!(offset_of!(RunOnceNode, next) == 0x00);
    assert!(offset_of!(RunOnceNode, name) == 0x08);
    assert!(offset_of!(RunOnceNode, value) == 0x10);
    assert!(offset_of!(RunOnceNode, flags) == 0x18);
};

struct OwnedNode {
    node: heap::ProcessView,
    _name: heap::ProcessView,
    _value: heap::ProcessView,
    // Guest code may change the public pointers, data and flags.
    key: Vec<u16>,
}

#[derive(Default)]
struct RunOnceList {
    nodes: Vec<OwnedNode>,
    bytes: usize,
}

fn state() -> &'static Mutex<RunOnceList> {
    static RUNONCE_STATE: OnceLock<Mutex<RunOnceList>> = OnceLock::new();
    RUNONCE_STATE.get_or_init(Mutex::default)
}

pub(super) struct Batch {
    list: std::sync::MutexGuard<'static, RunOnceList>,
    staged: RunOnceList,
}

pub(super) fn prepare(entries: &[(String, String)]) -> Result<Batch, u32> {
    let mut list = state().lock().unwrap_or_else(|e| e.into_inner());
    let mut staged = RunOnceList::default();
    for (name, value) in entries {
        stage(&list, &mut staged, name, value)?;
    }
    list.nodes.try_reserve(staged.nodes.len()).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    Ok(Batch { list, staged })
}

impl Batch {
    pub(super) fn publish(mut self) -> Result<(), u32> {
        // Only one write touches the previously published list. A bad tail
        // or a failed preflight drops every new allocation without a prefix.
        if let (Some(tail), Some(head)) = (self.list.nodes.last(), self.staged.nodes.first()) {
            let next = head.node.as_ptr() as usize;
            unsafe { crate::kernel32::guest::write(tail.node.as_ptr(), &next.to_ne_bytes()) }
                .map_err(|_| ERROR_INVALID_DATA)?;
        }
        self.list.nodes.append(&mut self.staged.nodes);
        self.list.bytes += self.staged.bytes;
        Ok(())
    }
}

fn stage(list: &RunOnceList, staged: &mut RunOnceList, name: &str, value: &str) -> Result<(), u32> {
    if name.contains('\0') || value.contains('\0') || name.len() > 65536 || value.len() > 65536 {
        return Err(ERROR_INVALID_DATA);
    }
    let key = to_wide_z(name);
    for existing in list.nodes.iter().chain(&staged.nodes) {
        if unsafe { lstrcmpiW(key.as_ptr(), existing.key.as_ptr()) } == 0 {
            return Ok(());
        }
    }
    let units = value.encode_utf16().collect::<Vec<_>>();
    let bytes = size_of::<RunOnceNode>() + 2 * (2 * key.len() + units.len() + 1);
    if list.nodes.len() + staged.nodes.len() >= 4096 || list.bytes + staged.bytes + bytes > 8 * 1024 * 1024 {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let node = heap::ProcessView::new(size_of::<RunOnceNode>()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let name = heap::ProcessView::wide(&key[..key.len() - 1]).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let value = heap::ProcessView::wide(&units).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let raw = node.as_ptr().cast::<RunOnceNode>();
    unsafe {
        raw.write_unaligned(RunOnceNode {
            next: null_mut(),
            name: name.as_ptr().cast(),
            value: value.as_ptr().cast(),
            flags: 0,
            reserved: 0,
        });
        if let Some(tail) = staged.nodes.last() {
            tail.node.as_ptr().cast::<*mut RunOnceNode>().write_unaligned(raw);
        }
    }
    staged.nodes.push(OwnedNode {
        node,
        _name: name,
        _value: value,
        key,
    });
    staged.bytes += bytes;
    Ok(())
}

pub unsafe extern "win64" fn pSetupAccessRunOnceNodeList() -> *mut RunOnceNode {
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .nodes
        .first()
        .map_or(null_mut(), |entry| entry.node.as_ptr().cast())
}

pub unsafe extern "win64" fn pSetupDestroyRunOnceNodeList() {
    let retired = std::mem::take(&mut *state().lock().unwrap_or_else(|e| e.into_inner()));
    drop(retired);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    use crate::advapi32::{RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW};
    use crate::strings::from_wide;
    use crate::teb::{last_error, set_last_error};
    use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use crate::types::{FALSE, HANDLE, INVALID_HANDLE_VALUE, TRUE};

    use super::super::file_sections::tests::TestMount;
    use super::super::{
        SetupCloseInfFile, SetupDiBuildDriverInfoList, SetupDiCallClassInstaller,
        SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInfo, SetupDiEnumDriverInfoW, SetupDiGetClassDevsA, SetupDiInstallDevice,
        SetupDiOpenDevRegKey, SetupDiRegisterDeviceInfo, SetupDiRemoveDevice,
        SetupDiSelectBestCompatDrv, SetupDiSetDeviceInstallParamsW,
        SetupDiSetDeviceRegistryPropertyW, SetupDiSetSelectedDriverW, SetupInstallFromInfSectionW,
        SetupOpenInfFileW, GUID_DEVCLASS_DISPLAY,
    };

    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const KEY_SET_VALUE: u32 = 0x0002;
    const DICD_GENERATE_ID: u32 = 0x0001;
    const DI_ENUMSINGLEINF: u32 = 0x0001_0000;
    const SPDIT_CLASSDRIVER: u32 = 1;
    const SPDIT_COMPATDRIVER: u32 = 2;
    const SPDRP_HARDWAREID: u32 = 1;
    const DIF_INSTALLDEVICE: u32 = 2;
    const SPINST_REGISTRY: u32 = 4;
    const ERROR_DEVINFO_NOT_REGISTERED: u32 = 0xe000_0208;
    const ERROR_NO_SUCH_DEVINST: u32 = 0xe000_020b;

    // {a1b2c3d4-1122-3344-5566-778899aabbcc}
    const SYNTH_CLASS_GUID: [u8; 16] = [
        0xd4, 0xc3, 0xb2, 0xa1, 0x22, 0x11, 0x44, 0x33, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb,
        0xcc,
    ];
    const RUNONCE_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";

    struct CleanupRunOnce;
    impl Drop for CleanupRunOnce {
        fn drop(&mut self) {
            unsafe {
                pSetupDestroyRunOnceNodeList();
            }
        }
    }

    unsafe fn collect_nodes() -> Vec<(String, String, u32, usize)> {
        let mut out = Vec::new();
        let mut cur = pSetupAccessRunOnceNodeList();
        while !cur.is_null() {
            let next = std::ptr::addr_of!((*cur).next).read_unaligned();
            let name = std::ptr::addr_of!((*cur).name).read_unaligned();
            let value = std::ptr::addr_of!((*cur).value).read_unaligned();
            let flags = std::ptr::addr_of!((*cur).flags).read_unaligned();
            assert!(!name.is_null() && !value.is_null());
            out.push((from_wide(name), from_wide(value), flags, cur as usize));
            cur = next;
        }
        out
    }

    unsafe fn set_single_inf_params(set: HANDLE, dev: *const u8, path: &str) {
        let mut params = [0u8; 584];
        params[0..4].copy_from_slice(&584u32.to_le_bytes());
        params[4..8].copy_from_slice(&DI_ENUMSINGLEINF.to_le_bytes());
        let wide = to_wide_z(path);
        assert!(wide.len() <= 260);
        for (i, unit) in wide.iter().enumerate() {
            params[60 + i * 2..60 + (i + 1) * 2].copy_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(
            SetupDiSetDeviceInstallParamsW(set, dev, params.as_ptr()),
            TRUE
        );
    }

    unsafe fn set_hardware_id(set: HANDLE, dev: *const u8, id: &str) {
        let mut multi: Vec<u16> = id.encode_utf16().collect();
        multi.push(0);
        multi.push(0);
        let bytes: Vec<u8> = multi.into_iter().flat_map(u16::to_le_bytes).collect();
        assert_eq!(
            SetupDiSetDeviceRegistryPropertyW(
                set,
                dev,
                SPDRP_HARDWAREID,
                bytes.as_ptr(),
                bytes.len() as u32,
            ),
            TRUE
        );
    }

    fn record_device_install_runonce(name: &str, value: &str) -> Result<(), u32> {
        prepare(&[(name.to_owned(), value.to_owned())])?.publish()
    }

    #[test]
    fn failed_batch_never_links_a_prefix() {
        let _guard = CleanupRunOnce;
        unsafe { pSetupDestroyRunOnceNodeList() };
        record_device_install_runonce("original", "one").unwrap();
        let entries = [("pending".into(), "two".into()), ("invalid\0".into(), "three".into())];
        assert!(matches!(prepare(&entries), Err(ERROR_INVALID_DATA)));
        let entries: Vec<_> = (0..65).map(|i| (format!("task{i}"), "x".repeat(65536))).collect();
        assert!(matches!(prepare(&entries), Err(ERROR_NOT_ENOUGH_MEMORY)));
        let current = unsafe { collect_nodes() };
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].0, "original");
    }

    #[test]
    fn runonce_node_list_empty_append_dedup_mutate_and_destroy_lifecycle() {
        let _guard = CleanupRunOnce;
        unsafe {
            pSetupDestroyRunOnceNodeList();
            set_last_error(0x1234);
            assert!(pSetupAccessRunOnceNodeList().is_null());
            assert_eq!(last_error(), 0x1234);
            // Destroying an already empty list is safe and preserves LastError.
            pSetupDestroyRunOnceNodeList();
            assert_eq!(last_error(), 0x1234);

            assert_eq!(
                record_device_install_runonce("bad\0name", "sample"),
                Err(ERROR_INVALID_DATA)
            );
            assert_eq!(
                record_device_install_runonce("task", "bad\0value"),
                Err(ERROR_INVALID_DATA)
            );
            assert!(pSetupAccessRunOnceNodeList().is_null());

            // Positive: FIFO append, exact process-heap sizes, pointer stability,
            // case-insensitive deduplication, and caller Flags mutation.
            assert_eq!(
                record_device_install_runonce("FirstTask", "cmd /c one"),
                Ok(())
            );
            let head_before = pSetupAccessRunOnceNodeList();
            assert!(!head_before.is_null());
            assert_eq!(heap::size(head_before.cast()), Some(0x20));
            let name_ptr = std::ptr::addr_of!((*head_before).name).read_unaligned();
            let val_ptr = std::ptr::addr_of!((*head_before).value).read_unaligned();
            assert_eq!(
                heap::size(name_ptr.cast()),
                Some(("FirstTask".len() + 1) * 2)
            );
            assert_eq!(
                heap::size(val_ptr.cast()),
                Some(("cmd /c one".len() + 1) * 2)
            );

            assert!(!heap::free(name_ptr.cast()));
            assert!(!heap::free_in(heap::process_heap(), 0, head_before.cast()));
            assert!(heap::realloc(val_ptr.cast(), 100, false, false).is_null());
            assert!(heap::realloc_with_flags(heap::process_heap(), name_ptr.cast(), 5, 0).is_err());

            // Case-insensitive duplicate keeps original entry and pointer.
            assert_eq!(
                record_device_install_runonce("firsttask", "cmd /c dup"),
                Ok(())
            );
            assert_eq!(
                record_device_install_runonce("SecondTask", "cmd /c two"),
                Ok(())
            );

            // Mutate Flags on first node; verify persistence across access.
            std::ptr::addr_of_mut!((*head_before).flags).write_unaligned(1);

            let entries = collect_nodes();
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].0, "FirstTask");
            assert_eq!(entries[0].1, "cmd /c one");
            assert_eq!(entries[0].2, 1);
            assert_eq!(entries[0].3, head_before as usize);
            assert_eq!(entries[1].0, "SecondTask");
            assert_eq!(entries[1].1, "cmd /c two");
            assert_eq!(entries[1].2, 0);

            // Destruction must not follow substituted caller pointers.
            let unrelated = heap::alloc(48, true);
            std::ptr::addr_of_mut!((*head_before).name).write_unaligned(unrelated.cast());
            std::ptr::addr_of_mut!((*head_before).next).write_unaligned(head_before);
            pSetupDestroyRunOnceNodeList();
            assert_eq!(heap::size(unrelated), Some(48));
            assert!(heap::free(unrelated));

            // Destroy frees all nodes and resets head to NULL; double destroy is safe.
            pSetupDestroyRunOnceNodeList();
            assert!(pSetupAccessRunOnceNodeList().is_null());
            pSetupDestroyRunOnceNodeList();
            assert!(pSetupAccessRunOnceNodeList().is_null());

            // Previously seen name can be re-recorded cleanly after destroy.
            assert_eq!(
                record_device_install_runonce("FirstTask", "cmd /c fresh"),
                Ok(())
            );
            let refreshed = collect_nodes();
            assert_eq!(refreshed.len(), 1);
            assert_eq!(refreshed[0].0, "FirstTask");
            assert_eq!(refreshed[0].1, "cmd /c fresh");
            assert_eq!(refreshed[0].2, 0);
        }
    }

    #[test]
    fn guest_device_install_populates_runonce_list_without_registry_or_host_side_effects() {
        let _guard = CleanupRunOnce;
        let mut mount = TestMount::new();
        let inf_text = r#"
[Version]
Signature="$Windows NT$"
Class=RunOnceTestClass
ClassGUID={a1b2c3d4-1122-3344-5566-778899aabbcc}
Provider=%Prov%
DriverVer=01/01/2025,1.0.0.0

[Manufacturer]
%Mfg%=Models,NTamd64

[Models.NTamd64]
%Desc%=InstallSec,ROOT\RUNONCE153_TEST

[InstallSec.NTamd64]
AddReg=RunOnceAdds

[InstallSec.NTamd64.HW]
AddReg=HwRunOnceAdds,GuestDevAdds

[RunOnceAdds]
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce,TaskOne,0,"guest_one /a"
HKLM,SOFTWARE\MICROSOFT\WINDOWS\CURRENTVERSION\RUNONCE,TaskTwo,0x00020000,"%SystemRoot%\guest_two.exe"
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce,taskone,0,"dup_ignored"
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce,EmptyCmd,0
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce,SkipDelBit,0x00008000,"ignored"
[HwRunOnceAdds]
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce,HwTask,0,"hw_cmd"

[GuestDevAdds]
HKR,,RunOnce153Dword,0x00010001,42
HKR,,GuestMarker,0,"devparam_ok"

[Strings]
Prov="Guest Test Provider"
Mfg="Guest Test Mfg"
Desc="Guest RunOnce Device"
"#;
        let inf_path = mount.write("runonce_guest.inf", inf_text.as_bytes());
        unsafe {
            pSetupDestroyRunOnceNodeList();

            let set = SetupDiCreateDeviceInfoList(SYNTH_CLASS_GUID.as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);

            let mut dev = [0u8; 32];
            dev[0..4].copy_from_slice(&32u32.to_le_bytes());
            let dev_name = to_wide_z("RUNONCE153DEV");
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    set,
                    dev_name.as_ptr(),
                    SYNTH_CLASS_GUID.as_ptr(),
                    null(),
                    null_mut(),
                    DICD_GENERATE_ID,
                    dev.as_mut_ptr(),
                ),
                TRUE
            );

            // Unregistered (phantom) guest device cannot install even with a selected driver.
            set_single_inf_params(set, dev.as_ptr(), &inf_path);
            assert_eq!(
                SetupDiBuildDriverInfoList(set, dev.as_mut_ptr(), SPDIT_CLASSDRIVER),
                TRUE
            );
            let mut drv = [0u8; 1568];
            drv[0..4].copy_from_slice(&1568u32.to_le_bytes());
            assert_eq!(
                SetupDiEnumDriverInfoW(
                    set,
                    dev.as_mut_ptr(),
                    SPDIT_CLASSDRIVER,
                    0,
                    drv.as_mut_ptr()
                ),
                TRUE
            );
            assert_eq!(
                SetupDiSetSelectedDriverW(set, dev.as_mut_ptr(), drv.as_mut_ptr()),
                TRUE
            );
            assert_eq!(SetupDiInstallDevice(set, dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_DEVINFO_NOT_REGISTERED);
            assert!(pSetupAccessRunOnceNodeList().is_null());

            // Register guest devnode, set HardwareID, select compat driver, and install.
            assert_eq!(
                SetupDiRegisterDeviceInfo(set, dev.as_mut_ptr(), 0, 0, null_mut(), null_mut()),
                TRUE
            );
            set_hardware_id(set, dev.as_ptr(), r"ROOT\RUNONCE153_TEST");
            assert_eq!(
                SetupDiBuildDriverInfoList(set, dev.as_mut_ptr(), SPDIT_COMPATDRIVER),
                TRUE
            );
            assert_eq!(SetupDiSelectBestCompatDrv(set, dev.as_mut_ptr()), TRUE);
            assert_eq!(SetupDiInstallDevice(set, dev.as_mut_ptr()), TRUE);

            let entries = collect_nodes();
            assert_eq!(entries.len(), 4);
            assert_eq!(
                (entries[0].0.as_str(), entries[0].1.as_str(), entries[0].2),
                ("TaskOne", "guest_one /a", 0)
            );
            assert_eq!(
                (entries[1].0.as_str(), entries[1].1.as_str(), entries[1].2),
                ("TaskTwo", r"%SystemRoot%\guest_two.exe", 0)
            );
            assert_eq!(
                (entries[2].0.as_str(), entries[2].1.as_str(), entries[2].2),
                ("EmptyCmd", "", 0)
            );
            assert_eq!(
                (entries[3].0.as_str(), entries[3].1.as_str(), entries[3].2),
                ("HwTask", "hw_cmd", 0)
            );

            // Calling DIF_INSTALLDEVICE via SetupDiCallClassInstaller also succeeds
            // and deduplicates against existing nodes.
            assert_eq!(
                SetupDiCallClassInstaller(DIF_INSTALLDEVICE, set, dev.as_mut_ptr()),
                TRUE
            );
            assert_eq!(collect_nodes().len(), 4);

            let runonce_w = to_wide_z(RUNONCE_SUBKEY);
            let mut ro_key = null_mut();
            let rc = RegOpenKeyExW(HKLM, runonce_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut ro_key);
            assert!(matches!(rc, ERROR_SUCCESS | ERROR_FILE_NOT_FOUND));
            if rc == ERROR_SUCCESS {
                for intercepted in ["TaskOne", "TaskTwo", "EmptyCmd", "HwTask", "SkipDelBit"] {
                    let mut sz = 0;
                    assert_eq!(
                        RegQueryValueExW(
                            ro_key,
                            to_wide_z(intercepted).as_ptr(),
                            null_mut(),
                            null_mut(),
                            null_mut(),
                            &mut sz
                        ),
                        ERROR_FILE_NOT_FOUND
                    );
                }
                RegCloseKey(ro_key);
            }
            let dev_key = SetupDiOpenDevRegKey(set, dev.as_ptr(), 1, 0, 1, KEY_QUERY_VALUE);
            assert_ne!(dev_key, INVALID_HANDLE_VALUE);
            let dword_w = to_wide_z("RunOnce153Dword");
            let mut dword_kind = 0u32;
            let mut dword_buf = [0u8; 4];
            let mut dword_len = 4u32;
            assert_eq!(
                RegQueryValueExW(
                    dev_key,
                    dword_w.as_ptr(),
                    null_mut(),
                    &mut dword_kind,
                    dword_buf.as_mut_ptr(),
                    &mut dword_len,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(dword_kind, 4);
            assert_eq!(u32::from_le_bytes(dword_buf), 42);
            let marker_w = to_wide_z("GuestMarker");
            let mut marker_kind = 0u32;
            let mut marker_buf = [0u8; 64];
            let mut marker_len = marker_buf.len() as u32;
            assert_eq!(
                RegQueryValueExW(
                    dev_key,
                    marker_w.as_ptr(),
                    null_mut(),
                    &mut marker_kind,
                    marker_buf.as_mut_ptr(),
                    &mut marker_len,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(marker_kind, 1);
            assert_eq!(from_wide(marker_buf.as_ptr().cast()), "devparam_ok");
            RegCloseKey(dev_key);

            // Destroy clears list; removed devnode fails with ERROR_NO_SUCH_DEVINST.
            pSetupDestroyRunOnceNodeList();
            assert!(pSetupAccessRunOnceNodeList().is_null());
            // A denied .HW update must also discard the staged RunOnce
            // strings, even though the base section precedes .HW.
            let restricted = SetupDiOpenDevRegKey(set, dev.as_ptr(), 1, 0, 1, 0x40002);
            assert_ne!(restricted, INVALID_HANDLE_VALUE);
            assert_eq!(RegDeleteValueW(restricted, marker_w.as_ptr()), ERROR_SUCCESS);
            let mut sd = null_mut();
            let deny = to_wide_z("D:(D;;KW;;;WD)(A;;KR;;;WD)");
            assert_eq!(crate::advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(
                deny.as_ptr(), 1, &mut sd, null_mut(),
            ), TRUE);
            assert_eq!(crate::advapi32::RegSetKeySecurity(restricted, 4, sd.cast()), ERROR_SUCCESS);
            assert!(crate::kernel32::memory::LocalFree(sd).is_null());
            RegCloseKey(restricted);
            assert_eq!(SetupDiInstallDevice(set, dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            assert!(pSetupAccessRunOnceNodeList().is_null());
            let check = SetupDiOpenDevRegKey(set, dev.as_ptr(), 1, 0, 1, KEY_QUERY_VALUE);
            assert_ne!(check, INVALID_HANDLE_VALUE);
            assert_eq!(RegQueryValueExW(check, marker_w.as_ptr(), null_mut(), null_mut(),
                null_mut(), &mut marker_len), ERROR_FILE_NOT_FOUND);
            RegCloseKey(check);
            assert_eq!(SetupDiRemoveDevice(set, dev.as_ptr()), TRUE);
            assert_eq!(SetupDiInstallDevice(set, dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_NO_SUCH_DEVINST);
            assert!(pSetupAccessRunOnceNodeList().is_null());
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn non_device_inf_install_host_device_and_malformed_runonce_do_not_populate_list() {
        let _guard = CleanupRunOnce;
        let mut mount = TestMount::new();
        let plain_inf = r#"
[Version]
Signature="$Windows NT$"
[PlainInstall]
AddReg=PlainReg
[PlainReg]
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce,PlainNonDev153,0,"not_intercepted"
"#;
        let plain_path = mount.write("plain_nondev.inf", plain_inf.as_bytes());
        let bad_inf = r#"
[Version]
Signature="$Windows NT$"
Class=RunOnceTestClass
ClassGUID={a1b2c3d4-1122-3344-5566-778899aabbcc}
Provider="Test"
DriverVer=01/01/2025,1.0.0.0
[Manufacturer]
"Mfg"=Models,NTamd64
[Models.NTamd64]
"Bad"=BadInstall,ROOT\RUNONCE153_BAD
[BadInstall.NTamd64]
AddReg=BadAdds
[BadAdds]
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce,FirstValid,0,"should_rollback"
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce
"#;
        let bad_path = mount.write("bad_runonce.inf", bad_inf.as_bytes());
        let host_gpu = super::super::primary_display_adapter().pci_id;
        let host_inf = format!(
            r#"
[Version]
Signature="$Windows NT$"
Class=Display
ClassGuid={{4d36e968-e325-11ce-bfc1-08002be10318}}
Provider="HostTest"
DriverVer=01/01/2025,1.0.0.0
[Manufacturer]
"Mfg"=Models,NTamd64
[Models.NTamd64]
"HostGpu"=HostInstall,{host_gpu}
[HostInstall.NTamd64]
AddReg=HostAdds
[HostAdds]
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce,HostShouldFail,0,"never"
"#
        );
        let host_path = mount.write("host_display.inf", host_inf.as_bytes());

        unsafe {
            pSetupDestroyRunOnceNodeList();

            // 1. SetupInstallFromInfSectionW does not set SPINST_DEVICEINSTALL:
            // writes to guest registry and does NOT populate RunOnceListHead.
            let plain_w = to_wide_z(&plain_path);
            let hinf = SetupOpenInfFileW(plain_w.as_ptr(), null(), 2, null_mut());
            assert_ne!(hinf, INVALID_HANDLE_VALUE);
            let sec_w = to_wide_z("PlainInstall");
            assert_eq!(
                SetupInstallFromInfSectionW(
                    null_mut(),
                    hinf,
                    sec_w.as_ptr(),
                    SPINST_REGISTRY,
                    null_mut(),
                    null(),
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                ),
                TRUE
            );
            SetupCloseInfFile(hinf);
            assert!(pSetupAccessRunOnceNodeList().is_null());

            let runonce_w = to_wide_z(RUNONCE_SUBKEY);
            let mut ro_key = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKLM,
                    runonce_w.as_ptr(),
                    0,
                    KEY_QUERY_VALUE | KEY_SET_VALUE,
                    &mut ro_key,
                ),
                ERROR_SUCCESS
            );
            let plain_val_w = to_wide_z("PlainNonDev153");
            let mut kind = 0u32;
            let mut buf = [0u8; 64];
            let mut len = buf.len() as u32;
            assert_eq!(
                RegQueryValueExW(
                    ro_key,
                    plain_val_w.as_ptr(),
                    null_mut(),
                    &mut kind,
                    buf.as_mut_ptr(),
                    &mut len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(buf.as_ptr().cast()), "not_intercepted");
            let _ = RegDeleteValueW(ro_key, plain_val_w.as_ptr());
            RegCloseKey(ro_key);

            // 2. Host display device installation stays denied (ERROR_ACCESS_DENIED)
            // and never populates RunOnceListHead.
            let host_set =
                SetupDiGetClassDevsA(GUID_DEVCLASS_DISPLAY.as_ptr(), null(), null_mut(), 2);
            assert_ne!(host_set, INVALID_HANDLE_VALUE);
            let mut host_dev = [0u8; 32];
            host_dev[0..4].copy_from_slice(&32u32.to_le_bytes());
            assert_eq!(
                SetupDiEnumDeviceInfo(host_set, 0, host_dev.as_mut_ptr()),
                TRUE
            );
            set_single_inf_params(host_set, host_dev.as_ptr(), &host_path);
            assert_eq!(
                SetupDiBuildDriverInfoList(host_set, host_dev.as_mut_ptr(), SPDIT_COMPATDRIVER),
                TRUE
            );
            assert_eq!(
                SetupDiSelectBestCompatDrv(host_set, host_dev.as_mut_ptr()),
                TRUE
            );
            assert_eq!(SetupDiInstallDevice(host_set, host_dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            assert!(pSetupAccessRunOnceNodeList().is_null());
            assert_eq!(SetupDiDestroyDeviceInfoList(host_set), TRUE);

            // 3. Malformed RunOnce AddReg line (missing value-name field) fails
            // atomically with ERROR_INVALID_DATA without appending earlier nodes.
            let bad_set = SetupDiCreateDeviceInfoList(SYNTH_CLASS_GUID.as_ptr(), null_mut());
            assert_ne!(bad_set, INVALID_HANDLE_VALUE);
            let mut bad_dev = [0u8; 32];
            bad_dev[0..4].copy_from_slice(&32u32.to_le_bytes());
            let bad_name = to_wide_z("RUNONCE153BAD");
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    bad_set,
                    bad_name.as_ptr(),
                    SYNTH_CLASS_GUID.as_ptr(),
                    null(),
                    null_mut(),
                    DICD_GENERATE_ID,
                    bad_dev.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                SetupDiRegisterDeviceInfo(
                    bad_set,
                    bad_dev.as_mut_ptr(),
                    0,
                    0,
                    null_mut(),
                    null_mut()
                ),
                TRUE
            );
            set_hardware_id(bad_set, bad_dev.as_ptr(), r"ROOT\RUNONCE153_BAD");
            set_single_inf_params(bad_set, bad_dev.as_ptr(), &bad_path);
            assert_eq!(
                SetupDiBuildDriverInfoList(bad_set, bad_dev.as_mut_ptr(), SPDIT_COMPATDRIVER),
                TRUE
            );
            assert_eq!(
                SetupDiSelectBestCompatDrv(bad_set, bad_dev.as_mut_ptr()),
                TRUE
            );
            assert_eq!(SetupDiInstallDevice(bad_set, bad_dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert!(pSetupAccessRunOnceNodeList().is_null());
            assert_eq!(SetupDiRemoveDevice(bad_set, bad_dev.as_ptr()), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(bad_set), TRUE);
        }
    }
}
