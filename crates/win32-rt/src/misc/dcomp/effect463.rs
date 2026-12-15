//! Verified Win64 `dcomp.dll` ordinal-only (`-noname`) export (`dcomp::effect463`):
//! - `#1040` (`dcomp_ord_1040`, PDB symbol `DCompositionCreateSharedVisualHandle`)
//!
//! # Primary factual ABI & binary evidence (static retail AMD64 PE + PDB inspection)
//! - Retail x64 `dcomp.dll` across Windows 10 and Windows 11:
//!   - `10.0.15063.966`, `10.0.16299.15`, `10.0.17763.1` / `10.0.17763.592`:
//!     `#1040` is a PE export forwarder `"win32u.NtDCompositionCreateSharedVisualHandle"`
//!     (`NTSTATUS (HANDLE *out_handle)`).
//!   - `10.0.18362.1` (RVA `0x93e40`, `dcomp.pdb 6B1BDC7DBD7FC9C804753B83B547BC681`):
//!     `mov rdx, rcx; mov ecx, 0xbd; jmp qword ptr [__imp_NtDCompositionCreateSharedResourceHandle]`.
//!   - `10.0.19041.1023` (RVA `0xab320`, `dcomp.pdb 7424548F5A759FAA1C002B688015793C1`) and
//!     `10.0.19041.7811` (RVA `0xaa8a0`, Win10 22H2 matching guest `teb::OS_BUILD = 19045`):
//!     `DCompositionCreateSharedVisualHandle`:
//!     `mov rdx, rcx; mov ecx, 0xc3; jmp qword ptr [__imp_NtDCompositionCreateSharedResourceHandle]`
//!     (1-argument `HANDLE *out_handle`, returns `NTSTATUS` directly).
//!   - `10.0.22000.1042` (RVA `0x820b0`, `dcomp.pdb E8321D60776835D7957C7FE97F9275901`):
//!     identical `mov rdx, rcx; mov ecx, 0xc3; jmp [__imp_NtDCompositionCreateSharedResourceHandle]`.
//!   - `10.0.22621.105` (RVA `0x46210`), `10.0.22621.7649` (RVA `0x23fe0`),
//!     `10.0.26100.1` (RVA `0xc6390`), `10.0.26100.10248` (RVA `0xca290`):
//!     still delegates to `win32u.dll!NtDCompositionCreateSharedResourceHandle(<CVisual>, out_handle)`
//!     with the same 1-argument `HANDLE *` ABI, adding a tail-call to
//!     `DirectComposition::CDevice::HRESULTFromNTSTATUS`. Because guest `teb::OS_BUILD` is
//!     `19045` (matching `dcomp::ord307` and `win32u::cap171`), `#1040` implements the
//!     `10.0.19041` direct `NTSTATUS` tail-jump to `win32u::NtDCompositionCreateSharedResourceHandle`
//!     using the guest runtime's `CVisualMarshaler` resource type (`0xb5` in `win32u::share286`).
//!
//! # Intentionally withheld exports (remain Wine 12 stubs)
//! - `#1042` (`DCompositionSetTransformMode` in `10.0.17763`..`10.0.26100`; absent in
//!   `14393`..`16299`): 9-byte setter
//!   `mov dword ptr [Windows::UI::Composition::Compositor::s_transformMode], ecx; xor eax, eax; ret`.
//!   Exhaustive `.text` RIP-relative scan of `10.0.19041.7811` (`0xc17f9`) and
//!   `10.0.26100.10248` (`0x12427c`) confirms its sole reader in `dcomp.dll` is
//!   `Compositor::CreateTargetForCoreWindow` (called by `ICompositor::CreateTargetForCurrentView`,
//!   marked `unavailable` in `dcomp::composition`). Implementing `#1042` would only mutate an
//!   unobserved global and return fake `S_OK`.
//!
//! # Version boundary for `fx65`
//! - `CompileEffectDescription` (exported from `dcomp.dll` only in Win10 `10586` `#515` and
//!   `14393` `#1018`; moved to `wuceffects.dll` `#1` in `15063+`):
//!   `HRESULT CompileEffectDescription(const IEffectDescription *, ICompiledEffect **)`
//!   (`wuceffects.dll` `17763.1` RVA `0x7170`, `19041.1` RVA `0xd840`, `26100.1` RVA `0x109b0`).
//!   `EffectGenerator::Compile` dynamically loads `d3dcompiler_47.dll!D3DCompile` to emit FXC
//!   DXBC `lib_4_0_level_9_3_ps_only` shader-linking library `ID3DBlob` objects for
//!   `ShaderLinkingBody` (`PSBody`), and `ICompiledEffect` broke vtable ABI between `17763`
//!   (12 slots: slot 8 `IsDisplacementRequired`, slot 11 `GetShaderStats`) and `19041+`
//!   (11 slots: slot 8 `IsSamplerDataExtRequired`, `GetShaderStats` removed). `fx65`
//!   keeps the description's wire revision through compilation. RS1 `14393.1378`
//!   (`#1018`, RVA `c4860`) uses a distinct 11-slot vtable at `f0a68`, including
//!   `GetPixelShaderBlob` at slot 2. TH2's 7-slot table and 19041+ aren't supported.
//!   Only external GaussianBlur subgraphs bypassing FXC are accepted.
//!
//! # Documented limits
//! - Strictly process-local guest shared visual handles backed by `win32u::share286`;
//!   never touches host macOS surfaces or external compositor state.

use crate::misc::win32u::{share286::MIL_RESOURCE_TYPE_VISUAL, NtDCompositionCreateSharedResourceHandle};
use crate::types::{HANDLE, NTSTATUS};

/// `dcomp.dll` `#1040` (`DCompositionCreateSharedVisualHandle`):
/// allocates a guest-local DirectComposition shared visual resource handle
/// (`CompositionObjectType = 1`, `CVisualMarshaler`) via
/// `win32u!NtDCompositionCreateSharedResourceHandle`.
pub(super) unsafe extern "win64" fn dcomp_ord_1040(out_handle: *mut HANDLE) -> NTSTATUS {
    NtDCompositionCreateSharedResourceHandle(MIL_RESOURCE_TYPE_VISUAL, out_handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::process::GetCurrentProcessId;
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::win32u::{
        NtDCompositionCreateChannel, NtDCompositionDestroyChannel,
        NtDCompositionDuplicateHandleToProcess, NtDCompositionGetDeletedResources,
        NtDCompositionProcessChannelBatchBuffer,
    };
    use crate::ntdll::{
        STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_SUCCESS,
    };
    use crate::teb;
    use crate::types::FALSE;
    use std::ffi::c_void;
    use std::ptr::null_mut;

    const PAGE_STRIDE: usize = 0x4000;

    const CMD_CREATE_RESOURCE: u32 = 2;
    const CMD_OPEN_SHARED_RESOURCE: u32 = 3;
    const CMD_RELEASE_RESOURCE: u32 = 4;
    const CMD_OPEN_SHARED_RESOURCE_HANDLE: u32 = 9;
    const CMD_SET_DELETED_TAG: u32 = 19;
    const CMD_ADD_VISUAL_CHILD: u32 = 20;
    const CMD_REMOVE_VISUAL_CHILD: u32 = 23;

    const MIL_RESOURCE_TYPE_REGION_GEOMETRY: u32 = 0x80;

    struct TestChannel {
        handle: HANDLE,
        id: u32,
        map: *mut u8,
    }

    impl TestChannel {
        unsafe fn new() -> Self {
            let mut ch: HANDLE = null_mut();
            let mut sz: usize = 0x4000;
            let mut map: *mut c_void = null_mut();
            assert_eq!(
                NtDCompositionCreateChannel(&mut ch, &mut sz, &mut map),
                STATUS_SUCCESS
            );
            Self {
                handle: ch,
                id: ch as usize as u32,
                map: map.cast(),
            }
        }

        unsafe fn run(&self, words: &[u32]) -> (NTSTATUS, u32, u8) {
            for (i, &w) in words.iter().enumerate() {
                std::ptr::copy_nonoverlapping(w.to_le_bytes().as_ptr(), self.map.add(i * 4), 4);
            }
            let mut processed = 0u32;
            let mut has_deleted = 0u8;
            let st = NtDCompositionProcessChannelBatchBuffer(
                self.id,
                (words.len() * 4) as u32,
                &mut processed,
                &mut has_deleted,
            );
            (st, processed, has_deleted)
        }

        unsafe fn read_handle_at_word(&self, word_idx: usize) -> HANDLE {
            let mut buf = [0u8; 8];
            std::ptr::copy_nonoverlapping(self.map.add(word_idx * 4), buf.as_mut_ptr(), 8);
            usize::from_le_bytes(buf) as HANDLE
        }
    }

    impl Drop for TestChannel {
        fn drop(&mut self) {
            unsafe {
                assert_eq!(NtDCompositionDestroyChannel(self.handle), STATUS_SUCCESS);
            }
        }
    }

    #[test]
    fn ord_1040_validates_output_pointers_preserves_last_error_and_handles_odd_alignment() {
        unsafe {
            let sentinel_err = 0x4630_1040u32;
            teb::set_last_error(sentinel_err);

            let pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    pair.cast::<u8>().add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                FALSE
            );
            let ro = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!ro.is_null());
            assert_ne!(
                VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                FALSE
            );

            assert_eq!(dcomp_ord_1040(null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(
                dcomp_ord_1040(pair.cast::<u8>().add(PAGE_STRIDE).cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                dcomp_ord_1040(pair.cast::<u8>().add(PAGE_STRIDE - 4).cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(dcomp_ord_1040(ro.cast()), STATUS_INVALID_PARAMETER);
            assert_eq!(teb::last_error(), sentinel_err);

            let mut unaligned = [0x5Au8; std::mem::size_of::<HANDLE>() + 2];
            let out_ptr = unaligned.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(dcomp_ord_1040(out_ptr), STATUS_SUCCESS);
            assert_eq!(unaligned[0], 0x5A);
            assert_eq!(unaligned[unaligned.len() - 1], 0x5A);
            let mut h1_bytes = [0u8; std::mem::size_of::<HANDLE>()];
            h1_bytes.copy_from_slice(&unaligned[1..1 + std::mem::size_of::<HANDLE>()]);
            let h1 = usize::from_le_bytes(h1_bytes) as HANDLE;
            assert!(!h1.is_null());

            let mut h2: HANDLE = null_mut();
            assert_eq!(dcomp_ord_1040(&mut h2), STATUS_SUCCESS);
            assert!(!h2.is_null());
            assert_ne!(h1, h2);
            assert_eq!(teb::last_error(), sentinel_err);

            assert_ne!(CloseHandle(h1), FALSE);
            assert_ne!(CloseHandle(h2), FALSE);
            assert_ne!(VirtualFree(ro, 0, MEM_RELEASE), FALSE);
            assert_ne!(VirtualFree(pair, 0, MEM_RELEASE), FALSE);
        }
    }

    #[test]
    fn ord_1040_interoperates_with_win32u_channels_leases_hierarchy_and_duplication() {
        unsafe {
            let pid = GetCurrentProcessId() as i32;
            let ch1 = TestChannel::new();
            let ch2 = TestChannel::new();
            let ch3 = TestChannel::new();

            let mut h_vis: HANDLE = null_mut();
            assert_eq!(dcomp_ord_1040(&mut h_vis), STATUS_SUCCESS);
            assert!(!h_vis.is_null());

            let mut h_dup: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionDuplicateHandleToProcess(h_vis, pid ^ 1, &mut h_dup),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionDuplicateHandleToProcess(h_vis, pid, &mut h_dup),
                STATUS_SUCCESS
            );
            assert!(!h_dup.is_null());
            assert_ne!(h_vis, h_dup);

            let vis_lo = (h_vis as usize) as u32;
            let vis_hi = ((h_vis as usize) >> 32) as u32;
            let dup_lo = (h_dup as usize) as u32;
            let dup_hi = ((h_dup as usize) >> 32) as u32;

            // Reject non-visual resource type on cmd 3.
            assert_eq!(
                ch1.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    1,
                    vis_lo,
                    vis_hi,
                    MIL_RESOURCE_TYPE_REGION_GEOMETRY,
                    1,
                ])
                .0,
                STATUS_INVALID_PARAMETER
            );

            // Exclusive single writer on ch1; concurrent writer on ch2 rejected.
            assert_eq!(
                ch1.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    1,
                    vis_lo,
                    vis_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    1,
                ])
                .0,
                STATUS_SUCCESS
            );
            assert_eq!(
                ch2.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    1,
                    vis_lo,
                    vis_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    1,
                ])
                .0,
                STATUS_ACCESS_DENIED
            );

            // Shared host visual supports child hierarchy commands.
            assert_eq!(
                ch1.run(&[
                    CMD_CREATE_RESOURCE,
                    2,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                    CMD_ADD_VISUAL_CHILD,
                    1,
                    2,
                    1,
                    0,
                    CMD_REMOVE_VISUAL_CHILD,
                    1,
                    2,
                ])
                .0,
                STATUS_SUCCESS
            );

            // Exclusive single reader for visual on ch2; concurrent reader on ch3 rejected.
            assert_eq!(
                ch2.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    2,
                    dup_lo,
                    dup_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_SUCCESS
            );
            assert_eq!(
                ch3.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    2,
                    dup_lo,
                    dup_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_ACCESS_DENIED
            );

            // Re-export a fresh handle via cmd 9.
            assert_eq!(
                ch1.run(&[CMD_OPEN_SHARED_RESOURCE_HANDLE, 1, 0, 0]).0,
                STATUS_SUCCESS
            );
            let h_re = ch1.read_handle_at_word(2);
            assert!(!h_re.is_null());
            assert_ne!(h_re, h_vis);
            assert_ne!(h_re, h_dup);

            // Release writer & reader leases; verify deletion tag and handoff to ch3.
            let tag = 0x4630_1040_DEAD_BEEFu64;
            let (st_rel1, _, has_del) = ch1.run(&[
                CMD_SET_DELETED_TAG,
                1,
                tag as u32,
                (tag >> 32) as u32,
                CMD_RELEASE_RESOURCE,
                1,
            ]);
            assert_eq!(st_rel1, STATUS_SUCCESS);
            assert_eq!(has_del, 1);

            let mut tags = [0u64; 2];
            let mut got = 0u32;
            assert_eq!(
                NtDCompositionGetDeletedResources(ch1.id, 2, tags.as_mut_ptr(), &mut got),
                STATUS_SUCCESS
            );
            assert_eq!(got, 1);
            assert_eq!(tags[0], tag);

            assert_eq!(ch2.run(&[CMD_RELEASE_RESOURCE, 2]).0, STATUS_SUCCESS);

            let re_lo = (h_re as usize) as u32;
            let re_hi = ((h_re as usize) >> 32) as u32;
            assert_eq!(
                ch3.run(&[
                    CMD_OPEN_SHARED_RESOURCE,
                    10,
                    re_lo,
                    re_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    1,
                    CMD_OPEN_SHARED_RESOURCE,
                    11,
                    re_lo,
                    re_hi,
                    MIL_RESOURCE_TYPE_VISUAL,
                    0,
                ])
                .0,
                STATUS_SUCCESS
            );

            assert_ne!(CloseHandle(h_vis), FALSE);
            assert_ne!(CloseHandle(h_dup), FALSE);
            assert_ne!(CloseHandle(h_re), FALSE);

            let mut h_dead: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionDuplicateHandleToProcess(h_vis, pid, &mut h_dead),
                STATUS_INVALID_HANDLE
            );
        }
    }
}
