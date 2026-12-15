//! AMD64 `tdh!TdhpGetBestTraceEventInfoWBEM` (verified in `tdh.dll`
//! 10.0.26100.712 RVA `0xf740`, caller `0x1f7e0`; 18362.329 RVA `0x8230`).
//!
//! Scans the caller-owned MOF version slot at `mof + 0x18 + 24 * version`
//! (`events: *const *const TRACE_EVENT_INFO` at `+0x00`, `count: u32` at `+0x08`)
//! and returns the first 0-based index whose `TRACE_EVENT_INFO.EventDescriptor.Opcode`
//! byte at `+0x25` matches `opcode`, or `-1` on mismatch, empty/oversized count,
//! or inaccessible memory.

use crate::kernel32::guest::RecordInput;

const NOT_FOUND: i32 = -1;
const SLOT_BASE_OFFSET: usize = 0x18;
const SLOT_STRIDE: usize = 24;
const SLOT_BYTES: usize = 12;
const EVENT_OPCODE_OFFSET: usize = 0x25;
const MAX_EVENTS: usize = 4096;

const _: () = assert!(
    std::mem::offset_of!(crate::misc::tdh::TRACE_EVENT_INFO_HEADER, EventDescriptor)
        + std::mem::offset_of!(crate::misc::tdh::EVENT_DESCRIPTOR, Opcode)
        == EVENT_OPCODE_OFFSET
);

pub unsafe extern "win64" fn TdhpGetBestTraceEventInfoWBEM(
    mof: *const u8,
    opcode: u8,
    version: u8,
) -> i32 {
    if mof.is_null() {
        return NOT_FOUND;
    }
    let slot_offset = SLOT_BASE_OFFSET + usize::from(version) * SLOT_STRIDE;
    let Some(slot_addr) = (mof as usize).checked_add(slot_offset) else {
        return NOT_FOUND;
    };
    let Some(mof_input) = RecordInput::new(mof as usize, 1) else {
        return NOT_FOUND;
    };
    let mut slot = [0u8; SLOT_BYTES];
    if !mof_input.copy(slot_addr as *const u8, &mut slot) {
        return NOT_FOUND;
    }

    let Ok(events_addr) = usize::try_from(u64::from_le_bytes(slot[0..8].try_into().unwrap()))
    else {
        return NOT_FOUND;
    };
    let count = u32::from_le_bytes(slot[8..12].try_into().unwrap()) as usize;
    if count == 0 || count > MAX_EVENTS || events_addr == 0 {
        return NOT_FOUND;
    }

    let table_len = count * 8;
    let Some(events_input) = RecordInput::new(events_addr, table_len) else {
        return NOT_FOUND;
    };
    let mut table = vec![0u8; table_len];
    if !events_input.copy(events_addr as *const u8, &mut table) {
        return NOT_FOUND;
    }

    for (index, raw_ptr) in table.chunks_exact(8).enumerate() {
        let Ok(info_addr) = usize::try_from(u64::from_le_bytes(raw_ptr.try_into().unwrap())) else {
            return NOT_FOUND;
        };
        if info_addr == 0 {
            return NOT_FOUND;
        }
        let Some(opcode_addr) = info_addr.checked_add(EVENT_OPCODE_OFFSET) else {
            return NOT_FOUND;
        };
        let Some(info_input) = RecordInput::new(info_addr, 1) else {
            return NOT_FOUND;
        };
        let mut candidate = [0u8; 1];
        if !info_input.copy(opcode_addr as *const u8, &mut candidate) {
            return NOT_FOUND;
        }
        if candidate[0] == opcode {
            return index as i32;
        }
    }

    NOT_FOUND
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::tdh::{
        TdhGetEventInformation, TdhLoadManifest, TdhUnloadManifest, ETW_BUFFER_CONTEXT,
        EVENT_HEADER, EVENT_RECORD,
    };
    use crate::strings::to_wide_z;
    use crate::types::err::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};

    struct AllocGuard(*mut c_void);

    impl Drop for AllocGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    VirtualFree(self.0, 0, MEM_RELEASE);
                }
            }
        }
    }

    struct ManifestGuard {
        path: PathBuf,
        wpath: Vec<u16>,
    }

    impl Drop for ManifestGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = TdhUnloadManifest(self.wpath.as_ptr() as *mut u16);
            }
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn write_slot(buf: &mut [u8], base_offset: usize, version: u8, events: usize, count: u32) {
        let off = base_offset + SLOT_BASE_OFFSET + usize::from(version) * SLOT_STRIDE;
        buf[off..off + 8].copy_from_slice(&(events as u64).to_le_bytes());
        buf[off + 8..off + 12].copy_from_slice(&count.to_le_bytes());
    }

    fn synthetic_event_info(opcode: u8) -> [u8; 0x30] {
        let mut info = [0u8; 0x30];
        info[EVENT_OPCODE_OFFSET] = opcode;
        info
    }

    unsafe fn fetch_event_info(provider: crate::com::Guid, id: u16, version: u8) -> Vec<u8> {
        let mut rec = EVENT_RECORD {
            EventHeader: EVENT_HEADER::default(),
            BufferContext: ETW_BUFFER_CONTEXT::default(),
            ExtendedDataCount: 0,
            UserDataLength: 0,
            ExtendedData: null_mut(),
            UserData: null_mut(),
            UserContext: null_mut(),
        };
        rec.EventHeader.ProviderId = provider;
        rec.EventHeader.EventDescriptor.Id = id;
        rec.EventHeader.EventDescriptor.Version = version;

        let mut size = 0u32;
        assert_eq!(
            TdhGetEventInformation(&rec, 0, null(), null_mut(), &mut size),
            ERROR_INSUFFICIENT_BUFFER
        );
        let mut buf = vec![0u8; size as usize];
        assert_eq!(
            TdhGetEventInformation(&rec, 0, null(), buf.as_mut_ptr().cast(), &mut size),
            ERROR_SUCCESS
        );
        buf
    }

    #[test]
    fn matches_real_tdh_get_event_information_output_and_version_slots() {
        let path = std::env::temp_dir().join(format!("tdh_best573_{}.man", std::process::id()));
        let xml = r#"
<instrumentationManifest>
  <instrumentation>
    <events>
      <provider name="Best573-Provider" guid="{B2C3D4E5-2233-4455-6677-8899AABBCCDD}">
        <opcodes>
          <opcode name="OpAlpha" value="11"/>
          <opcode name="OpBeta" value="22"/>
          <opcode name="OpHigh" value="254"/>
        </opcodes>
        <events>
          <event value="1" version="2" opcode="OpAlpha" symbol="EvtAlpha"/>
          <event value="2" version="2" opcode="OpBeta" symbol="EvtBeta"/>
          <event value="3" version="255" opcode="OpHigh" symbol="EvtHigh"/>
        </events>
      </provider>
    </events>
  </instrumentation>
</instrumentationManifest>
"#;
        std::fs::write(&path, xml).unwrap();
        let wpath = to_wide_z(path.to_str().unwrap());
        let _guard = ManifestGuard { path, wpath };

        unsafe {
            assert_eq!(
                TdhLoadManifest(_guard.wpath.as_ptr() as *mut u16),
                ERROR_SUCCESS
            );
            let prov = guid("b2c3d4e5-2233-4455-6677-8899aabbccdd");
            let ev_alpha = fetch_event_info(prov, 1, 2);
            let ev_beta = fetch_event_info(prov, 2, 2);
            let ev_high = fetch_event_info(prov, 3, 255);
            assert_eq!(ev_alpha[EVENT_OPCODE_OFFSET], 11);
            assert_eq!(ev_beta[EVENT_OPCODE_OFFSET], 22);
            assert_eq!(ev_high[EVENT_OPCODE_OFFSET], 254);

            // Include a duplicate OpBeta entry to confirm the first match wins.
            let v2_events: [u64; 3] = [
                ev_alpha.as_ptr() as u64,
                ev_beta.as_ptr() as u64,
                ev_beta.as_ptr() as u64,
            ];
            let v255_events: [u64; 1] = [ev_high.as_ptr() as u64];

            let mut mof = vec![0u8; SLOT_BASE_OFFSET + 256 * SLOT_STRIDE];
            write_slot(&mut mof, 0, 2, v2_events.as_ptr() as usize, 3);
            write_slot(&mut mof, 0, 255, v255_events.as_ptr() as usize, 1);

            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof.as_ptr(), 11, 2), 0);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof.as_ptr(), 22, 2), 1);
            assert_eq!(
                TdhpGetBestTraceEventInfoWBEM(mof.as_ptr(), 99, 2),
                NOT_FOUND
            );
            assert_eq!(
                TdhpGetBestTraceEventInfoWBEM(mof.as_ptr(), 11, 1),
                NOT_FOUND
            );
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof.as_ptr(), 254, 255), 0);
            assert_eq!(
                TdhpGetBestTraceEventInfoWBEM(mof.as_ptr(), 11, 255),
                NOT_FOUND
            );
        }
    }

    #[test]
    fn unaligned_inputs_zero_count_and_bounded_counts_work() {
        let mut raw_ev0 = [0u8; 0x38];
        let mut raw_ev1 = [0u8; 0x38];
        raw_ev0[3 + EVENT_OPCODE_OFFSET] = 0x07;
        raw_ev1[5 + EVENT_OPCODE_OFFSET] = 0xff;

        let mut raw_table = [0u8; 3 + 16];
        unsafe {
            let ev0_ptr = raw_ev0.as_ptr().add(3) as u64;
            let ev1_ptr = raw_ev1.as_ptr().add(5) as u64;
            raw_table[3..11].copy_from_slice(&ev0_ptr.to_le_bytes());
            raw_table[11..19].copy_from_slice(&ev1_ptr.to_le_bytes());

            let mut raw_mof = vec![0u8; 1 + SLOT_BASE_OFFSET + 4 * SLOT_STRIDE];
            write_slot(&mut raw_mof, 1, 3, raw_table.as_ptr().add(3) as usize, 2);
            // Zero count must return -1 without reading the events pointer.
            write_slot(&mut raw_mof, 1, 0, 0x1000, 0);
            // Oversized counts above MAX_EVENTS are rejected without scanning.
            write_slot(
                &mut raw_mof,
                1,
                1,
                raw_table.as_ptr().add(3) as usize,
                (MAX_EVENTS as u32) + 1,
            );
            write_slot(
                &mut raw_mof,
                1,
                2,
                raw_table.as_ptr().add(3) as usize,
                u32::MAX,
            );

            let mof_ptr = raw_mof.as_ptr().add(1);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof_ptr, 0x07, 3), 0);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof_ptr, 0xff, 3), 1);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof_ptr, 0x07, 0), NOT_FOUND);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof_ptr, 0x07, 1), NOT_FOUND);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof_ptr, 0x07, 2), NOT_FOUND);

            // Exactly MAX_EVENTS entries remain supported.
            let miss = synthetic_event_info(1);
            let hit = synthetic_event_info(42);
            let mut full_table = vec![miss.as_ptr() as u64; MAX_EVENTS];
            full_table[MAX_EVENTS - 1] = hit.as_ptr() as u64;
            let mut full_mof = vec![0u8; SLOT_BASE_OFFSET + SLOT_STRIDE];
            write_slot(
                &mut full_mof,
                0,
                0,
                full_table.as_ptr() as usize,
                MAX_EVENTS as u32,
            );
            assert_eq!(
                TdhpGetBestTraceEventInfoWBEM(full_mof.as_ptr(), 42, 0),
                (MAX_EVENTS - 1) as i32
            );
        }
    }

    #[test]
    fn inaccessible_subpages_straddles_and_generation_changes_never_crash() {
        unsafe {
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(null(), 1, 0), NOT_FOUND);
            assert_eq!(
                TdhpGetBestTraceEventInfoWBEM(0x1000usize as *const u8, 1, 0),
                NOT_FOUND
            );
            assert_eq!(
                TdhpGetBestTraceEventInfoWBEM(usize::MAX as *const u8, 1, 0),
                NOT_FOUND
            );

            // Early match stops before touching a later null entry; a bad entry before a match fails.
            let hit = synthetic_event_info(7);
            let miss = synthetic_event_info(8);
            let match_then_null: [u64; 2] = [hit.as_ptr() as u64, 0];
            let miss_null_match: [u64; 3] = [miss.as_ptr() as u64, 0, hit.as_ptr() as u64];
            let mut mof = vec![0u8; SLOT_BASE_OFFSET + 4 * SLOT_STRIDE];
            write_slot(&mut mof, 0, 0, match_then_null.as_ptr() as usize, 2);
            write_slot(&mut mof, 0, 1, miss_null_match.as_ptr() as usize, 3);
            write_slot(&mut mof, 0, 2, 0, 1);
            write_slot(&mut mof, 0, 3, 0x1000, 1);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof.as_ptr(), 7, 0), 0);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof.as_ptr(), 7, 1), NOT_FOUND);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof.as_ptr(), 7, 2), NOT_FOUND);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof.as_ptr(), 7, 3), NOT_FOUND);

            // Four 4 KiB guest pages inside one 16 KiB host page: page 0 RW, page 1 NOACCESS, page 2 RW.
            let region = AllocGuard(VirtualAlloc(
                null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ));
            assert!(!region.0.is_null());
            let base = region.0.cast::<u8>();

            // Valid MOF + pointer table + TRACE_EVENT_INFO inside page 0 (sibling page 1 is NOACCESS).
            let info_ok = base.add(0x0101);
            info_ok.add(EVENT_OPCODE_OFFSET).write(0x5a);
            let table_ok = base.add(0x0203);
            table_ok.cast::<u64>().write_unaligned(info_ok as u64);
            let mof_ok = base.add(0x0305);
            mof_ok
                .add(SLOT_BASE_OFFSET)
                .cast::<u64>()
                .write_unaligned(table_ok as u64);
            mof_ok
                .add(SLOT_BASE_OFFSET + 8)
                .cast::<u32>()
                .write_unaligned(1);

            // Straddling MOF slot across 0x0ff8..0x1004 into page 1 (valid match before protect).
            let mof_straddle = base.add(0x0ff8 - SLOT_BASE_OFFSET);
            mof_straddle
                .add(SLOT_BASE_OFFSET)
                .cast::<u64>()
                .write_unaligned(table_ok as u64);
            mof_straddle
                .add(SLOT_BASE_OFFSET + 8)
                .cast::<u32>()
                .write_unaligned(1);

            // Straddling pointer table across 0x2ffc..0x3004 into page 3 (valid match before protect).
            let table_straddle = base.add(0x2ffc);
            table_straddle.cast::<u64>().write_unaligned(info_ok as u64);
            let mof_bad_table = base.add(0x0400);
            mof_bad_table
                .add(SLOT_BASE_OFFSET)
                .cast::<u64>()
                .write_unaligned(table_straddle as u64);
            mof_bad_table
                .add(SLOT_BASE_OFFSET + 8)
                .cast::<u32>()
                .write_unaligned(1);

            // Straddling TRACE_EVENT_INFO: base readable at 0x0fe0, +0x25 at 0x1005 in page 1.
            let info_straddle = base.add(0x0fe0);
            info_straddle.add(EVENT_OPCODE_OFFSET).write(0x5a);
            let table_bad_info = base.add(0x0500);
            table_bad_info
                .cast::<u64>()
                .write_unaligned(info_straddle as u64);
            let mof_bad_info = base.add(0x0520);
            mof_bad_info
                .add(SLOT_BASE_OFFSET)
                .cast::<u64>()
                .write_unaligned(table_bad_info as u64);
            mof_bad_info
                .add(SLOT_BASE_OFFSET + 8)
                .cast::<u32>()
                .write_unaligned(1);

            // MOF anchored on NOACCESS page 1 whose version=200 slot lands on readable page 2.
            let noaccess_mof = base.add(0x1000);
            let page2_slot = noaccess_mof.add(SLOT_BASE_OFFSET + 200 * SLOT_STRIDE);
            page2_slot.cast::<u64>().write_unaligned(table_ok as u64);
            page2_slot.add(8).cast::<u32>().write_unaligned(1);

            let mut old = 0u32;
            assert_ne!(
                VirtualProtect(base.add(0x1000).cast(), 0x1000, PAGE_NOACCESS, &mut old),
                0
            );
            assert_ne!(
                VirtualProtect(base.add(0x3000).cast(), 0x1000, PAGE_NOACCESS, &mut old),
                0
            );

            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof_ok, 0x5a, 0), 0);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(mof_ok, 0x5b, 0), NOT_FOUND);
            assert_eq!(
                TdhpGetBestTraceEventInfoWBEM(mof_straddle, 0x5a, 0),
                NOT_FOUND
            );
            assert_eq!(
                TdhpGetBestTraceEventInfoWBEM(mof_bad_table, 0x5a, 0),
                NOT_FOUND
            );
            assert_eq!(
                TdhpGetBestTraceEventInfoWBEM(mof_bad_info, 0x5a, 0),
                NOT_FOUND
            );
            assert_eq!(
                TdhpGetBestTraceEventInfoWBEM(noaccess_mof, 0x5a, 200),
                NOT_FOUND
            );

            // Read-only pages remain valid inputs.
            let ro = AllocGuard(VirtualAlloc(
                null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ));
            assert!(!ro.0.is_null());
            let ro_base = ro.0.cast::<u8>();
            let ro_info = ro_base.add(0x100);
            ro_info.add(EVENT_OPCODE_OFFSET).write(0x33);
            let ro_table = ro_base.add(0x200);
            ro_table.cast::<u64>().write_unaligned(ro_info as u64);
            ro_base
                .add(SLOT_BASE_OFFSET)
                .cast::<u64>()
                .write_unaligned(ro_table as u64);
            ro_base
                .add(SLOT_BASE_OFFSET + 8)
                .cast::<u32>()
                .write_unaligned(1);
            assert_ne!(VirtualProtect(ro.0, 0x4000, PAGE_READONLY, &mut old), 0);
            assert_eq!(TdhpGetBestTraceEventInfoWBEM(ro_base, 0x33, 0), 0);

            // Generation safety: a RecordInput pinned before VirtualFree rejects a recycled view.
            let gen_base = VirtualAlloc(
                null_mut(),
                0x10000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!gen_base.is_null());
            let pinned = RecordInput::new(gen_base as usize, SLOT_BYTES).unwrap();
            assert_ne!(VirtualFree(gen_base, 0, MEM_RELEASE), 0);
            let recycled = AllocGuard(VirtualAlloc(
                gen_base,
                0x10000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ));
            assert_eq!(recycled.0, gen_base);
            let mut staged = [0u8; SLOT_BYTES];
            assert!(!pinned.copy(gen_base.cast(), &mut staged));
        }
    }
}
