//! The first ShowWindow and default creation coordinates. Adapted from
//! Wine 12.0-rc2 dlls/win32u/window.c and include/winternl.h.
//! Copyright 1993, 1994 Alexandre Julliard. LGPL-2.1-or-later.

use super::*;
use std::sync::atomic::AtomicU32;

const STARTF_USESHOWWINDOW: u32 = 1;
const STARTF_USESIZE: u32 = 2;
const STARTF_USEPOSITION: u32 = 4;

#[derive(Default)]
pub(super) struct Info {
    flags: AtomicU32,
    initial: u32,
    show: i32,
    origin: POINT,
    size: POINT,
}

impl Info {
    // x64 RTL_USER_PROCESS_PARAMETERS stores nine consecutive DWORDs
    // beginning at dwX (0x88), ending at wShowWindow (0xa8).
    pub(super) unsafe fn read(params: *const u8) -> Self {
        const END: usize = 0xac;
        if params.is_null()
            || crate::kernel32::memory::inaccessible(params as usize, END, false).is_some()
            || params.add(4).cast::<u32>().read_unaligned() < END as u32
        {
            return Self::default();
        }
        let [x, y, width, height, _, _, _, flags, show] =
            params.add(0x88).cast::<[u32; 9]>().read_unaligned();
        Self {
            flags: AtomicU32::new(flags),
            initial: flags,
            show: show as i32,
            origin: POINT {
                x: x as i32,
                y: y as i32,
            },
            size: POINT {
                x: width as i32,
                y: height as i32,
            },
        }
    }

    pub(super) fn modify(&self, mask: u32, flags: u32) -> u32 {
        // The replacement bits are ORed after clearing the mask. This
        // operation also allows setting new bits with a zero clear mask.
        self.flags
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                Some((old & !mask) | flags)
            })
            .unwrap_or_else(|old| old)
    }

    pub(super) fn show_command(&self, style: u32, owner: usize, cmd: i32) -> i32 {
        let eligible = owner == 0
            && (style & (ws::POPUP | ws::CHILD) == 0
                || style & (ws::POPUP | ws::CHILD | ws::CAPTION) == (ws::POPUP | ws::CAPTION));
        if eligible
            && self.modify(STARTF_USESHOWWINDOW, 0) & STARTF_USESHOWWINDOW != 0
            && matches!(cmd, SW_SHOW | SW_SHOWNORMAL | SW_SHOWDEFAULT)
        {
            self.show
        } else {
            cmd
        }
    }

    pub(super) fn coordinates(
        &self,
        style: u32,
        mut x: i32,
        mut y: i32,
        mut width: i32,
        mut height: i32,
        work: RECT,
    ) -> (i32, i32, i32, i32, i32) {
        let default = |n: i32| matches!(n, CW_USEDEFAULT | 0x8000);
        let mut show = SW_SHOW;
        if style & (ws::CHILD | ws::POPUP) != 0 {
            if default(x) {
                (x, y) = (0, 0);
            }
            if default(width) {
                (width, height) = (0, 0);
            }
        } else {
            if default(x) {
                if !default(y) {
                    show = y;
                }
                (x, y) = if self.initial & STARTF_USEPOSITION != 0 {
                    (self.origin.x, self.origin.y)
                } else {
                    (work.left, work.top)
                };
            }
            let span = |extent: i32, origin: i32| {
                (i64::from(extent) * 3 / 4 - i64::from(origin)).clamp(0, i64::from(i32::MAX)) as i32
            };
            if default(width) {
                (width, height) = if self.initial & STARTF_USESIZE != 0 {
                    (self.size.x, self.size.y)
                } else {
                    (span(work.width(), x), span(work.height(), y))
                }
            } else if default(height) {
                height = span(work.height(), y);
            }
        }
        (x, y, width.max(0), height.max(0), show)
    }
}

pub(super) fn info() -> &'static Info {
    static STARTUP: OnceLock<Info> = OnceLock::new();
    STARTUP.get_or_init(|| unsafe {
        let params = crate::teb::peb()
            .add(crate::teb::peb_off::PROCESS_PARAMETERS)
            .cast::<*const u8>()
            .read_unaligned();
        Info::read(params)
    })
}

pub(crate) fn modify_startup_info_flags(mask: u32, flags: u32) -> BOOL {
    info().modify(mask, flags);
    TRUE
}
