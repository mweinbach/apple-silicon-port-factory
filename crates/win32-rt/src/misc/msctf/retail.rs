//! Retail-verified guest-local `msctf.dll` implementation replacing Wine 12
//! stub `TF_GetThreadFlags`.
//!
//! # Static ABI verification (`msctf.dll` x64)
//! Verified via read-only `xcrun llvm-objdump` against Microsoft x64 `msctf.dll`
//! (SHA-256 `c36731b8f82b34eea648282f9ea2dc5cd6662bb44daa5cecbbfa006ae7f4eee8`):
//!
//! - **Implemented**:
//!   - `TF_GetThreadFlags` (retail ord `#61`, RVA `0x640b0`):
//!     `BOOL TF_GetThreadFlags(DWORD dwThreadId, LPDWORD pdwFlags1, LPDWORD pdwFlags2, LPDWORD pdwFlags3)`.
//!     Calls TLS lookup/init helper `0x1b950` (`0x1ba37..0x1ba76` initializes
//!     `+0x68 = GetCurrentThreadId()`, `+0x6c = GetCurrentProcessId()`,
//!     `+0x70 = GetTickCount()`, `+0x74 = dwThreadFlags`). When
//!     `dwThreadId == tls->dwThreadId` (`0x640ea`), returns `TRUE` (`1`) and writes:
//!     - `pdwFlags1` (`rdx`) <- `+0x74` (`dwThreadFlags`)
//!     - `pdwFlags2` (`r8`)  <- `+0x6c` (`dwProcessId`)
//!     - `pdwFlags3` (`r9`)  <- `+0x70` (`dwTickCount`)
//!     Otherwise queries the thread table (ALPC message `0x19` at `0x64119` via
//!     `0x1b190` in retail; guest-local in-process TSF thread table here). If not
//!     found, zeroes all non-null output pointers (`0x64133..0x6418d`) and returns
//!     `FALSE` (`0`). All three output pointers are independently nullable.
//!     Verified `dwThreadFlags` (`+0x74`) bits from `UpdateThreadFlags` (`0x3aff4`):
//!     - `0x0000_0001`: language bar hidden (`ITfLangBarMgr::ShowFloating` with
//!       `TF_SFT_HIDDEN = 0x8`, RVAs `0x6a775..0x6a7a1`).
//!     - `0x0000_0004`: immersive mode active (`CThreadInputMgr::ActivateEx` when
//!       `TF_TMF_IMMERSIVEMODE = 0x4000_0000` is set, RVAs `0x85d76..0x85d99` and
//!       vtable slot `0x77fe0`).
//!     - `0x1000_0000`: UI-element-enabled-only mode (`CThreadInputMgr::ActivateEx`,
//!       `(active_flags & 0x2) << 27`, RVAs `0x85d73..0x85d83`).
//!
//! - **Withheld (remain Wine 12 stubs in `db/wine12_exports.tsv`)**:
//!   - `TF_CUASAppFix` (retail ord `#44`, RVA `0x950e0`, parser `0x941d8`, 21-entry
//!     table `0x100050`, delay-load call `0x1371a8` ->
//!     `imm32!CtfImmAppCompatEnableIMEonProtectedCode`): parses space-delimited
//!     ANSI fix names and ORs bits into `g_dwCuasAppCompatFlags` (`0x180128510`),
//!     which has no observable consumer in the guest runtime (`TF_GetAppCompatFlags`
//!     at `0x11f50` is not exported and `imm32!CtfImmAppCompatEnableIMEonProtectedCode`
//!     remains a withheld Wine stub). Withheld to avoid an inert write-only sink.
//!   - `TF_RunInputCPL` (retail ord `#1`, RVA `0x94c90`, helper `0xbbc48`): spawns
//!     `%SystemRoot%\System32\Rundll32.exe shell32.dll,Control_RunDLL input.dll`
//!     via `CreateProcessW`. Withheld because no guest Control Panel applet exists
//!     and host system Control Panel invocation is forbidden.
//!   - `TF_CheckThreadInputIdle`, `TF_ClearLangBarAddIns`, `TF_DllDetachInOther`,
//!     `TF_GetLangIcon`, `TF_IsInMarshaling`: absent from the verified retail x64
//!     `msctf.dll` export table (retired legacy exports); withheld to avoid
//!     unverified ABI guesses.
//!
//! # Scope and limitations
//! - Strictly guest-local and single-process: no host `ctfmon.exe` ALPC IPC, no
//!   cross-process thread inspection, and no host input/policy mutation.
//! - `pdwFlags1` reports the verified guest-observable bits derived from
//!   `ITfThreadMgrEx::GetActiveFlags` and `ITfLangBarMgr::GetShowFloatingStatus`.

use super::thread_mgr::current_tid;
use crate::kernel32::process::GetCurrentProcessId;
use crate::kernel32::time::GetTickCount;
use crate::types::{BOOL, FALSE, TRUE};
use crate::user32::guest;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

const TF_SFT_HIDDEN: u32 = 0x0000_0008;
const TF_TMAE_UIELEMENTENABLEDONLY: u32 = 0x0000_0002;
const TF_TMF_IMMERSIVEMODE: u32 = 0x4000_0000;

const TF_TFLAG_LANGBAR_HIDDEN: u32 = 0x0000_0001;
const TF_TFLAG_IMMERSIVEMODE: u32 = 0x0000_0004;
const TF_TFLAG_UIELEMENTENABLEDONLY: u32 = 0x1000_0000;

#[derive(Clone, Copy)]
pub(super) struct ThreadTlsRecord {
    generation: u64,
    pid: u32,
    init_tick: u32,
    tracked_in_win32_table: bool,
}

static NEXT_TLS_GENERATION: AtomicU64 = AtomicU64::new(1);
static THREAD_TLS_TABLE: LazyLock<Mutex<HashMap<u32, ThreadTlsRecord>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct ThreadTlsGuard {
    tid: u32,
    generation: u64,
}

impl Drop for ThreadTlsGuard {
    fn drop(&mut self) {
        let mut table = THREAD_TLS_TABLE.lock().unwrap_or_else(|e| e.into_inner());
        if table
            .get(&self.tid)
            .is_some_and(|rec| rec.generation == self.generation)
        {
            table.remove(&self.tid);
        }
    }
}

thread_local! {
    static CURRENT_TLS: RefCell<Option<ThreadTlsGuard>> = const { RefCell::new(None) };
}

#[inline]
unsafe fn output_slot_valid(ptr: *mut u32) -> bool {
    ptr.is_null() || guest::valid(ptr as usize, std::mem::size_of::<u32>(), true)
}

#[inline]
unsafe fn write_outputs(
    pdw_flags1: *mut u32,
    pdw_flags2: *mut u32,
    pdw_flags3: *mut u32,
    flags1: u32,
    flags2: u32,
    flags3: u32,
) {
    if !pdw_flags2.is_null() {
        pdw_flags2.write_unaligned(flags2);
    }
    if !pdw_flags1.is_null() {
        pdw_flags1.write_unaligned(flags1);
    }
    if !pdw_flags3.is_null() {
        pdw_flags3.write_unaligned(flags3);
    }
}

fn thread_flags(tid: u32) -> u32 {
    let active_flags = super::thread_mgr::active_flags(tid);
    let floating_flags = super::profiles::floating_flags();
    let mut flags1 = 0u32;
    if (floating_flags & TF_SFT_HIDDEN) != 0 {
        flags1 |= TF_TFLAG_LANGBAR_HIDDEN;
    }
    if (active_flags & TF_TMF_IMMERSIVEMODE) != 0 {
        flags1 |= TF_TFLAG_IMMERSIVEMODE;
    }
    if (active_flags & TF_TMAE_UIELEMENTENABLEDONLY) != 0 {
        flags1 |= TF_TFLAG_UIELEMENTENABLEDONLY;
    }
    flags1
}

pub(super) unsafe fn ensure_current_thread_tls(tid: u32) -> ThreadTlsRecord {
    let existing = CURRENT_TLS.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|guard| (guard.tid, guard.generation))
    });
    if let Some((guard_tid, guard_gen)) = existing {
        if guard_tid == tid {
            let table = THREAD_TLS_TABLE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rec) = table.get(&tid) {
                if rec.generation == guard_gen {
                    return *rec;
                }
            }
        }
    }

    let pid = GetCurrentProcessId();
    let init_tick = GetTickCount();
    let tracked_in_win32_table = crate::thread::find_by_tid(tid).is_some();
    let generation = loop {
        let g = NEXT_TLS_GENERATION.fetch_add(1, Ordering::Relaxed);
        if g != 0 {
            break g;
        }
    };
    let rec = ThreadTlsRecord {
        generation,
        pid,
        init_tick,
        tracked_in_win32_table,
    };
    {
        let mut table = THREAD_TLS_TABLE.lock().unwrap_or_else(|e| e.into_inner());
        table.insert(tid, rec);
    }
    // Replace any previous guard only after THREAD_TLS_TABLE is unlocked.
    CURRENT_TLS.with(|cell| {
        *cell.borrow_mut() = Some(ThreadTlsGuard { tid, generation });
    });
    rec
}

/// Retail `msctf.dll` ord `#61` (RVA `0x640b0`): queries a guest thread's TSF
/// flags (`pdw_flags1`), owning process ID (`pdw_flags2`), and TLS creation
/// tick count (`pdw_flags3`).
pub unsafe extern "win64" fn TF_GetThreadFlags(
    dw_thread_id: u32,
    pdw_flags1: *mut u32,
    pdw_flags2: *mut u32,
    pdw_flags3: *mut u32,
) -> BOOL {
    if !output_slot_valid(pdw_flags1)
        || !output_slot_valid(pdw_flags2)
        || !output_slot_valid(pdw_flags3)
    {
        return FALSE;
    }

    let cur_tid = current_tid();
    let cur_rec = ensure_current_thread_tls(cur_tid);

    if dw_thread_id == cur_tid {
        write_outputs(
            pdw_flags1,
            pdw_flags2,
            pdw_flags3,
            thread_flags(cur_tid),
            cur_rec.pid,
            cur_rec.init_tick,
        );
        return TRUE;
    }

    if dw_thread_id != 0 {
        let candidate = {
            let table = THREAD_TLS_TABLE.lock().unwrap_or_else(|e| e.into_inner());
            table.get(&dw_thread_id).copied()
        };
        if let Some(rec) = candidate {
            let alive = !rec.tracked_in_win32_table
                || crate::thread::find_by_tid(dw_thread_id)
                    .is_some_and(|t| t.exit_code().is_none());
            if alive {
                write_outputs(
                    pdw_flags1,
                    pdw_flags2,
                    pdw_flags3,
                    thread_flags(dw_thread_id),
                    rec.pid,
                    rec.init_tick,
                );
                return TRUE;
            }
            let mut table = THREAD_TLS_TABLE.lock().unwrap_or_else(|e| e.into_inner());
            if table
                .get(&dw_thread_id)
                .is_some_and(|entry| entry.generation == rec.generation)
            {
                table.remove(&dw_thread_id);
            }
        }
    }

    write_outputs(pdw_flags1, pdw_flags2, pdw_flags3, 0, 0, 0);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::super::profiles::ITfLangBarMgrVtbl;
    use super::super::thread_mgr::ITfThreadMgrExVtbl;
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::msctf::abi::TfClientId;
    use crate::misc::msctf::{TF_CreateLangBarMgr, TF_CreateThreadMgr};
    use crate::types::S_OK;
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::mpsc;
    use std::time::Duration;

    const TF_SFT_SHOWNORMAL: u32 = 0x0000_0001;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    #[test]
    fn retail_msctf_export_binds_and_withheld_stay_wine_stubs() {
        let ptr =
            crate::lookup("msctf.dll", "TF_GetThreadFlags").expect("TF_GetThreadFlags export");
        assert_eq!(ptr, TF_GetThreadFlags as *const ());
        assert!(
            !crate::is_wine_stub(ptr),
            "TF_GetThreadFlags must not be wine stub"
        );

        for withheld in [
            "TF_CUASAppFix",
            "TF_CheckThreadInputIdle",
            "TF_ClearLangBarAddIns",
            "TF_DllDetachInOther",
            "TF_GetLangIcon",
            "TF_IsInMarshaling",
            "TF_RunInputCPL",
        ] {
            let stub_ptr = crate::lookup("msctf.dll", withheld).expect(withheld);
            assert!(
                crate::is_wine_stub(stub_ptr),
                "{withheld} must remain wine stub"
            );
        }
    }

    #[test]
    fn get_thread_flags_current_thread_tracks_pid_tick_and_live_tsf_state() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        unsafe {
            let tid = current_tid();
            let pid = GetCurrentProcessId();

            // Save initial language-bar floating status and restore before returning.
            let mut lbm_raw: *mut c_void = null_mut();
            assert_eq!(TF_CreateLangBarMgr(&mut lbm_raw), S_OK);
            assert!(!lbm_raw.is_null());
            let lbm = lbm_raw as *mut super::super::profiles::LangBarMgrObj;
            let lbm_vt = &*((*lbm).vtbl as *const ITfLangBarMgrVtbl);
            let mut saved_floating = 0u32;
            assert_eq!(
                (lbm_vt.get_show_floating_status)(lbm, &mut saved_floating),
                S_OK
            );

            // Preserve last error across positive and negative queries.
            let saved_err = crate::teb::last_error();
            crate::teb::set_last_error(0x1357);

            // Unaligned output slots surrounded by sentinel guard bytes.
            let mut raw = [0xA5u8; 20];
            let p1 = raw.as_mut_ptr().add(1).cast::<u32>();
            let p2 = raw.as_mut_ptr().add(6).cast::<u32>();
            let p3 = raw.as_mut_ptr().add(11).cast::<u32>();

            assert_eq!((lbm_vt.show_floating)(lbm, TF_SFT_SHOWNORMAL), S_OK);
            assert_eq!(TF_GetThreadFlags(tid, p1, p2, p3), TRUE);
            assert_eq!(crate::teb::last_error(), 0x1357);
            assert_eq!((raw[0], raw[5], raw[10], raw[15]), (0xA5, 0xA5, 0xA5, 0xA5));
            let f1_visible = p1.read_unaligned();
            let f2_initial = p2.read_unaligned();
            let f3_initial = p3.read_unaligned();
            assert_eq!(f1_visible & TF_TFLAG_LANGBAR_HIDDEN, 0);
            assert_eq!(f2_initial, pid);

            // Repeat query after a brief sleep returns the same cached TLS init tick.
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!((lbm_vt.show_floating)(lbm, TF_SFT_HIDDEN), S_OK);
            let mut f1_hidden = 0u32;
            let mut f2_repeat = 0u32;
            let mut f3_repeat = 0u32;
            assert_eq!(
                TF_GetThreadFlags(tid, &mut f1_hidden, &mut f2_repeat, &mut f3_repeat),
                TRUE
            );
            assert_ne!(f1_hidden & TF_TFLAG_LANGBAR_HIDDEN, 0);
            assert_eq!(f2_repeat, pid);
            assert_eq!(f3_repeat, f3_initial);

            // Activate ITfThreadMgrEx with verified retail flags and observe transitions.
            let mut tm_raw: *mut c_void = null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm_raw), S_OK);
            assert!(!tm_raw.is_null());
            let tm_vt = &*(*(tm_raw as *const *const ITfThreadMgrExVtbl));

            let mut cid1: TfClientId = 0;
            assert_eq!(
                (tm_vt.activate_ex)(tm_raw, &mut cid1, TF_TMAE_UIELEMENTENABLEDONLY),
                S_OK
            );
            let mut f1_ui = 0u32;
            assert_eq!(
                TF_GetThreadFlags(tid, &mut f1_ui, null_mut(), null_mut()),
                TRUE
            );
            assert_ne!(f1_ui & TF_TFLAG_UIELEMENTENABLEDONLY, 0);
            assert_eq!(f1_ui & TF_TFLAG_IMMERSIVEMODE, 0);

            let mut cid2: TfClientId = 0;
            assert_eq!(
                (tm_vt.activate_ex)(tm_raw, &mut cid2, TF_TMF_IMMERSIVEMODE),
                S_OK
            );
            let mut f1_both = 0u32;
            assert_eq!(
                TF_GetThreadFlags(tid, &mut f1_both, null_mut(), null_mut()),
                TRUE
            );
            assert_eq!(
                f1_both & (TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE),
                TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE
            );

            assert_eq!((tm_vt.deactivate)(tm_raw), S_OK);
            assert_eq!((tm_vt.deactivate)(tm_raw), S_OK);
            let mut f1_deact = 0u32;
            assert_eq!(
                TF_GetThreadFlags(tid, &mut f1_deact, null_mut(), null_mut()),
                TRUE
            );
            assert_eq!(
                f1_deact & (TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE),
                0
            );
            (tm_vt.release)(tm_raw);

            // All-null and partial-null outputs succeed on current thread.
            assert_eq!(
                TF_GetThreadFlags(tid, null_mut(), null_mut(), null_mut()),
                TRUE
            );
            let mut only_pid = 0u32;
            assert_eq!(
                TF_GetThreadFlags(tid, null_mut(), &mut only_pid, null_mut()),
                TRUE
            );
            assert_eq!(only_pid, pid);

            // Unknown and zero TIDs return FALSE and zero all non-null unaligned outputs.
            for bad_tid in [0u32, 0x7FFF_FFFEu32] {
                p1.write_unaligned(0xDEAD_BEEF);
                p2.write_unaligned(0xCAFE_BABE);
                p3.write_unaligned(0x1122_3344);
                assert_eq!(TF_GetThreadFlags(bad_tid, p1, p2, p3), FALSE);
                assert_eq!(p1.read_unaligned(), 0);
                assert_eq!(p2.read_unaligned(), 0);
                assert_eq!(p3.read_unaligned(), 0);
                assert_eq!((raw[0], raw[5], raw[10], raw[15]), (0xA5, 0xA5, 0xA5, 0xA5));
                assert_eq!(crate::teb::last_error(), 0x1357);
            }

            // Restore prior floating status and last error.
            let _ = (lbm_vt.show_floating)(lbm, saved_floating);
            (lbm_vt.release)(lbm);
            crate::teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn get_thread_flags_rejects_invalid_and_readonly_outputs() {
        unsafe {
            let tid = current_tid();
            let bogus = 0x1000usize as *mut u32;
            let mut keep = 0x55AA_33CCu32;

            assert_eq!(TF_GetThreadFlags(tid, bogus, &mut keep, null_mut()), FALSE);
            assert_eq!(keep, 0x55AA_33CC);
            assert_eq!(TF_GetThreadFlags(tid, &mut keep, bogus, null_mut()), FALSE);
            assert_eq!(keep, 0x55AA_33CC);
            assert_eq!(TF_GetThreadFlags(tid, &mut keep, null_mut(), bogus), FALSE);
            assert_eq!(keep, 0x55AA_33CC);

            let page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            let ro = page.cast::<u32>();

            assert_eq!(TF_GetThreadFlags(tid, ro, &mut keep, null_mut()), FALSE);
            assert_eq!(keep, 0x55AA_33CC);
            assert_eq!(TF_GetThreadFlags(tid, &mut keep, ro, null_mut()), FALSE);
            assert_eq!(keep, 0x55AA_33CC);
            assert_eq!(TF_GetThreadFlags(tid, &mut keep, null_mut(), ro), FALSE);
            assert_eq!(keep, 0x55AA_33CC);

            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn get_thread_flags_cross_thread_and_exit_cleanup() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let (ready_tx, ready_rx) = mpsc::channel::<u32>();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let worker = std::thread::spawn(move || unsafe {
            let worker_tid = current_tid();
            let mut tm_raw: *mut c_void = null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm_raw), S_OK);
            let tm_vt = &*(*(tm_raw as *const *const ITfThreadMgrExVtbl));
            let mut cid: TfClientId = 0;
            assert_eq!(
                (tm_vt.activate_ex)(
                    tm_raw,
                    &mut cid,
                    TF_TMAE_UIELEMENTENABLEDONLY | TF_TMF_IMMERSIVEMODE
                ),
                S_OK
            );

            // A manager is visible even if its owner never queries flags.
            ready_tx.send(worker_tid).unwrap();
            done_rx.recv().unwrap();

            assert_eq!((tm_vt.deactivate)(tm_raw), S_OK);
            ready_tx.send(worker_tid).unwrap();
            done_rx.recv().unwrap();
            (tm_vt.release)(tm_raw);
        });

        let worker_tid = ready_rx.recv().unwrap();
        unsafe {
            assert_ne!(worker_tid, current_tid());
            let mut f1 = 0u32;
            let mut f2 = 0u32;
            let mut f3 = 0u32;
            assert_eq!(
                TF_GetThreadFlags(worker_tid, &mut f1, &mut f2, &mut f3),
                TRUE
            );
            assert_eq!(
                f1 & (TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE),
                TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE
            );
            assert_eq!(f2, GetCurrentProcessId());
            let start = f3;
            done_tx.send(()).unwrap();
            assert_eq!(ready_rx.recv().unwrap(), worker_tid);
            assert_eq!(
                TF_GetThreadFlags(worker_tid, &mut f1, &mut f2, &mut f3),
                TRUE
            );
            assert_eq!(
                f1 & (TF_TFLAG_UIELEMENTENABLEDONLY | TF_TFLAG_IMMERSIVEMODE),
                0
            );
            assert_eq!(f3, start);
        }

        done_tx.send(()).unwrap();
        worker.join().unwrap();

        unsafe {
            let mut f1 = 0xCAFE_BABEu32;
            let mut f2 = 0xDEAD_BEEFu32;
            let mut f3 = 0x1357_2468u32;
            assert_eq!(
                TF_GetThreadFlags(worker_tid, &mut f1, &mut f2, &mut f3),
                FALSE
            );
            assert_eq!((f1, f2, f3), (0, 0, 0));
        }
    }
}
