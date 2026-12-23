use std::ffi::c_void;
use win32_rt::sync::{AcquireSRWLockExclusive, ReleaseSRWLockExclusive, WakeAllConditionVariable};
use x86_runtime::game_plugin::{GamePlugin, GamePluginDefaults, GamePostMapContext};

#[path = "scheduler.rs"]
mod scheduler;

pub(super) struct Profile;

// Epic 2.810.0.0. The main thread checks the ready byte while holding the SRW
// lock, then sleeps on the condition variable (RVA 0x2bd3ba4). The render
// thread's leaf notifier sets the byte and broadcasts without taking that lock.
const EXE_SIZE: usize = 194_346_960;
const EXE_SHA256: [u8; 32] = [
    0x28, 0xc8, 0x92, 0xf0, 0x88, 0x6b, 0xdd, 0x3e, 0xdb, 0x38, 0x6d, 0x91, 0x2b, 0xb6, 0xaa, 0xdd,
    0xc1, 0x68, 0x25, 0xa9, 0x90, 0x32, 0x49, 0x1f, 0x15, 0xde, 0x77, 0xd4, 0x23, 0xe8, 0x3f, 0xa7,
];
const NOTIFY_RVA: usize = 0x2bd3a80;
const READY: usize = 0x188;
const CONDITION: usize = 0x880;
const LOCK: usize = 0x888;

impl GamePlugin for Profile {
    fn id(&self) -> &'static str {
        "spider-man-2"
    }

    fn matches(&self, manifest_id: Option<&str>, exe_norm: &str) -> bool {
        exe_norm.eq_ignore_ascii_case("Spider-Man2.exe")
            && manifest_id.is_none_or(|id| id.eq_ignore_ascii_case(self.id()))
    }

    fn defaults(&self) -> GamePluginDefaults {
        // The manifest owns launch policy. The native hooks are version-specific.
        GamePluginDefaults::default()
    }

    fn on_pre_load(&self) {}

    fn on_post_map(&self, ctx: &mut GamePostMapContext<'_>) -> Result<(), String> {
        if ctx.exe_file.len() == EXE_SIZE
            && win32_rt::misc::bcrypt::Digest::Sha256
                .hash(ctx.exe_file)
                .as_slice()
                == EXE_SHA256
        {
            x86_runtime::exe::register_native_va(
                (ctx.exe_base + NOTIFY_RVA) as u64,
                notify_readback_ready as *const () as usize,
            );
            scheduler::install(ctx.exe_base);
            log::info!("enabled synchronized occlusion readback and adaptive pool locks for Epic 2.810.0.0");
        } else {
            log::info!("unrecognized executable build, keeping the game's synchronization");
        }
        Ok(())
    }
}

/// The sole caller owns a live occlusion buffer and calls this leaf after it
/// finishes handling the readback. The guest's mutex embeds its SRWLOCK at
/// offset zero. Serializing publication with the predicate check closes the
/// interval in which a broadcast could arrive before main registered its wait.
unsafe extern "C" fn notify_readback_ready(buffer: *mut u8) {
    let lock = buffer.add(LOCK).cast::<c_void>();
    AcquireSRWLockExclusive(lock);
    buffer.add(READY).write(1);
    WakeAllConditionVariable(buffer.add(CONDITION).cast());
    ReleaseSRWLockExclusive(lock);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;
    use win32_rt::sync::SleepConditionVariableSRW;

    #[test]
    fn only_a_recognized_build_can_override_guest_synchronization() {
        assert!(Profile.matches(None, "spider-man2.exe"));
        assert!(Profile.matches(Some("spider-man-2"), "Spider-Man2.exe"));
        assert!(!Profile.matches(Some("another-game"), "Spider-Man2.exe"));
        assert!(!Profile.matches(Some("spider-man-2"), "another.exe"));
        assert!(Profile.defaults().exe.is_empty());
        let mut ctx = GamePostMapContext {
            exe_base: 0x1_4000_0000,
            exe_file: b"unknown build",
            preferred_exe_base: 0x1_4000_0000,
            audio_harness: false,
            install_hook: &mut |_, _, _| unreachable!(),
        };
        Profile.on_post_map(&mut ctx).unwrap();
        for rva in [NOTIFY_RVA, scheduler::INIT_MUTEX_RVA] {
            assert!(x86_runtime::exe::lookup_native_va((ctx.exe_base + rva) as u64).is_none());
        }
    }

    #[test]
    fn publisher_waits_for_consumer_to_register_before_broadcasting() {
        let mut buffer = vec![0u64; LOCK / 8 + 1];
        let ptr = buffer.as_mut_ptr().cast::<u8>();
        let address = ptr as usize;
        let lock = unsafe { ptr.add(LOCK).cast() };
        let cv = unsafe { ptr.add(CONDITION).cast() };
        unsafe { AcquireSRWLockExclusive(lock) };
        let (started, starting) = mpsc::channel();
        let (finished, finishing) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                started.send(()).unwrap();
                unsafe { notify_readback_ready(address as *mut u8) };
                finished.send(()).unwrap();
            });
            starting.recv().unwrap();
            let premature = finishing.recv_timeout(Duration::from_millis(30)).is_ok();
            let woke = unsafe { SleepConditionVariableSRW(cv, lock, 2000, 0) };
            let ready = unsafe { ptr.add(READY).read() };
            unsafe { ReleaseSRWLockExclusive(lock) };
            assert!(!premature);
            assert_ne!(woke, 0);
            assert_eq!(ready, 1);
        });
    }
}
