//! Wine 12.0-rc2 include/ntuser.h, dlls/win32u/cursoricon.c and
//! dlls/user32/cursoricon.c. Copyright 1995 Alexandre Julliard, 1996 Martin
//! Von Loewis, 1997 Alex Korobka, 1998 Turchanov Sergey, 2007 Henri
//! Verbeet, 2009 Vincent Povirk for CodeWeavers, 2016 Dmitry Timoshkov.
//! Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! NtUserCallOneParam reserves a handle first. The caller owns all bitmap
//! handles until every referenced frame decodes. A published icon uses
//! USER32's regular image table, with this table tracking only its source
//! bitmap lifetimes, shared-resource key and animation sequence.

use super::*;
use crate::user32::{cursor::IconResId, e, guest};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

const LR_SHARED: u32 = 0x8000;

#[repr(C)]
#[derive(Clone, Copy)]
struct Frame {
    width: u32,
    height: u32,
    color: usize,
    alpha: usize,
    mask: usize,
    hotspot: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Description {
    flags: u32,
    steps: u32,
    frames: u32,
    delay: u32,
    data: *const Frame,
    sequence: *const u32,
    rates: *const u32,
    resource: usize,
}
const _: () = {
    assert!(std::mem::size_of::<Frame>() == 40);
    assert!(std::mem::size_of::<Description>() == 48);
};

struct Image {
    shared: bool,
    animation_frame: bool,
    bitmaps: HashSet<usize>,
    children: Vec<usize>,
    steps: Vec<(usize, u32)>,
    frames: u32,
    delay: u32,
}

enum Entry {
    Empty(bool),
    Ready(Image),
}

#[derive(Default)]
struct Store {
    entries: HashMap<usize, Entry>,
    shared: HashMap<(String, usize), usize>,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

// Reserved, not-yet-installed images are not counted by GetGuiResources.
pub(super) fn without_reserved_images(action: impl FnOnce() -> Option<bool>) -> Option<bool> {
    let table = store().try_lock().ok()?;
    if !table.entries.is_empty() {
        return Some(false);
    }
    action()
}

pub(super) fn reserve(is_icon: bool) -> usize {
    let handle = cursor::reserve_image();
    crate::thread::defer_lock(store())
        .entries
        .insert(handle, Entry::Empty(is_icon));
    handle
}

pub(crate) fn release_cursor(handle: usize) -> bool {
    let mut table = crate::thread::defer_lock(store());
    if matches!(table.entries.get(&handle), Some(Entry::Ready(image)) if image.shared) {
        return true;
    }
    let Some(entry) = table.entries.remove(&handle) else {
        return false;
    };
    drop(table);
    if let Entry::Ready(image) = entry {
        cursor::forget_image(handle);
        for frame in image.children {
            cursor::forget_image(frame);
        }
        for bitmap in image.bitmaps {
            unsafe {
                gdi32::DeleteObject(bitmap);
            }
        }
    }
    true
}

pub(crate) fn icon_step(handle: usize, step: u32) -> Option<usize> {
    let table = crate::thread::defer_lock(store());
    match table.entries.get(&handle) {
        Some(Entry::Empty(_)) => None,
        Some(Entry::Ready(image)) if !image.steps.is_empty() => {
            image.steps.get(step as usize).map(|&(frame, _)| frame)
        }
        _ => Some(handle),
    }
}

/// None lets USER32 use its normal static-image path. A zero handle denotes
/// a step outside a known animation, which leaves both output words alone.
pub(crate) fn animated_frame(handle: usize, step: u32) -> Option<(usize, u32, u32)> {
    let table = crate::thread::defer_lock(store());
    let Entry::Ready(image) = table.entries.get(&handle)? else {
        return None;
    };
    if image.steps.is_empty() {
        return None;
    }
    let Some(&(frame, rate)) = image.steps.get(step as usize) else {
        return Some((0, 0, 0));
    };
    Some(if image.frames == 1 {
        (handle, 0, 1)
    } else if image.steps.len() == 1 {
        (frame, image.delay, u32::MAX)
    } else {
        (frame, rate, image.steps.len() as u32)
    })
}

unsafe fn text(value: *const UnicodeString) -> Result<IconResId, u32> {
    if value.is_null() {
        return Ok(IconResId::Int(0));
    }
    if !guest::valid(value as usize, 16, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let name = value.read_unaligned();
    if name.length == 0 {
        return Ok(IconResId::Int(name.buffer as u16));
    }
    if name.length % 2 != 0 || name.length > name.maximum_length {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(name.buffer as usize, name.length as usize, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let units = crate::strings::read_wide_slice(name.buffer, name.length as usize / 2);
    String::from_utf16(&units)
        .map(IconResId::Str)
        .map_err(|_| err::ERROR_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn NtUserFindExistingCursorIcon(
    module: *const UnicodeString,
    _res_name: *const UnicodeString,
    descriptor: usize,
) -> usize {
    // Wine passes the HRSRC as descriptor. Its value is an opaque cache
    // key, never a pointer to a host resource.
    let module = match text(module) {
        Ok(IconResId::Str(module)) => module,
        Ok(_) => return 0,
        Err(error) => {
            crate::teb::set_last_error(error);
            return 0;
        }
    };
    crate::thread::defer_lock(store())
        .shared
        .get(&(module, descriptor))
        .copied()
        .unwrap_or(0)
}

pub(super) fn is_animation_frame(handle: usize) -> bool {
    matches!(crate::thread::defer_lock(store()).entries.get(&handle),
        Some(Entry::Ready(image)) if image.animation_frame)
}

pub(super) unsafe fn install(
    handle: usize,
    module: *const UnicodeString,
    name: *const UnicodeString,
    desc: *const u8,
    icon_override: Option<bool>,
    animation_frame: bool,
) -> Result<(), u32> {
    let is_icon = match crate::thread::defer_lock(store()).entries.get(&handle) {
        Some(Entry::Empty(is_icon)) => icon_override.unwrap_or(*is_icon),
        _ => return Err(e::INVALID_CURSOR_HANDLE),
    };
    if !guest::valid(desc as usize, 48, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let desc = desc.cast::<Description>().read_unaligned();
    let steps = desc.steps as usize;
    let frames = if steps == 0 { 1 } else { desc.frames as usize };
    // The same 4096 x 4096 aggregate pixel limit as the USER32 decoder.
    if frames == 0 || frames > 4096 || steps > 65536 || (desc.sequence.is_null() && steps > frames)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(desc.data as usize, frames * 40, false)
        || (steps != 0
            && [desc.sequence, desc.rates]
                .iter()
                .any(|p| !p.is_null() && !guest::valid(*p as usize, steps * 4, false)))
    {
        return Err(err::ERROR_NOACCESS);
    }
    let origin = match text(module)? {
        IconResId::Str(module) => Some((module, text(name)?)),
        IconResId::Int(_) => None,
    };
    let mut image = Image {
        shared: desc.flags & LR_SHARED != 0,
        animation_frame,
        bitmaps: HashSet::new(),
        children: Vec::new(),
        steps: Vec::with_capacity(steps),
        frames: frames as u32,
        delay: desc.delay,
    };
    let mut pixels = 0u64;
    let mut prepared = Vec::with_capacity(frames);
    for index in 0..frames {
        let frame = desc.data.add(index).read_unaligned();
        let area = u64::from(frame.width) * u64::from(frame.height);
        if area == 0 || area > 4096 * 4096 - pixels {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        pixels += area;
        let info = ICONINFO {
            f_icon: is_icon as BOOL,
            x_hotspot: frame.hotspot[0],
            y_hotspot: frame.hotspot[1],
            hbm_mask: frame.mask,
            hbm_color: frame.color,
        };
        prepared.push(
            cursor::prepare_image(&info, (frame.width, frame.height), frame.alpha)
                .ok_or(err::ERROR_INVALID_PARAMETER)?,
        );
        image.bitmaps.extend(
            [frame.mask, frame.color, frame.alpha]
                .into_iter()
                .filter(|&h| h != 0),
        );
    }
    let mut first = 0usize;
    if steps > 0 {
        image
            .children
            .extend((0..frames).map(|_| cursor::reserve_image()));
        let mut delays = vec![None; frames];
        for step in 0..steps {
            let index = if desc.sequence.is_null() {
                step
            } else {
                desc.sequence.add(step).read_unaligned() as usize
            };
            if index >= frames {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            if step == 0 {
                first = index;
            }
            // Repeated frame IDs share one child and the first delay.
            let rate = *delays[index].get_or_insert_with(|| {
                if desc.rates.is_null() {
                    desc.delay
                } else {
                    desc.rates.add(step).read_unaligned()
                }
            });
            image.steps.push((image.children[index], rate));
        }
    }
    let mut table = crate::thread::defer_lock(store());
    if !matches!(table.entries.get(&handle), Some(Entry::Empty(_))) {
        return Err(e::INVALID_CURSOR_HANDLE);
    }
    if image.shared {
        if let Some((module, _)) = &origin {
            table.shared.insert((module.clone(), desc.resource), handle);
        }
    }
    if steps == 0 {
        cursor::install_image_at(handle, prepared.remove(0), image.shared, origin);
    } else {
        let primary = prepared[first].clone();
        for (&child, frame) in image.children.iter().zip(prepared) {
            cursor::install_image_at(child, frame, true, None);
        }
        cursor::install_image_at(handle, primary, image.shared, origin);
    }
    table.entries.insert(handle, Entry::Ready(image));
    Ok(())
}

pub unsafe extern "win64" fn NtUserSetCursorIconData(
    handle: usize,
    module: *const UnicodeString,
    name: *const UnicodeString,
    desc: *const u8,
) -> BOOL {
    let last = crate::teb::last_error();
    match install(handle, module, name, desc, None, false) {
        Ok(()) => {
            crate::teb::set_last_error(last);
            TRUE
        }
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

unsafe fn output_name(value: *mut UnicodeString, source: Option<&str>) -> Option<UnicodeString> {
    if value.is_null() {
        return Some(UnicodeString {
            length: 0,
            maximum_length: 0,
            _pad: 0,
            buffer: std::ptr::null_mut(),
        });
    }
    if !guest::valid(value as usize, 16, false) || !guest::valid(value as usize, 16, true) {
        return None;
    }
    let name = value.read_unaligned();
    let units = source.map_or(0, |text| {
        text.encode_utf16()
            .count()
            .min(name.maximum_length as usize / 2)
    });
    (units == 0 || guest::valid(name.buffer as usize, 2 * units, true)).then_some(name)
}

unsafe fn write_text(value: *mut UnicodeString, name: UnicodeString, text: &str) {
    if value.is_null() {
        return;
    }
    let mut length = 0;
    for unit in text.encode_utf16().take(name.maximum_length as usize / 2) {
        name.buffer.add(length).write_unaligned(unit);
        length += 1;
    }
    // NtUserGetIconInfo writes a character count to Length, without NUL.
    std::ptr::addr_of_mut!((*value).length).write_unaligned(length as u16);
}

pub(super) unsafe fn info(
    handle: usize,
    output: *mut ICONINFO,
    module: *mut UnicodeString,
    resource: *mut UnicodeString,
) -> BOOL {
    let origin = cursor::image_origin(handle);
    let (module_name, resource_name, number) = match &origin {
        Some((m, IconResId::Str(r))) => (m.as_str(), Some(r.as_str()), 0),
        Some((m, IconResId::Int(id))) => (m.as_str(), None, *id),
        None => ("", None, 0),
    };
    // Capture both destinations before writing any output. Guest buffers
    // are not required to be disjoint or aligned.
    let (Some(module_out), Some(resource_out)) = (
        output_name(module, Some(module_name)),
        output_name(resource, resource_name),
    ) else {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    };
    if cursor::GetIconInfo(handle, output) == FALSE {
        return FALSE;
    }
    write_text(module, module_out, module_name);
    if let Some(text) = resource_name {
        write_text(resource, resource_out, text);
    } else if !resource.is_null() {
        std::ptr::addr_of_mut!((*resource).length).write_unaligned(0);
        std::ptr::addr_of_mut!((*resource).buffer).write_unaligned(number as usize as *mut u16);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe fn color_frame(bgra: u32, hotspot: u32) -> Frame {
        let bits = bgra.to_le_bytes();
        let mask = [0u8; 2];
        let color = gdi32::CreateBitmap(1, 1, 1, 32, bits.as_ptr());
        let mask = gdi32::CreateBitmap(1, 1, 1, 1, mask.as_ptr());
        assert!(color != 0 && mask != 0);
        Frame {
            width: 1,
            height: 1,
            color,
            alpha: 0,
            mask,
            hotspot: [hotspot, 0],
        }
    }

    #[test]
    fn cursor_frames_commit_together_reuse_slots_and_draw_by_step() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let handle = NtUserCallOneParam(0, NTUSER_CALL_ONE_PARAM_CREATE_CURSOR_ICON);
            let frames = [color_frame(0xffff_0000, 0), color_frame(0xff00_00ff, 1)];
            let rates = [10u32, 15, 20];
            let mut sequence = [1u32, 2, 1];
            let mut desc = Description {
                flags: 0,
                steps: 3,
                frames: 2,
                delay: 80,
                data: frames.as_ptr(),
                sequence: sequence.as_ptr(),
                rates: rates.as_ptr(),
                resource: 0,
            };
            assert_eq!(
                NtUserSetCursorIconData(handle, null(), null(), std::ptr::addr_of!(desc).cast()),
                FALSE
            );
            assert_eq!(gdi32::GetObjectType(frames[0].mask), 7);
            sequence[1] = 0;
            desc.sequence = sequence.as_ptr();
            assert_eq!(
                NtUserSetCursorIconData(handle, null(), null(), std::ptr::addr_of!(desc).cast()),
                TRUE
            );
            assert_eq!(
                NtUserSetCursorIconData(handle, null(), null(), std::ptr::addr_of!(desc).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_CURSOR_HANDLE);
            let (mut rate, mut count) = (0u32, 0u32);
            let a = NtUserGetCursorFrameInfo(handle, 0, &mut rate, &mut count);
            assert!(a != 0 && a != handle);
            assert_eq!((rate, count), (10, 3));
            let b = cursor::GetCursorFrameInfo(handle, 0, 1, &mut rate, &mut count);
            assert!(b != 0 && b != a);
            assert_eq!((rate, count), (15, 3));
            assert_eq!(
                NtUserGetCursorFrameInfo(handle, 2, &mut rate, &mut count),
                a
            );
            assert_eq!(
                NtUserGetCursorFrameInfo(handle, 3, &mut rate, &mut count),
                0
            );
            assert_eq!((rate, count), (10, 3));
            let dc = gdi32::CreateCompatibleDC(0);
            let target = gdi32::CreateBitmap(1, 1, 1, 32, null());
            let old = gdi32::SelectObject(dc, target);
            assert_eq!(NtUserDrawIconEx(dc, 0, 0, handle, 1, 1, 0, 0, 3), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x00ff_0000);
            assert_eq!(NtUserDrawIconEx(dc, 0, 0, handle, 1, 1, 1, 0, 3), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0xff);
            assert_eq!(NtUserDrawIconEx(dc, 0, 0, handle, 1, 1, 3, 0, 3), FALSE);
            assert_eq!(gdi32::SelectObject(dc, old), target);
            assert_eq!(gdi32::DeleteObject(target), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
            assert_eq!(cursor::DestroyCursor(handle), TRUE);
            assert_eq!(NtUserDestroyCursor(handle, 0), FALSE);
            assert!(cursor::icon_dimensions(a).is_none() && cursor::icon_dimensions(b).is_none());
            for frame in frames {
                assert_eq!(gdi32::GetObjectType(frame.mask), 0);
                assert_eq!(gdi32::GetObjectType(frame.color), 0);
            }
        }
    }

    #[test]
    fn cursor_shared_cache_captures_name_resource_and_unaligned_data() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let handle = NtUserCallOneParam(1, NTUSER_CALL_ONE_PARAM_CREATE_CURSOR_ICON);
            let mut units: Vec<u16> = "test.dll".encode_utf16().collect();
            let module = UnicodeString {
                length: 16,
                maximum_length: 16,
                _pad: 0,
                buffer: units.as_mut_ptr(),
            };
            let mut name = UnicodeString {
                length: 0,
                maximum_length: 0,
                _pad: 0,
                buffer: 123usize as *mut u16,
            };
            let mask = gdi32::CreateBitmap(2, 2, 1, 1, [0u8, 0, 0x80, 0].as_ptr());
            let frame = Frame {
                width: 2,
                height: 1,
                mask,
                alpha: 0,
                color: 0,
                hotspot: [1, 0],
            };
            let desc = Description {
                flags: LR_SHARED,
                frames: 0,
                steps: 0,
                delay: 0,
                data: &frame,
                sequence: null(),
                rates: null(),
                resource: 1234,
            };
            let mut buf = [0x55u8; 50];
            buf.as_mut_ptr()
                .add(1)
                .cast::<Description>()
                .write_unaligned(desc);
            assert_eq!(
                NtUserSetCursorIconData(handle, &module, &name, buf.as_ptr().add(1)),
                TRUE
            );
            assert_eq!(NtUserDestroyCursor(handle, 0), TRUE);
            assert_eq!(NtUserFindExistingCursorIcon(&module, null(), 1234), handle);
            assert_eq!(NtUserFindExistingCursorIcon(&module, &name, 1233), 0);
            units.fill(0);
            assert_eq!(NtUserFindExistingCursorIcon(&module, null(), 1234), 0);
            let mut info: ICONINFO = std::mem::zeroed();
            let mut output = [0xaaaa; 4];
            let mut module = UnicodeString {
                length: 0,
                maximum_length: 6,
                _pad: 0,
                buffer: output.as_mut_ptr(),
            };
            name.buffer = null_mut();
            assert_eq!(
                NtUserGetIconInfo(handle, &mut info, &mut module, &mut name, null_mut(), 0),
                TRUE
            );
            assert_eq!((module.length, output), (3, [116, 101, 115, 0xaaaa]));
            assert_eq!((name.length, name.buffer as usize), (0, 123));
            assert!(info.f_icon != FALSE && info.hbm_mask != mask && info.hbm_color == 0);
            assert_eq!(gdi32::DeleteObject(info.hbm_mask), TRUE);
            // Tear down our test-only shared entry after verifying persistence.
            let mut table = crate::thread::defer_lock(store());
            table.shared.remove(&("test.dll".to_owned(), 1234));
            if let Some(Entry::Ready(image)) = table.entries.get_mut(&handle) {
                image.shared = false;
            }
            drop(table);
            assert!(release_cursor(handle));
            assert_eq!(gdi32::GetObjectType(mask), 0);
        }
    }
}
