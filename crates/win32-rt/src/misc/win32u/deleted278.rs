//! Guest-local DirectComposition deleted-resource notification consumer
//! (`win32u.dll!NtDCompositionGetDeletedResources`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `NtDCompositionGetDeletedResources(channel: u32, max_count: u32, deleted_tags: *mut u64, out_count: *mut u32) -> NTSTATUS`
//!
//! # Primary ABI & semantics evidence (static read-only retail PE analysis)
//! - Retail x64 Windows 11 `10.0.26100.863` `win32kbase.sys`
//!   (`sha256:b5bdd12c6a07f6340029d267be6ef5ffca16c7f24e15cb50e557e96906d89227`,
//!   `ImageBase 0x1c0000000`):
//!   - `NtDCompositionGetDeletedResources` (RVA `0x5e5b0..0x5e756`):
//!     zeroes a 64-byte (`8 * sizeof(u64)`) stack buffer (`0x5e5ee..0x5e5f9`),
//!     validates `max_count` in `1..=8` (`lea eax, [r13-1]; cmp eax, 7; ja 0x5e611`),
//!     `deleted_tags != NULL` (`0x5e607`), and `out_count != NULL` (`0x5e60c`)
//!     before channel lookup (`STATUS_INVALID_PARAMETER` `0xC000000D`).
//!     Resolves and locks `channel` via `0x5e840` (`0x5e61e..0x5e633`; zero,
//!     unknown, or destroyed channel -> `STATUS_ACCESS_DENIED` `0xC0000022`).
//!     Dequeues `count = min(max_count, [ch+0x23c])` FIFO 8-byte tags from the
//!     channel ring buffer (`ch+0x210`, capacity `ch+0x228`, element size
//!     `ch+0x230`, head `ch+0x238`, count `ch+0x23c`) into the stack buffer
//!     (`0x5e639..0x5e6bc`) and unlocks the channel (`0x5e6c5..0x5e6ce`).
//!     Inside SEH `__try` (`scope[0] 0x5e6d4..0x5e72b`, filter `1`, handler
//!     `0x5e72b`), probes and copies the full `max_count * 8` bytes (zero-padded
//!     beyond `count`) to `deleted_tags` and writes `count: u32` to `out_count`;
//!     any fault enters `0x5e72b` and returns `STATUS_INVALID_PARAMETER` (`0xC000000D`).
//!   - Producer paths:
//!     - Batch `cmd 19` (`0x13`, `SetResourceDeletedNotificationTag`, jump table
//!       `0x286607` -> `0x608a4` -> `0x127598`, 16 bytes `[cmd, handle, tag_u64]`)
//!       attaches a non-zero `u64` tag at `[res+0x30]` after reserving a ring slot
//!       (`0x127650`, `[ch+0x240]`).
//!     - `CApplicationChannel::ReleaseResource` (`0x64b48` / `0x1276f8`, invoked by
//!       batch `cmd 4` `0x5fe64` and `CApplicationChannel::ReleaseAllResources`
//!       `0xab0a0`) enqueues `[res+0x30]` into `ch+0x210` on final release and
//!       decrements `[ch+0x240]`.
//! - Retail x64 Windows 10 `10.0.17763.802` `win32kbase.sys`
//!   (`sha256:0c1e5e494af0606c14a58a74888d60b117bd2d30c9323cc86beab1b9d3a47146`,
//!   `ImageBase 0x1c0000000`):
//!   - `NtDCompositionGetDeletedResources` (RVA `0x3cd10..0x3ce44`):
//!     confirms identical 4-argument ABI, `max_count` in `1..=8` (`0x3cd56..0x3cd5d`),
//!     non-null output pointer checks (`0x3cd63..0x3cd6f` -> `0xc794a` `0xC000000D`),
//!     channel lookup (`0x3b6e0` -> `0x3b740` `0xC0000022`), FIFO dequeue from
//!     `ch+0x1d8` (`0x9621c`), full `max_count * 8` copyout + `u32` count write,
//!     and SEH `__except` (`scope[0] 0x3cdc2..0x3ce1f`, target `0x3ce1f` -> `0xC000000D`).
//! - Retail x64 `dcomp.dll` `10.0.17763.592`
//!   (`sha256:0ae9af544fdc5ba624f3dbd8a9ca3ed72ac293cdeaae1ccd5c4b104231115b54`,
//!   `ImageBase 0x180000000`):
//!   - Call sites `0x50983` and `0x50a2a` (IAT `0x180163bd8` ->
//!     `win32u.dll!NtDCompositionGetDeletedResources`) pass `(channel, 8, &tags[0], &count)`
//!     and loop while `count == 8` (`0x509c1`).
//! - Retail x64 `win32u.dll` syscall stubs:
//!   - `26100`: ord `34`, RVA `0x3790`, syscall `0x1129`.
//!   - `17763`: ord `30`, RVA `0x1650`, syscall `0x1032`.
//!
//! # Documented limits
//! - Process-local guest channel deletion-notification queue (`ch+0x210`) backed
//!   by `win32u/batch132.rs` (`cmd 19` `SetResourceDeletedNotificationTag`, `cmd 4`
//!   `ReleaseResource`, and `NtDCompositionReleaseAllResources`); there is no
//!   external `dwm.exe` compositor.
//! - Output copyout faults pre-check and roll back dequeued tags to the front of
//!   the channel FIFO queue so a faulting probe never drops pending notifications.

use super::{batch132, composition};
use crate::kernel32::memory;
use crate::ntdll::{STATUS_ACCESS_DENIED, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::types::NTSTATUS;

/// Maximum number of deleted-resource tags returned per call
/// (`win32kbase!NtDCompositionGetDeletedResources`, 26100 `0x5e5fe`, 17763 `0x3cd56`).
const MAX_DELETED_RESOURCES_BATCH: u32 = 8;

#[inline]
fn guest_writable(ptr: *mut u8, len: usize) -> bool {
    let addr = ptr as usize;
    addr != 0
        && addr.checked_add(len).is_some()
        && memory::guest_io_accessible(addr, len, true)
}

/// Drains up to `max_count` (`1..=8`) FIFO deletion-notification tags from
/// `channel`'s deleted-resource queue (`win32kbase!NtDCompositionGetDeletedResources`).
///
/// Validates `max_count` (`1..=8`) and non-null output pointers before channel
/// lookup (`STATUS_INVALID_PARAMETER`), resolves the live channel
/// (`STATUS_ACCESS_DENIED` if zero, unknown, or destroyed), writes all
/// `max_count * 8` bytes to `deleted_tags` (zero-padding slots `count..max_count`)
/// and `count` to `out_count` via checked unaligned guest I/O without mutating
/// caller `LastError`, and rolls back dequeued tags cleanly on any copyout fault
/// (`STATUS_INVALID_PARAMETER`).
pub unsafe extern "win64" fn NtDCompositionGetDeletedResources(
    channel: u32,
    max_count: u32,
    deleted_tags: *mut u64,
    out_count: *mut u32,
) -> NTSTATUS {
    if max_count == 0
        || max_count > MAX_DELETED_RESOURCES_BATCH
        || deleted_tags.is_null()
        || out_count.is_null()
    {
        return STATUS_INVALID_PARAMETER;
    }

    let _resources = composition::resource_transaction();

    if channel == 0 || composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }

    let max_len = max_count as usize;
    let tags_byte_len = max_len * std::mem::size_of::<u64>();
    if !guest_writable(deleted_tags.cast(), tags_byte_len)
        || !guest_writable(out_count.cast(), std::mem::size_of::<u32>())
    {
        return STATUS_INVALID_PARAMETER;
    }

    let mut local_tags = [0u64; MAX_DELETED_RESOURCES_BATCH as usize];
    let count = batch132::dequeue_deleted_resources(channel, max_len, &mut local_tags);

    let mut raw_tags = [0u8; (MAX_DELETED_RESOURCES_BATCH as usize) * 8];
    for (i, &tag) in local_tags.iter().take(max_len).enumerate() {
        raw_tags[i * 8..i * 8 + 8].copy_from_slice(&tag.to_le_bytes());
    }

    let copy_ok = memory::write_guest_io_bytes(deleted_tags.cast(), &raw_tags[..tags_byte_len])
        .is_ok()
        && memory::write_guest_io_bytes(out_count.cast(), &(count as u32).to_le_bytes()).is_ok();

    if !copy_ok {
        batch132::restore_deleted_resources_front(channel, &local_tags[..count]);
        return STATUS_INVALID_PARAMETER;
    }

    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::win32u::{dcomp52, dconn};
    use crate::ntdll::{STATUS_ACCESS_VIOLATION, STATUS_NO_MEMORY};
    use crate::teb;
    use crate::types::HANDLE;
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::{Arc, Barrier, LazyLock, Mutex};

    const PAGE_STRIDE: usize = 0x4000;
    const CMD_CREATE_RESOURCE: u32 = 2;
    const CMD_RELEASE_RESOURCE: u32 = 4;
    const CMD_SET_DELETED_TAG: u32 = 19;
    const MIL_RESOURCE_TYPE_VISUAL: u32 = 0xb5;
    const MAX_DELETED_PER_CHANNEL: usize = 4096;

    static TEST_SERIAL: LazyLock<Mutex<()>> = LazyLock::new(Default::default);

    struct ChannelFixture {
        handle: HANDLE,
        id: u32,
        base: *mut u8,
        size: usize,
    }

    impl ChannelFixture {
        unsafe fn new(requested_size: usize) -> Self {
            let mut ch: HANDLE = null_mut();
            let mut sz: usize = requested_size;
            let mut map: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch, &mut sz, &mut map),
                STATUS_SUCCESS
            );
            assert!(!ch.is_null() && !map.is_null() && sz >= requested_size);
            Self {
                handle: ch,
                id: ch as usize as u32,
                base: map.cast(),
                size: sz,
            }
        }

        unsafe fn write_words(&self, words: &[u32]) -> u32 {
            let byte_len = words.len() * 4;
            assert!(byte_len <= self.size);
            let dst = std::slice::from_raw_parts_mut(self.base, byte_len);
            for (i, &w) in words.iter().enumerate() {
                dst[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            byte_len as u32
        }

        unsafe fn run_words(&self, words: &[u32]) -> (NTSTATUS, u32, u8) {
            let len = self.write_words(words);
            let mut processed = 0xdead_beefu32;
            let mut has_deleted = 0xaau8;
            let st = batch132::NtDCompositionProcessChannelBatchBuffer(
                self.id,
                len,
                &mut processed,
                &mut has_deleted,
            );
            (st, processed, has_deleted)
        }

        unsafe fn destroy(mut self) {
            if !self.handle.is_null() {
                assert_eq!(
                    composition::NtDCompositionDestroyChannel(self.handle),
                    STATUS_SUCCESS
                );
                self.handle = null_mut();
            }
        }
    }

    impl Drop for ChannelFixture {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = composition::NtDCompositionDestroyChannel(self.handle);
                }
                self.handle = null_mut();
            }
        }
    }

    fn push_create_visual(words: &mut Vec<u32>, handle: u32) {
        words.extend_from_slice(&[CMD_CREATE_RESOURCE, handle, MIL_RESOURCE_TYPE_VISUAL, 0]);
    }

    fn push_set_tag(words: &mut Vec<u32>, handle: u32, tag: u64) {
        words.extend_from_slice(&[CMD_SET_DELETED_TAG, handle, tag as u32, (tag >> 32) as u32]);
    }

    fn push_release(words: &mut Vec<u32>, handle: u32) {
        words.extend_from_slice(&[CMD_RELEASE_RESOURCE, handle]);
    }

    #[test]
    fn validation_guard_pages_unaligned_and_rollback_preserve_tags() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let ch = ChannelFixture::new(PAGE_STRIDE);
            teb::set_last_error(0x2780_0001);

            let mut tags = [0xdead_beef_cafe_babeu64; 8];
            let mut out = 0x5555_aaaa_u32;

            // 1. Parameter checks happen before channel lookup (even for channel == 0).
            assert_eq!(
                NtDCompositionGetDeletedResources(0, 0, tags.as_mut_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(0, 9, tags.as_mut_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(0, u32::MAX, tags.as_mut_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(0, 1, null_mut(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(0, 1, tags.as_mut_ptr(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(ch.id, 0, tags.as_mut_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(ch.id, 9, tags.as_mut_ptr(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(ch.id, 4, null_mut(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(ch.id, 4, tags.as_mut_ptr(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, 0x5555_aaaa);
            assert!(tags.iter().all(|&t| t == 0xdead_beef_cafe_babe));

            // 2. Invalid / zero channel returns STATUS_ACCESS_DENIED before copyout probing.
            assert_eq!(
                NtDCompositionGetDeletedResources(0, 1, 0x10usize as *mut u64, 0x20usize as *mut u32),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(
                    ch.id ^ 0x7fff,
                    8,
                    tags.as_mut_ptr(),
                    &mut out
                ),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(out, 0x5555_aaaa);

            // 3. Empty live channel zeroes all max_count slots and leaves slots >= max_count intact.
            assert_eq!(
                NtDCompositionGetDeletedResources(ch.id, 4, tags.as_mut_ptr(), &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(out, 0);
            assert_eq!(&tags[..4], &[0, 0, 0, 0]);
            assert_eq!(&tags[4..], &[0xdead_beef_cafe_babe; 4]);

            // Produce two deletion tags to verify faulting probes never drop queued notifications.
            let tag_a = 0x1122_3344_5566_7788u64;
            let tag_b = 0xfedc_ba98_7654_3210u64;
            let mut words = Vec::new();
            push_create_visual(&mut words, 1);
            push_set_tag(&mut words, 1, tag_a);
            push_release(&mut words, 1);
            push_create_visual(&mut words, 2);
            push_set_tag(&mut words, 2, tag_b);
            push_release(&mut words, 2);
            let (st, proc_cnt, has_del) = ch.run_words(&words);
            assert_eq!((st, proc_cnt, has_del), (STATUS_SUCCESS, 6, 1));

            // 4. 0x4000 guard-page straddles, PAGE_NOACCESS, PAGE_READONLY, wraparound ->
            //    STATUS_INVALID_PARAMETER with zero lost tags.
            let pair = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    pair.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );
            let ro = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!ro.is_null());
            ro.cast::<u64>().write_unaligned(0x1357_2468_aaaa_bbbb);
            assert_ne!(
                VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );
            teb::set_last_error(0x2780_0001);

            // Straddle deleted_tags across PAGE_NOACCESS boundary (max=1 -> 8 bytes, only 4 writable).
            assert_eq!(
                NtDCompositionGetDeletedResources(
                    ch.id,
                    1,
                    pair.add(PAGE_STRIDE - 4).cast(),
                    &mut out
                ),
                STATUS_INVALID_PARAMETER
            );
            // Straddle deleted_tags beyond actual queued count (2 queued, max=4 -> 32B, only 24B writable).
            assert_eq!(
                NtDCompositionGetDeletedResources(
                    ch.id,
                    4,
                    pair.add(PAGE_STRIDE - 24).cast(),
                    &mut out
                ),
                STATUS_INVALID_PARAMETER
            );
            // PAGE_NOACCESS and PAGE_READONLY for deleted_tags and out_count.
            assert_eq!(
                NtDCompositionGetDeletedResources(
                    ch.id,
                    1,
                    pair.add(PAGE_STRIDE).cast(),
                    &mut out
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(ch.id, 1, ro.cast(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(
                    ch.id,
                    1,
                    tags.as_mut_ptr(),
                    pair.add(PAGE_STRIDE - 2).cast()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(
                    ch.id,
                    1,
                    tags.as_mut_ptr(),
                    pair.add(PAGE_STRIDE).cast()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(ch.id, 1, tags.as_mut_ptr(), ro.cast()),
                STATUS_INVALID_PARAMETER
            );
            // Wraparound addresses for deleted_tags and out_count.
            assert_eq!(
                NtDCompositionGetDeletedResources(
                    ch.id,
                    1,
                    (usize::MAX - 3) as *mut u64,
                    &mut out
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionGetDeletedResources(
                    ch.id,
                    1,
                    tags.as_mut_ptr(),
                    (usize::MAX - 1) as *mut u32
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(ro.cast::<u64>().read_unaligned(), 0x1357_2468_aaaa_bbbb);

            // 5. Exact end-of-page boundary right before PAGE_NOACCESS succeeds for max=1 (drains tag_a).
            let edge_tags = pair.add(PAGE_STRIDE - 8).cast::<u64>();
            let edge_out = pair.add(PAGE_STRIDE - 12).cast::<u32>();
            edge_tags.write_unaligned(0x9999);
            edge_out.write_unaligned(0x7777);
            assert_eq!(
                NtDCompositionGetDeletedResources(ch.id, 1, edge_tags, edge_out),
                STATUS_SUCCESS
            );
            assert_eq!(edge_out.read_unaligned(), 1);
            assert_eq!(edge_tags.read_unaligned(), tag_a);

            // 6. Odd-aligned (+1 byte) buffers with guard bytes drain tag_b and zero-pad slots 1..3.
            let mut odd_tags_buf = [0xccu8; 2 + 3 * 8];
            let mut odd_out_buf = [0xddu8; 6];
            let odd_tags = odd_tags_buf.as_mut_ptr().add(1).cast::<u64>();
            let odd_out = odd_out_buf.as_mut_ptr().add(1).cast::<u32>();
            for i in 0..3 {
                odd_tags.add(i).write_unaligned(0xaaaa_bbbb_cccc_dddd);
            }
            odd_out.write_unaligned(0x9999_8888);

            assert_eq!(
                NtDCompositionGetDeletedResources(ch.id, 3, odd_tags, odd_out),
                STATUS_SUCCESS
            );
            assert_eq!(odd_out.read_unaligned(), 1);
            assert_eq!(odd_tags.read_unaligned(), tag_b);
            assert_eq!(odd_tags.add(1).read_unaligned(), 0);
            assert_eq!(odd_tags.add(2).read_unaligned(), 0);
            assert_eq!((odd_tags_buf[0], odd_tags_buf[25]), (0xcc, 0xcc));
            assert_eq!((odd_out_buf[0], odd_out_buf[5]), (0xdd, 0xdd));
            assert_eq!(teb::last_error(), 0x2780_0001);

            assert_ne!(VirtualFree(ro.cast(), 0, MEM_RELEASE), 0);
            assert_ne!(VirtualFree(pair.cast(), 0, MEM_RELEASE), 0);
            ch.destroy();
        }
    }

    #[test]
    fn cmd19_producer_fifo_drain_shared_sections_release_all_and_batch_rollback() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let ch1 = ChannelFixture::new(PAGE_STRIDE);
            let ch2 = ChannelFixture::new(PAGE_STRIDE);
            teb::set_last_error(0x2780_0002);

            // 1. cmd 19 negative validation: truncation, zero/absent handle, tag == 0, duplicate tag.
            assert_eq!(
                ch1.run_words(&[CMD_SET_DELETED_TAG, 1, 0x1234]).0,
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                ch1.run_words(&[CMD_SET_DELETED_TAG, 0, 1, 0]).0,
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                ch1.run_words(&[CMD_SET_DELETED_TAG, 99, 1, 0]).0,
                STATUS_ACCESS_DENIED
            );

            let mut words = Vec::new();
            push_create_visual(&mut words, 1);
            assert_eq!(ch1.run_words(&words), (STATUS_SUCCESS, 1, 0));

            // tag == 0 on live untagged resource -> STATUS_INVALID_PARAMETER.
            words.clear();
            push_set_tag(&mut words, 1, 0);
            assert_eq!(ch1.run_words(&words).0, STATUS_INVALID_PARAMETER);

            // First non-zero tag succeeds; duplicate tag (non-zero OR zero!) -> STATUS_ACCESS_DENIED.
            words.clear();
            push_set_tag(&mut words, 1, 0xaaaa_0001);
            assert_eq!(ch1.run_words(&words), (STATUS_SUCCESS, 1, 0));
            words.clear();
            push_set_tag(&mut words, 1, 0xaaaa_0002);
            assert_eq!(ch1.run_words(&words).0, STATUS_ACCESS_DENIED);
            words.clear();
            push_set_tag(&mut words, 1, 0);
            assert_eq!(ch1.run_words(&words).0, STATUS_ACCESS_DENIED);

            // Untagged visual release does not enqueue a notification.
            words.clear();
            push_create_visual(&mut words, 2);
            push_release(&mut words, 2);
            assert_eq!(ch1.run_words(&words), (STATUS_SUCCESS, 2, 0));

            // 2. Release tagged visual 1 + recreate/re-tag/release visual 1 + 9 more (11 total) ->
            //    verify dcomp.dll 0x50983-style 8-slot chunked FIFO drain and out_has_deleted_resources.
            let mut expected = Vec::new();
            words.clear();
            push_release(&mut words, 1);
            expected.push(0xaaaa_0001u64);
            for i in 0u64..10 {
                let h = if i == 0 { 1u32 } else { (i + 10) as u32 };
                let tag = 0xffff_8000_0000_0001u64.wrapping_add(i * 0x101);
                push_create_visual(&mut words, h);
                push_set_tag(&mut words, h, tag);
                push_release(&mut words, h);
                expected.push(tag);
            }
            assert_eq!(ch1.run_words(&words), (STATUS_SUCCESS, 31, 1));

            // Channel isolation: ch2 sees no deleted resources from ch1.
            let mut ch2_tags = [0x7777u64; 8];
            let mut ch2_out = 99u32;
            assert_eq!(
                NtDCompositionGetDeletedResources(ch2.id, 8, ch2_tags.as_mut_ptr(), &mut ch2_out),
                STATUS_SUCCESS
            );
            assert_eq!(ch2_out, 0);
            assert!(ch2_tags.iter().all(|&t| t == 0));

            // First 8-tag chunk.
            let mut buf = [0x5555u64; 8];
            let mut out = 0u32;
            assert_eq!(
                NtDCompositionGetDeletedResources(ch1.id, 8, buf.as_mut_ptr(), &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(out, 8);
            assert_eq!(&buf[..8], &expected[..8]);
            // Empty batch still observes has_deleted == 1 (3 tags remain).
            assert_eq!(ch1.run_words(&[]), (STATUS_SUCCESS, 0, 1));

            // Second 8-tag chunk returns remaining 3 tags and zeroes slots 3..8.
            buf.fill(0x9999u64);
            assert_eq!(
                NtDCompositionGetDeletedResources(ch1.id, 8, buf.as_mut_ptr(), &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(out, 3);
            assert_eq!(&buf[..3], &expected[8..11]);
            assert_eq!(&buf[3..8], &[0; 5]);
            // Empty batch now observes has_deleted == 0.
            assert_eq!(ch1.run_words(&[]), (STATUS_SUCCESS, 0, 0));

            // 3. Shared-section tagging via cmd 19 + cmd 4 release.
            let mut sec: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateAndBindSharedSection(ch1.id, 50, 0x1000, &mut sec),
                STATUS_SUCCESS
            );
            let sec_tag = 0x5ec0_0050_cafe_1234u64;
            words.clear();
            push_set_tag(&mut words, 50, sec_tag);
            push_release(&mut words, 50);
            assert_eq!(ch1.run_words(&words), (STATUS_SUCCESS, 2, 1));
            assert_eq!(
                NtDCompositionGetDeletedResources(ch1.id, 2, buf.as_mut_ptr(), &mut out),
                STATUS_SUCCESS
            );
            assert_eq!((out, buf[0], buf[1]), (1, sec_tag, 0));
            assert_ne!(CloseHandle(sec), 0);

            // 4. Transactional batch rollback on copyout AV rolls back created visuals,
            //    cmd 19 tags, shared-section unbind, and enqueued deletion tags cleanly.
            let mut sec_rb: HANDLE = null_mut();
            assert_eq!(
                dconn::NtDCompositionCreateAndBindSharedSection(ch1.id, 60, 0x1000, &mut sec_rb),
                STATUS_SUCCESS
            );
            words.clear();
            push_create_visual(&mut words, 30);
            assert_eq!(ch1.run_words(&words), (STATUS_SUCCESS, 1, 0));

            words.clear();
            push_create_visual(&mut words, 31);
            push_set_tag(&mut words, 31, 0xdead_0031);
            push_release(&mut words, 31);
            push_set_tag(&mut words, 30, 0xdead_0030);
            push_release(&mut words, 30);
            push_set_tag(&mut words, 60, 0xdead_0060);
            push_release(&mut words, 60);
            let rb_len = ch1.write_words(&words);
            let mut del_byte = 0u8;
            assert_eq!(
                batch132::NtDCompositionProcessChannelBatchBuffer(
                    ch1.id,
                    rb_len,
                    null_mut(),
                    &mut del_byte
                ),
                STATUS_ACCESS_VIOLATION
            );
            // Queue is still empty, visual 31 was never leaked, visual 30 & section 60 still live & untagged.
            assert_eq!(ch1.run_words(&[]), (STATUS_SUCCESS, 0, 0));
            assert!(!batch132::has_channel_resource(ch1.id, 31));
            assert!(batch132::has_channel_resource(ch1.id, 30));
            assert_eq!(
                NtDCompositionGetDeletedResources(ch1.id, 4, buf.as_mut_ptr(), &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(out, 0);

            // 5. NtDCompositionReleaseAllResources releases tagged visuals & shared sections
            //    in ascending handle order and sets pending = 1.
            words.clear();
            push_create_visual(&mut words, 9);
            push_set_tag(&mut words, 9, 0x0009_0009);
            push_create_visual(&mut words, 3);
            push_set_tag(&mut words, 3, 0x0003_0003);
            push_set_tag(&mut words, 30, 0x0030_0030);
            push_set_tag(&mut words, 60, 0x0060_0060);
            assert_eq!(ch1.run_words(&words), (STATUS_SUCCESS, 6, 0));

            let mut pending = 0xa5u8;
            assert_eq!(
                dcomp52::NtDCompositionReleaseAllResources(ch1.id, &mut pending),
                STATUS_SUCCESS
            );
            assert_eq!(pending, 1);
            assert_eq!(
                NtDCompositionGetDeletedResources(ch1.id, 8, buf.as_mut_ptr(), &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(out, 4);
            assert_eq!(
                &buf[..4],
                &[0x0003_0003, 0x0009_0009, 0x0030_0030, 0x0060_0060]
            );
            assert_eq!(&buf[4..8], &[0; 4]);
            assert_ne!(CloseHandle(sec_rb), 0);

            // 6. DestroyChannel discards undrained notifications cleanly and rejects future queries.
            words.clear();
            push_create_visual(&mut words, 7);
            push_set_tag(&mut words, 7, 0x7777_7777);
            push_release(&mut words, 7);
            assert_eq!(ch2.run_words(&words), (STATUS_SUCCESS, 3, 1));
            let ch2_id = ch2.id;
            ch2.destroy();
            assert_eq!(
                NtDCompositionGetDeletedResources(ch2_id, 1, buf.as_mut_ptr(), &mut out),
                STATUS_ACCESS_DENIED
            );

            assert_eq!(teb::last_error(), 0x2780_0002);
            ch1.destroy();
        }
    }

    #[test]
    fn bounded_deletion_queue_and_concurrent_drain() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. Bounded per-channel deletion queue (4096 combined queued + reserved slots).
            let ch = ChannelFixture::new(PAGE_STRIDE);
            let batch_items = 256usize;
            assert_eq!(MAX_DELETED_PER_CHANNEL % batch_items, 0);
            let mut words = Vec::with_capacity(batch_items * 10);
            for b in 0..(MAX_DELETED_PER_CHANNEL / batch_items) {
                words.clear();
                for i in 0..batch_items {
                    let tag = ((b * batch_items + i) as u64) + 1;
                    push_create_visual(&mut words, 1);
                    push_set_tag(&mut words, 1, tag);
                    push_release(&mut words, 1);
                }
                assert_eq!(
                    ch.run_words(&words),
                    (STATUS_SUCCESS, (batch_items * 3) as u32, 1)
                );
            }

            // 4097th tag reservation fails cleanly with STATUS_NO_MEMORY.
            words.clear();
            push_create_visual(&mut words, 1);
            push_set_tag(&mut words, 1, 0xbeef_4097);
            let (st, proc_cnt, has_del) = ch.run_words(&words);
            assert_eq!((st, proc_cnt, has_del), (STATUS_NO_MEMORY, 2, 1));

            // Draining 8 tags frees 8 slots so tagging visual 1 succeeds immediately.
            let mut drained = [0u64; 8];
            let mut out = 0u32;
            assert_eq!(
                NtDCompositionGetDeletedResources(ch.id, 8, drained.as_mut_ptr(), &mut out),
                STATUS_SUCCESS
            );
            assert_eq!(out, 8);
            assert_eq!(drained, [1, 2, 3, 4, 5, 6, 7, 8]);

            words.clear();
            push_set_tag(&mut words, 1, 0xbeef_4097);
            push_release(&mut words, 1);
            assert_eq!(ch.run_words(&words), (STATUS_SUCCESS, 2, 1));
            ch.destroy();

            // 2. Concurrent 4-thread drain over 64 distinct tags delivers every tag exactly once.
            let ch_race = ChannelFixture::new(PAGE_STRIDE);
            let total_tags = 64u64;
            words.clear();
            for i in 1..=total_tags {
                push_create_visual(&mut words, 1);
                push_set_tag(&mut words, 1, 0x8800_0000_0000_0000u64 | i);
                push_release(&mut words, 1);
            }
            assert_eq!(
                ch_race.run_words(&words),
                (STATUS_SUCCESS, (total_tags * 3) as u32, 1)
            );

            let cid = ch_race.id;
            let threads = 4usize;
            let barrier = Arc::new(Barrier::new(threads));
            let mut workers = Vec::with_capacity(threads);
            for _ in 0..threads {
                let b = Arc::clone(&barrier);
                workers.push(std::thread::spawn(move || {
                    b.wait();
                    let mut got = Vec::new();
                    loop {
                        let mut chunk = [0u64; 8];
                        let mut count = 0u32;
                        let st =
                            NtDCompositionGetDeletedResources(cid, 8, chunk.as_mut_ptr(), &mut count);
                        assert_eq!(st, STATUS_SUCCESS);
                        if count == 0 {
                            break;
                        }
                        assert!(count <= 8);
                        got.extend_from_slice(&chunk[..count as usize]);
                    }
                    got
                }));
            }

            let mut seen = HashSet::new();
            for w in workers {
                for tag in w.join().unwrap() {
                    assert!(seen.insert(tag), "duplicate tag {tag:#x}");
                }
            }
            assert_eq!(seen.len(), total_tags as usize);
            for i in 1..=total_tags {
                assert!(seen.contains(&(0x8800_0000_0000_0000u64 | i)));
            }
            ch_race.destroy();
        }
    }
}
