//! Image and graphics cancellation. The object ABI and HRESULTs follow the
//! Windows SDK gdiplustypes.h (GdiplusAbort::Abort and ImageAbort). Wine
//! 12.0-rc2 dlls/gdiplus/{image,graphics}.c validates the target but does not
//! deliver callbacks. The rendering checkpoints here use completed pixel work.
//! Copyright (C) 2007 Google (Evan Stade) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::streams::callable;
use super::*;

type Handle = *mut c_void;
const ABORTED: GpStatus = 9;
const E_ABORT: i32 = 0x8000_4004u32 as i32;
const CHECK_PIXELS: usize = 65536;

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
enum Target {
    Graphics(usize),
    Image(usize),
}

impl Target {
    fn live(self) -> bool {
        match self {
            Target::Graphics(h) => get_graphics(h as Handle).is_some(),
            Target::Image(h) => {
                get_image(h as Handle).is_some() || metafile::get(h as Handle).is_some()
            }
        }
    }
}

#[derive(Default)]
struct Hooks {
    // GdiplusAbort has a single virtual method. It is not an IUnknown.
    // The caller owns both the object and any direct ImageAbort context.
    objects: HashMap<Target, usize>,
    running: HashSet<Target>,
}

fn hooks() -> &'static Mutex<Hooks> {
    static HOOKS: OnceLock<Mutex<Hooks>> = OnceLock::new();
    HOOKS.get_or_init(Default::default)
}

pub(super) fn clear() {
    let mut h = hooks().lock().unwrap_or_else(|e| e.into_inner());
    h.objects.clear();
    h.running.clear();
}

pub(super) fn dispose_graphics(h: Handle) {
    hooks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .objects
        .remove(&Target::Graphics(h as usize));
}

pub(super) fn dispose_image(h: Handle) {
    hooks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .objects
        .remove(&Target::Image(h as usize));
}

pub(super) fn busy_graphics(h: Handle) -> bool {
    hooks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .running
        .contains(&Target::Graphics(h as usize))
}

pub(super) fn busy_image(h: Handle) -> bool {
    hooks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .running
        .contains(&Target::Image(h as usize))
}

unsafe fn method(object: usize) -> Result<usize, GpStatus> {
    streams::method(object as Handle, 0)
}

unsafe fn set(target: Target, object: Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !target.live() || (!object.is_null() && method(object as usize).is_err()) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut state = hooks().lock().unwrap_or_else(|e| e.into_inner());
    if state.running.contains(&target) {
        return STATUS_OBJECT_BUSY;
    }
    if object.is_null() {
        state.objects.remove(&target);
    } else {
        if state.objects.try_reserve(1).is_err() {
            return STATUS_OUT_OF_MEMORY;
        }
        state.objects.insert(target, object as usize);
    }
    STATUS_OK
}

pub unsafe extern "win64" fn GdipImageSetAbort(image: Handle, object: Handle) -> GpStatus {
    set(Target::Image(image as usize), object)
}

pub unsafe extern "win64" fn GdipGraphicsSetAbort(graphics: Handle, object: Handle) -> GpStatus {
    set(Target::Graphics(graphics as usize), object)
}

struct Running([Option<Target>; 2]);

impl Drop for Running {
    fn drop(&mut self) {
        let mut state = hooks().lock().unwrap_or_else(|e| e.into_inner());
        for target in self.0.into_iter().flatten() {
            state.running.remove(&target);
        }
    }
}

#[derive(Default)]
pub(super) struct Poll {
    targets: [Option<Target>; 2],
    function: usize,
    context: usize,
    enabled: bool,
    budget: usize,
}

impl Poll {
    pub(super) fn new(
        graphics: Handle,
        image: Handle,
        function: *const c_void,
        context: Handle,
    ) -> Result<Self, GpStatus> {
        if !is_initialized() {
            return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
        }
        if !function.is_null() && !callable(function as usize) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let targets = [
            (!graphics.is_null()).then_some(Target::Graphics(graphics as usize)),
            (!image.is_null()).then_some(Target::Image(image as usize)),
        ];
        let state = hooks().lock().unwrap_or_else(|e| e.into_inner());
        let mut enabled = !function.is_null();
        for target in targets.into_iter().flatten() {
            if state.running.contains(&target) {
                return Err(STATUS_OBJECT_BUSY);
            }
            enabled |= state.objects.contains_key(&target);
        }
        Ok(Self {
            targets,
            function: function as usize,
            context: context as usize,
            enabled,
            budget: CHECK_PIXELS,
        })
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(super) fn due(&mut self, pixels: usize) -> bool {
        if !self.enabled {
            return false;
        }
        if pixels < self.budget {
            self.budget -= pixels;
            false
        } else {
            self.budget = CHECK_PIXELS;
            true
        }
    }

    // Never call into the guest with graphics, image or registry locks held.
    // Re-read the virtual slot at every checkpoint. A callback can trigger
    // shutdown or try to recursively draw or dispose its own object.
    pub(super) fn check(&self) -> Result<(), GpStatus> {
        if !self.enabled {
            return Ok(());
        }
        let objects = {
            let mut state = hooks().lock().unwrap_or_else(|e| e.into_inner());
            for target in self.targets.into_iter().flatten() {
                if state.running.contains(&target) {
                    return Err(STATUS_OBJECT_BUSY);
                }
            }
            state
                .running
                .try_reserve(2)
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            state.running.extend(self.targets.into_iter().flatten());
            self.targets
                .map(|key| key.and_then(|k| state.objects.get(&k).copied()))
        };
        let _running = Running(self.targets);
        let live = || {
            if !is_initialized() {
                return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
            }
            if !self.targets.into_iter().flatten().all(Target::live) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            Ok(())
        };
        live()?;
        for object in objects.into_iter().flatten() {
            let hr = unsafe {
                crate::call_guest8(method(object)?, object as u64, 0, 0, 0, 0, 0, 0, 0) as i32
            };
            match hr {
                0 => live()?,
                E_ABORT => return Err(ABORTED),
                _ => return Err(STATUS_GENERIC_ERROR),
            }
        }
        if self.function != 0 {
            if !callable(self.function) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let stop = unsafe {
                crate::call_guest8(self.function, self.context as u64, 0, 0, 0, 0, 0, 0, 0) as BOOL
            };
            if stop != 0 {
                return Err(ABORTED);
            }
            live()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Context {
        methods: *const usize,
        graphics: Handle,
        image: Handle,
        calls: u32,
        stop: u32,
        reentered: bool,
    }

    // call_guest8's native fallback accepts the complete eight-slot ABI.
    unsafe extern "win64" fn object(
        this: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let ptr = this as *mut Context;
        let mut ctx = ptr.read_unaligned();
        ctx.calls += 1;
        ctx.reentered = if ctx.image.is_null() {
            let mut dpi = 0.0;
            GdipGetDpiX(ctx.graphics, &mut dpi) == STATUS_OK
                && dpi > 0.0
                && GdipDeleteGraphics(ctx.graphics) == STATUS_OBJECT_BUSY
        } else {
            let mut width = 0;
            GdipGetImageWidth(ctx.image, &mut width) == STATUS_OK
                && width == 512
                && GdipDeleteGraphics(ctx.graphics) == STATUS_OBJECT_BUSY
                && GdipDisposeImage(ctx.image) == STATUS_OBJECT_BUSY
        };
        ptr.write_unaligned(ctx);
        if ctx.calls == ctx.stop {
            E_ABORT as u32 as u64
        } else {
            1u64 << 32
        }
    }

    unsafe extern "win64" fn direct(
        ptr: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let counter = ptr as *mut u32;
        let n = counter.read_unaligned() + 1;
        counter.write_unaligned(n);
        (1u64 << 32) | u64::from(n >= 2)
    }

    #[test]
    fn vector_thumbnail_cancels_between_records_and_replays_at_target_size() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let hdc = crate::misc::gdi32::CreateCompatibleDC(0);
            let frame = GpRect {
                x: 0,
                y: 0,
                width: 8,
                height: 4,
            };
            let null: Handle = std::ptr::null_mut();
            let (mut metafile, mut graphics, mut brush) = (null, null, null);
            assert_eq!(
                GdipRecordMetafileI(
                    hdc,
                    4,
                    &frame,
                    UNIT_PIXEL as _,
                    std::ptr::null(),
                    &mut metafile
                ),
                STATUS_OK
            );
            assert_eq!(crate::misc::gdi32::DeleteDC(hdc), 1);
            assert_eq!(
                GdipGetImageGraphicsContext(metafile, &mut graphics),
                STATUS_OK
            );
            for _ in 0..80 {
                assert_eq!(GdipComment(graphics, 4, b"test".as_ptr()), STATUS_OK);
            }
            assert_eq!(GdipGraphicsClear(graphics, 0xff00_00ff), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(0xffff_0000, &mut brush), STATUS_OK);
            assert_eq!(GdipFillRectangleI(graphics, brush, 0, 0, 4, 4), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            let mut thumbnail = 1usize as Handle;
            let mut counter = 0u32;
            assert_eq!(
                GdipGetImageThumbnail(
                    metafile,
                    20,
                    12,
                    &mut thumbnail,
                    direct as *const c_void,
                    (&mut counter as *mut u32).cast()
                ),
                ABORTED
            );
            assert!(thumbnail.is_null());
            assert_eq!(counter, 2);
            assert_eq!(
                GdipGetImageThumbnail(metafile, 20, 12, &mut thumbnail, null, null),
                STATUS_OK
            );
            let mut format = 0;
            assert_eq!(GdipGetImagePixelFormat(thumbnail, &mut format), STATUS_OK);
            assert_eq!(format, PIXEL_FORMAT_32BPP_PARGB);
            for (x, expected) in [(1, 0xffff_0000), (18, 0xff00_00ff)] {
                let mut actual = 0;
                assert_eq!(GdipBitmapGetPixel(thumbnail, x, 6, &mut actual), STATUS_OK);
                assert_eq!(actual, expected);
            }
            assert_eq!(GdipDisposeImage(thumbnail), STATUS_OK);
            assert_eq!(GdipDisposeImage(metafile), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn object_and_direct_abort_checkpoints_release_locks_and_reject_reentry() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let null = std::ptr::null_mut();
            let (mut src, mut dst, mut g) = (null, null, null);
            for (out, width) in [(&mut src, 512), (&mut dst, 2)] {
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        width,
                        width,
                        0,
                        PIXEL_FORMAT_32BPP_ARGB,
                        std::ptr::null_mut(),
                        out,
                    ),
                    STATUS_OK
                );
            }
            assert_eq!(GdipGetImageGraphicsContext(dst, &mut g), STATUS_OK);
            assert_eq!(GdipImageSetAbort(null, null), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipGraphicsSetAbort(src, null), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipImageSetAbort(g, null), STATUS_INVALID_PARAMETER);
            let bad = [0usize];
            assert_eq!(
                GdipGraphicsSetAbort(g, bad.as_ptr() as Handle),
                STATUS_INVALID_PARAMETER
            );

            let table = [object as *const () as usize];
            let mut bytes = [0u8; std::mem::size_of::<Context>() + 2];
            let p = bytes.as_mut_ptr().add(1).cast::<Context>();
            let init = Context {
                methods: table.as_ptr(),
                graphics: g,
                image: src,
                calls: 0,
                stop: 2,
                reentered: false,
            };
            for graphics in [false, true] {
                p.write_unaligned(init);
                let set = |obj| {
                    if graphics {
                        GdipGraphicsSetAbort(g, obj)
                    } else {
                        GdipImageSetAbort(src, obj)
                    }
                };
                assert_eq!(set(p.cast()), STATUS_OK);
                assert_eq!(GdipDrawImageRectI(g, src, 0, 0, 2, 2), ABORTED);
                let result = p.read_unaligned();
                assert_eq!(result.calls, 2);
                assert!(result.reentered);
                assert_eq!(set(null), STATUS_OK);
            }
            let mut cached = null;
            assert_eq!(GdipCreateCachedBitmap(src, g, &mut cached), STATUS_OK);
            p.write_unaligned(Context {
                image: null,
                stop: 1,
                ..init
            });
            assert_eq!(GdipGraphicsSetAbort(g, p.cast()), STATUS_OK);
            assert_eq!(GdipDrawCachedBitmap(g, cached, 0, 0), ABORTED);
            let result = p.read_unaligned();
            assert_eq!(result.calls, 1);
            assert!(result.reentered);
            assert_eq!(GdipGraphicsSetAbort(g, null), STATUS_OK);
            assert_eq!(GdipDeleteCachedBitmap(cached), STATUS_OK);
            let mut count = 0u32;
            let mut thumbnail = std::ptr::dangling_mut::<u8>().cast();
            assert_eq!(
                GdipGetImageThumbnail(
                    src,
                    300,
                    300,
                    &mut thumbnail,
                    direct as *const c_void,
                    (&mut count as *mut u32).cast(),
                ),
                ABORTED
            );
            assert_eq!(count, 2);
            assert!(thumbnail.is_null());
            assert_eq!(GdipBitmapSetPixel(src, 0, 0, 0xff123456), STATUS_OK);
            assert_eq!(GdipDrawImageRectI(g, src, 0, 0, 2, 2), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
            assert_eq!(GdipImageSetAbort(src, null), STATUS_INVALID_PARAMETER);
            for (slot, symbol) in [
                (624, GdipImageSetAbort as *const ()),
                (625, GdipGraphicsSetAbort as *const ()),
            ] {
                assert_eq!(crate::lookup_ordinal("gdiplus.dll", slot), Some(symbol));
            }
            GdiplusShutdown(token);
        }
    }
}
