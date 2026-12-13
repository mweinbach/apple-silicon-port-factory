// Microsoft STL stl/src/iosptrs.cpp defines _Atexit as a separate,
// bounded LIFO per DLL. VC8's locale::facet registration uses one
// entry for the entire facet list. All guest callbacks run outside
// the host locks and can register another callback during cleanup.

use crate::{thread::defer_lock, ucrt::runtime};
use std::sync::Mutex;

#[derive(Default)]
struct ExitStack {
    callbacks: [usize; 10],
    len: usize,
    scheduled: bool,
}

impl ExitStack {
    fn push(&mut self, func: usize) -> bool {
        if self.len == self.callbacks.len() {
            return false;
        }
        self.callbacks[self.len] = func;
        self.len += 1;
        true
    }

    fn pop(&mut self) -> Option<usize> {
        if self.len == 0 {
            self.scheduled = false;
            None
        } else {
            self.len -= 1;
            Some(std::mem::take(&mut self.callbacks[self.len]))
        }
    }
}

fn stack(version: u32) -> &'static Mutex<ExitStack> {
    static STACKS: [Mutex<ExitStack>; 7] = [const {
        Mutex::new(ExitStack {
            callbacks: [0; 10],
            len: 0,
            scheduled: false,
        })
    }; 7];
    &STACKS[match version {
        80 => 0,
        90 => 1,
        100 => 2,
        110 => 3,
        120 => 4,
        140 => 5,
        0 => 6, // inbox msvcp_win
        _ => unreachable!(),
    }]
}

unsafe extern "win64" fn drain<const V: u32>() {
    loop {
        let callback = defer_lock(stack(V)).pop();
        let Some(callback) = callback else { return };
        if callback != 0 {
            crate::call_guest8(callback, 0, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

pub(in crate::misc::msvcp140) unsafe fn register<const V: u32>(callback: usize) -> bool {
    let mut stack = defer_lock(stack(V));
    if !stack.scheduled {
        let addr = drain::<V> as *const () as usize;
        crate::register_native_va(addr as u64, addr);
        if runtime::_crt_atexit(addr) != 0 {
            return false;
        }
        stack.scheduled = true;
    }
    stack.push(callback)
}

pub(in crate::misc) unsafe extern "win64" fn atexit<const V: u32>(callback: usize) {
    if !register::<V>(callback) {
        runtime::abort_from(atexit::<V> as *const ());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_wrapup_stacks_have_ten_slots_including_null_and_reuse_after_pop() {
        let mut local = ExitStack {
            scheduled: true,
            ..Default::default()
        };
        for i in 0..10 {
            assert!(local.push(i));
        }
        assert!(!local.push(10));
        assert_eq!(local.pop(), Some(9));
        assert!(local.push(12));
        assert_eq!(local.pop(), Some(12));
        for i in (0..9).rev() {
            assert_eq!(local.pop(), Some(i));
        }
        assert!(local.scheduled);
        assert_eq!(local.pop(), None);
        assert!(!local.scheduled);
        assert!(!std::ptr::eq(stack(0), stack(140)));
    }
}
