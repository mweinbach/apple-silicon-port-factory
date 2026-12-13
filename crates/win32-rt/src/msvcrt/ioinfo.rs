//! Legacy low-level descriptor data imports. Layout and flag transitions
//! adapted from Wine 12.0-rc2 dlls/msvcrt/file.c and the file descriptor
//! tests in dlls/msvcr80/tests/msvcr80.c. Copyright 1996, 1998 Marcus
//! Meissner, 1996 Jukka Iivonen, 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths,
//! 2004 Eric Pouech, 2004 Juan Lang and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::ucrt::stdio::{O_U16TEXT, O_U8TEXT, O_WTEXT};
use std::sync::atomic::{
    AtomicI32, AtomicIsize, AtomicPtr, AtomicU32, AtomicU8, AtomicUsize, Ordering,
};

const BLOCK: usize = 32;
const BLOCKS: usize = 64;
const OPEN: u8 = 0x01;
const TEXT: u8 = 0x80;

// The guest critical section is initialized to an unlocked Win64
// CRITICAL_SECTION. The host file map remains protected by its own lock.
#[repr(C)]
struct Base {
    handle: AtomicIsize,
    flags: AtomicU8,
    lookahead: [AtomicU8; 3],
    exflag: AtomicU32,
    critical: [AtomicUsize; 5],
}

#[repr(C)]
struct Versioned {
    base: Base,
    text: AtomicU8,
    pipe: [AtomicU8; 2],
    start: AtomicIsize,
    translations: AtomicI32,
    dbcs: AtomicU8,
    used: AtomicI32,
}

impl Base {
    const fn new(flags: u8) -> Self {
        Self {
            handle: AtomicIsize::new(-1),
            flags: AtomicU8::new(flags),
            lookahead: [const { AtomicU8::new(0) }; 3],
            exflag: AtomicU32::new(0),
            critical: [const { AtomicUsize::new(0) }; 5],
        }
    }

    fn update(&self, handle: isize, flags: u8, mode: i32, text: Option<&AtomicU8>) {
        let previous = self.flags.load(Ordering::Relaxed);
        if flags & OPEN != 0 {
            let new_file = previous & OPEN == 0;
            let old_extra = self.exflag.load(Ordering::Relaxed);
            if old_extra == 0 {
                // Match InitializeCriticalSectionEx with spin count zero.
                self.critical[0].store(usize::MAX, Ordering::Relaxed);
                self.critical[1].store(u32::MAX as usize, Ordering::Relaxed);
            }
            if new_file {
                for byte in &self.lookahead {
                    byte.store(b'\n', Ordering::Relaxed);
                }
            }
            let encoding = match mode {
                O_U8TEXT => 1,
                O_U16TEXT | O_WTEXT => 2,
                _ => 0,
            };
            // _O_WTEXT at open records an additional Unicode flag. An
            // intervening _setmode changes only the encoding bits.
            match text {
                Some(byte) => {
                    let wide = if new_file {
                        u8::from(mode == O_WTEXT) << 7
                    } else {
                        byte.load(Ordering::Relaxed) & 0x80
                    };
                    byte.store(wide | encoding, Ordering::Relaxed);
                    self.exflag.store(1, Ordering::Relaxed);
                }
                None => {
                    let wide = if new_file {
                        u32::from(mode == O_WTEXT) << 3
                    } else {
                        old_extra & 8
                    };
                    self.exflag
                        .store(4 | wide | u32::from(encoding), Ordering::Relaxed);
                }
            }
        }
        // A closed descriptor keeps its initialized lock and text mode.
        // A live entry can still have handle -1 before _get_osfhandle has
        // materialized an owned Win32 duplicate. OPEN distinguishes it.
        self.handle.store(handle, Ordering::Relaxed);
        self.flags.store(flags, Ordering::Release);
    }
}

impl Versioned {
    const fn new(flags: u8) -> Self {
        Self {
            base: Base::new(flags),
            text: AtomicU8::new(0),
            pipe: [const { AtomicU8::new(0) }; 2],
            start: AtomicIsize::new(0),
            translations: AtomicI32::new(0),
            dbcs: AtomicU8::new(0),
            used: AtomicI32::new(0),
        }
    }
}

const _: () = {
    assert!(std::mem::size_of::<Base>() == 56);
    assert!(std::mem::offset_of!(Base, critical) == 16);
    assert!(std::mem::size_of::<Versioned>() == 88);
    assert!(std::mem::offset_of!(Versioned, text) == 56);
    assert!(std::mem::offset_of!(Versioned, start) == 64);
    assert!(std::mem::offset_of!(Versioned, used) == 80);
};

// Publish a 32-entry block the first time one of its descriptors is opened.
// Blocks and their pointers remain valid after close and descriptor reuse.
static LEGACY: [[Base; BLOCK]; BLOCKS] = [const { [const { Base::new(0) }; BLOCK] }; BLOCKS];
static VERSIONED: [[Versioned; BLOCK]; BLOCKS] =
    [const { [const { Versioned::new(0) }; BLOCK] }; BLOCKS];
static OLD_BLOCKS: [AtomicPtr<Base>; BLOCKS] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; BLOCKS];
static VC_BLOCKS: [AtomicPtr<Versioned>; BLOCKS] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; BLOCKS];
static OLD_BAD: Base = Base::new(TEXT);
static VC_BAD: Versioned = Versioned::new(TEXT);

pub(crate) const __pioinfo: *const () = OLD_BLOCKS.as_ptr().cast();
pub(crate) const __badioinfo: *const () = (&raw const OLD_BAD).cast();
pub(crate) const VC_PIOINFO: *const () = VC_BLOCKS.as_ptr().cast();
pub(crate) const VC_BADIOINFO: *const () = (&raw const VC_BAD).cast();

/// Called by the descriptor owner under its lock. No allocation, system
/// calls, guest callbacks or lock acquisition occurs during publication.
pub(crate) fn publish(fd: i32, handle: isize, flags: u8, mode: i32) {
    if !(0..(BLOCK * BLOCKS) as i32).contains(&fd) {
        return;
    }
    let (block, index) = (fd as usize / BLOCK, fd as usize % BLOCK);
    let old = &LEGACY[block];
    let vc = &VERSIONED[block];
    old[index].update(handle, flags, mode, None);
    vc[index]
        .base
        .update(handle, flags, mode, Some(&vc[index].text));
    if flags & OPEN != 0 {
        OLD_BLOCKS[block].store(old.as_ptr().cast_mut(), Ordering::Release);
        VC_BLOCKS[block].store(vc.as_ptr().cast_mut(), Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::stdio::{O_BINARY, O_TEXT};

    #[test]
    fn old_and_versioned_modes_survive_close_then_reset_on_reopen() {
        let old = Base::new(0);
        let vc = Versioned::new(0);
        let publish = |handle, flags, mode| {
            old.update(handle, flags, mode, None);
            vc.base.update(handle, flags, mode, Some(&vc.text));
        };
        publish(0x123456789, TEXT | OPEN, O_WTEXT);
        assert_eq!(old.exflag.load(Ordering::Acquire), 0x0e);
        assert_eq!(vc.base.exflag.load(Ordering::Acquire), 1);
        assert_eq!(vc.text.load(Ordering::Acquire), 0x82);
        assert_eq!(vc.base.handle.load(Ordering::Acquire), 0x123456789);
        assert_eq!(vc.base.flags.load(Ordering::Acquire), 0x81);
        publish(-1, 0, O_BINARY);
        assert_eq!(vc.base.handle.load(Ordering::Acquire), -1);
        assert_eq!(vc.base.flags.load(Ordering::Acquire), 0);
        assert_eq!(vc.base.exflag.load(Ordering::Acquire), 1);
        assert_eq!(vc.text.load(Ordering::Acquire), 0x82);
        publish(33, TEXT | OPEN, O_TEXT);
        assert_eq!(vc.text.load(Ordering::Acquire), 0);
        publish(33, TEXT | OPEN, O_U8TEXT);
        assert_eq!(old.exflag.load(Ordering::Acquire), 5);
        assert_eq!(vc.text.load(Ordering::Acquire), 1);
        publish(33, OPEN, O_BINARY);
        assert_eq!(vc.text.load(Ordering::Acquire), 0);
        assert_eq!(old.exflag.load(Ordering::Acquire), 4);
    }

    #[test]
    fn descriptor_tables_are_writable_data_and_use_the_right_stride() {
        assert_ne!(__pioinfo, VC_PIOINFO);
        assert_ne!(__badioinfo, VC_BADIOINFO);
        for (dll, table, bad) in [
            ("msvcrt.dll", __pioinfo, __badioinfo),
            ("msvcr120.dll", VC_PIOINFO, VC_BADIOINFO),
        ] {
            assert_eq!(crate::lookup(dll, "__pioinfo"), Some(table));
            assert_eq!(crate::lookup(dll, "__badioinfo"), Some(bad));
            unsafe {
                assert_eq!(bad.cast::<isize>().read_unaligned(), -1);
                assert_eq!(bad.cast::<u8>().add(8).read_unaligned(), TEXT);
            }
        }
        publish(-1, 0, OPEN, O_TEXT);
        publish(2048, 0, OPEN, O_TEXT);
    }
}
