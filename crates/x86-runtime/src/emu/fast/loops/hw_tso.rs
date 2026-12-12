//! Per-thread x86 ordering for bounded, prevalidated interpreter transfers.
//! The macOS setter has no corresponding getter. Opting in gives this runtime
//! exclusive ownership of the mode on ordinarily ARM-ordered guest threads.
//! Do not cross a host callback, guest dispatch or nonlocal exit while active.

use super::{stats, transfer::unrolled};
use core::arch::asm;
use core::cell::Cell;
use core::marker::PhantomData;
use core::sync::atomic::{fence, AtomicU64, Ordering};
use std::sync::{Once, OnceLock};
use win32_rt::libc::{dlsym, RTLD_DEFAULT};

// Amortize two Mach calls and full ordering at both mode boundaries.
// A copy has two candidate barriers, a scalar fill has one.
pub(super) const MIN_FENCES: usize = 1024;

// <mach/mach_traps.h> and <os/arch/arm64.h>. Resolve lazily so older
// deployments and unentitled executables keep using software ordering.
type SetCompat = unsafe extern "C" fn(u32) -> i32;
type Supported = unsafe extern "C" fn(u32) -> bool;
const OS_CROSS_ARCH_X86_64: u32 = 1;

static SET: OnceLock<Option<SetCompat>> = OnceLock::new();
static ENTERED: AtomicU64 = AtomicU64::new(0);
static RESTORED: AtomicU64 = AtomicU64::new(0);
static DENIED: AtomicU64 = AtomicU64::new(0);
static SCALAR: AtomicU64 = AtomicU64::new(0);
static VECTOR: AtomicU64 = AtomicU64::new(0);
static MAPPED: AtomicU64 = AtomicU64::new(0);

fn resolve() -> Option<SetCompat> {
    if !port_manifest::knobs::get_bool("PORT_INTERP_HW_TSO") {
        return None;
    }
    unsafe {
        let set = dlsym(RTLD_DEFAULT, c"thread_set_x86_64_compat".as_ptr());
        // The system capability query was added after the setter. A positive
        // answer says nothing about this executable's entitlement.
        let query = dlsym(RTLD_DEFAULT, c"os_cross_arch_is_supported".as_ptr());
        if set.is_null()
            || (!query.is_null()
                && !core::mem::transmute::<*mut _, Supported>(query)(OS_CROSS_ARCH_X86_64))
        {
            log::warn!("emu: hardware TSO unavailable, retaining software ordering");
            return None;
        }
        Some(core::mem::transmute::<*mut _, SetCompat>(set))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Idle,
    Active,
    Denied,
}

thread_local! {
    static STATE: Cell<State> = const { Cell::new(State::Idle) };
    #[cfg(test)]
    pub(super) static COMPLETED: Cell<usize> = const { Cell::new(0) };
}

struct Scope {
    _same_thread: PhantomData<*mut ()>,
    set: SetCompat,
    audit: bool,
}

impl Drop for Scope {
    fn drop(&mut self) {
        fence(Ordering::SeqCst);
        let rc = unsafe { (self.set)(0) };
        if rc != 0 {
            log::error!("emu: cannot restore ARM memory ordering (kern_return_t={rc})");
            std::process::abort();
        }
        STATE.set(State::Idle);
        if self.audit {
            RESTORED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Scope {
    fn enter() -> Option<Self> {
        let set = (*SET.get_or_init(resolve))?;
        if crate::emu::verify::fault_guard_armed() || STATE.get() != State::Idle {
            return None;
        }
        let audit = stats();
        let rc = unsafe { set(1) };
        if rc != 0 {
            STATE.set(State::Denied);
            if audit {
                DENIED.fetch_add(1, Ordering::Relaxed);
            }
            static WARN: Once = Once::new();
            WARN.call_once(|| {
                log::warn!(
                    "emu: hardware TSO denied (kern_return_t={rc}), retaining software ordering"
                );
            });
            return None;
        }
        STATE.set(State::Active);
        if audit {
            ENTERED.fetch_add(1, Ordering::Relaxed);
        }
        fence(Ordering::SeqCst);
        Some(Self {
            _same_thread: PhantomData,
            set,
            audit,
        })
    }

    fn complete(self, counter: &AtomicU64, count: usize) {
        let audit = self.audit;
        drop(self);
        #[cfg(test)]
        COMPLETED.set(COMPLETED.get() + count);
        if audit {
            counter.fetch_add(count as u64, Ordering::Relaxed);
        }
        static NOTICE: Once = Once::new();
        NOTICE.call_once(|| {
            log::info!("emu: hardware TSO transfer completed and ARM ordering restored")
        });
    }
}

pub(super) fn report() {
    if SET.get().is_some_and(Option::is_some) {
        log::info!(
            "emu: loop-hw-tso entered={} restored={} denied_threads={} scalar_elements={} vector_elements={} mapped_vectors={}",
            ENTERED.load(Ordering::Relaxed),
            RESTORED.load(Ordering::Relaxed),
            DENIED.load(Ordering::Relaxed),
            SCALAR.load(Ordering::Relaxed),
            VECTOR.load(Ordering::Relaxed),
            MAPPED.load(Ordering::Relaxed)
        );
    }
}

// Keep one load/store pair together even for a one-byte overlap. The default
// asm memory clobber also prevents compiler reordering and self-copy removal.
// A scalar load feeds the guest's last temporary, so never re-read its source.
#[inline(always)]
unsafe fn pair<const W: u32>(src: usize, dst: usize) -> u64 {
    let value: u64;
    unsafe {
        match W {
            16 => asm!("ldrh {v:w}, [{s}]", "strh {v:w}, [{d}]",
                s = in(reg) src, d = in(reg) dst, v = out(reg) value, options(nostack, preserves_flags)),
            32 => asm!("ldr {v:w}, [{s}]", "str {v:w}, [{d}]",
                s = in(reg) src, d = in(reg) dst, v = out(reg) value, options(nostack, preserves_flags)),
            64 => asm!("ldr {v}, [{s}]", "str {v}, [{d}]",
                s = in(reg) src, d = in(reg) dst, v = out(reg) value, options(nostack, preserves_flags)),
            _ => unreachable!(),
        }
    }
    value
}

/// Both contiguous spans have already passed the loop plan's range checks.
pub(super) unsafe fn copy<const W: u32>(src: usize, dst: usize, count: usize) -> Option<u64> {
    let scope = Scope::enter()?;
    let size = (W / 8) as usize;
    let last = unrolled(count, |i| unsafe {
        pair::<W>(src + i * size, dst + i * size)
    });
    scope.complete(&SCALAR, count);
    Some(last)
}

/// Run only a fully bound vector schedule. No dispatcher or host calls.
pub(super) fn vectors(count: usize, body: impl FnOnce()) -> bool {
    run_vectors(count, &VECTOR, body)
}

/// Count one output per packed transform, excluding the ordinary last row.
pub(super) fn mapped(count: usize, two_inputs: bool, body: impl FnOnce()) -> bool {
    // A short multiply-add spends more time switching modes than it saves.
    if two_inputs && count < 1024 {
        return false;
    }
    run_vectors(count, &MAPPED, body)
}

fn run_vectors(count: usize, counter: &AtomicU64, body: impl FnOnce()) -> bool {
    if 2 * count < MIN_FENCES {
        return false;
    }
    let Some(scope) = Scope::enter() else {
        return false;
    };
    body();
    scope.complete(counter, count);
    true
}

pub(super) unsafe fn fill<const W: u32>(dst: usize, count: usize, value: u64) -> bool {
    let Some(scope) = Scope::enter() else {
        return false;
    };
    unrolled(count, |i| {
        let p = dst + i * (W as usize / 8);
        unsafe {
            match W {
                16 => {
                    asm!("strh {v:w}, [{p}]", v = in(reg) value, p = in(reg) p, options(nostack, preserves_flags))
                }
                32 => {
                    asm!("str {v:w}, [{p}]", v = in(reg) value, p = in(reg) p, options(nostack, preserves_flags))
                }
                64 => {
                    asm!("str {v}, [{p}]", v = in(reg) value, p = in(reg) p, options(nostack, preserves_flags))
                }
                _ => unreachable!(),
            }
        }
    });
    scope.complete(&SCALAR, count);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an entitled arm64 macOS test binary with PORT_INTERP_HW_TSO=1"]
    fn entitled_scope_rejects_nesting_and_nonlocal_fault_recovery() {
        let scope = Scope::enter().expect("kernel did not enable hardware TSO");
        assert!(Scope::enter().is_none());
        drop(scope);
        assert_eq!(
            unsafe { crate::emu::verify::run_guarded(|| Scope::enter().is_none()) },
            Ok(true)
        );
        assert!(Scope::enter().is_some());
    }

    #[test]
    #[ignore = "requires an entitled arm64 macOS test binary with PORT_INTERP_HW_TSO=1"]
    fn entitled_message_passing_preserves_publication_order() {
        // Each generation writes the payload first and its flag last.
        // Only the initial handshake synchronizes the two threads. Aligned
        // 64-bit words are accessed with single-copy atomic ARM instructions.
        const WORDS: usize = 1024;
        const GENERATIONS: u64 = 16_384;
        let shared: Vec<_> = (0..WORDS).map(|_| AtomicU64::new(0)).collect();
        let payload = shared[0].as_ptr() as usize;
        let flag = shared[WORDS - 1].as_ptr() as usize;
        let (ready, started) = std::sync::mpsc::sync_channel(1);
        std::thread::scope(|threads| {
            let writer = threads.spawn(move || {
                let mut words = vec![0u64; WORDS];
                for generation in 1..=GENERATIONS {
                    words.fill(generation);
                    let last = unsafe { copy::<64>(words.as_ptr() as usize, payload, WORDS) };
                    assert_eq!(last, Some(generation));
                    if generation == 1 {
                        started
                            .recv_timeout(std::time::Duration::from_secs(5))
                            .unwrap();
                    }
                }
            });
            let mut acknowledged = false;
            let mut seen = 0u64;
            while !writer.is_finished() {
                let scope = Scope::enter().expect("reader could not enable hardware TSO");
                let mut stale = false;
                for _ in 0..256 {
                    let value: u64;
                    unsafe {
                        asm!("ldr {seen}, [{flag}]", "ldr {value}, [{payload}]",
                            seen = out(reg) seen, value = out(reg) value,
                            flag = in(reg) flag, payload = in(reg) payload,
                            options(nostack, preserves_flags));
                    }
                    stale |= value < seen;
                }
                drop(scope);
                assert!(!stale, "saw a new flag with an older payload");
                if !acknowledged && seen != 0 {
                    ready.send(()).unwrap();
                    acknowledged = true;
                }
            }
            writer.join().unwrap();
            assert!(acknowledged);
        });
        assert_eq!(shared[WORDS - 1].load(Ordering::Acquire), GENERATIONS);
        assert_eq!(shared[0].load(Ordering::Acquire), GENERATIONS);
    }
}
