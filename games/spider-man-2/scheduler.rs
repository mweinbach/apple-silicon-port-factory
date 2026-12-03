//! The two job-pool mutexes wrap an SRWLOCK with a guest spin loop. Its 80
//! translated TryAcquire calls precede the runtime's own adaptive spin/park.

use x86_runtime::exe::{register_native_va, wr};

// Epic 2.810.0.0: the pool constructor calls the leaf at 0x30913b0
// with 80 spins for the mutex at pool + 0x538. Other mutexes use the same leaf.
pub(super) const INIT_MUTEX_RVA: usize = 0x30913b0;
const FIRST_POOL_LOCK_RVA: usize = 0xbf42528;
const POOL_STRIDE: usize = 0x578;

pub(super) fn install(base: usize) {
    register_native_va(
        (base + INIT_MUTEX_RVA) as u64,
        init_mutex as *const () as usize,
    );
}

unsafe extern "C" fn init_mutex(lock: usize, spins: u32) -> u32 {
    init_with_pool(lock, spins, x86_runtime::exe::base() + FIRST_POOL_LOCK_RVA)
}

unsafe fn init_with_pool(lock: usize, spins: u32, first_pool_lock: usize) -> u32 {
    let pool_lock = lock == first_pool_lock || lock == first_pool_lock + POOL_STRIDE;
    // Match the leaf's writes and success return, leaving the name/flags alone.
    wr(lock + 0x10, if pool_lock { 0 } else { spins });
    wr(lock, 0u64);
    wr(lock + 8, 0u64);
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use x86_runtime::exe::rd;

    #[test]
    fn only_the_two_pool_mutexes_delegate_spinning_to_srw() {
        let mut storage = [0xffu8; POOL_STRIDE + 64];
        let base = storage.as_mut_ptr() as usize + 1;
        for (lock, requested, expected) in [
            (base, 80, 0),
            (base + POOL_STRIDE, 80, 0),
            (base + 24, 41, 41),
        ] {
            unsafe {
                assert_eq!(init_with_pool(lock, requested, base), 1);
                assert_eq!(rd::<u64>(lock), 0);
                assert_eq!(rd::<u64>(lock + 8), 0);
                assert_eq!(rd::<u32>(lock + 16), expected);
                assert_eq!(rd::<u8>(lock + 20), 0xff);
            }
        }
    }
}
